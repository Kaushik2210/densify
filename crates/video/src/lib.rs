//! Video compression for densify via the system ffmpeg (native only).
//!
//! - **Visual** re-encodes the main video stream to AV1 with SVT-AV1. The video
//!   is cut into chunks at scene changes; each chunk gets the highest CRF whose
//!   VMAF meets the target (found on short samples, then confirmed on the whole
//!   chunk), and several chunks encode at once. Finished chunks are recorded in
//!   the work folder, so an interrupted job resumes. Audio, subtitles and other
//!   streams are copied untouched and must hash identically afterwards.
//! - **Exact** only remuxes: every stream is copied and must hash identically.
//!
//! Either way the output must keep the frame size, rotation, colour description,
//! HDR metadata, file metadata and duration of the input, or it is rejected.
//!
//! Use [`plan`] to decide what to do with a file (and which extension its output
//! takes), then [`Plan::run`] to write and verify the output.

mod check;
mod chunk;
mod container;
mod encode;
mod error;
mod pool;
pub mod probe;
mod run;
mod tools;

use std::path::{Path, PathBuf};

use densify_core::verify::{Decision, decide, no_gain_reason};
use densify_core::{Mode, Verification, human_bytes};

pub use check::is_location_tag;
pub use container::Container;
pub use error::{Result, VideoError};
pub use probe::{Probe, probe};
pub use run::Cancel;
pub use tools::Tools;

use crate::check::{hashable, lost_tags, same_duration, stream_hashes, video_changes};
use crate::chunk::{Encoded, Probed, State, chunks_from, frame_times};
use crate::encode::{Encoder, MIN_CRF, sample_windows};
use crate::probe::{StreamKind, Video};
use crate::run::{args, ffmpeg, maps};

/// SVT-AV1 preset when the user doesn't pick one: a good size/speed balance.
pub const DEFAULT_PRESET: u8 = 6;
/// How far below the target a chunk's VMAF may land; samples predict it well
/// but not perfectly.
const VMAF_TOLERANCE: f64 = 0.5;
/// A chunk that misses the target is re-encoded this many CRF steps lower, at
/// most twice.
const RETRY_STEP: u8 = 3;

#[derive(Debug, Clone)]
pub struct Options {
    pub vmaf_target: f64,
    pub preset: u8,
    /// Smallest fraction saved worth keeping; lets densify stop early.
    pub min_gain: f64,
    /// Chunks encoded at once; 0 picks from the CPU count and frame size.
    pub workers: usize,
    pub cancel: Cancel,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            vmaf_target: 95.0,
            preset: DEFAULT_PRESET,
            min_gain: 0.0,
            workers: 0,
            cancel: Cancel::new(),
        }
    }
}

impl Options {
    fn workers_for(&self, video: &Video, chunks: usize) -> usize {
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        // SVT-AV1 already spreads one encode over many cores, and a 4K encoder
        // needs a few GB of memory, so only big machines run several.
        let auto = if u64::from(video.width) * u64::from(video.height) > 2560 * 1440 {
            (cores / 16).clamp(1, 2)
        } else {
            (cores / 8).clamp(1, 4)
        };
        let n = if self.workers == 0 {
            auto
        } else {
            self.workers
        };
        n.clamp(1, chunks.max(1))
    }
}

/// What a long-running step is doing, for display.
#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    /// A new step began.
    Stage(String),
    /// How far through the current step, 0 to 1.
    Fraction(f64),
    /// An interrupted encode is carrying on: `done` of `total` chunks were
    /// already encoded and are reused. Sent once, before the stage saying so.
    Resumed { done: usize, total: usize },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// A verified output is at the path given to [`Plan::run`].
    Done {
        size: u64,
        verification: Verification,
        /// Things the user should know, such as streams left out.
        notes: Vec<String>,
    },
    /// Not worth keeping; nothing is left at the output path.
    NoGain { reason: String },
    /// Deliberately not processed; nothing is left at the output path.
    Skipped { reason: String },
}

