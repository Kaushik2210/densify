//! Removing locations, checked: an independent EXIF parser (kamadak-exif) must
//! agree that the GPS fields are gone and that every other field is unchanged.

use crate::decode::Pixels;
use crate::{ImageError, Result};

fn unverifiable(what: &str) -> ImageError {
    ImageError::Verification(format!(
        "couldn't confirm the location was removed from {what} without changing anything else"
    ))
}

/// Remove the GPS IFD from an EXIF block in place, and check the result.
/// Returns whether there was a location.
pub fn strip_exif_gps(exif: &mut [u8]) -> Result<bool> {
    if !crate::exif::has_gps(exif) {
        return Ok(false);
    }
    let before = crate::exif::describe(exif).ok_or_else(|| unverifiable("EXIF"))?;
    crate::exif::strip_gps(exif);
    let (gps, other) = crate::exif::describe(exif).ok_or_else(|| unverifiable("EXIF"))?;
    let expected: Vec<String> = before
        .1
        .into_iter()
        .filter(|l| !l.contains("GPSInfoIFDPointer"))
        .collect();
    if !gps.is_empty() || other != expected || crate::exif::has_gps(exif) {
        return Err(unverifiable("EXIF"));
    }
    Ok(true)
}

/// Remove locations from decoded pixels' EXIF and XMP.
pub fn strip_pixels_gps(px: &mut Pixels) -> Result<bool> {
    let mut changed = false;
    if let Some(exif) = px.exif.as_mut() {
        changed |= strip_exif_gps(exif)?;
    }
    if let Some(xmp) = px.xmp.as_mut() {
        changed |= crate::xmp::strip_gps(xmp);
        if crate::xmp::has_gps(xmp) {
            return Err(unverifiable("XMP"));
        }
    }
    Ok(changed)
}

/// Remove locations from a JPEG (and the images its MPF index lists), in
/// place: size and layout are unchanged.
pub fn strip_jpeg_gps(jpeg: &mut [u8]) -> Result<bool> {
    if !crate::jpeg::has_gps(jpeg) {
        return Ok(false);
    }
    // Check each EXIF block the way strip_exif_gps does, then strip the rest.
    let mut starts = vec![0];
    starts.extend(crate::jpeg::mpf_images(jpeg));
    for s in starts {
        if let Some(r) = crate::jpeg::exif_range(&jpeg[s..]) {
            strip_exif_gps(&mut jpeg[s + r.start..s + r.end])?;
        }
    }
    crate::jpeg::strip_gps(jpeg);
    if crate::jpeg::has_gps(jpeg) {
        return Err(unverifiable("the JPEG"));
    }
    Ok(true)
}

/// Whether a JPEG XL output carries a location in its EXIF or XMP boxes.
pub fn output_has_gps(jxl: &[u8]) -> bool {
    crate::jxl::jxl_boxes(jxl)
        .into_iter()
        .any(|(kind, body)| match &kind {
            // The Exif box starts with a 4-byte offset to the TIFF header.
            b"Exif" => body.get(4..).is_some_and(|tiff| {
                crate::exif::has_gps(tiff)
                    || crate::exif::describe(tiff).is_some_and(|d| !d.0.is_empty())
            }),
            b"xml " => crate::xmp::has_gps(body),
            _ => false,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exif::build::camera_exif;
    use crate::jpeg::tests::jpeg_with;

    const XMP: &[u8] = br#"<rdf:Description xmlns:exif="http://ns.adobe.com/exif/1.0/" exif:GPSLatitude="37,46N" exif:FNumber="18/10"/>"#;

    #[test]
    fn exact_jpeg_restores_to_the_original_minus_its_location() {
        let jpeg = jpeg_with(Some(&camera_exif(1, Some("ID-1"), true, false)), Some(XMP));
        let plain = crate::compress_exact(&jpeg, 7, false).unwrap();
        assert!(output_has_gps(&plain.data));

        let c = crate::compress_exact(&jpeg, 7, true).unwrap();
        assert!(!output_has_gps(&c.data));
        assert!(c.notes[0].contains("location removed"), "{:?}", c.notes);
        let restored = crate::restore_jpeg(&c.data).unwrap();
        assert!(restored.hash_verified);
        assert_eq!(restored.bytes.len(), jpeg.len());
        assert!(!crate::jpeg::has_gps(&restored.bytes));
        let mut expected = jpeg.clone();
        assert!(strip_jpeg_gps(&mut expected).unwrap());
        assert_eq!(restored.bytes, expected);
        let exif = crate::jpeg::exif_range(&restored.bytes).unwrap();
        assert_eq!(
            crate::exif::apple_content_identifier(&restored.bytes[exif]).as_deref(),
            Some("ID-1")
        );
    }

    #[test]
    fn visual_and_lossless_outputs_drop_the_location() {
        let jpeg = jpeg_with(Some(&camera_exif(1, None, true, true)), Some(XMP));
        let options = crate::Options {
            strip_gps: true,
            ..crate::Options::default()
        };
        let c = crate::compress(&jpeg, &options).unwrap();
        assert!(!output_has_gps(&c.data));
        let kept = crate::compress(&jpeg, &crate::Options::default()).unwrap();
        assert!(output_has_gps(&kept.data));
    }
}
