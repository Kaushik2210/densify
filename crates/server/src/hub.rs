//! Job status as clients see it, and the live copy of it for jobs that are
//! queued or running, which progress events stream from.

use std::collections::HashMap;
use std::sync::Mutex;

use densify_core::{DolbyVisionPolicy, LivePhotoPolicy, Mode, MotionPhotoPolicy, Verification};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use uuid::Uuid;

use crate::store::JobRow;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Queued,
    Running,
    /// A verified, smaller file is ready to download.
    Done,
    /// The result wasn't worth keeping; the original is the better file.
    NoGain,
    /// Deliberately left alone, for example Dolby Vision or already AV1.
    Skipped,
    Failed,
    Cancelled,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Queued => "queued",
            Status::Running => "running",
            Status::Done => "done",
            Status::NoGain => "no_gain",
            Status::Skipped => "skipped",
            Status::Failed => "failed",
            Status::Cancelled => "cancelled",
        }
    }

    pub fn parse(s: &str) -> Option<Status> {
        Some(match s {
            "queued" => Status::Queued,
            "running" => Status::Running,
            "done" => Status::Done,
            "no_gain" => Status::NoGain,
            "skipped" => Status::Skipped,
            "failed" => Status::Failed,
            "cancelled" => Status::Cancelled,
            _ => return None,
        })
    }

    pub fn is_finished(self) -> bool {
        !matches!(self, Status::Queued | Status::Running)
    }
}

/// What a job compresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Video,
    Heic,
    MotionPhoto,
    /// A still and its video, uploaded separately, processed as one unit.
    LivePhoto,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Video => "video",
            Kind::Heic => "heic",
            Kind::MotionPhoto => "motion_photo",
            Kind::LivePhoto => "live_photo",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        Some(match s {
            "video" => Kind::Video,
            "heic" => Kind::Heic,
            "motion_photo" => Kind::MotionPhoto,
            "live_photo" => Kind::LivePhoto,
            _ => return None,
        })
    }
}

/// A job's phone options, stored as JSON with it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobOptions {
    #[serde(default)]
    pub strip_gps: bool,
    #[serde(default)]
    pub live_photo: LivePhotoPolicy,
    #[serde(default)]
    pub motion_photo: MotionPhotoPolicy,
    #[serde(default)]
    pub dolby_vision: DolbyVisionPolicy,
    /// JPEG XL distance for photos (HEIC, a Live Photo's still).
    #[serde(default = "default_distance")]
    pub distance: f32,
    /// The smallest saving asked for, if one was; each part's default
    /// applies otherwise (10% for HEIC).
    #[serde(default)]
    pub min_gain: Option<f64>,
}

fn default_distance() -> f32 {
    1.0
}

impl Default for JobOptions {
    fn default() -> Self {
        Self {
            strip_gps: false,
            live_photo: LivePhotoPolicy::default(),
            motion_photo: MotionPhotoPolicy::default(),
            dolby_vision: DolbyVisionPolicy::default(),
            distance: default_distance(),
            min_gain: None,
        }
    }
}

/// A result file after the first: `output-<n>.<ext>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtraOutput {
    pub ext: String,
    pub size: u64,
    /// Named after the job's second upload (a Live Photo's video).
    #[serde(default)]
    pub pair: bool,
}

/// A before/after pair for the comparison, as stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    /// Seconds into the video; none for a photo.
    pub at: Option<f64>,
}

/// A before/after pair, as the results page fetches it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FrameView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    pub before: String,
    pub after: String,
}

/// One downloadable result.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OutputView {
    pub download: String,
    pub file_name: String,
    pub size: u64,
}

pub fn parse_mode(s: &str) -> Option<Mode> {
    match s {
        "visual" => Some(Mode::Visual),
        "exact" => Some(Mode::Exact),
        _ => None,
    }
}