#[derive(Debug)]
pub enum Planned {
    Skip(String),
    Ready(Box<Plan>),
}

#[derive(Debug)]
pub struct Plan {
    mode: Mode,
    input: PathBuf,
    input_size: u64,
    probe: Probe,
    container: Container,
    /// Streams copied untouched: all of them for a remux; all but the main video
    /// (minus any that can't be carried) for a re-encode.
    copied: Vec<u32>,
    notes: Vec<String>,
    options: PlanOptions,
}

/// What a Dolby Vision base layer is compatible with, by its id.
fn dv_base_layer(compat: u32) -> Option<&'static str> {
    match compat {
        1 => Some("HDR10"),
        2 => Some("SDR"),
        4 => Some("HLG"),
        _ => None,
    }
}

/// Why a video can't be re-encoded to AV1 without losing something, if it can't.
fn av1_blocker(v: &Video, options: &PlanOptions) -> Option<String> {
    if v.dolby_vision {
        let base = v
            .dolby_vision_config
            .and_then(|(p, c)| (p == 8).then(|| dv_base_layer(c)).flatten());
        let profile = v
            .dolby_vision_config
            .map_or(String::new(), |(p, c)| format!(" (profile {p}.{c})"));
        if !options.dolby_vision_base_layer {
            return Some(match base {
                Some(b) => format!(
                    "Dolby Vision{profile}: re-encoding would drop its dynamic HDR metadata \
                     (--dolby-vision base-layer keeps its {b} picture as AV1 instead)"
                ),
                None => format!(
                    "Dolby Vision{profile}: re-encoding would drop its dynamic HDR metadata"
                ),
            });
        }
        if base.is_none() {
            return Some(match v.dolby_vision_config {
                Some((5, _)) => "Dolby Vision profile 5 has no standard base layer: its colours \
                                 only look right with Dolby Vision processing"
                    .into(),
                Some((p, c)) => {
                    format!("Dolby Vision profile {p}.{c} has no base layer densify can keep")
                }
                None => "Dolby Vision of an unknown profile".into(),
            });
        }
    }
    if v.codec == "av1" {
        return Some("already AV1".into());
    }
    if v.interlaced {
        return Some("interlaced video; densify doesn't deinterlace".into());
    }
    if !v.is_420() {
        return Some(format!(
            "{} video; SVT-AV1 only encodes 4:2:0, which would lose colour detail",
            v.pix_fmt
        ));
    }
    if v.bit_depth() > 10 {
        return Some(format!(
            "{} video; SVT-AV1 encodes at most 10 bits per sample",
            v.pix_fmt
        ));
    }
    if v.width == 0 || v.height == 0 {
        return Some("unknown frame size".into());
    }
    None
}

/// Choices beyond the mode that change what a plan does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanOptions {
    /// Re-encode Dolby Vision video (profiles 8.x) from its HDR10/HLG/SDR
    /// compatible base layer, dropping the Dolby Vision metadata. Off: Dolby
    /// Vision video is skipped.
    pub dolby_vision_base_layer: bool,
    /// Remove location metadata from the output.
    pub strip_location: bool,
}

/// Probe `input` and decide what to do with it in `mode`. `work` is a scratch
/// directory the caller owns; keep it between attempts at the same file so an
/// interrupted encode can resume.
pub fn plan(tools: &Tools, input: &Path, mode: Mode, work: &Path) -> Result<Planned> {
    plan_with(tools, input, mode, work, &PlanOptions::default())
}

