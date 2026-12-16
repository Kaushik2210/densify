//! Workers: each takes the oldest queued job, compresses it on a blocking
//! thread and records how it ended.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use densify_core::verify::{Decision, decide, no_gain_reason};
use densify_core::{
    DolbyVisionPolicy, LivePhotoPolicy, MediaKind, Mode, MotionPhotoPolicy, Verification,
};
use densify_phone::live_job::{self, LiveOutcome, LivePolicy, LiveSettings, Part};
use densify_phone::motion;
use densify_phone::motion_job::{self, MotionOutcome};
use densify_phone::video::VideoSettings;
use densify_phone::{PhoneError, heic};
use densify_video::{Cancel, Options, Outcome, PlanOptions, Planned, Progress, Tools, VideoError};
use tokio::task::JoinHandle;
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::frames;
use crate::hub::{ExtraOutput, Frame, JobOptions, JobView, Kind, Resumed, Status, mode_str};
use crate::store::{Finish, JobRow};
use crate::util::{now, short};
use crate::{AppState, Dirs, lock};

pub fn spawn(state: &AppState) -> Vec<JoinHandle<()>> {
    (0..state.cfg.workers)
        .map(|_| tokio::spawn(work(state.clone())))
        .collect()
}

async fn work(s: AppState) {
    let stop = s.signal();
    tokio::pin!(stop);
    while !s.stopping() {
        match s.store.claim_next(now()).await {
            Ok(Some(row)) => {
                s.refresh_queue().await;
                run(&s, row).await;
            }
            Ok(None) => tokio::select! {
                _ = s.wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                _ = &mut stop => {}
            },
            Err(e) => {
                error!(error = %e, "couldn't read the job queue");
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                    _ = &mut stop => {}
                }
            }
        }
    }
}

/// What a job made.
enum Made {
    /// Result files in order: extension, bytes, whether it's named after the
    /// second upload. Already in place as `output.<ext>`, `output-1.<ext>`...
    Done {
        files: Vec<ExtraOutput>,
        verification: Verification,
        notes: Vec<String>,
        /// Before/after images saved for the comparison.
        frames: Vec<Frame>,
    },
    NoGain(String),
    Skipped(String),
}

enum Failure {
    Cancelled,
    Error(String),
}

impl From<VideoError> for Failure {
    fn from(e: VideoError) -> Self {
        match e {
            VideoError::Cancelled => Failure::Cancelled,
            e => Failure::Error(e.to_string()),
        }
    }
}

impl From<PhoneError> for Failure {
    fn from(e: PhoneError) -> Self {
        match e {
            PhoneError::Video(v) => v.into(),
            e => Failure::Error(e.to_string()),
        }
    }
}

impl From<std::io::Error> for Failure {
    fn from(e: std::io::Error) -> Self {
        Failure::Error(e.to_string())
    }
}

/// Everything a job needs to run.
struct Spec {
    id: Uuid,
    kind: Kind,
    mode: Mode,
    options: JobOptions,
    video: Options,
}

impl Spec {
    fn plan(&self) -> PlanOptions {
        PlanOptions {
            dolby_vision_base_layer: self.options.dolby_vision == DolbyVisionPolicy::BaseLayer,
            strip_location: self.options.strip_gps,
        }
    }

    fn image(&self) -> densify_image::Options {
        densify_image::Options {
            mode: self.mode,
            distance: self.options.distance,
            strip_gps: self.options.strip_gps,
            ..densify_image::Options::default()
        }
    }

    fn video_settings(&self) -> VideoSettings {
        VideoSettings {
            mode: self.mode,
            options: self.video.clone(),
            plan: self.plan(),
        }
    }
}

/// Write results held in memory: all to temporary files first, then each
/// renamed into place, so a job never has some of its results.
fn place(
    dirs: &Dirs,
    id: Uuid,
    files: &[(String, &[u8], bool)],
) -> std::io::Result<Vec<ExtraOutput>> {
    let path = |n: usize, ext: &str| match n {
        0 => dirs.output(id, ext),
        n => dirs.extra_output(id, n, ext),
    };
    let mut staged = Vec::new();
    for (n, (ext, data, _)) in files.iter().enumerate() {
        let tmp = dirs.job(id).join(format!("output-{n}.densify-tmp"));
        std::fs::write(&tmp, data)?;
        staged.push((tmp, path(n, ext)));
    }
    for (tmp, to) in &staged {
        std::fs::rename(tmp, to)?;
    }
    Ok(files
        .iter()
        .map(|(ext, data, pair)| ExtraOutput {
            ext: ext.clone(),
            size: data.len() as u64,
            pair: *pair,
        })
        .collect())
}

fn kept_ext(data: &[u8]) -> &'static str {
    match MediaKind::detect(&data[..data.len().min(64)]) {
        MediaKind::Heic => "heic",
        MediaKind::Jpeg => "jpg",
        MediaKind::Jxl => "jxl",
        _ => "mov",
    }
}

