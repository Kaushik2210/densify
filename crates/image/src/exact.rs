//! Exact mode: outputs from which the original can be recovered with certainty.

use densify_core::MediaKind;
use densify_core::verify::{verify_bit_exact, verify_pixel_exact};
use jxl_encoder::{ImageMetadata, LosslessConfig};

use crate::decode::{Pixels, decode};
use crate::jxl::{decode_all_u8, decode_all_u16, restore_jpeg, with_hash_box};
use crate::{Compressed, ImageError, Method, Result};

/// Compress losslessly, verifying the result before returning it.
///
/// With `strip_gps`, a JPEG's location is removed before recompression, so the
/// output restores to the original minus its GPS tags (and is verified against
/// exactly that); other formats lose the location from their metadata only.
pub fn compress_exact(input: &[u8], effort: u8, strip_gps: bool) -> Result<Compressed> {
    match MediaKind::detect(input) {
        MediaKind::Jpeg if strip_gps => {
            let mut stripped = input.to_vec();
            if !crate::meta::strip_jpeg_gps(&mut stripped)? {
                return jpeg_recompress(input);
            }
            let mut c = jpeg_recompress(&stripped)?;
            c.notes.push(
                "location removed: restoring gives back the original JPEG without its GPS tags"
                    .into(),
            );
            Ok(c)
        }
        MediaKind::Jpeg => jpeg_recompress(input),
        MediaKind::Png | MediaKind::Tiff | MediaKind::Bmp => lossless(input, effort, strip_gps),
        MediaKind::Webp { .. } if webp_is_lossless(input) => lossless(input, effort, strip_gps),
        MediaKind::Webp { .. } => Err(ImageError::Unsupported(
            "lossy WebP has no bit-exact recompression; left untouched".into(),
        )),
        MediaKind::Heic => Err(ImageError::Unsupported(
            "HEIC has no bit-exact recompression; already efficient, left untouched".into(),
        )),
        other => Err(ImageError::Unsupported(format!(
            "{other:?} is not a supported still image"
        ))),
    }
}

/// JPEG → JPEG XL by recompressing the DCT coefficients, then rebuild the JPEG from
/// the output with an independent decoder and require identical bytes.
fn jpeg_recompress(input: &[u8]) -> Result<Compressed> {
    if let Some(o) = jpeg_orientation(input).filter(|&o| o != 1) {
        return Err(ImageError::Unsupported(format!(
            "EXIF orientation {o} can't be carried into a recompressed JPEG XL yet \
             (it would display rotated); original kept"
        )));
    }
    let parsed = jxl_encoder::jpeg::read_jpeg(input).map_err(|e| {
        ImageError::Unsupported(format!("this JPEG can't be recompressed losslessly ({e})"))
    })?;
    let container = jxl_encoder::jpeg::encode_jpeg_to_jxl_container(&parsed)
        .map_err(|e| ImageError::Encode(e.to_string()))?;
    let jxl = with_hash_box(container, &densify_core::verify::hash_bytes(input));
    let restored = restore_jpeg(&jxl)?.bytes;
    let verification = verify_bit_exact(input, &restored).ok_or_else(|| {
        ImageError::Verification("JPEG rebuilt from the output differs from the original".into())
    })?;
    Ok(Compressed {
        data: jxl,
        method: Method::JpegRecompress,
        verification,
        notes: Vec::new(),
    })
}

pub(crate) fn jpeg_orientation(input: &[u8]) -> Option<u16> {
    use image::ImageDecoder;
    let mut dec = image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(input)).ok()?;
    let exif = dec.exif_metadata().ok().flatten()?;
    crate::exif::orientation(&exif)
}

fn lossless(input: &[u8], effort: u8, strip_gps: bool) -> Result<Compressed> {
    let mut px = decode(input, false)?;
    let mut notes = Vec::new();
    if strip_gps && crate::meta::strip_pixels_gps(&mut px)? {
        notes.push("location removed".into());
    }
    if px.orientation != 1 {
        return Err(ImageError::Unsupported(format!(
            "EXIF orientation {} can't be carried into lossless JPEG XL yet; original kept",
            px.orientation
        )));
    }
    let data = encode_lossless(&px, effort)?;
    let verification = verify_lossless(&px, &data)?;
    Ok(Compressed {
        data,
        method: Method::Lossless,
        verification,
        notes,
    })
}

pub(crate) fn metadata(px: &Pixels) -> ImageMetadata<'_> {
    let meta = metadata_without_icc(px);
    match &px.icc {
        Some(icc) => meta.with_icc_profile(icc),
        None => meta,
    }
}

pub(crate) fn metadata_without_icc(px: &Pixels) -> ImageMetadata<'_> {
    let mut meta = ImageMetadata::new();
    if let Some(exif) = &px.exif {
        meta = meta.with_exif(exif);
    }
    if let Some(xmp) = &px.xmp {
        meta = meta.with_xmp(xmp);
    }
    meta
}

pub(crate) fn encode_lossless(px: &Pixels, effort: u8) -> Result<Vec<u8>> {
    let meta = metadata(px);
    LosslessConfig::new()
        .with_effort(effort)
        .encode_request(px.width, px.height, px.layout())
        .with_metadata(&meta)
        .encode(&px.data)
        .map_err(|e| ImageError::Encode(e.to_string()))
}

/// Decode `jxl` with each decoder and require that one of them reproduces exactly
/// the source's dimensions, channels and samples.
pub(crate) fn verify_lossless(px: &Pixels, jxl: &[u8]) -> Result<densify_core::Verification> {
    let channels = u32::from(px.channels);
    let found = if px.sixteen_bit {
        let src = px.samples_u16();
        decode_all_u16(jxl)?.iter().find_map(|d| {
            (d.channels == channels)
                .then(|| {
                    verify_pixel_exact(
                        (px.width, px.height, &src[..]),
                        (d.width, d.height, &d.samples[..]),
                    )
                })
                .flatten()
        })
    } else {
        decode_all_u8(jxl)?.iter().find_map(|d| {
            (d.channels == channels)
                .then(|| {
                    verify_pixel_exact(
                        (px.width, px.height, &px.data[..]),
                        (d.width, d.height, &d.samples[..]),
                    )
                })
                .flatten()
        })
    };
    found.ok_or_else(|| ImageError::Verification("decoded pixels differ from the original".into()))
}

/// Whether a WebP file is VP8L (lossless). Walks the RIFF chunks, so extended
/// (VP8X) files with animation/alpha/metadata chunks are handled too.
pub(crate) fn webp_is_lossless(input: &[u8]) -> bool {
    let mut pos = 12;
    while let Some(head) = input.get(pos..pos + 8) {
        match &head[0..4] {
            b"VP8L" => return true,
            b"VP8 " => return false,
            _ => {}
        }
        let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        pos += 8 + len + (len & 1);
    }
    false
}
