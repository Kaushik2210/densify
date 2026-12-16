//! Typical sizes for the analyze step, used where measuring would mean doing
//! the work: video (an AV1 encode) and HEIC (an HEVC decode). Photos are
//! measured instead, on samples (see `densify_image::estimate`). These are
//! ranges, and everything that shows them says they are typical.

use serde::Serialize;

use crate::manifest::Mode;

/// Expected output size in bytes, from `low` to `high`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Range {
    pub low: u64,
    pub high: u64,
}

impl Range {
    pub fn exact(bytes: u64) -> Self {
        Self {
            low: bytes,
            high: bytes,
        }
    }

    /// `size` scaled by the ratios `lo` and `hi`.
    pub fn of(size: u64, (lo, hi): (f64, f64)) -> Self {
        let at = |r: f64| (size as f64 * r).round() as u64;
        Self {
            low: at(lo),
            high: at(hi),
        }
    }

}

impl std::ops::Add for Range {
    type Output = Range;

    fn add(self, other: Range) -> Range {
        Range {
            low: self.low + other.low,
            high: self.high + other.high,
        }
    }
}

/// What is known about a video before encoding it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoFacts<'a> {
    /// The codec as ffprobe names it (`h264`, `hevc`) or as the MP4 sample
    /// entry does (`avc1`, `hvc1`); empty when unknown.
    pub codec: &'a str,
    pub size: u64,
    /// Seconds; 0 when unknown.
    pub duration: f64,
    pub width: u32,
    pub height: u32,
}

/// Output/input ratio typical for AV1 at a high VMAF target, by source codec,
/// and the codec's name for the note.
fn codec_ratio(codec: &str) -> ((f64, f64), &'static str) {
    match codec.to_ascii_lowercase().as_str() {
        "h264" | "avc1" | "avc3" => ((0.30, 0.60), "H.264"),
        "hevc" | "h265" | "hvc1" | "hev1" | "dvh1" | "dvhe" => ((0.55, 0.90), "HEVC"),
        "vp9" | "vp09" => ((0.65, 0.95), "VP9"),
        "av1" | "av01" => ((0.85, 1.0), "AV1"),
        "prores" | "apch" | "apcn" | "apcs" | "apco" | "ap4h" | "ap4x" | "mjpeg" | "jpeg"
        | "mjpa" | "mjpb" | "rawvideo" | "raw " | "dnxhd" | "avdn" | "avdh" | "ffv1" => {
            ((0.03, 0.15), "an editing or uncompressed codec")
        }
        "mpeg4" | "mp4v" | "mpeg2video" | "mp2v" | "xvid" | "divx" | "mpeg1video" => {
            ((0.25, 0.50), "MPEG-4 Part 2 or MPEG-2")
        }
        _ => ((0.30, 1.0), "an unknown codec"),
    }
}

/// Below this many bits per pixel per second (about 0.05 bits per pixel per
/// frame at 30 fps), a video is already lean and AV1 gains little.
const LEAN_BITS_PER_PIXEL_SECOND: f64 = 1.5;

/// The typical output of a video, and a note saying what that's based on.
pub fn video(f: &VideoFacts, mode: Mode) -> (Range, String) {
    if mode == Mode::Exact {
        return (
            Range::of(f.size, (0.97, 1.0)),
            "exact mode only remuxes video (re-encoding losslessly makes it bigger), so there's \
             little or nothing to save"
                .into(),
        );
    }
    let ((mut lo, mut hi), name) = codec_ratio(f.codec);
    let pixels = f64::from(f.width) * f64::from(f.height);
    let lean = f.duration > 0.0
        && pixels > 0.0
        && (f.size as f64 * 8.0) / (f.duration * pixels) < LEAN_BITS_PER_PIXEL_SECOND;
    let mut note = format!("typical for {name} re-encoded to AV1 at a high VMAF target");
    if lean {
        lo = lo.max(0.6);
        hi = 1.0;
        note.push_str("; it's already at a low bitrate, so the saving may be small");
    }
    (Range::of(f.size, (lo, hi)), note)
}

/// The typical output of a HEIC photo.
pub fn heic(size: u64, mode: Mode) -> (Range, String) {
    match mode {
        Mode::Exact => (
            Range::exact(size),
            "HEIC has no exact recompression: already efficient, left as it is".into(),
        ),
        Mode::Visual => (
            Range::of(size, (0.80, 1.0)),
            "HEIC is already efficient: JPEG XL typically saves 0–20%, and under 10% the \
             original is kept"
                .into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(codec: &str, size: u64) -> VideoFacts<'_> {
        VideoFacts {
            codec,
            size,
            duration: 10.0,
            width: 1920,
            height: 1080,
        }
    }

    #[test]
    fn older_codecs_save_more_than_newer_ones() {
        // 17 Mbit/s, like a phone's 1080p H.264.
        let size = 17_000_000 / 8 * 10;
        let (h264, note) = video(&facts("avc1", size), Mode::Visual);
        let (hevc, _) = video(&facts("hevc", size), Mode::Visual);
        let (av1, _) = video(&facts("av01", size), Mode::Visual);
        assert!(
            h264.high < hevc.high && hevc.high < av1.high,
            "{h264:?} {hevc:?} {av1:?}"
        );
        assert!(note.contains("H.264"), "{note}");
        assert!(h264.low < h264.high && av1.high <= size);
    }

    #[test]
    fn lean_videos_and_exact_mode_promise_little() {
        // 1 Mbit/s 1080p H.264: already lean.
        let (r, note) = video(&facts("h264", 1_000_000 / 8 * 10), Mode::Visual);
        assert_eq!(r.high, 1_250_000);
        assert!(r.low as f64 >= 0.6 * 1_250_000.0 - 1.0);
        assert!(note.contains("low bitrate"), "{note}");
        let (r, note) = video(&facts("h264", 1000), Mode::Exact);
        assert_eq!((r.low, r.high), (970, 1000));
        assert!(note.contains("remux"), "{note}");
    }

    #[test]
    fn heic_is_kept_in_exact_mode_and_saves_little_otherwise() {
        assert_eq!(heic(1000, Mode::Exact).0, Range::exact(1000));
        assert_eq!(
            heic(1000, Mode::Visual).0,
            Range {
                low: 800,
                high: 1000
            }
        );
        assert_eq!(
            Range::exact(5) + Range { low: 1, high: 2 },
            Range { low: 6, high: 7 }
        );
    }
}
