//! What densify does with a file beyond its format: Motion Photos are found
//! by their XMP or trailer, Dolby Vision by its configuration record. Plain
//! Rust, so the browser classifies the same way the CLI and server do.

use densify_core::kind::SNIFF_LEN;
use densify_core::{Category, MediaKind};

use crate::{bmff, heif, motion, quicktime, xmpscan};

const CAMERA_NS: &str = "http://ns.google.com/photos/1.0/camera/";

/// A HEIC with a video inside: Samsung's `mpvd` box, an MP4 appended after
/// the image, or XMP that says so.
pub fn heic_motion(data: &[u8]) -> bool {
    if !heif::is_heic(data) {
        return false;
    }
    if let Ok(top) = bmff::top_level(data)
        && top
            .iter()
            .skip(1)
            .any(|b| matches!(&b.kind, b"mpvd" | b"ftyp" | b"moov"))
    {
        return true;
    }
    heif::Heif::parse(data)
        .ok()
        .and_then(|h| h.xmp())
        .is_some_and(|x| {
            let x = String::from_utf8_lossy(&x);
            ["MotionPhoto", "MicroVideo"]
                .iter()
                .any(|n| xmpscan::property(&x, CAMERA_NS, n).is_some_and(|v| v.text == "1"))
        })
}

/// The category of a file from all of its bytes (for video, the moov box is
/// enough).
pub fn refine(kind: MediaKind, data: &[u8]) -> Category {
    match kind {
        MediaKind::Jpeg if motion::is_motion_photo(data) => Category::MotionPhoto,
        MediaKind::Heic if heic_motion(data) => Category::MotionPhoto,
        MediaKind::Mp4 | MediaKind::Mov if quicktime::dolby_vision(data).unwrap_or(false) => {
            Category::DolbyVision
        }
        k => k.category(),
    }
}

/// Format and category of a whole file held in memory.
pub fn classify(data: &[u8]) -> (MediaKind, Category) {
    let kind = MediaKind::detect(&data[..data.len().min(SNIFF_LEN)]);
    (kind, refine(kind, data))
}

/// The category of a file on disk. Photos are read whole; videos only as
/// far as their moov box.
#[cfg(feature = "native")]
pub fn classify_file(path: &std::path::Path, kind: MediaKind) -> crate::error::Result<Category> {
    Ok(match kind {
        MediaKind::Jpeg | MediaKind::Heic => refine(kind, &std::fs::read(path)?),
        MediaKind::Mp4 | MediaKind::Mov => match quicktime::read_moov(path) {
            Ok((moov, ..)) => refine(kind, &moov),
            Err(_) => kind.category(),
        },
        k => k.category(),
    })
}

/// The Live Photo identifier of a file on disk, for pairing.
#[cfg(feature = "native")]
pub fn content_identifier_file(path: &std::path::Path, kind: MediaKind) -> Option<String> {
    match kind {
        MediaKind::Jpeg | MediaKind::Heic => {
            crate::live::still_identifier(&std::fs::read(path).ok()?)
        }
        MediaKind::Mov => crate::live::video_identifier(&quicktime::read_moov(path).ok()?.0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_photos_are_told_from_plain_photos() {
        let plain = densify_image::jpeg::build::jpeg_with(None, None);
        assert_eq!(classify(&plain), (MediaKind::Jpeg, Category::Photo));
        let xmp = motion::build::container_xmp(4, None);
        let mut mp = densify_image::jpeg::build::jpeg_with(None, Some(xmp.as_bytes()));
        mp.extend_from_slice(b"\0\0\0\x08free");
        assert_eq!(classify(&mp).1, Category::MotionPhoto);
    }
}
