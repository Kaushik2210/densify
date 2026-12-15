//! JPEG structure: segments, where the image ends, the EXIF and XMP inside it,
//! and the extra images a Multi-Picture (MPF) index points to.

use std::ops::Range;

const EXIF_ID: &[u8] = b"Exif\0\0";
pub const XMP_ID: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const XMP_EXT_ID: &[u8] = b"http://ns.adobe.com/xmp/extension/\0";
const MPF_ID: &[u8] = b"MPF\0";

/// A marker segment before the first scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub marker: u8,
    /// Offset of the 0xFF of the marker.
    pub start: usize,
    /// Payload (after the two length bytes).
    pub payload: Range<usize>,
}

/// The header segments, up to and including the first SOS. `None` if this is
/// not a well-formed JPEG header.
pub fn segments(jpeg: &[u8]) -> Option<Vec<Segment>> {
    if !jpeg.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut out = Vec::new();
    let mut pos = 2;
    loop {
        // Markers may be preceded by fill bytes (0xFF).
        while jpeg.get(pos) == Some(&0xFF) && jpeg.get(pos + 1) == Some(&0xFF) {
            pos += 1;
        }
        if *jpeg.get(pos)? != 0xFF {
            return None;
        }
        let marker = *jpeg.get(pos + 1)?;
        if marker == 0xD9 || (0xD0..=0xD8).contains(&marker) || marker == 0x01 {
            return None;
        }
        let len = u16::from_be_bytes([*jpeg.get(pos + 2)?, *jpeg.get(pos + 3)?]) as usize;
        if len < 2 || pos + 2 + len > jpeg.len() {
            return None;
        }
        out.push(Segment {
            marker,
            start: pos,
            payload: pos + 4..pos + 2 + len,
        });
        pos += 2 + len;
        if marker == 0xDA {
            return Some(out);
        }
    }
}

/// Offset just past the EOI marker of the image starting at `start`: where any
/// appended data (a Motion Photo's video, MPF images) begins.
pub fn image_end(jpeg: &[u8], start: usize) -> Option<usize> {
    let data = jpeg.get(start..)?;
    let segs = segments(data)?;
    let mut pos = segs.last()?.payload.end;
    // Entropy-coded data, then more segments (progressive JPEGs have several
    // scans) until EOI.
    loop {
        let rel = data.get(pos..)?.windows(2).position(|w| {
            w[0] == 0xFF && w[1] != 0x00 && !(0xD0..=0xD7).contains(&w[1]) && w[1] != 0xFF
        })?;
        pos += rel;
        let marker = data[pos + 1];
        if marker == 0xD9 {
            return Some(start + pos + 2);
        }
        let len = u16::from_be_bytes([*data.get(pos + 2)?, *data.get(pos + 3)?]) as usize;
        if len < 2 {
            return None;
        }
        pos += 2 + len;
    }
}

fn app1_with(jpeg: &[u8], id: &[u8]) -> Vec<Range<usize>> {
    segments(jpeg)
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.marker == 0xE1 && jpeg[s.payload.clone()].starts_with(id))
        .map(|s| s.payload.start + id.len()..s.payload.end)
        .collect()
}

/// The TIFF block of the (first) EXIF segment.
pub fn exif_range(jpeg: &[u8]) -> Option<Range<usize>> {
    app1_with(jpeg, EXIF_ID).into_iter().next()
}

/// The main XMP packet.
pub fn xmp_range(jpeg: &[u8]) -> Option<Range<usize>> {
    app1_with(jpeg, XMP_ID).into_iter().next()
}

/// Extended XMP chunks (each starts with a GUID, length and offset).
fn xmp_ext_ranges(jpeg: &[u8]) -> Vec<Range<usize>> {
    app1_with(jpeg, XMP_EXT_ID)
        .into_iter()
        .filter_map(|r| (r.len() > 40).then(|| r.start + 40..r.end))
        .collect()
}

