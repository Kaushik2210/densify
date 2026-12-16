//! Media identification from magic bytes. File extensions are never trusted.

use serde::{Deserialize, Serialize};

/// How many leading bytes [`MediaKind::detect`] wants to see. Fewer is fine; detection
/// just gets less precise for container formats whose brand list is cut off.
pub const SNIFF_LEN: usize = 256;

/// A concrete file format, identified by its content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Jpeg,
    Png,
    Tiff,
    Bmp,
    /// WebP. `lossless` is `Some` for simple files and `None` for extended (`VP8X`)
    /// files, whose losslessness is only known after parsing their chunks.
    Webp {
        lossless: Option<bool>,
    },
    Gif,
    Heic,
    Avif,
    Jxl,
    /// ISO-BMFF video (MP4, M4V, 3GP).
    Mp4,
    /// QuickTime (MOV). iPhone videos and Live Photo motion parts.
    Mov,
    /// Matroska or WebM.
    Matroska,
    Avi,
    Unknown,
}

/// What densify does with a file, at the level the UI groups them.
///
/// `LivePhoto`, `MotionPhoto` and `DolbyVision` need more than magic bytes
/// (pairing, XMP, stream metadata) and are assigned by `densify-phone`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Photo,
    Heic,
    LivePhoto,
    MotionPhoto,
    Video,
    DolbyVision,
    /// Already JPEG XL: a restore candidate, never recompressed.
    Jxl,
    Unsupported,
}

impl Category {
    /// Video files, Dolby Vision included.
    pub fn is_video(self) -> bool {
        matches!(self, Category::Video | Category::DolbyVision)
    }
}

