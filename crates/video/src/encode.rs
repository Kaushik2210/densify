//! Visual mode: SVT-AV1 at the highest CRF that meets the VMAF target, chosen
//! per chunk on a few short samples.

use std::ffi::OsString;
use std::path::Path;

use crate::check::{VmafRun, Window, vmaf};
use crate::probe::Video;
use crate::run::{Cancel, args, ffmpeg};
use crate::{Result, Tools};

/// CRF search range. Below 10 the files get huge for no visible gain; above 56
/// nothing passes a VMAF target of 90 or more.
pub(crate) const MIN_CRF: u8 = 10;
const MAX_CRF: u8 = 56;
/// Seconds per sample.
const SAMPLE_LEN: f64 = 3.0;
/// Chunks up to this long are measured whole instead of sampled.
const WHOLE_UP_TO: f64 = 8.0;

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
    /// Video bytes for `secs` seconds at this trial's bitrate. Each sample
    /// starts with a keyframe, so this errs high.
    pub fn estimate(&self, secs: f64) -> f64 {
        self.bytes as f64 / self.secs.max(0.001) * secs
    }
}

/// Where to sample a chunk covering `chunk` (`secs` long): evenly spread
/// inside it, one per 40 seconds or so. Short chunks are measured whole.
pub(crate) fn sample_windows(chunk: Window, secs: f64) -> Vec<Window> {
    if secs <= WHOLE_UP_TO {
        return vec![chunk];
    }
    let n = ((secs / 40.0).round() as usize).clamp(1, 3);
    (1..=n)
        .map(|i| {
            let centre = chunk.start + secs * i as f64 / (n + 1) as f64;
            Window {
                start: (centre - SAMPLE_LEN / 2.0).max(chunk.start),
                len: Some(SAMPLE_LEN),
            }
        })
        .collect()
}

pub(crate) struct Encoder<'a> {
    pub tools: &'a Tools,
    pub input: &'a Path,
    pub video: &'a Video,
    pub preset: u8,
    /// Length of the whole input.
    pub duration: f64,
    /// Threads for each VMAF measurement.
    pub threads: usize,
    pub cancel: Cancel,
}

impl Encoder<'_> {
    /// Options for the output video stream. 10-bit output even from 8-bit
    /// sources: it compresses better and avoids banding. Timestamps pass through
    /// untouched, so variable frame rate phone video keeps its timing.
    fn av1_args(&self, crf: u8) -> Vec<OsString> {
        let gop = (self.video.fps * 10.0).round().clamp(10.0, 600.0) as u32;
        let mut a = args![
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
        ];
        if self.video.dolby_vision {
            // The decoder passes Dolby Vision metadata along with each frame;
            // keep the encoder from writing it into the AV1 stream.
            a.extend(args!["-dolbyvision:v:0", "0"]);
        }
        a
    }

    /// Encode the frames in `window` of the main video at `crf` into `out`, an
    /// MP4 holding only that video. MP4 keeps the source's timestamps exactly,
    /// along with rotation and HDR metadata.
    pub(crate) fn encode(
        &self,
        window: Window,
        crf: u8,
        out: &Path,
        on_frame: &mut dyn FnMut(u32),
    ) -> Result<()> {
        let mut a = args!["-noautorotate"];
        a.extend(window.input_args());
        a.extend(args![
            "-i",
            self.input,
            "-map",
            format!("0:{}", self.video.index)
        ]);
        a.extend(self.av1_args(crf));
        a.extend(args!["-an", "-sn", "-dn", "-f", "mp4", out]);
        ffmpeg(self.tools, &a, None, &self.cancel, &mut |_, frame| {
            on_frame(frame)
        })
    }

    /// VMAF of `distorted` (a file made by [`Self::encode`]) against the same
    /// `window` of the input. `scratch` must not be shared with another thread.
    pub(crate) fn vmaf(
        &self,
        distorted: &Path,
        window: Window,
        scratch: &Path,
        subsample: u32,
        on_fraction: &mut dyn FnMut(f64),
    ) -> Result<f64> {
        let run = VmafRun {
            reference: self.input,
            ref_stream: self.video.index,
            window: Some(window),
            video: self.video,
            work: scratch,
            subsample,
            duration: self.duration,
            threads: self.threads,
            cancel: &self.cancel,
        };
        vmaf(self.tools, distorted, &run, on_fraction)
    }

    fn measure(&self, crf: u8, windows: &[Window], scratch: &Path) -> Result<Trial> {
        let (mut weighted, mut bytes, mut secs) = (0.0, 0u64, 0.0);
        for (i, &window) in windows.iter().enumerate() {
            let sample = scratch.join(format!("sample-{i}.mp4"));
            self.encode(window, crf, &sample, &mut |_| {})?;
            let score = self.vmaf(&sample, window, scratch, 1, &mut |_| {})?;
            let len = window.secs(self.duration);
            weighted += score * len;
            secs += len;
            bytes += std::fs::metadata(&sample)?.len();
            let _ = std::fs::remove_file(&sample);
        }
        Ok(Trial {
            crf,
            vmaf: weighted / secs.max(0.001),
            bytes,
            secs,
        })
    }

    /// The highest CRF whose VMAF on `windows` meets `target`, or `None` when
    /// even the lowest falls short. Starts at `hint` and moves by `step`
    /// (doubling while it keeps going the same way) until a passing and a
    /// failing CRF bracket the answer, then bisects. A good hint, such as a
    /// neighbouring chunk's CRF, settles it in two or three encodes.
    pub(crate) fn search(
        &self,
        windows: &[Window],
        target: f64,
        hint: u8,
        step: u8,
        scratch: &Path,
    ) -> Result<Option<Trial>> {
        let mut pass: Option<Trial> = None;
        let mut fail: Option<u8> = None;
        let mut crf = hint.clamp(MIN_CRF, MAX_CRF);
        let mut stride = step.max(1);
        loop {
            let t = self.measure(crf, windows, scratch)?;
            if t.vmaf >= target {
                if pass.is_none_or(|p| t.crf > p.crf) {
                    pass = Some(t);
                }
            } else {
                fail = Some(fail.map_or(crf, |f| f.min(crf)));
            }
            crf = match (pass.map(|p| p.crf), fail) {
                (Some(p), Some(f)) if f > p + 1 => p + (f - p) / 2,
                (Some(_), Some(_)) => break,
                (Some(p), None) if p < MAX_CRF => p.saturating_add(stride).min(MAX_CRF),
                (None, Some(f)) if f > MIN_CRF => f.saturating_sub(stride).max(MIN_CRF),
                _ => break,
            };
            stride = stride.saturating_mul(2);
        }
        Ok(pass)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_chunks_are_measured_whole() {
        let chunk = Window {
            start: 5.0,
            len: Some(6.0),
        };
        assert_eq!(sample_windows(chunk, 6.0), vec![chunk]);
    }

    #[test]
    fn samples_spread_through_a_chunk() {
        let chunk = Window {
            start: 100.0,
            len: Some(120.0),
        };
        let w = sample_windows(chunk, 120.0);
        assert_eq!(w.len(), 3);
        assert!(w[0].start > 100.0 && w[2].start + SAMPLE_LEN < 220.0);
        let short = Window {
            start: 0.0,
            len: None,
        };
        assert_eq!(sample_windows(short, 20.0).len(), 1);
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