/// [`plan`] with [`PlanOptions`].
pub fn plan_with(
    tools: &Tools,
    input: &Path,
    mode: Mode,
    work: &Path,
    options: &PlanOptions,
) -> Result<Planned> {
    tools.require(mode)?;
    let probe = probe::probe(tools, input)?;
    let input_size = std::fs::metadata(input)?.len();
    let Some(own) = Container::of_input(&probe, input) else {
        return Ok(Planned::Skip(format!(
            "{} files aren't supported yet",
            probe.format
        )));
    };
    // Telemetry tracks (GoPro, Google camera motion) carry GPS fixes.
    let telemetry: Vec<u32> = probe
        .streams
        .iter()
        .filter(|s| options.strip_location && matches!(s.tag.as_str(), "gpmd" | "camm"))
        .map(|s| s.index)
        .collect();
    let mut base_notes = Vec::new();
    if mode == Mode::Visual
        && let Some(v) = probe.video.as_ref().filter(|v| v.dolby_vision)
        && let Some(b) = v.dolby_vision_config.and_then(|(_, c)| dv_base_layer(c))
    {
        base_notes.push(format!(
            "Dolby Vision left out: re-encoded from its {b} base layer"
        ));
    }
    if !telemetry.is_empty() {
        base_notes.push(format!(
            "left out {} telemetry track{} holding GPS",
            telemetry.len(),
            if telemetry.len() == 1 { "" } else { "s" }
        ));
    }
    let ready = |container, copied, notes: Vec<String>| {
        Planned::Ready(Box::new(Plan {
            mode,
            input: input.to_path_buf(),
            input_size,
            probe: probe.clone(),
            container,
            copied,
            notes: [base_notes.clone(), notes].concat(),
            options: options.clone(),
        }))
    };
    let all: Vec<u32> = probe
        .streams
        .iter()
        .map(|s| s.index)
        .filter(|i| !telemetry.contains(i))
        .collect();

    if mode == Mode::Exact {
        return Ok(if own.accepts(tools, input, &all, work) {
            ready(own, all, Vec::new())
        } else {
            Planned::Skip(format!(
                "ffmpeg can't copy every stream into a new .{} file",
                own.extension()
            ))
        });
    }

    let Some(video) = &probe.video else {
        return Ok(Planned::Skip("no video stream".into()));
    };
    if let Some(reason) = av1_blocker(video, options) {
        return Ok(Planned::Skip(reason));
    }
    if probe.duration <= 0.0 {
        return Ok(Planned::Skip("unknown duration".into()));
    }
    let others: Vec<u32> = all.iter().copied().filter(|&i| i != video.index).collect();
    for &c in Container::for_av1(own) {
        if c.accepts(tools, input, &others, work) {
            return Ok(ready(c, others, Vec::new()));
        }
    }
    // Timed-metadata tracks (QuickTime timecode, camera data) often can't be
    // carried into another container. Leave them out, and say so.
    let (data, kept): (Vec<u32>, Vec<u32>) = others
        .iter()
        .partition(|&&i| probe.stream(i).is_some_and(|s| s.kind == StreamKind::Data));
    if !data.is_empty() {
        for &c in Container::for_av1(own) {
            if c.accepts(tools, input, &kept, work) {
                let tags: Vec<&str> = data
                    .iter()
                    .filter_map(|&i| probe.stream(i))
                    .map(|s| {
                        if s.tag.is_empty() {
                            "unknown"
                        } else {
                            s.tag.as_str()
                        }
                    })
                    .collect();
                let note = format!(
                    "left out {} data stream{} ({}) that .{} can't hold",
                    data.len(),
                    if data.len() == 1 { "" } else { "s" },
                    tags.join(", "),
                    c.extension()
                );
                return Ok(ready(c, kept, vec![note]));
            }
        }
    }
    Ok(Planned::Skip(
        "has streams that can't be copied into MP4 or Matroska".into(),
    ))
}