/// Frames of a Motion Photo's video and of its compressed video: inside
/// the rebuilt photo (`inside`) or a file of its own (`file`).
fn motion_frames(
    tools: &Tools,
    dirs: &Dirs,
    id: Uuid,
    original: &[u8],
    inside: Option<&[u8]>,
    file: Option<&std::path::Path>,
) -> Vec<Frame> {
    let work = dirs.work(id);
    let Ok(mp) = motion::MotionPhoto::parse(original) else {
        return Vec::new();
    };
    let before = work.join("frames-original.mp4");
    let after = match (inside, file) {
        (_, Some(f)) => f.to_path_buf(),
        (Some(bytes), None) => {
            let p = work.join("frames-compressed.mp4");
            if std::fs::write(&p, bytes).is_err() {
                return Vec::new();
            }
            p
        }
        (None, None) => return Vec::new(),
    };
    if std::fs::write(&before, mp.video_bytes()).is_err() {
        return Vec::new();
    }
    frames::video(tools, &before, &after, &dirs.frames(id))
}

/// Compress the job's input into `output.<ext>` (and `output-1.<ext>`...)
/// next to it.
fn process(
    tools: &Tools,
    dirs: &Dirs,
    spec: &Spec,
    min_gain: f64,
    progress: &mut dyn FnMut(Progress),
) -> Result<Made, Failure> {
    let id = spec.id;
    let input = dirs.input(id);
    let work = dirs.work(id);
    std::fs::create_dir_all(&work)?;
    let gain = |input: u64, output: u64, what: &str| match decide(input, output, min_gain) {
        Decision::Keep { .. } => None,
        Decision::NoGain { .. } => {
            Some(Made::NoGain(no_gain_reason(what, input, output, min_gain)))
        }
    };
    match spec.kind {
        Kind::Video => {
            match densify_video::plan_with(tools, &input, spec.mode, &work, &spec.plan())? {
                Planned::Skip(reason) => Ok(Made::Skipped(reason)),
                Planned::Ready(plan) => {
                    let ext = plan.extension();
                    let tmp = dirs.job(id).join(format!("output.{ext}.densify-tmp"));
                    Ok(match plan.run(tools, &tmp, &work, &spec.video, progress)? {
                        Outcome::Done {
                            verification,
                            mut notes,
                            ..
                        } => {
                            notes.extend(densify_phone::video::finish(
                                tools,
                                &input,
                                &tmp,
                                spec.options.strip_gps,
                            )?);
                            let size = std::fs::metadata(&tmp)?.len();
                            std::fs::rename(&tmp, dirs.output(id, ext))?;
                            progress(Progress::Stage("saving frames to compare".into()));
                            let frames = frames::video(
                                tools,
                                &input,
                                &dirs.output(id, ext),
                                &dirs.frames(id),
                            );
                            Made::Done {
                                files: vec![ExtraOutput {
                                    ext: ext.into(),
                                    size,
                                    pair: false,
                                }],
                                verification,
                                notes,
                                frames,
                            }
                        }
                        Outcome::NoGain { reason } => Made::NoGain(reason),
                        Outcome::Skipped { reason } => Made::Skipped(reason),
                    })
                }
            }
        }
        Kind::Heic => {
            let data = std::fs::read(&input)?;
            let keep = |why: &str| Made::Skipped(format!("kept as HEIC: {why}"));
            if let Some(why) = heic::blocker(&data) {
                return Ok(keep(&why));
            }
            progress(Progress::Stage("converting to JPEG XL".into()));
            let options = heic::Options {
                distance: spec.options.distance,
                strip_gps: spec.options.strip_gps,
                ..heic::Options::default()
            };
            let c = match heic::compress(tools, &data, &options) {
                Ok(c) => c,
                Err(PhoneError::Unsupported(why)) => return Ok(keep(&why)),
                Err(e) => return Err(e.into()),
            };
            if let Some(Made::NoGain(why)) =
                gain(data.len() as u64, c.data.len() as u64, "the JPEG XL")
            {
                return Ok(Made::NoGain(format!("already efficient: {why}")));
            }
            let files = place(dirs, id, &[("jxl".into(), &c.data, false)])?;
            progress(Progress::Stage("saving a preview to compare".into()));
            let frames = heic::decode(tools, &data)
                .map(|px| frames::photo(&px, &c.data, &dirs.frames(id)))
                .unwrap_or_default();
            Ok(Made::Done {
                files,
                verification: c.verification,
                notes: c.notes,
                frames,
            })
        }
        Kind::MotionPhoto => {
            let data = std::fs::read(&input)?;
            let policy = match spec.options.motion_photo {
                MotionPhotoPolicy::Split => motion_job::Policy::Split,
                _ => motion_job::Policy::Rebuild,
            };
            let outcome = motion_job::process(
                tools,
                &data,
                policy,
                &spec.image(),
                &spec.video_settings(),
                &work,
                progress,
            )?;
            let size = data.len() as u64;
            Ok(match outcome {
                MotionOutcome::Rebuilt {
                    data: out,
                    verification,
                    notes,
                } => match gain(size, out.len() as u64, "the rebuilt Motion Photo") {
                    Some(no) => no,
                    None => {
                        let files = place(dirs, id, &[("jpg".into(), &out, false)])?;
                        let after = motion::MotionPhoto::parse(&out).map(|m| m.video_bytes());
                        Made::Done {
                            files,
                            verification,
                            notes,
                            frames: motion_frames(tools, dirs, id, &data, after.ok(), None),
                        }
                    }
                },
                MotionOutcome::Split {
                    still,
                    still_ext,
                    video,
                    video_ext,
                    verification,
                    notes,
                } => match gain(
                    size,
                    (still.len() + video.len()) as u64,
                    "the photo and video together",
                ) {
                    Some(no) => no,
                    None => {
                        let files = place(
                            dirs,
                            id,
                            &[
                                (still_ext.into(), &still, false),
                                (video_ext.clone(), &video, false),
                            ],
                        )?;
                        let after = dirs.extra_output(id, 1, &video_ext);
                        Made::Done {
                            files,
                            verification,
                            notes,
                            frames: motion_frames(tools, dirs, id, &data, None, Some(&after)),
                        }
                    }
                },
                MotionOutcome::NoGain(why) => Made::NoGain(why),
                MotionOutcome::Skipped(why) => Made::Skipped(why),
            })
        }
        Kind::LivePhoto => {
            let still = std::fs::read(&input)?;
            let settings = LiveSettings {
                policy: match spec.options.live_photo {
                    LivePhotoPolicy::StillOnly => LivePolicy::StillOnly,
                    _ => LivePolicy::Compress,
                },
                image: spec.image(),
                heic_min_gain: spec.options.min_gain.unwrap_or(0.1),
                jpeg_min_gain: spec.options.min_gain.unwrap_or(0.0),
                video: spec.video_settings(),
            };
            let outcome = live_job::process(
                tools,
                &still,
                &dirs.pair_input(id),
                &settings,
                &work,
                progress,
            )?;
            Ok(match outcome {
                LiveOutcome::Done {
                    still: s,
                    video: v,
                    verification,
                    notes,
                } => {
                    let ext = |p: &Part| p.ext.clone().unwrap_or_else(|| kept_ext(&p.data).into());
                    let mut files = vec![(ext(&s), s.data.as_slice(), false)];
                    if let Some(v) = &v {
                        files.push((ext(v), v.data.as_slice(), true));
                    }
                    let files = place(dirs, id, &files)?;
                    let frames = match v.as_ref() {
                        Some(v) => {
                            progress(Progress::Stage("saving frames to compare".into()));
                            frames::video(
                                tools,
                                &dirs.pair_input(id),
                                &dirs.extra_output(id, 1, &ext(v)),
                                &dirs.frames(id),
                            )
                        }
                        None => Vec::new(),
                    };
                    Made::Done {
                        files,
                        verification,
                        notes,
                        frames,
                    }
                }
                LiveOutcome::NoGain(why) => Made::NoGain(why),
                LiveOutcome::Skipped(why) => Made::Skipped(why),
            })
        }
    }
}

