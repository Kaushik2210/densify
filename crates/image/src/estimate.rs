//! Size estimates for the analyze step, before anything is compressed.
//!
//! JPEG recompression is measured on the whole file: it is quick, as no
//! pixels are decoded. Lossy and lossless JPEG XL are measured on samples:
//! six patches spread over the image are encoded together and the result is
//! scaled to the full image, plus its metadata. Nothing is verified here, and
//! the real run may still keep the original (it checks every output).

use densify_core::MediaKind;
use densify_core::manifest::Mode;

use crate::decode::{Pixels, apply_orientation, decode};
use crate::exact::{encode_lossless, jpeg_orientation, webp_is_lossless};
use crate::visual::{encode_lossy, lossy_space};
use crate::{ImageError, Options, Result};

/// What an image would likely compress to.
#[derive(Debug, Clone, PartialEq)]
pub struct Estimate {
    /// Expected output size; the input's size when it would be kept.
    pub bytes: u64,
    pub basis: Basis,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Basis {
    /// The whole file was recompressed (JPEG to JPEG XL), not yet verified.
    Measured,
    /// Patches of the image were encoded and the result scaled up.
    Sampled,
    /// It would be left as it is, for this reason.
    Kept(String),
}

/// Patch edge, and the grid of patches.
const PATCH: u32 = 256;
const GRID: (u32, u32) = (3, 2);
/// The hash box densify adds to recompressed JPEGs, and container overhead.
const JPEG_EXTRA: u64 = 48;

/// Estimate the output of [`crate::compress`] with these options.
pub fn estimate(input: &[u8], options: &Options) -> Result<Estimate> {
    let size = input.len() as u64;
    let kept = |why: String| {
        Ok(Estimate {
            bytes: size,
            basis: Basis::Kept(why),
        })
    };
    let kind = MediaKind::detect(input);
    if !matches!(
        kind,
        MediaKind::Jpeg
            | MediaKind::Png
            | MediaKind::Tiff
            | MediaKind::Bmp
            | MediaKind::Webp { .. }
    ) {
        return kept(format!("{kind:?} isn't a still image densify compresses"));
    }
    let lossy = match options.mode {
        Mode::Exact => None,
        Mode::Visual => {
            let px = apply_orientation(decode(input, true)?);
            Some(lossy_space(&px).and_then(|space| {
                sampled(&px, |patch| {
                    encode_lossy(patch, options.distance, options.effort, space)
                })
            }))
        }
    };
    // As in the real run, JPEG recompression can't catch up with this.
    if let Some(Ok(bytes)) = lossy
        && kind == MediaKind::Jpeg
        && bytes < size / 2
    {
        return Ok(Estimate {
            bytes,
            basis: Basis::Sampled,
        });
    }
    let exact = match exact_estimate(input, kind, options.effort) {
        Ok(e) => Some(e),
        Err(ImageError::Unsupported(why)) if options.mode == Mode::Exact => return kept(why),
        Err(ImageError::Unsupported(_)) => None,
        Err(e) => return Err(e),
    };
    let Some(lossy) = lossy else {
        return Ok(exact.unwrap_or(Estimate {
            bytes: size,
            basis: Basis::Kept("no exact path applies".into()),
        }));
    };
    match (exact, lossy) {
        (Some(e), Ok(l)) if e.bytes <= l => Ok(e),
        (_, Ok(l)) => Ok(Estimate {
            bytes: l,
            basis: Basis::Sampled,
        }),
        (Some(e), Err(_)) => Ok(e),
        (None, Err(ImageError::Unsupported(why))) => kept(why),
        (None, Err(e)) => Err(e),
    }
}

/// The exact-mode output: JPEG recompression, or lossless JPEG XL.
fn exact_estimate(input: &[u8], kind: MediaKind, effort: u8) -> Result<Estimate> {
    match kind {
        MediaKind::Jpeg => {
            if let Some(o) = jpeg_orientation(input).filter(|&o| o != 1) {
                return Err(ImageError::Unsupported(format!(
                    "EXIF orientation {o} can't be carried into a recompressed JPEG XL yet"
                )));
            }
            let parsed = jxl_encoder::jpeg::read_jpeg(input).map_err(|e| {
                ImageError::Unsupported(format!("this JPEG can't be recompressed losslessly ({e})"))
            })?;
            let jxl = jxl_encoder::jpeg::encode_jpeg_to_jxl_container(&parsed)
                .map_err(|e| ImageError::Encode(e.to_string()))?;
            Ok(Estimate {
                bytes: jxl.len() as u64 + JPEG_EXTRA,
                basis: Basis::Measured,
            })
        }
        MediaKind::Webp { .. } if !webp_is_lossless(input) => Err(ImageError::Unsupported(
            "lossy WebP has no bit-exact recompression".into(),
        )),
        _ => {
            let px = decode(input, false)?;
            if px.orientation != 1 {
                return Err(ImageError::Unsupported(format!(
                    "EXIF orientation {} can't be carried into lossless JPEG XL yet",
                    px.orientation
                )));
            }
            Ok(Estimate {
                bytes: sampled(&px, |patch| encode_lossless(patch, effort))?,
                basis: Basis::Sampled,
            })
        }
    }
}

/// Encode patches of `px` as one image with `encode`, and scale the size to
/// the whole image. Small images are encoded whole.
fn sampled(px: &Pixels, encode: impl Fn(&Pixels) -> Result<Vec<u8>>) -> Result<u64> {
    let meta = [&px.icc, &px.exif, &px.xmp]
        .iter()
        .map(|m| m.as_ref().map_or(0, |v| v.len() as u64))
        .sum::<u64>();
    let bare = |data: Vec<u8>, width: u32, height: u32| Pixels {
        width,
        height,
        channels: px.channels,
        sixteen_bit: px.sixteen_bit,
        data,
        icc: None,
        exif: None,
        xmp: None,
        orientation: 1,
    };
    let (pw, ph) = (PATCH.min(px.width), PATCH.min(px.height));
    let (cols, rows) = GRID;
    let total = u64::from(px.width) * u64::from(px.height);
    let sample = u64::from(pw * cols) * u64::from(ph * rows);
    if total <= sample * 2 {
        let whole = bare(px.data.clone(), px.width, px.height);
        return Ok(encode(&whole)?.len() as u64 + meta);
    }
    let bpp = usize::from(px.channels) * if px.sixteen_bit { 2 } else { 1 };
    let (mw, mh) = (pw * cols, ph * rows);
    let mut mosaic = vec![0u8; mw as usize * mh as usize * bpp];
    for row in 0..rows {
        for col in 0..cols {
            // Patch centres spread evenly across the image.
            let x0 = (px.width * (2 * col + 1) / (2 * cols)).saturating_sub(pw / 2);
            let y0 = (px.height * (2 * row + 1) / (2 * rows)).saturating_sub(ph / 2);
            let (x0, y0) = (x0.min(px.width - pw), y0.min(px.height - ph));
            for y in 0..ph {
                let src = ((y0 + y) as usize * px.width as usize + x0 as usize) * bpp;
                let dst = ((row * ph + y) as usize * mw as usize + (col * pw) as usize) * bpp;
                let n = pw as usize * bpp;
                mosaic[dst..dst + n].copy_from_slice(&px.data[src..src + n]);
            }
        }
    }
    let bytes = encode(&bare(mosaic, mw, mh))?.len() as u64;
    Ok((bytes as f64 * total as f64 / sample as f64).round() as u64 + meta)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A photo-like test image: smooth gradients with fine noise.
    fn photo_png(w: u32, h: u32) -> Vec<u8> {
        let mut img = image::RgbImage::new(w, h);
        let mut seed = 12345u32;
        for (x, y, p) in img.enumerate_pixels_mut() {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let n = (seed >> 16) % 24;
            let base = |k: u32| ((x * k / w + y * (255 - k) / h) % 232) as u8;
            *p = image::Rgb([base(200) + n as u8, base(90) + n as u8, base(30) + n as u8]);
        }
        let mut out = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    fn within(estimate: u64, actual: usize, tolerance: f64) -> bool {
        let ratio = estimate as f64 / actual as f64;
        (1.0 - tolerance..=1.0 + tolerance).contains(&ratio)
    }

    #[test]
    fn sampled_estimates_land_near_the_real_size() {
        let png = photo_png(1600, 1000);
        for mode in [Mode::Visual, Mode::Exact] {
            let o = Options {
                mode,
                effort: 3,
                ..Options::default()
            };
            let e = estimate(&png, &o).unwrap();
            assert_eq!(e.basis, Basis::Sampled);
            let real = crate::compress(&png, &o).unwrap().data.len();
            assert!(
                within(e.bytes, real, 0.25),
                "{mode:?}: estimated {} for {real}",
                e.bytes
            );
        }
    }

    #[test]
    fn jpeg_recompression_is_measured_and_odd_files_are_kept() {
        let jpeg = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/ffmpeg-420-comment.jpg"
        ))
        .unwrap();
        let exact = Options {
            mode: Mode::Exact,
            ..Options::default()
        };
        let e = estimate(&jpeg, &exact).unwrap();
        assert_eq!(e.basis, Basis::Measured);
        let real = crate::compress(&jpeg, &exact).unwrap().data.len();
        assert!(
            within(e.bytes, real, 0.02),
            "estimated {} for {real}",
            e.bytes
        );
        // Visual mode picks the smaller of the two, like the real run.
        assert!(estimate(&jpeg, &Options::default()).unwrap().bytes <= e.bytes);

        let e = estimate(b"not an image at all", &exact).unwrap();
        assert!(matches!(e.basis, Basis::Kept(_)));
        assert_eq!(e.bytes, 19);
    }
}