impl Plan {
    /// Extension of the output file, without the dot.
    pub fn extension(&self) -> &'static str {
        self.container.extension()
    }

    /// Write the output to `output` (which must not exist or be densify's own
    /// leftover) and verify it. On anything but `Done`, `output` is removed.
    /// Finished chunks stay in `work` until the caller deletes it, so calling
    /// this again after an interruption carries on where it stopped.
    pub fn run(
        &self,
        tools: &Tools,
        output: &Path,
        work: &Path,
        opts: &Options,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Outcome> {
        let result = match self.mode {
            Mode::Exact => self.remux(tools, output, opts, progress),
            Mode::Visual => self.reencode(tools, output, work, opts, progress),
        };
        if !matches!(result, Ok(Outcome::Done { .. })) {
            let _ = std::fs::remove_file(output);
        }
        result
    }

    /// Output options that blank the input's location tags, when asked to.
    fn metadata_args(&self) -> Vec<std::ffi::OsString> {
        if !self.options.strip_location {
            return Vec::new();
        }
        self.probe
            .tags
            .keys()
            .filter(|k| is_location_tag(k))
            .flat_map(|k| args!["-metadata", format!("{k}=")])
            .collect()
    }

    /// `NoGain` if `size` isn't a worthwhile saving.
    fn no_gain(&self, what: &str, size: u64, min_gain: f64) -> Option<Outcome> {
        match decide(self.input_size, size, min_gain) {
            Decision::Keep { .. } => None,
            Decision::NoGain { .. } => Some(Outcome::NoGain {
                reason: no_gain_reason(what, self.input_size, size, min_gain),
            }),
        }
    }

    /// Structural checks shared by both modes: metadata, duration, the main
    /// video's properties, and bit-identical copies of `copied` streams, found
    /// in the output at `out_copied`.
    fn check_structure(
        &self,
        tools: &Tools,
        output: &Path,
        out: &Probe,
        out_copied: Vec<u32>,
    ) -> Result<()> {
        let fail = |why: String| Err(VideoError::Verification(why));
        let strip = self.options.strip_location;
        let lost: Vec<String> = lost_tags(&self.probe, out)
            .into_iter()
            .filter(|k| !(strip && is_location_tag(k)))
            .collect();
        if !lost.is_empty() {
            return fail(format!("metadata lost: {}", lost.join(", ")));
        }
        if strip && let Some(k) = out.tags.keys().find(|k| is_location_tag(k)) {
            return fail(format!("the output still holds a location ({k})"));
        }
        if !same_duration(&self.probe, out) {
            return fail(format!(
                "duration changed from {:.2}s to {:.2}s",
                self.probe.duration, out.duration
            ));
        }
        if let Some(v) = &self.probe.video {
            let Some(ov) = &out.video else {
                return fail("the output has no video stream".into());
            };
            let changes = video_changes(v, ov);
            if !changes.is_empty() {
                return fail(changes.join("; "));
            }
        }
        let want = stream_hashes(
            tools,
            &self.input,
            &hashable(&self.probe, self.copied.iter().copied()),
        )?;
        let got = stream_hashes(tools, output, &hashable(out, out_copied))?;
        if want != got {
            return fail("copied streams differ from the original".into());
        }
        Ok(())
    }

    fn remux(
        &self,
        tools: &Tools,
        output: &Path,
        opts: &Options,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Outcome> {
        progress(Progress::Stage("remuxing".into()));
        let mut a = args!["-i", &self.input];
        a.extend(maps(0, &self.copied));
        a.extend(args!["-c", "copy", "-copy_unknown"]);
        a.extend(self.container.output_args(0));
        a.extend(self.metadata_args());
        a.push(output.into());
        let duration = self.probe.duration.max(0.001);
        ffmpeg(tools, &a, None, &opts.cancel, &mut |t, _| {
            progress(Progress::Fraction((t / duration).min(1.0)));
        })?;
        let size = std::fs::metadata(output)?.len();
        if let Some(outcome) = self.no_gain("the remuxed file", size, opts.min_gain) {
            return Ok(outcome);
        }
        progress(Progress::Stage(
            "checking every stream is bit-identical".into(),
        ));
        let out = probe::probe(tools, output)?;
        if out.streams.len() != self.copied.len() {
            return Err(VideoError::Verification(format!(
                "{} streams went in, {} came out",
                self.copied.len(),
                out.streams.len()
            )));
        }
        let out_all = out.streams.iter().map(|s| s.index).collect();
        self.check_structure(tools, output, &out, out_all)?;
        Ok(Outcome::Done {
            size,
            verification: Verification::Remux,
            notes: self.notes.clone(),
        })
    }

    fn reencode(
        &self,
        tools: &Tools,
        output: &Path,
        work: &Path,
        opts: &Options,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Outcome> {
        match self.reencode_chunks(tools, output, work, opts, progress) {
            Err(VideoError::Unsupported(reason)) => Ok(Outcome::Skipped { reason }),
            other => other,
        }
    }

    fn reencode_chunks(
        &self,
        tools: &Tools,
        output: &Path,
        work: &Path,
        opts: &Options,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Outcome> {
        let video = self
            .probe
            .video
            .as_ref()
            .expect("planned re-encodes have video");
        let duration = self.probe.duration;
        let target = opts.vmaf_target;
        let cancel = &opts.cancel;
        std::fs::create_dir_all(work)?;

        progress(Progress::Stage("reading frame timestamps".into()));
        let frames = frame_times(tools, &self.input, video.index, self.probe.start)?
            .ok_or_else(|| VideoError::Unsupported("some frames have no timestamps".into()))?;
        if frames.len() < 2 {
            return Ok(Outcome::Skipped {
                reason: "fewer than two frames".into(),
            });
        }
        let key = format!(
            "v1 size={} frames={} first={:.6} last={:.6} preset={} vmaf={}",
            self.input_size,
            frames.len(),
            frames[0],
            frames[frames.len() - 1],
            opts.preset,
            target
        );
        let mut state = match State::load(work, &key) {
            Some(state) => {
                let done = state.chunks.iter().filter(|c| c.encoded.is_some()).count();
                progress(Progress::Resumed {
                    done,
                    total: state.chunks.len(),
                });
                progress(Progress::Stage(format!(
                    "resuming: {done} of {} chunks already encoded",
                    state.chunks.len()
                )));
                state
            }
            None => {
                progress(Progress::Stage("finding scene changes".into()));
                let cuts = chunk::scene_cuts(
                    tools,
                    &self.input,
                    video,
                    duration,
                    work,
                    cancel,
                    &mut |f| progress(Progress::Fraction(f)),
                )?;
                let state = State {
                    key,
                    chunks: chunks_from(&frames, &chunk::plan(&frames, &cuts)),
                };
                state.save(work)?;
                state
            }
        };
        let n = state.chunks.len();
        let workers = opts.workers_for(video, n);
        let cores = std::thread::available_parallelism().map_or(4, |c| c.get());
        let encoder = |cancel: &Cancel| Encoder {
            tools,
            input: &self.input,
            video,
            preset: opts.preset,
            duration,
            threads: (cores / workers).max(1),
            cancel: cancel.clone(),
        };

        // 1. Choose each chunk's CRF on samples. Chunks that are done start the
        //    search near their neighbours' CRF, which saves most of the encodes.
        let snapshot = state.chunks.clone();
        let todo: Vec<usize> = (0..n).filter(|&i| snapshot[i].probed.is_none()).collect();
        if !todo.is_empty() {
            progress(Progress::Stage(if n == 1 {
                "choosing the CRF".into()
            } else {
                format!("choosing the CRF of {n} scene chunks")
            }));
        }
        let found = std::sync::Mutex::new(
            snapshot
                .iter()
                .filter_map(|c| c.probed.and_then(|p| p.crf))
                .collect::<Vec<u8>>(),
        );
        let choose = |i: usize, cancel: &Cancel, report: &dyn Fn(u64)| -> Result<Probed> {
            let c = &snapshot[i];
            let scratch = work.join(format!("probe-{i:05}"));
            std::fs::create_dir_all(&scratch)?;
            let (hint, step) = {
                let mut seen = found.lock().map(|v| v.clone()).unwrap_or_default();
                seen.sort_unstable();
                seen.get(seen.len() / 2).map_or((32, 6), |&m| (m, 2))
            };
            let windows = sample_windows(c.window(), c.secs(duration));
            let trial = encoder(cancel).search(&windows, target, hint, step, &scratch)?;
            let _ = std::fs::remove_dir_all(&scratch);
            if let (Some(t), Ok(mut seen)) = (trial, found.lock()) {
                seen.push(t.crf);
            }
            report(1);
            Ok(Probed {
                crf: trial.map(|t| t.crf),
                bytes: trial.map_or(0.0, |t| t.estimate(c.secs(duration))),
            })
        };
        let base = (n - todo.len()) as f64;
        pool::run(
            &todo,
            workers,
            cancel,
            &choose,
            &mut |i, p| {
                state.chunks[i].probed = Some(p);
                state.save(work)?;
                if p.crf.is_none() {
                    return Err(VideoError::Unsupported(format!(
                        "part of the video doesn't reach VMAF {target} even at CRF {MIN_CRF}"
                    )));
                }
                Ok(())
            },
            &mut |units| progress(Progress::Fraction((base + units as f64) / n as f64)),
        )?;
        if state
            .chunks
            .iter()
            .any(|c| c.probed.is_some_and(|p| p.crf.is_none()))
        {
            return Ok(Outcome::Skipped {
                reason: format!(
                    "part of the video doesn't reach VMAF {target} even at CRF {MIN_CRF}"
                ),
            });
        }

        // Don't spend hours on an encode the samples say can't pay off. The
        // estimate covers the video alone and errs high, hence the margin.
        let estimate: f64 = state
            .chunks
            .iter()
            .filter_map(|c| c.probed.map(|p| p.bytes))
            .sum();
        if estimate > self.input_size as f64 * (1.0 - opts.min_gain) * 1.1 {
            return Ok(Outcome::NoGain {
                reason: format!(
                    "AV1 at VMAF {target} would take about {} for the video alone; the original is {}",
                    human_bytes(estimate as u64),
                    human_bytes(self.input_size)
                ),
            });
        }

        // 2. Encode each chunk and check it frame for frame and by VMAF.
        //    Long files score one frame in three; all frames are still decoded
        //    and paired, so a misplaced frame still shows.
        let subsample = if duration > 1200.0 { 3 } else { 1 };
        let snapshot = state.chunks.clone();
        let todo: Vec<usize> = (0..n).filter(|&i| snapshot[i].encoded.is_none()).collect();
        if !todo.is_empty() {
            progress(Progress::Stage(if n == 1 {
                let crf = snapshot[0].probed.and_then(|p| p.crf).unwrap_or_default();
                format!("encoding AV1 at CRF {crf}")
            } else {
                format!(
                    "encoding AV1: {n} chunks, {} at a time",
                    workers.min(todo.len())
                )
            }));
        }
        let encode = |i: usize, cancel: &Cancel, report: &dyn Fn(u64)| -> Result<Encoded> {
            let c = &snapshot[i];
            let count = c.frames() as u64;
            let path = State::chunk_path(work, i);
            let scratch = work.join(format!("vmaf-{i:05}"));
            std::fs::create_dir_all(&scratch)?;
            let enc = encoder(cancel);
            let first_crf = c.probed.and_then(|p| p.crf).unwrap_or(MIN_CRF);
            let mut crf = first_crf;
            loop {
                enc.encode(c.window(), crf, &path, &mut |f| {
                    report(u64::from(f).min(count))
                })?;
                let got = frame_times(tools, &path, 0, 0.0)?.map_or(0, |f| f.len());
                if got != c.frames() {
                    return Err(VideoError::Verification(format!(
                        "chunk {} came out with {got} frames instead of {}",
                        i + 1,
                        c.frames()
                    )));
                }
                let score = enc.vmaf(&path, c.window(), &scratch, subsample, &mut |f| {
                    report(count + (f * count as f64) as u64)
                })?;
                if score >= target - VMAF_TOLERANCE {
                    let _ = std::fs::remove_dir_all(&scratch);
                    report(2 * count);
                    return Ok(Encoded {
                        crf,
                        vmaf: score,
                        bytes: std::fs::metadata(&path)?.len(),
                    });
                }
                if crf == MIN_CRF || first_crf - crf >= 2 * RETRY_STEP {
                    return Err(VideoError::Verification(format!(
                        "chunk {} scored VMAF {score:.2}, below the target {target}, even at CRF {crf}",
                        i + 1
                    )));
                }
                crf = crf.saturating_sub(RETRY_STEP).max(MIN_CRF);
            }
        };
        let total: u64 = state.chunks.iter().map(|c| 2 * c.frames() as u64).sum();
        let base: u64 = state
            .chunks
            .iter()
            .filter(|c| c.encoded.is_some())
            .map(|c| 2 * c.frames() as u64)
            .sum();
        pool::run(
            &todo,
            workers,
            cancel,
            &encode,
            &mut |i, e| {
                state.chunks[i].encoded = Some(e);
                state.save(work)
            },
            &mut |units| {
                progress(Progress::Fraction(
                    ((base + units) as f64 / total.max(1) as f64).min(1.0),
                ))
            },
        )?;

        // 3. Join the chunks, each at its first frame's original time, and add
        //    everything else from the original.
        progress(Progress::Stage(if n == 1 {
            "writing the output file".into()
        } else {
            format!("joining {n} chunks")
        }));
        let mut list = String::new();
        for (i, c) in state.chunks.iter().enumerate() {
            let name = State::chunk_path(work, i);
            let name = name.file_name().unwrap_or_default().to_string_lossy();
            list.push_str(&format!("file '{name}'\n"));
            if let Some(len) = c.len {
                list.push_str(&format!("duration {len:.6}\n"));
            }
        }
        let list_path = std::path::absolute(work.join("chunks.txt"))?;
        std::fs::write(&list_path, list)?;
        let mut a = args![
            "-itsoffset",
            format!("{:.6}", frames[0]),
            "-f",
            "concat",
            "-i",
            &list_path,
            "-noautorotate",
            "-i",
            &self.input,
            "-map",
            "0:v:0"
        ];
        a.extend(maps(1, &self.copied));
        a.extend(args!["-c", "copy", "-copy_unknown"]);
        a.extend(self.container.output_args(1));
        a.extend(self.metadata_args());
        a.push(output.into());
        ffmpeg(tools, &a, None, cancel, &mut |t, _| {
            progress(Progress::Fraction((t / duration.max(0.001)).min(1.0)));
        })?;

        let size = std::fs::metadata(output)?.len();
        if let Some(outcome) = self.no_gain("the AV1 file", size, opts.min_gain) {
            return Ok(outcome);
        }
        progress(Progress::Stage(
            "checking metadata, frames and copied streams".into(),
        ));
        let out = probe::probe(tools, output)?;
        let out_copied = (1..=self.copied.len() as u32).collect();
        self.check_structure(tools, output, &out, out_copied)?;
        let out_video = out
            .video
            .as_ref()
            .ok_or_else(|| VideoError::Verification("the output has no video stream".into()))?;
        if out_video.dolby_vision {
            return Err(VideoError::Verification(
                "the output still carries Dolby Vision metadata".into(),
            ));
        }
        let out_frames = frame_times(tools, output, out_video.index, out.start)?
            .ok_or_else(|| VideoError::Verification("output frames lack timestamps".into()))?;
        if out_frames.len() != frames.len() {
            return Err(VideoError::Verification(format!(
                "{} frames went in, {} came out",
                frames.len(),
                out_frames.len()
            )));
        }
        let drift = frames
            .iter()
            .zip(&out_frames)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f64::max);
        if drift > 0.002 {
            return Err(VideoError::Verification(format!(
                "frames moved by up to {:.1} ms",
                drift * 1000.0
            )));
        }

        let encoded: Vec<(usize, Encoded)> = state
            .chunks
            .iter()
            .filter_map(|c| c.encoded.map(|e| (c.frames(), e)))
            .collect();
        let weight: usize = encoded.iter().map(|(f, _)| f).sum();
        let score =
            encoded.iter().map(|(f, e)| e.vmaf * *f as f64).sum::<f64>() / weight.max(1) as f64;
        let mut notes = self.notes.clone();
        if n > 1 {
            let crfs = encoded.iter().map(|(_, e)| e.crf);
            let (lo, hi) = (crfs.clone().min().unwrap_or(0), crfs.max().unwrap_or(0));
            let lowest = encoded
                .iter()
                .map(|(_, e)| e.vmaf)
                .fold(f64::INFINITY, f64::min);
            notes.push(format!(
                "encoded as {n} scene chunks at CRF {lo}\u{2013}{hi}; lowest chunk VMAF {lowest:.1}"
            ));
        }
        Ok(Outcome::Done {
            size,
            verification: Verification::Vmaf { score, target },
            notes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::Color;

    fn video(codec: &str, pix_fmt: &str) -> Video {
        Video {
            index: 0,
            codec: codec.into(),
            width: 1920,
            height: 1080,
            pix_fmt: pix_fmt.into(),
            fps: 30.0,
            rotation: 0,
            color: Color::default(),
            interlaced: false,
            dolby_vision: false,
            dolby_vision_config: None,
            mastering_display: None,
            content_light: None,
        }
    }

    #[test]
    fn ordinary_phone_video_can_be_reencoded() {
        let o = PlanOptions::default();
        assert_eq!(av1_blocker(&video("hevc", "yuv420p10le"), &o), None);
        assert_eq!(av1_blocker(&video("h264", "yuvj420p"), &o), None);
    }

    #[test]
    fn dolby_vision_converts_only_when_asked_and_only_with_a_base_layer() {
        let dv = |config| Video {
            dolby_vision: true,
            dolby_vision_config: config,
            ..video("hevc", "yuv420p10le")
        };
        let off = PlanOptions::default();
        let on = PlanOptions {
            dolby_vision_base_layer: true,
            ..PlanOptions::default()
        };
        let skip = av1_blocker(&dv(Some((8, 1))), &off).unwrap();
        assert!(
            skip.contains("--dolby-vision base-layer") && skip.contains("HDR10"),
            "{skip}"
        );
        assert_eq!(av1_blocker(&dv(Some((8, 1))), &on), None);
        assert_eq!(av1_blocker(&dv(Some((8, 4))), &on), None);
        assert!(
            av1_blocker(&dv(Some((5, 0))), &on)
                .unwrap()
                .contains("profile 5")
        );
        assert!(av1_blocker(&dv(Some((7, 6))), &on).is_some());
        assert!(av1_blocker(&dv(None), &on).is_some());
    }

    #[test]
    fn lossy_conversions_are_refused() {
        let mut dv = video("hevc", "yuv420p10le");
        dv.dolby_vision = true;
        let mut interlaced = video("mpeg2video", "yuv420p");
        interlaced.interlaced = true;
        for v in [
            dv,
            interlaced,
            video("av1", "yuv420p"),
            video("prores", "yuv422p10le"),
            video("hevc", "yuv420p12le"),
        ] {
            assert!(
                av1_blocker(&v, &PlanOptions::default()).is_some(),
                "{} {}",
                v.codec,
                v.pix_fmt
            );
        }
    }
}