async fn run(s: &AppState, row: JobRow) {
    let mut view = match JobView::from_row(&row) {
        Ok(v) => v,
        Err(e) => {
            error!(error = %e, "can't run a job the database can't describe");
            return;
        }
    };
    let id = view.id;
    let cancel = Cancel::new();
    lock(&s.running).insert(id, cancel.clone());
    if s.stopping() {
        cancel.cancel();
    }
    // Deleted between being claimed and now: its files may still be there.
    if !matches!(s.store.job(id).await, Ok(Some(_))) {
        lock(&s.running).remove(&id);
        let _ = tokio::fs::remove_dir_all(s.dirs.job(id)).await;
        return;
    }
    view.status = Status::Running;
    view.stage = Some("starting".into());
    view.fraction = None;
    view.queue_position = None;
    s.hub.publish(view.clone());
    info!(job = %short(&id), mode = mode_str(view.mode), "job started");

    let timed_out = Arc::new(AtomicBool::new(false));
    let timer = s.cfg.job_timeout.map(|limit| {
        let (cancel, timed_out) = (cancel.clone(), timed_out.clone());
        tokio::spawn(async move {
            tokio::time::sleep(limit).await;
            timed_out.store(true, Ordering::SeqCst);
            cancel.cancel();
        })
    });
    let opts = Options {
        vmaf_target: row.vmaf_target,
        preset: s.cfg.preset,
        min_gain: row.min_gain,
        workers: s.cfg.chunk_workers,
        cancel,
    };
    let spec = Spec {
        id,
        kind: view.kind,
        mode: view.mode,
        options: serde_json::from_str(&row.options).unwrap_or_default(),
        video: opts,
    };
    let result = tokio::task::spawn_blocking({
        let (s, min_gain) = (s.clone(), row.min_gain);
        move || {
            let tools = s
                .tools
                .clone()
                .map_err(|e| Failure::from(VideoError::ToolMissing(e)))?;
            process(&tools, &s.dirs, &spec, min_gain, &mut |p| {
                s.hub.update(id, |v| match p {
                    Progress::Stage(stage) => {
                        v.stage = Some(stage);
                        v.fraction = None;
                    }
                    Progress::Fraction(f) => v.fraction = Some((f * 1000.0).round() / 1000.0),
                    Progress::Resumed { done, total } => v.resumed = Some(Resumed { done, total }),
                })
            })
        }
    })
    .await;
    if let Some(timer) = timer {
        timer.abort();
    }
    lock(&s.running).remove(&id);

    let mut fin = Finish {
        status: Status::Failed.as_str(),
        output_size: None,
        output_ext: None,
        verification: None,
        notes: "[]".into(),
        message: None,
        finished_at: now(),
        expires_at: now() + s.cfg.retention.as_secs() as i64,
        extra_outputs: "[]".into(),
        frames: "[]".into(),
    };
    let first_ext;
    match result {
        Ok(Ok(Made::Done {
            files,
            verification,
            mut notes,
            frames,
        })) => {
            if let Some(r) = s.hub.get(id).and_then(|v| v.resumed) {
                notes.push(format!(
                    "carried on after a server restart: {} of {} chunks were already encoded",
                    r.done, r.total
                ));
            }
            fin.status = Status::Done.as_str();
            fin.output_size = Some(files.iter().map(|f| f.size).sum::<u64>() as i64);
            first_ext = files.first().map(|f| f.ext.clone());
            fin.output_ext = first_ext.as_deref();
            fin.extra_outputs =
                serde_json::to_string(&files[1.min(files.len())..]).unwrap_or_else(|_| "[]".into());
            fin.verification = serde_json::to_string(&verification).ok();
            fin.notes = serde_json::to_string(&notes).unwrap_or_else(|_| "[]".into());
            fin.frames = serde_json::to_string(&frames).unwrap_or_else(|_| "[]".into());
        }
        Ok(Ok(Made::NoGain(reason))) => {
            fin.status = Status::NoGain.as_str();
            fin.message = Some(s.scrub(&reason));
        }
        Ok(Ok(Made::Skipped(reason))) => {
            fin.status = Status::Skipped.as_str();
            fin.message = Some(s.scrub(&reason));
        }
        Ok(Err(Failure::Cancelled)) if timed_out.load(Ordering::SeqCst) => {
            let hours = s.cfg.job_timeout.unwrap_or_default().as_secs_f64() / 3600.0;
            fin.message = Some(format!(
                "stopped: this server gives one job at most {hours:.1} hours"
            ));
        }
        Ok(Err(Failure::Cancelled)) if s.stopping() => {
            // Left as running in the database: queued again on the next start,
            // carrying on from the chunks already encoded.
            info!(job = %short(&id), "job paused for shutdown");
            s.hub.finish(id, None);
            return;
        }
        Ok(Err(Failure::Cancelled)) => fin.status = Status::Cancelled.as_str(),
        Ok(Err(Failure::Error(e))) => fin.message = Some(s.scrub(&e)),
        Err(e) => {
            error!(job = %short(&id), error = %e, "job crashed");
            fin.message = Some("the job crashed on the server".into());
        }
    }

    let recorded = match s.store.finish(id, &fin).await {
        Ok(r) => r,
        Err(e) => {
            error!(job = %short(&id), error = %e, "couldn't record how a job ended");
            false
        }
    };
    // The input and scratch files go now; only a result stays, until it
    // expires.
    if recorded && fin.status == Status::Done.as_str() {
        let _ = tokio::fs::remove_file(s.dirs.input(id)).await;
        let _ = tokio::fs::remove_dir_all(s.dirs.work(id)).await;
    } else if let Err(e) = tokio::fs::remove_dir_all(s.dirs.job(id)).await
        && e.kind() != std::io::ErrorKind::NotFound
    {
        warn!(job = %short(&id), error = %e, "couldn't delete a job's files; the sweeper will");
    }
    let last = match s.store.job(id).await {
        Ok(Some(row)) => JobView::from_row(&row).ok(),
        _ => None,
    };
    s.hub.finish(id, last);
    info!(job = %short(&id), status = fin.status, "job finished");
}
