//! Visual mode: lossy JPEG XL at a Butteraugli distance, scored with SSIMULACRA2.

use densify_core::{MediaKind, Verification};
use jxl_encoder::LossyConfig;

use crate::decode::{Pixels, apply_orientation, decode};
use crate::exact::{compress_exact, metadata};
use crate::jxl::decode_f32;
use crate::score::{MIN_DIM, ssimulacra2};
use crate::{Compressed, ImageError, Method, Result};

/// Compress lossily and measure the result. Lossless candidates (JPEG
/// recompression, lossless JXL for PNG/TIFF/BMP/WebP) are tried too, and the
/// smallest verified output wins: graphics and already-lossy JPEGs often do better
/// that way, and they come with a stronger guarantee.
pub fn compress_visual(input: &[u8], distance: f32, effort: u8) -> Result<Compressed> {
    let kind = MediaKind::detect(input);
    match kind {
        MediaKind::Jpeg
        | MediaKind::Png
        | MediaKind::Tiff
        | MediaKind::Bmp
        | MediaKind::Webp { .. } => {}
        MediaKind::Heic => {
            return Err(ImageError::Unsupported(
                "HEIC is handled by the phone media pipeline".into(),
            ));
        }
        other => {
            return Err(ImageError::Unsupported(format!(
                "{other:?} is not a supported still image"
            )));
        }
    }

    let px = apply_orientation(decode(input, true)?);
    let lossless_candidate = compress_exact(input, effort).ok();

    // Lossy encoding assumes sRGB. Wide-gamut (e.g. Display P3) or other tagged
    // profiles would shift colour, so those only get the lossless candidate.
    let srgb = px.icc.as_deref().is_none_or(crate::icc::is_srgb);
    let too_small = px.width < MIN_DIM || px.height < MIN_DIM;
    if !srgb || too_small {
        return lossless_candidate.ok_or_else(|| {
            ImageError::Unsupported(if too_small {
                "too small to measure and no lossless path; left untouched".into()
            } else {
                "non-sRGB colour profile can't be encoded lossily without a colour shift, \
                 and no lossless path applies; left untouched"
                    .into()
            })
        });
    }

    let lossy = encode_lossy(&px, distance, effort)?;
    let score = score_output(&px, &lossy)?;
    let candidate = Compressed {
        data: lossy,
        method: Method::Lossy { distance },
        verification: Verification::Ssimulacra2 { score },
    };
    Ok(match lossless_candidate {
        Some(exact) if exact.data.len() <= candidate.data.len() => exact,
        _ => candidate,
    })
}

fn encode_lossy(px: &Pixels, distance: f32, effort: u8) -> Result<Vec<u8>> {
    let meta = metadata(px);
    LossyConfig::new(distance)
        .with_effort(effort)
        .encode_request(px.width, px.height, px.layout())
        .with_metadata(&meta)
        .encode(&px.data)
        .map_err(|e| ImageError::Encode(e.to_string()))
}

/// SSIMULACRA2 of the decoded output against the (oriented) source pixels.
pub(crate) fn score_output(px: &Pixels, jxl: &[u8]) -> Result<f64> {
    let d = decode_f32(jxl)?;
    if (d.width, d.height) != (px.width, px.height) {
        return Err(ImageError::Verification(format!(
            "output is {}x{}, source is {}x{}",
            d.width, d.height, px.width, px.height
        )));
    }
    let scale = if px.sixteen_bit { 65535.0 } else { 255.0 };
    let src: Vec<f32> = px
        .samples_u16()
        .into_iter()
        .map(|v| f32::from(v) / scale)
        .collect();
    ssimulacra2(
        px.width,
        px.height,
        (&src, u32::from(px.channels)),
        (&d.samples, d.channels),
    )
}
