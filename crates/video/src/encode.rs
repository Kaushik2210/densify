//! Visual mode: SVT-AV1 at the highest CRF that meets the VMAF target.

use std::ffi::OsString;
use std::path::Path;

use crate::check::{VmafRun, Window, vmaf};
use crate::probe::Video;
use crate::run::{args, ffmpeg, maps};
use crate::{Progress, Result, Tools};

/// CRF search range. Below 10 the files get huge for no visible gain; above 56
/// nothing passes a VMAF target of 90 or more.
pub(crate) const MIN_CRF: u8 = 10;
const MAX_CRF: u8 = 56;
/// Seconds per sample.
const SAMPLE_LEN: f64 = 3.0;
/// Clips up to this long are measured whole instead of sampled.
const WHOLE_UP_TO: f64 = 24.0;

/// One CRF measured on the samples.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Trial {
    pub crf: u8,
    pub vmaf: f64,
    /// Encoded bytes and seconds of video across the samples.
    pub bytes: u64,
    pub secs: f64,
}

impl Trial {
    /// Video bytes for `duration` seconds at this trial's bitrate. Each sample
    /// starts with a keyframe, so this errs high.
    pub fn estimate(&self, duration: f64) -> f64 {
        self.bytes as f64 / self.secs.max(0.001) * duration
    }
}

/// Where to take samples: evenly spread, never at the very start or end (intros
/// and credits are rarely representative). Short clips are measured whole.
pub(crate) fn sample_windows(duration: f64) -> Vec<Option<Window>> {
    if duration <= WHOLE_UP_TO {
        return vec![None];
    }
    let n = ((duration / 180.0).round() as usize).clamp(3, 8);
    (1..=n)
        .map(|i| {
            let centre = duration * i as f64 / (n + 1) as f64;
            Some(Window {
                start: (centre - SAMPLE_LEN / 2.0).max(0.0),
                len: SAMPLE_LEN,
            })
        })
        .collect()
}

pub(crate) struct Encoder<'a> {
    pub tools: &'a Tools,
    pub input: &'a Path,
    pub video: &'a Video,
    pub preset: u8,
    pub duration: f64,
    pub work: &'a Path,
}

impl Encoder<'_> {
    /// Options for the first output video stream. 10-bit output even from 8-bit
    /// sources: it compresses better and avoids banding. Timestamps pass through
    /// untouched, so variable frame rate phone video keeps its timing.
    fn av1_args(&self, crf: u8) -> Vec<OsString> {
        let gop = (self.video.fps * 10.0).round().clamp(10.0, 600.0) as u32;
        args![
            "-c:v:0",
            "libsvtav1",
            "-crf:v:0",
            crf.to_string(),
            "-preset:v:0",
            self.preset.to_string(),
            "-pix_fmt:v:0",
            "yuv420p10le",
            "-g:v:0",
            gop.to_string(),
            "-fps_mode",
            "passthrough",
        ]
    }

    fn measure(
        &self,
        crf: u8,
        windows: &[Option<Window>],
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Trial> {
        progress(Progress::Stage(format!("testing CRF {crf}")));
        let (mut weighted, mut bytes, mut secs) = (0.0, 0u64, 0.0);
        for (i, window) in windows.iter().enumerate() {
            let sample = self.work.join(format!("sample-{i}.mkv"));
            let mut a = args!["-noautorotate"];
            if let Some(w) = window {
                a.extend(w.input_args());
            }
            a.extend(args!["-i", self.input]);
            a.extend(maps(&[self.video.index]));
            a.extend(self.av1_args(crf));
            a.extend(args!["-an", "-sn", "-dn", "-f", "matroska", &sample]);
            ffmpeg(self.tools, &a, None, &mut |_, _| {})?;
            let run = VmafRun {
                reference: self.input,
                ref_stream: self.video.index,
                window: *window,
                video: self.video,
                work: self.work,
                subsample: 1,
                duration: self.duration,
            };
            let score = vmaf(self.tools, &sample, &run, &mut |_| {})?;
            let len = window.map_or(self.duration, |w| w.len);
            weighted += score * len;
            secs += len;
            bytes += std::fs::metadata(&sample)?.len();
            let _ = std::fs::remove_file(&sample);
            progress(Progress::Fraction((i + 1) as f64 / windows.len() as f64));
        }
        let vmaf = weighted / secs.max(0.001);
        progress(Progress::Stage(format!("CRF {crf} scores VMAF {vmaf:.1}")));
        Ok(Trial {
            crf,
            vmaf,
            bytes,
            secs,
        })
    }

    /// Binary-search the highest CRF whose sampled VMAF meets `target`.
    /// `None` when even the lowest CRF falls short.
    pub(crate) fn search(
        &self,
        target: f64,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Option<Trial>> {
        let windows = sample_windows(self.duration);
        // Invariant: `lo` is assumed to pass and `hi` to fail until measured.
        let (mut lo, mut hi) = (MIN_CRF, MAX_CRF);
        let mut best: Option<Trial> = None;
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            let t = self.measure(mid, &windows, progress)?;
            if t.vmaf >= target {
                lo = mid;
                best = Some(t);
            } else {
                hi = mid;
            }
        }
        if best.is_none() {
            let t = self.measure(MIN_CRF, &windows, progress)?;
            if t.vmaf >= target {
                best = Some(t);
            }
        }
        Ok(best)
    }

    /// Encode the whole file: main video to AV1, `copied` streams untouched.
    pub(crate) fn encode(
        &self,
        crf: u8,
        copied: &[u32],
        output_args: Vec<OsString>,
        output: &Path,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<()> {
        progress(Progress::Stage(format!("encoding AV1 at CRF {crf}")));
        let mut a = args!["-noautorotate", "-i", self.input];
        a.extend(maps(&[self.video.index]));
        a.extend(maps(copied));
        a.extend(args!["-c", "copy", "-copy_unknown"]);
        a.extend(self.av1_args(crf));
        a.extend(output_args);
        a.push(output.into());
        let duration = self.duration.max(0.001);
        ffmpeg(self.tools, &a, None, &mut |t, _| {
            progress(Progress::Fraction((t / duration).min(1.0)));
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_clips_are_measured_whole() {
        assert_eq!(sample_windows(10.0), vec![None]);
    }

    #[test]
    fn samples_spread_through_long_videos() {
        let w = sample_windows(2.0 * 3600.0);
        assert_eq!(w.len(), 8);
        let first = w[0].unwrap();
        let last = w[7].unwrap();
        assert!(first.start > 600.0 && last.start + last.len < 6600.0);
        assert_eq!(sample_windows(60.0).len(), 3);
    }

    #[test]
    fn estimate_scales_sample_bitrate() {
        let t = Trial {
            crf: 30,
            vmaf: 95.0,
            bytes: 3_000_000,
            secs: 15.0,
        };
        assert_eq!(t.estimate(60.0), 12_000_000.0);
    }
}
