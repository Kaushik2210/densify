//! Before/after images for the results page's comparison, saved when a job
//! finishes: frames at a quarter, half and three quarters of the way through
//! a video, or a HEIC photo and its JPEG XL. Browsers can't show HEIC
//! (outside Safari) or always decode AV1, so the server renders both sides as
//! PNG. Best effort: a job never fails over these.

use std::path::Path;
use std::process::{Command, Stdio};

use densify_video::Tools;
use tracing::debug;

use crate::hub::Frame;

/// Where in a video to take frames, as fractions of its length.
const AT: [f64; 3] = [0.25, 0.5, 0.75];
/// Frames are scaled to fit this box (most screens show no more).
const MAX_W: u32 = 1920;
const MAX_H: u32 = 1080;

pub fn before(dir: &Path, n: usize) -> std::path::PathBuf {
    dir.join(format!("{n}-before.png"))
}

pub fn after(dir: &Path, n: usize) -> std::path::PathBuf {
    dir.join(format!("{n}-after.png"))
}

/// Frames of `original` and `compressed` at the same moments. None for HDR
/// video, which an 8-bit PNG would show washed out.
pub fn video(tools: &Tools, original: &Path, compressed: &Path, dir: &Path) -> Vec<Frame> {
    let probe = match densify_video::probe(tools, original) {
        Ok(p) => p,
        Err(e) => {
            debug!(error = %e, "no frames: can't probe the original");
            return Vec::new();
        }
    };
    let Some(v) = probe.video.as_ref() else {
        return Vec::new();
    };
    if v.color.is_hdr() || v.dolby_vision || probe.duration <= 0.0 {
        return Vec::new();
    }
    if std::fs::create_dir_all(dir).is_err() {
        return Vec::new();
    }
    let mut frames = Vec::new();
    for at in AT.map(|f| (probe.duration * f * 1000.0).round() / 1000.0) {
        let n = frames.len();
        let ok = grab(
            tools,
            original,
            &format!("0:{}", v.index),
            at,
            &before(dir, n),
        ) && grab(tools, compressed, "0:v:0", at, &after(dir, n));
        if !ok {
            break;
        }
        frames.push(Frame { at: Some(at) });
    }
    frames
}

/// One frame of `input` at `at` seconds, as an sRGB PNG fitted to the box.
fn grab(tools: &Tools, input: &Path, stream: &str, at: f64, out: &Path) -> bool {
    let fit = format!(
        "scale=w='min(iw,{MAX_W})':h='min(ih,{MAX_H})':force_original_aspect_ratio=decrease,format=rgb24"
    );
    let ok = Command::new(&tools.ffmpeg)
        .args([
            "-v",
            "error",
            "-nostdin",
            "-y",
            "-ss",
            &format!("{at:.3}"),
            "-i",
        ])
        .arg(input)
        .args(["-map", stream, "-frames:v", "1", "-vf", &fit])
        .args(["-f", "image2", "-c:v", "png"])
        .arg(out)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    ok && out.metadata().is_ok_and(|m| m.len() > 0)
}

/// A photo (decoded) and the JPEG XL made from it.
pub fn photo(original: &densify_image::Pixels, jxl: &[u8], dir: &Path) -> Vec<Frame> {
    let pair = densify_image::preview::png_pair(original, jxl);
    let written = pair.map_err(|e| e.to_string()).and_then(|(b, a)| {
        std::fs::create_dir_all(dir)
            .and_then(|()| std::fs::write(before(dir, 0), b))
            .and_then(|()| std::fs::write(after(dir, 0), a))
            .map_err(|e| e.to_string())
    });
    match written {
        Ok(()) => vec![Frame { at: None }],
        Err(e) => {
            debug!(error = %e, "no photo preview");
            Vec::new()
        }
    }
}
