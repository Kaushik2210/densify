//! The analyze step: what each file is and what it would likely shrink to,
//! before any of it is processed. Shared by `densify analyze` and the web
//! app (through wasm), so both say the same thing.
//!
//! Photos are measured ([`densify_image::estimate`]); video and HEIC get the
//! typical ranges of [`densify_core::estimate`]. A Motion Photo is its photo
//! (kept as it is, or estimated when split) plus its video. A Live Photo's two
//! halves are estimated as the files they are; pairing them is up to the
//! caller.

use densify_core::estimate::{self, Range, VideoFacts};
use densify_core::{Category, DolbyVisionPolicy, MediaKind, MotionPhotoPolicy};
use densify_image::estimate::Basis as ImageBasis;

use crate::{classify, heif, motion, quicktime};

/// How an estimate was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// The whole file was recompressed (JPEG to JPEG XL), not yet verified.
    Measured,
    /// Patches of the image were encoded and the result scaled up.
    Sampled,
    /// A typical range for this kind of file; measured when processed.
    Typical,
    /// It would be left as it is.
    Kept,
}

impl Basis {
    pub fn as_str(self) -> &'static str {
        match self {
            Basis::Measured => "measured",
            Basis::Sampled => "sampled",
            Basis::Typical => "typical",
            Basis::Kept => "kept",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEstimate {
    pub category: Category,
    /// Expected output size.
    pub output: Range,
    pub basis: Basis,
    /// What the user should know: what the estimate rests on, or why the
    /// file would be kept. Empty when there is nothing to add.
    pub note: String,
}

#[derive(Debug, Clone, Copy)]
pub struct Settings {
    pub image: densify_image::Options,
    pub motion_photo: MotionPhotoPolicy,
    pub dolby_vision: DolbyVisionPolicy,
}

fn kept(category: Category, size: u64, note: impl Into<String>) -> FileEstimate {
    FileEstimate {
        category,
        output: Range::exact(size),
        basis: Basis::Kept,
        note: note.into(),
    }
}

/// Estimate a file held whole in memory.
pub fn estimate(data: &[u8], s: &Settings) -> FileEstimate {
    let (kind, category) = classify::classify(data);
    let size = data.len() as u64;
    match category {
        Category::Photo => photo(data, s),
        Category::Heic => match heif::blocker(data) {
            Some(why) => kept(category, size, format!("kept as HEIC: {why}")),
            None => {
                let (output, note) = estimate::heic(size, s.image.mode);
                let basis = if output.low == output.high {
                    Basis::Kept
                } else {
                    Basis::Typical
                };
                FileEstimate {
                    category,
                    output,
                    basis,
                    note,
                }
            }
        },
        Category::MotionPhoto => motion_photo(data, kind, s),
        Category::Video | Category::DolbyVision => video(Some(data), kind, size, s),
        Category::LivePhoto => kept(category, size, ""),
        Category::Jxl => kept(
            category,
            size,
            "already JPEG XL: one made in exact mode can be restored to its JPEG",
        ),
        Category::Unsupported => kept(category, size, "not a format densify handles"),
    }
}

fn photo(data: &[u8], s: &Settings) -> FileEstimate {
    let size = data.len() as u64;
    match densify_image::estimate::estimate(data, &s.image) {
        Ok(e) => {
            let (basis, note) = match e.basis {
                ImageBasis::Measured => (Basis::Measured, String::new()),
                ImageBasis::Sampled => (Basis::Sampled, String::new()),
                ImageBasis::Kept(why) => (Basis::Kept, why),
            };
            FileEstimate {
                category: Category::Photo,
                output: Range::exact(e.bytes.min(size)),
                basis: if e.bytes >= size && basis != Basis::Kept {
                    Basis::Kept
                } else {
                    basis
                },
                note: if e.bytes >= size && note.is_empty() {
                    "no gain expected: JPEG XL would not be smaller".into()
                } else {
                    note
                },
            }
        }
        Err(e) => kept(Category::Photo, size, format!("it couldn't be read ({e})")),
    }
}

fn motion_photo(data: &[u8], kind: MediaKind, s: &Settings) -> FileEstimate {
    let size = data.len() as u64;
    let category = Category::MotionPhoto;
    if kind == MediaKind::Heic {
        return kept(category, size, heif::MOTION_HEIC);
    }
    if s.motion_photo == MotionPhotoPolicy::Keep {
        return kept(category, size, "Motion Photos are left as they are (keep)");
    }
    let mp = match motion::MotionPhoto::parse(data) {
        Ok(mp) => mp,
        Err(e) => return kept(category, size, format!("its video can't be found ({e})")),
    };
    let clip = mp.video_bytes();
    let v = video(Some(clip), MediaKind::Mp4, clip.len() as u64, s);
    let rest = size - clip.len() as u64;
    let photo_part = if s.motion_photo == MotionPhotoPolicy::Split {
        photo(mp.still_bytes(), s).output
    } else {
        // Rebuilt: the photo stays byte for byte.
        Range::exact(rest)
    };
    let output = photo_part + v.output;
    FileEstimate {
        category,
        output,
        basis: if v.basis == Basis::Kept && output.high >= size {
            Basis::Kept
        } else {
            Basis::Typical
        },
        note: if v.note.is_empty() {
            "the photo is kept and its video re-encoded".into()
        } else {
            format!("the photo is kept and its video re-encoded: {}", v.note)
        },
    }
}

/// Estimate a video from its `moov` box (the file, or just that box), or
/// from its size alone when there is none (Matroska, WebM, AVI).
pub fn video(moov: Option<&[u8]>, kind: MediaKind, size: u64, s: &Settings) -> FileEstimate {
    let dv = moov.is_some_and(|m| quicktime::dolby_vision(m).unwrap_or(false));
    let category = if dv {
        Category::DolbyVision
    } else {
        Category::Video
    };
    if dv && s.dolby_vision == DolbyVisionPolicy::Skip {
        return kept(
            category,
            size,
            "Dolby Vision: left as it is, since re-encoding drops its dynamic metadata \
             (opt in to convert its base layer)",
        );
    }
    let summary = moov.and_then(|m| quicktime::video_summary(m).ok().flatten());
    if moov.is_some() && summary.is_none() && matches!(kind, MediaKind::Mp4 | MediaKind::Mov) {
        return kept(category, size, "no video track found");
    }
    let facts = summary.as_ref().map_or(
        VideoFacts {
            codec: "",
            size,
            duration: 0.0,
            width: 0,
            height: 0,
        },
        |v| VideoFacts {
            codec: &v.codec,
            size,
            duration: v.duration_ms as f64 / 1000.0,
            width: v.width,
            height: v.height,
        },
    );
    let (output, note) = estimate::video(&facts, s.image.mode);
    FileEstimate {
        category,
        output,
        basis: Basis::Typical,
        note,
    }
}

/// The duration of a video in seconds, from its `moov` box, if known.
pub fn duration(moov: &[u8]) -> Option<f64> {
    quicktime::video_summary(moov)
        .ok()
        .flatten()
        .map(|v| v.duration_ms as f64 / 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use densify_core::Mode;

    fn settings(mode: Mode) -> Settings {
        Settings {
            image: densify_image::Options {
                mode,
                effort: 3,
                ..densify_image::Options::default()
            },
            motion_photo: MotionPhotoPolicy::Rebuild,
            dolby_vision: DolbyVisionPolicy::Skip,
        }
    }

    #[test]
    fn plain_files_get_a_category_and_a_reason() {
        let e = estimate(b"hello", &settings(Mode::Visual));
        assert_eq!(e.category, Category::Unsupported);
        assert_eq!((e.basis, e.output), (Basis::Kept, Range::exact(5)));
        let jxl = [0xFF, 0x0A, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            estimate(&jxl, &settings(Mode::Visual)).category,
            Category::Jxl
        );
    }
}