/// Start offsets of the extra images an MPF index lists (gain maps, depth
/// maps, large previews), relative to the file.
pub fn mpf_images(jpeg: &[u8]) -> Vec<usize> {
    (|| {
        let seg = segments(jpeg)?
            .into_iter()
            .find(|s| s.marker == 0xE2 && jpeg[s.payload.clone()].starts_with(MPF_ID))?;
        let header = seg.payload.start + MPF_ID.len();
        let mp = &jpeg[header..seg.payload.end];
        let le = match mp.get(0..2)? {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        let u16_at = |at: usize| -> Option<u16> {
            let b: [u8; 2] = mp.get(at..at + 2)?.try_into().ok()?;
            Some(if le {
                u16::from_le_bytes(b)
            } else {
                u16::from_be_bytes(b)
            })
        };
        let u32_at = |at: usize| -> Option<u32> {
            let b: [u8; 4] = mp.get(at..at + 4)?.try_into().ok()?;
            Some(if le {
                u32::from_le_bytes(b)
            } else {
                u32::from_be_bytes(b)
            })
        };
        let ifd = u32_at(4)? as usize;
        let count = u16_at(ifd)? as usize;
        let mut entries = None;
        for i in 0..count.min(64) {
            let e = ifd + 2 + i * 12;
            if u16_at(e)? == 0xB002 {
                entries = Some((u32_at(e + 4)? as usize, u32_at(e + 8)? as usize));
            }
        }
        let (len, at) = entries?;
        let mut starts = Vec::new();
        for i in 0..(len / 16).min(64) {
            let e = at + i * 16;
            let offset = u32_at(e + 8)? as usize;
            // The first entry is the primary image (offset 0).
            if offset != 0 {
                let abs = header.checked_add(offset)?;
                if jpeg.get(abs..abs + 2) == Some(&[0xFF, 0xD8]) {
                    starts.push(abs);
                }
            }
        }
        Some(starts)
    })()
    .unwrap_or_default()
}

/// Where one image's metadata sits in the file: its EXIF and its XMP.
type MetaRanges = (Option<Range<usize>>, Vec<Range<usize>>);

/// Every JPEG in the file densify knows how to find: the primary image and
/// the MPF images, each as its EXIF range and XMP ranges.
fn images(jpeg: &[u8]) -> Vec<MetaRanges> {
    let mut starts = vec![0];
    starts.extend(mpf_images(jpeg));
    starts
        .into_iter()
        .map(|s| {
            let part = &jpeg[s..];
            let shift = |r: Range<usize>| r.start + s..r.end + s;
            let mut xmp: Vec<_> = xmp_range(part).into_iter().map(shift).collect();
            xmp.extend(xmp_ext_ranges(part).into_iter().map(shift));
            (exif_range(part).map(shift), xmp)
        })
        .collect()
}

/// Whether any image in the file carries a location, in EXIF or XMP.
pub fn has_gps(jpeg: &[u8]) -> bool {
    images(jpeg).into_iter().any(|(exif, xmp)| {
        exif.is_some_and(|r| crate::exif::has_gps(&jpeg[r]))
            || xmp.into_iter().any(|r| crate::xmp::has_gps(&jpeg[r]))
    })
}

/// Remove locations from the primary image and every MPF image, in place.
/// The file keeps its size and layout. Returns whether anything changed.
pub fn strip_gps(jpeg: &mut [u8]) -> bool {
    let mut changed = false;
    for (exif, xmp) in images(jpeg) {
        if let Some(r) = exif {
            changed |= crate::exif::strip_gps(&mut jpeg[r]);
        }
        for r in xmp {
            changed |= crate::xmp::strip_gps(&mut jpeg[r]);
        }
    }
    changed
}

/// A JPEG with its main XMP packet replaced (or added after the EXIF segment).
pub fn with_xmp(jpeg: &[u8], xmp: &[u8]) -> Option<Vec<u8>> {
    let segs = segments(jpeg)?;
    let len = 2 + XMP_ID.len() + xmp.len();
    let len = u16::try_from(len).ok()?;
    let mut segment = vec![0xFF, 0xE1];
    segment.extend_from_slice(&len.to_be_bytes());
    segment.extend_from_slice(XMP_ID);
    segment.extend_from_slice(xmp);
    let existing = segs
        .iter()
        .find(|s| s.marker == 0xE1 && jpeg[s.payload.clone()].starts_with(XMP_ID));
    let (cut, resume) = match existing {
        Some(s) => (s.start, s.payload.end),
        None => {
            // After SOI and any APP0/APP1 (EXIF) segments.
            let at = segs
                .iter()
                .take_while(|s| matches!(s.marker, 0xE0 | 0xE1))
                .last()
                .map_or(2, |s| s.payload.end);
            (at, at)
        }
    };
    let mut out = jpeg[..cut].to_vec();
    out.extend(segment);
    out.extend_from_slice(&jpeg[resume..]);
    Some(out)
}

/// Small real JPEGs, for tests here and in crates that use this one.
pub mod build {
    use super::{EXIF_ID, with_xmp};

    /// An 8-bit RGB image as a JPEG, with the given EXIF (TIFF block) and XMP.
    pub fn jpeg(
        rgb: &[u8],
        width: u32,
        height: u32,
        exif: Option<&[u8]>,
        xmp: Option<&[u8]>,
    ) -> Vec<u8> {
        let img =
            image::RgbImage::from_raw(width, height, rgb.to_vec()).expect("rgb matches the size");
        let mut plain = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut plain, 90)
            .encode_image(&img)
            .expect("in-memory JPEG encode");
        let mut out = plain[..2].to_vec();
        if let Some(e) = exif {
            out.extend_from_slice(&[0xFF, 0xE1]);
            out.extend_from_slice(&((2 + EXIF_ID.len() + e.len()) as u16).to_be_bytes());
            out.extend_from_slice(EXIF_ID);
            out.extend_from_slice(e);
        }
        out.extend_from_slice(&plain[2..]);
        match xmp {
            Some(x) => with_xmp(&out, x).expect("XMP fits in a segment"),
            None => out,
        }
    }

    /// A 64x48 gradient JPEG with the given EXIF and XMP.
    pub fn jpeg_with(exif: Option<&[u8]>, xmp: Option<&[u8]>) -> Vec<u8> {
        let rgb: Vec<u8> = (0..48u32)
            .flat_map(|y| (0..64u32).flat_map(move |x| [(x * 4) as u8, (y * 5) as u8, 90]))
            .collect();
        jpeg(&rgb, 64, 48, exif, xmp)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    pub(crate) use super::build::jpeg_with;
    use super::*;

    #[test]
    fn finds_segments_and_the_end_of_the_image() {
        let exif = crate::exif::build::camera_exif(1, None, true, false);
        let j = jpeg_with(Some(&exif), Some(b"<x:xmpmeta/>"));
        let segs = segments(&j).unwrap();
        assert_eq!(segs.last().unwrap().marker, 0xDA);
        assert_eq!(&j[exif_range(&j).unwrap()], &exif[..]);
        assert_eq!(&j[xmp_range(&j).unwrap()], b"<x:xmpmeta/>");
        assert_eq!(image_end(&j, 0), Some(j.len()));
        let mut trailing = j.clone();
        trailing.extend_from_slice(b"\0\0\0\x18ftypisom trailing video");
        assert_eq!(image_end(&trailing, 0), Some(j.len()));
        assert_eq!(segments(b"not a jpeg"), None);
        assert_eq!(image_end(&j[..j.len() / 2], 0), None);
    }

    #[test]
    fn replaces_xmp_and_strips_gps_from_both_blocks() {
        let exif = crate::exif::build::camera_exif(1, None, true, true);
        let xmp = br#"<rdf:Description xmlns:exif="http://ns.adobe.com/exif/1.0/" exif:GPSLatitude="1,2N"/>"#;
        let mut j = jpeg_with(Some(&exif), Some(xmp));
        assert!(has_gps(&j));
        let size = j.len();
        assert!(strip_gps(&mut j));
        assert_eq!(j.len(), size);
        assert!(!has_gps(&j));
        image::load_from_memory(&j).expect("still a valid JPEG");

        let replaced = with_xmp(&j, b"<new/>").unwrap();
        assert_eq!(&replaced[xmp_range(&replaced).unwrap()], b"<new/>");
        assert_eq!(app1_with(&replaced, XMP_ID).len(), 1);
    }
}
