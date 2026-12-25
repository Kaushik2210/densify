//! Visual mode: lossy JPEG XL at a Butteraugli distance, scored with SSIMULACRA2.

use densify_core::{MediaKind, Verification};
use jxl_encoder::{ColorEncoding, LossyConfig, Primaries, TransferFunction};

use crate::decode::{Pixels, apply_orientation, decode};
use crate::exact::{compress_exact, metadata, metadata_without_icc};
use crate::icc::Space;
use crate::jxl::{decode_f32, decode_f32_in};
use crate::score::{MIN_DIM, score_samples};
use crate::{Compressed, ImageError, Method, Result};

/// Compress lossily and measure the result. Lossless candidates (JPEG
/// recompression, lossless JXL for PNG/TIFF/BMP/WebP) are tried too, and the
/// smallest verified output wins: graphics and already-lossy JPEGs often do better
/// that way, and they come with a stronger guarantee. JPEG recompression is
/// skipped once the lossy output is under half the JPEG: it saves about a fifth,
/// so it can't catch up, and on a large photo it takes a third of the time.
pub fn compress_visual(
    input: &[u8],
    distance: f32,
    effort: u8,
    strip_gps: bool,
) -> Result<Compressed> {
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

    let mut px = apply_orientation(decode(input, true)?);
    let mut notes = Vec::new();
    if strip_gps && crate::meta::strip_pixels_gps(&mut px)? {
        notes.push("location removed".into());
    }
    let lossy = match lossy_candidate(&px, distance, effort, notes) {
        Ok(c) => c,
        Err(ImageError::Unsupported(why)) => {
            return compress_exact(input, effort, strip_gps).map_err(|_| {
                ImageError::Unsupported(format!(
                    "{why}, and no lossless path applies; left untouched"
                ))
            });
        }
        Err(e) => return Err(e),
    };
    drop(px);
    if kind == MediaKind::Jpeg && lossy.data.len() < input.len() / 2 {
        return Ok(lossy);
    }
    Ok(match compress_exact(input, effort, strip_gps).ok() {
        Some(exact) if exact.data.len() <= lossy.data.len() => exact,
        _ => lossy,
    })
}

/// Lossy JPEG XL from already-decoded, upright pixels (HEIC photos come this
/// way), scored with SSIMULACRA2. Their metadata goes in as it is.
pub fn compress_pixels(px: &Pixels, distance: f32, effort: u8) -> Result<Compressed> {
    lossy_candidate(px, distance, effort, Vec::new())
}

fn lossy_candidate(
    px: &Pixels,
    distance: f32,
    effort: u8,
    notes: Vec<String>,
) -> Result<Compressed> {
    let space = lossy_space(px)?;
    let data = encode_lossy(px, distance, effort, space)?;
    let score = score_output(px, &data, space)?;
    Ok(Compressed {
        data,
        method: Method::Lossy { distance },
        verification: Verification::Ssimulacra2 { score },
        notes,
    })
}

/// The colour space lossy encoding works in, or why it can't be used.
pub(crate) fn lossy_space(px: &Pixels) -> Result<Space> {
    if px.width < MIN_DIM || px.height < MIN_DIM {
        return Err(ImageError::Unsupported("too small to measure".into()));
    }
    // The encoder converts to XYB from the pixels' own primaries, so it must
    // know them: untagged and sRGB pixels, or Display P3 (phones). Anything
    // else would come out with shifted colours.
    match px.icc.as_deref() {
        None => Ok(Space::Srgb),
        Some(icc) => crate::icc::identify(icc).ok_or_else(|| {
            ImageError::Unsupported(
                "its colour profile isn't sRGB or Display P3, so lossy encoding would shift colours"
                    .into(),
            )
        }),
    }
}

pub(crate) fn encode_lossy(
    px: &Pixels,
    distance: f32,
    effort: u8,
    space: Space,
) -> Result<Vec<u8>> {
    // JPEG XL's own header says sRGB. With a profile instead, decoders without
    // colour management return lossy (XYB) samples in some other space.
    let meta = match space {
        Space::Srgb => metadata_without_icc(px),
        Space::DisplayP3 => metadata(px),
    };
    let config = LossyConfig::new(distance).with_effort(effort);
    let encoded = if space == Space::DisplayP3 && px.channels >= 3 {
        // The encoder converts other primaries to XYB only from linear float
        // samples (8/16-bit input is taken as sRGB whatever the header says),
        // so linearise here. Display P3 uses the sRGB tone curve.
        let (layout, linear) = linear_f32(px);
        config
            .encode_request(px.width, px.height, layout)
            .with_metadata(&meta)
            .with_color_encoding(ColorEncoding {
                primaries: Primaries::P3,
                transfer_function: TransferFunction::Srgb,
                ..ColorEncoding::srgb()
            })
            .encode(&linear)
    } else {
        config
            .encode_request(px.width, px.height, px.layout())
            .with_metadata(&meta)
            .encode(&px.data)
    };
    encoded.map_err(|e| ImageError::Encode(e.to_string()))
}

