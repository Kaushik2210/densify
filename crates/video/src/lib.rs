//! Video compression for densify via the system ffmpeg (native only).
//!
//! - **Visual** re-encodes the main video stream to AV1 with SVT-AV1, at the
//!   highest CRF whose VMAF meets the target: found on a few samples, then
//!   confirmed on the whole output. Audio, subtitles and other streams are
//!   copied untouched and must hash identically afterwards.
//! - **Exact** only remuxes: every stream is copied and must hash identically.
//!
//! Either way the output must keep the frame size, rotation, colour description,
//! HDR metadata, file metadata and duration of the input, or it is rejected.
//!
//! Use [`plan`] to decide what to do with a file (and which extension its output
//! takes), then [`Plan::run`] to write and verify the output.

mod check;
mod container;
mod encode;
mod error;
pub mod probe;
mod run;
mod tools;

use std::path::{Path, PathBuf};

use densify_core::verify::{Decision, decide, no_gain_reason};
use densify_core::{Mode, Verification, human_bytes};

pub use container::Container;
pub use error::{Result, VideoError};
pub use probe::{Probe, probe};
pub use tools::Tools;

use crate::check::{
    VmafRun, hashable, lost_tags, same_duration, stream_hashes, video_changes, vmaf,
};
use crate::encode::{Encoder, MIN_CRF};
use crate::probe::{StreamKind, Video};
use crate::run::{args, ffmpeg};

/// SVT-AV1 preset when the user doesn't pick one: a good size/speed balance.
pub const DEFAULT_PRESET: u8 = 6;
/// How far below the target the whole-file VMAF may land; samples predict it
/// well but not perfectly.
const VMAF_TOLERANCE: f64 = 0.5;

#[derive(Debug, Clone)]
pub struct Options {
    pub vmaf_target: f64,
    pub preset: u8,
    /// Smallest fraction saved worth keeping; lets densify stop early.
    pub min_gain: f64,
}

/// What a long-running step is doing, for display.
#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    /// A new step began.
    Stage(String),
    /// How far through the current step, 0 to 1.
    Fraction(f64),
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
}

/// Why a video can't be re-encoded to AV1 without losing something, if it can't.
fn av1_blocker(v: &Video) -> Option<String> {
    if v.dolby_vision {
        return Some("Dolby Vision: re-encoding would drop its dynamic HDR metadata".into());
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

/// Probe `input` and decide what to do with it in `mode`. `work` is an empty
/// scratch directory the caller owns.
pub fn plan(tools: &Tools, input: &Path, mode: Mode, work: &Path) -> Result<Planned> {
    tools.require(mode)?;
    let probe = probe::probe(tools, input)?;
    let input_size = std::fs::metadata(input)?.len();
    let Some(own) = Container::of_input(&probe, input) else {
        return Ok(Planned::Skip(format!(
            "{} files aren't supported yet",
            probe.format
        )));
    };
    let ready = |container, copied, notes| {
        Planned::Ready(Box::new(Plan {
            mode,
            input: input.to_path_buf(),
            input_size,
            probe: probe.clone(),
            container,
            copied,
            notes,
        }))
    };
    let all: Vec<u32> = probe.streams.iter().map(|s| s.index).collect();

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
    if let Some(reason) = av1_blocker(video) {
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
        let lost = lost_tags(&self.probe, out);
        if !lost.is_empty() {
            return fail(format!("metadata lost: {}", lost.join(", ")));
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
        let mut a = args![
            "-i",
            &self.input,
            "-map",
            "0",
            "-c",
            "copy",
            "-copy_unknown"
        ];
        a.extend(self.container.output_args());
        a.push(output.into());
        let duration = self.probe.duration.max(0.001);
        ffmpeg(tools, &a, None, &mut |t, _| {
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
        if out.streams.len() != self.probe.streams.len() {
            return Err(VideoError::Verification(format!(
                "{} streams went in, {} came out",
                self.probe.streams.len(),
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
        let video = self
            .probe
            .video
            .as_ref()
            .expect("planned re-encodes have video");
        let duration = self.probe.duration;
        let target = opts.vmaf_target;
        let encoder = Encoder {
            tools,
            input: &self.input,
            video,
            preset: opts.preset,
            duration,
            work,
        };
        let Some(trial) = encoder.search(target, progress)? else {
            return Ok(Outcome::Skipped {
                reason: format!("even CRF {MIN_CRF} doesn't reach VMAF {target}"),
            });
        };
        // Don't spend hours on an encode the samples say can't pay off. The
        // estimate covers the video alone and errs high, hence the margin.
        let estimate = trial.estimate(duration);
        if estimate > self.input_size as f64 * (1.0 - opts.min_gain) * 1.1 {
            return Ok(Outcome::NoGain {
                reason: format!(
                    "AV1 at VMAF {target} would take about {} for the video alone; the original is {}",
                    human_bytes(estimate as u64),
                    human_bytes(self.input_size)
                ),
            });
        }
        // Long files: score every third frame. All frames are still decoded and
        // paired, so a dropped frame still shows.
        let subsample = if duration > 1200.0 { 3 } else { 1 };
        let mut crf = trial.crf;
        let mut score = 0.0;
        for attempt in 0..2 {
            encoder.encode(
                crf,
                &self.copied,
                self.container.output_args(),
                output,
                progress,
            )?;
            let size = std::fs::metadata(output)?.len();
            if let Some(outcome) = self.no_gain("the AV1 file", size, opts.min_gain) {
                return Ok(outcome);
            }
            progress(Progress::Stage(
                "checking metadata and copied streams".into(),
            ));
            let out = probe::probe(tools, output)?;
            let out_copied = (1..=self.copied.len() as u32).collect();
            self.check_structure(tools, output, &out, out_copied)?;
            progress(Progress::Stage("measuring VMAF of the whole file".into()));
            let run = VmafRun {
                reference: &self.input,
                ref_stream: video.index,
                window: None,
                video,
                work,
                subsample,
                duration,
            };
            score = vmaf(tools, output, &run, &mut |f| {
                progress(Progress::Fraction(f))
            })?;
            if score >= target - VMAF_TOLERANCE {
                return Ok(Outcome::Done {
                    size,
                    verification: Verification::Vmaf { score, target },
                    notes: self.notes.clone(),
                });
            }
            if attempt == 0 && crf > MIN_CRF {
                crf = crf.saturating_sub(4).max(MIN_CRF);
                progress(Progress::Stage(format!(
                    "whole file scored VMAF {score:.1}; re-encoding at CRF {crf}"
                )));
            } else {
                break;
            }
        }
        Err(VideoError::Verification(format!(
            "VMAF {score:.2} is below the target {target} even at CRF {crf}"
        )))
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
            mastering_display: None,
            content_light: None,
        }
    }

    #[test]
    fn ordinary_phone_video_can_be_reencoded() {
        assert_eq!(av1_blocker(&video("hevc", "yuv420p10le")), None);
        assert_eq!(av1_blocker(&video("h264", "yuvj420p")), None);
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
            assert!(av1_blocker(&v).is_some(), "{} {}", v.codec, v.pix_fmt);
        }
    }
}