impl MediaKind {
    /// Identify a file from its first bytes (ideally [`SNIFF_LEN`] of them).
    pub fn detect(head: &[u8]) -> Self {
        if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
            return Self::Jpeg;
        }
        if head.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Self::Png;
        }
        if head.starts_with(b"II*\0") || head.starts_with(b"MM\0*") {
            return Self::Tiff;
        }
        if head.starts_with(&[0xFF, 0x0A]) || head.starts_with(b"\0\0\0\x0cJXL \r\n\x87\n") {
            return Self::Jxl;
        }
        if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
            return Self::Gif;
        }
        if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
            return Self::Matroska;
        }
        if head.len() >= 12 && &head[0..4] == b"RIFF" {
            match &head[8..12] {
                b"WEBP" => {
                    let lossless = match head.get(12..16) {
                        Some(b"VP8L") => Some(true),
                        Some(b"VP8 ") => Some(false),
                        _ => None,
                    };
                    return Self::Webp { lossless };
                }
                b"AVI " => return Self::Avi,
                _ => {}
            }
        }
        if head.len() >= 12 && &head[4..8] == b"ftyp" {
            return detect_isobmff(head);
        }
        // BMP last: "BM" is a weak two-byte signature, so also require the
        // header's reserved fields to be zero.
        if head.len() >= 14 && head.starts_with(b"BM") && head[6..10] == [0, 0, 0, 0] {
            return Self::Bmp;
        }
        Self::Unknown
    }

    /// Detect a file on disk by reading only its first [`SNIFF_LEN`] bytes.
    pub fn detect_file(path: &std::path::Path) -> std::io::Result<Self> {
        use std::io::Read;
        let mut buf = [0u8; SNIFF_LEN];
        let mut file = std::fs::File::open(path)?;
        let mut filled = 0;
        while filled < buf.len() {
            let n = file.read(&mut buf[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        Ok(Self::detect(&buf[..filled]))
    }

    /// The category this format falls into before phone-specific analysis.
    pub fn category(self) -> Category {
        match self {
            Self::Jpeg | Self::Png | Self::Tiff | Self::Bmp | Self::Webp { .. } => Category::Photo,
            Self::Heic => Category::Heic,
            Self::Mp4 | Self::Mov | Self::Matroska | Self::Avi => Category::Video,
            Self::Jxl => Category::Jxl,
            Self::Gif | Self::Avif | Self::Unknown => Category::Unsupported,
        }
    }

    /// Whether a bit-exact ("exact" mode) path exists for this format.
    pub fn has_exact_path(self) -> bool {
        matches!(
            self,
            Self::Jpeg
                | Self::Png
                | Self::Tiff
                | Self::Bmp
                | Self::Webp {
                    lossless: Some(true)
                }
        )
    }
}

/// ISO base media file format: decide by major brand, then compatible brands.
fn detect_isobmff(head: &[u8]) -> MediaKind {
    let box_size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    let end = box_size.clamp(16, head.len());
    let major = &head[8..12];
    // Compatible brands start after major brand (4) + minor version (4).
    let compatible: Vec<&[u8]> = head
        .get(16..end)
        .unwrap_or(&[])
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| b.as_slice())
        .collect();
    let has =
        |brands: &[&[u8]]| brands.contains(&major) || compatible.iter().any(|b| brands.contains(b));

    const HEIC: &[&[u8]] = &[b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx"];
    const AVIF: &[&[u8]] = &[b"avif", b"avis"];

    if HEIC.contains(&major) {
        return MediaKind::Heic;
    }
    if AVIF.contains(&major) {
        return MediaKind::Avif;
    }
    if major == b"qt  " {
        return MediaKind::Mov;
    }
    // Generic image brands (mif1/msf1) say "HEIF", not which codec.
    if major == b"mif1" || major == b"msf1" {
        if has(AVIF) {
            return MediaKind::Avif;
        }
        if has(HEIC) {
            return MediaKind::Heic;
        }
        return MediaKind::Unknown;
    }
    MediaKind::Mp4
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ftyp(major: &[u8; 4], compat: &[&[u8; 4]]) -> Vec<u8> {
        let size = 16 + 4 * compat.len();
        let mut v = (size as u32).to_be_bytes().to_vec();
        v.extend_from_slice(b"ftyp");
        v.extend_from_slice(major);
        v.extend_from_slice(&[0, 0, 0, 0]);
        for c in compat {
            v.extend_from_slice(*c);
        }
        v
    }

    #[test]
    fn detects_still_formats() {
        assert_eq!(
            MediaKind::detect(&[0xFF, 0xD8, 0xFF, 0xE0]),
            MediaKind::Jpeg
        );
        assert_eq!(MediaKind::detect(b"\x89PNG\r\n\x1a\n...."), MediaKind::Png);
        assert_eq!(MediaKind::detect(b"II*\0...."), MediaKind::Tiff);
        assert_eq!(MediaKind::detect(b"MM\0*...."), MediaKind::Tiff);
        assert_eq!(MediaKind::detect(b"GIF89a"), MediaKind::Gif);
        assert_eq!(MediaKind::detect(&[0xFF, 0x0A, 0x00]), MediaKind::Jxl);
        assert_eq!(
            MediaKind::detect(b"\0\0\0\x0cJXL \r\n\x87\n\0\0"),
            MediaKind::Jxl
        );
        let bmp = b"BM\x36\0\0\0\0\0\0\0\x36\0\0\0";
        assert_eq!(MediaKind::detect(bmp), MediaKind::Bmp);
        // "BM" with junk in the reserved field is not a BMP.
        assert_eq!(
            MediaKind::detect(b"BMxxxx\x01\0\0\0xxxx"),
            MediaKind::Unknown
        );
    }

    #[test]
    fn detects_webp_variants() {
        let mk = |fourcc: &[u8; 4]| {
            let mut v = b"RIFF\0\0\0\0WEBP".to_vec();
            v.extend_from_slice(fourcc);
            v
        };
        assert_eq!(
            MediaKind::detect(&mk(b"VP8L")),
            MediaKind::Webp {
                lossless: Some(true)
            }
        );
        assert_eq!(
            MediaKind::detect(&mk(b"VP8 ")),
            MediaKind::Webp {
                lossless: Some(false)
            }
        );
        assert_eq!(
            MediaKind::detect(&mk(b"VP8X")),
            MediaKind::Webp { lossless: None }
        );
        assert_eq!(MediaKind::detect(b"RIFF\0\0\0\0AVI LIST"), MediaKind::Avi);
    }

    #[test]
    fn detects_isobmff_brands() {
        assert_eq!(
            MediaKind::detect(&ftyp(b"heic", &[b"mif1"])),
            MediaKind::Heic
        );
        assert_eq!(
            MediaKind::detect(&ftyp(b"mif1", &[b"heic"])),
            MediaKind::Heic
        );
        assert_eq!(
            MediaKind::detect(&ftyp(b"mif1", &[b"avif"])),
            MediaKind::Avif
        );
        assert_eq!(MediaKind::detect(&ftyp(b"avif", &[])), MediaKind::Avif);
        assert_eq!(MediaKind::detect(&ftyp(b"qt  ", &[])), MediaKind::Mov);
        assert_eq!(
            MediaKind::detect(&ftyp(b"isom", &[b"mp41"])),
            MediaKind::Mp4
        );
        assert_eq!(
            MediaKind::detect(&[0x1A, 0x45, 0xDF, 0xA3]),
            MediaKind::Matroska
        );
    }

    #[test]
    fn extension_is_irrelevant_and_garbage_is_unknown() {
        assert_eq!(MediaKind::detect(b""), MediaKind::Unknown);
        assert_eq!(MediaKind::detect(b"hello world"), MediaKind::Unknown);
    }

    #[test]
    fn categories_and_exact_paths() {
        assert_eq!(MediaKind::Jpeg.category(), Category::Photo);
        assert_eq!(MediaKind::Mov.category(), Category::Video);
        assert_eq!(MediaKind::Heic.category(), Category::Heic);
        assert!(MediaKind::Jpeg.has_exact_path());
        assert!(!MediaKind::Heic.has_exact_path());
        assert!(
            !MediaKind::Webp {
                lossless: Some(false)
            }
            .has_exact_path()
        );
        assert!(!MediaKind::Mp4.has_exact_path());
    }
}