/// Samples as linear-light f32 (alpha stays linear as it is), native-endian
/// bytes, for an RGB or RGBA image.
fn linear_f32(px: &Pixels) -> (jxl_encoder::PixelLayout, Vec<u8>) {
    let scale = if px.sixteen_bit { 65535.0 } else { 255.0 };
    let table: Vec<f32> = (0..=scale as u32)
        .map(|v| {
            let x = v as f32 / scale;
            if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            }
        })
        .collect();
    let channels = usize::from(px.channels);
    let out = px
        .samples_u16()
        .into_iter()
        .enumerate()
        .flat_map(|(i, v)| {
            let f = if channels == 4 && i % 4 == 3 {
                f32::from(v) / scale
            } else {
                table[usize::from(v)]
            };
            f.to_ne_bytes()
        })
        .collect();
    let layout = if channels == 4 {
        jxl_encoder::PixelLayout::RgbaLinearF32
    } else {
        jxl_encoder::PixelLayout::RgbLinearF32
    };
    (layout, out)
}

/// SSIMULACRA2 of the decoded output against the (oriented) source pixels,
/// both in the source's colour space.
pub(crate) fn score_output(px: &Pixels, jxl: &[u8], space: Space) -> Result<f64> {
    let d = match space {
        Space::Srgb => decode_f32(jxl)?,
        other => decode_f32_in(jxl, other)?,
    };
    if (d.width, d.height) != (px.width, px.height) {
        return Err(ImageError::Verification(format!(
            "output is {}x{}, source is {}x{}",
            d.width, d.height, px.width, px.height
        )));
    }
    let source = |i: usize| {
        if px.sixteen_bit {
            f32::from(u16::from_ne_bytes([px.data[i * 2], px.data[i * 2 + 1]])) / 65535.0
        } else {
            f32::from(px.data[i]) / 255.0
        }
    };
    score_samples(
        px.width,
        px.height,
        (source, u32::from(px.channels)),
        (|i| d.samples[i], d.channels),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;

    /// A vivid photo-like gradient as a PNG tagged with `icc`.
    fn png_with_icc(icc: &[u8]) -> Vec<u8> {
        // Gradients plus sensor-like noise, so lossy beats lossless as on photos.
        let mut seed = 0x2545_f491_u32;
        let img = image::RgbImage::from_fn(160, 120, |x, y| {
            let mut noise = || {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed % 24) as i32 - 12
            };
            let c = |base: u32, n: i32| (base as i32 + n).clamp(0, 255) as u8;
            image::Rgb([
                c(x * 255 / 159, noise()),
                c(y * 255 / 119, noise()),
                c(120, noise()),
            ])
        });
        let mut out = Vec::new();
        let mut enc = image::codecs::png::PngEncoder::new(&mut out);
        enc.set_icc_profile(icc.to_vec()).unwrap();
        enc.write_image(&img, 160, 120, image::ExtendedColorType::Rgb8)
            .unwrap();
        out
    }

    #[test]
    fn display_p3_photos_get_lossy_output_in_their_own_colours() {
        let png = png_with_icc(&crate::icc::build::display_p3());
        let c = compress_visual(&png, 1.0, 7, false).unwrap();
        assert!(matches!(c.method, Method::Lossy { .. }), "{:?}", c.method);
        let Verification::Ssimulacra2 { score } = c.verification else {
            panic!("{:?}", c.verification)
        };
        assert!(score > 80.0, "{score}");

        // Read as if it were sRGB, the same output is clearly off: the
        // encoder really converted from P3 primaries.
        let px = decode(&png, true).unwrap();
        let as_srgb = score_output(&px, &c.data, Space::Srgb).unwrap();
        assert!(as_srgb < score - 10.0, "P3 {score} vs sRGB {as_srgb}");
    }

    #[test]
    fn srgb_photos_with_a_profile_match_untagged_ones() {
        let png = png_with_icc(&crate::icc::build::srgb());
        let c = compress_visual(&png, 1.0, 7, false).unwrap();
        assert!(matches!(c.method, Method::Lossy { .. }), "{:?}", c.method);
        let Verification::Ssimulacra2 { score } = c.verification else {
            panic!("{:?}", c.verification)
        };
        assert!(score > 80.0, "{score}");

        // Any decoder gets sRGB samples, without having to apply a profile.
        let mut px = decode(&png, true).unwrap();
        px.icc = None;
        let untagged = encode_lossy(&px, 1.0, 7, Space::Srgb).unwrap();
        assert!(c.data == untagged, "the profile changed the output");
    }

    #[test]
    fn unknown_profiles_only_get_the_lossless_candidate() {
        let png = png_with_icc(&crate::icc::build::impostor_p3());
        let c = compress_visual(&png, 1.0, 7, false).unwrap();
        assert_eq!(c.method, Method::Lossless);
    }
}