pub fn mode_str(mode: Mode) -> &'static str {
    match mode {
        Mode::Visual => "visual",
        Mode::Exact => "exact",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JobView {
    pub id: Uuid,
    pub status: Status,
    pub kind: Kind,
    pub mode: Mode,
    pub vmaf_target: f64,
    /// What the job is doing now, while it runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    /// How far through the current stage, 0 to 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fraction: Option<f64>,
    /// Set when the job carried on after a restart, reusing chunks it had
    /// already encoded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resumed: Option<Resumed>,
    /// 1 for the next job to start, while queued.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_position: Option<usize>,
    pub input_size: u64,
    pub duration: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification: Option<Verification>,
    pub notes: Vec<String>,
    /// Why a job made no file: the reason for no gain, a skip or a failure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Where to fetch the result, once done.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download: Option<String>,
    /// The name the download will have.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    /// Every result, once done: the one above first, then any others (a
    /// Live Photo's video, a split Motion Photo's video).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<OutputView>,
    /// Before/after images to compare, once done (PNG).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub frames: Vec<FrameView>,
    pub created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    /// When the job and its files are deleted (Unix seconds), once finished.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}

impl JobView {
    pub fn from_row(row: &JobRow) -> anyhow::Result<JobView> {
        let id: Uuid = row.id.parse()?;
        let status = Status::parse(&row.status)
            .ok_or_else(|| anyhow::anyhow!("unknown job status {:?}", row.status))?;
        let mode = parse_mode(&row.mode)
            .ok_or_else(|| anyhow::anyhow!("unknown job mode {:?}", row.mode))?;
        let kind = Kind::parse(&row.kind)
            .ok_or_else(|| anyhow::anyhow!("unknown job kind {:?}", row.kind))?;
        let done = status == Status::Done;
        let extra: Vec<ExtraOutput> = serde_json::from_str(&row.extra_outputs)?;
        let stored: Vec<Frame> = serde_json::from_str(&row.frames)?;
        let frames = stored
            .into_iter()
            .filter(|_| done)
            .enumerate()
            .map(|(n, f)| FrameView {
                at: f.at,
                before: format!("/api/jobs/{id}/frames/{n}/before"),
                after: format!("/api/jobs/{id}/frames/{n}/after"),
            })
            .collect();
        let mut outputs = Vec::new();
        if done && let Some(ext) = row.output_ext.as_deref() {
            let first =
                row.output_size.unwrap_or(0) as u64 - extra.iter().map(|e| e.size).sum::<u64>();
            outputs.push(OutputView {
                download: format!("/api/jobs/{id}/download"),
                file_name: download_name(row.name.as_deref(), &id, ext),
                size: first,
            });
            for (n, e) in extra.iter().enumerate() {
                let stem = if e.pair {
                    row.pair_name.as_deref()
                } else {
                    row.name.as_deref()
                };
                outputs.push(OutputView {
                    download: format!("/api/jobs/{id}/download/{}", n + 1),
                    file_name: download_name(stem, &id, &e.ext),
                    size: e.size,
                });
            }
        }
        Ok(JobView {
            id,
            status,
            kind,
            mode,
            vmaf_target: row.vmaf_target,
            stage: None,
            fraction: None,
            resumed: None,
            queue_position: None,
            input_size: row.input_size as u64,
            duration: row.duration,
            output_size: row.output_size.map(|s| s as u64),
            verification: row
                .verification
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?,
            notes: serde_json::from_str(&row.notes)?,
            message: row.message.clone(),
            download: done.then(|| format!("/api/jobs/{id}/download")),
            file_name: row
                .output_ext
                .as_deref()
                .filter(|_| done)
                .map(|ext| download_name(row.name.as_deref(), &id, ext)),
            outputs,
            frames,
            created_at: row.created_at,
            started_at: row.started_at,
            finished_at: row.finished_at,
            expires_at: row.expires_at,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Resumed {
    /// Chunks already encoded when the job carried on.
    pub done: usize,
    pub total: usize,
}

/// `IMG_1234.mp4` for an upload called `IMG_1234.MOV`.
pub fn download_name(stem: Option<&str>, id: &Uuid, ext: &str) -> String {
    match stem {
        Some(stem) => format!("{stem}.{ext}"),
        None => format!("densify-{}.{ext}", crate::util::short(id)),
    }
}

/// Live views of queued and running jobs.
#[derive(Default)]
pub struct Hub {
    jobs: Mutex<HashMap<Uuid, watch::Sender<JobView>>>,
}

impl Hub {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, watch::Sender<JobView>>> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Start tracking a job, or replace its view.
    pub fn publish(&self, view: JobView) {
        let mut jobs = self.lock();
        match jobs.get(&view.id) {
            Some(tx) => {
                tx.send_replace(view);
            }
            None => {
                jobs.insert(view.id, watch::channel(view).0);
            }
        }
    }

    /// Change a tracked job's view; subscribers hear of it if it changed.
    pub fn update(&self, id: Uuid, change: impl FnOnce(&mut JobView)) {
        if let Some(tx) = self.lock().get(&id) {
            tx.send_if_modified(|view| {
                let before = view.clone();
                change(view);
                *view != before
            });
        }
    }

    pub fn get(&self, id: Uuid) -> Option<JobView> {
        self.lock().get(&id).map(|tx| tx.borrow().clone())
    }

    pub fn subscribe(&self, id: Uuid) -> Option<watch::Receiver<JobView>> {
        self.lock().get(&id).map(|tx| tx.subscribe())
    }

    /// Stop tracking a job, telling subscribers its final state if given.
    pub fn finish(&self, id: Uuid, last: Option<JobView>) {
        if let Some(tx) = self.lock().remove(&id)
            && let Some(view) = last
        {
            tx.send_replace(view);
        }
    }

    /// Number the queued jobs in `order`, next first.
    pub fn set_queue(&self, order: &[Uuid]) {
        let jobs = self.lock();
        for (i, id) in order.iter().enumerate() {
            if let Some(tx) = jobs.get(id) {
                tx.send_if_modified(|v| {
                    let changed = v.queue_position != Some(i + 1);
                    v.queue_position = Some(i + 1);
                    changed
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> JobRow {
        JobRow {
            id: Uuid::nil().to_string(),
            status: "done".into(),
            mode: "visual".into(),
            vmaf_target: 95.0,
            min_gain: 0.0,
            name: Some("IMG_1234".into()),
            input_size: 1000,
            duration: 12.5,
            output_size: Some(300),
            output_ext: Some("mp4".into()),
            verification: Some(r#"{"kind":"vmaf","score":95.4,"target":95.0}"#.into()),
            notes: r#"["a note"]"#.into(),
            message: None,
            created_at: 1,
            started_at: Some(2),
            finished_at: Some(3),
            expires_at: Some(4),
            kind: "video".into(),
            options: "{}".into(),
            pair_name: None,
            extra_outputs: "[]".into(),
            frames: "[]".into(),
        }
    }

    #[test]
    fn a_live_photo_offers_its_still_and_its_video() {
        let row = JobRow {
            kind: "live_photo".into(),
            output_ext: Some("jxl".into()),
            output_size: Some(300),
            pair_name: Some("IMG_1234".into()),
            extra_outputs: r#"[{"ext":"mp4","size":200,"pair":true}]"#.into(),
            ..row()
        };
        let v = JobView::from_row(&row).unwrap();
        assert_eq!(v.kind, Kind::LivePhoto);
        let files: Vec<(&str, &str, u64)> = v
            .outputs
            .iter()
            .map(|o| (o.download.as_str(), o.file_name.as_str(), o.size))
            .collect();
        let id = Uuid::nil();
        assert_eq!(
            files,
            [
                (
                    format!("/api/jobs/{id}/download").as_str(),
                    "IMG_1234.jxl",
                    100
                ),
                (
                    format!("/api/jobs/{id}/download/1").as_str(),
                    "IMG_1234.mp4",
                    200
                ),
            ]
        );
    }

    #[test]
    fn finished_rows_offer_a_download() {
        let v = JobView::from_row(&row()).unwrap();
        assert_eq!(v.status, Status::Done);
        assert_eq!(v.file_name.as_deref(), Some("IMG_1234.mp4"));
        assert!(v.download.unwrap().ends_with("/download"));
        assert!(matches!(v.verification, Some(Verification::Vmaf { .. })));
        assert_eq!(v.notes, ["a note"]);
    }

    #[test]
    fn unfinished_rows_do_not() {
        let mut r = row();
        r.status = "running".into();
        let v = JobView::from_row(&r).unwrap();
        assert!(v.download.is_none() && v.file_name.is_none());
        let json = serde_json::to_value(&v).unwrap();
        assert_eq!(json["status"], "running");
        assert_eq!(json["mode"], "visual");
        assert!(json.get("stage").is_none());
    }

    #[test]
    fn subscribers_see_updates_and_the_final_state() {
        let hub = Hub::default();
        let mut r = row();
        r.status = "queued".into();
        let view = JobView::from_row(&r).unwrap();
        hub.publish(view.clone());
        let mut rx = hub.subscribe(view.id).unwrap();
        hub.set_queue(&[view.id]);
        assert_eq!(rx.borrow_and_update().queue_position, Some(1));
        hub.update(view.id, |v| v.fraction = Some(0.5));
        assert!(rx.has_changed().unwrap());
        assert_eq!(rx.borrow_and_update().fraction, Some(0.5));
        hub.update(view.id, |v| v.fraction = Some(0.5));
        assert!(!rx.has_changed().unwrap(), "no change, no wake-up");
        let mut last = view.clone();
        last.status = Status::Done;
        hub.finish(view.id, Some(last));
        assert_eq!(rx.borrow_and_update().status, Status::Done);
        assert!(rx.has_changed().is_err(), "closed after the final state");
        assert!(hub.get(view.id).is_none());
    }
}
