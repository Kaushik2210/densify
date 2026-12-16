//! PNG previews for before/after comparisons, made where the browser can't
//! show the files themselves (HEIC outside Safari). Both sides come out in
//! the same colour space and size, so a slider can line them up.

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder, RgbaImage, imageops};

use crate::decode::Pixels;
use crate::icc::{Space, identify};
use crate::jxl::decode_f32_in;
use crate::{ImageError, Result};

/// The longest side of a preview; bigger images are scaled down.
pub const PREVIEW_MAX: u32 = 4096;

/// PNGs of `before` (decoded pixels, orientation applied) and of `after`, a
/// JPEG XL made from it.
pub fn png_pair(before: &Pixels, after_jxl: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    let space = match before.icc.as_deref() {
        None => Space::Srgb,
        Some(icc) => identify(icc).ok_or_else(|| {
            ImageError::Unsupported(
                "no preview: its colour profile isn't sRGB or Display P3".into(),
            )
        })?,
    };
    let b = rgba_of_pixels(before);
    let a = decode_f32_in(after_jxl, space)?;
    let a = rgba_of_f32(a.width, a.height, a.channels, &a.samples)?;
    if a.dimensions() != b.dimensions() {
        return Err(ImageError::Unsupported(format!(
            "no preview: the sides differ in size ({:?} and {:?})",
            b.dimensions(),
            a.dimensions()
        )));
    }
    // Display P3 previews carry the original's profile; sRGB needs none.
    let icc = (space == Space::DisplayP3)
        .then_some(before.icc.as_deref())
        .flatten();
    Ok((png(&fit(b), icc)?, png(&fit(a), icc)?))
}

/// A JPEG XL as 8-bit sRGB RGBA, as a browser canvas shows its other images
/// (colours outside sRGB are clipped). Falls back to the file's own colour
/// space when it can't be converted (an ICC profile with no named space).
pub fn jxl_srgb_rgba8(jxl: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    match decode_f32_in(jxl, Space::Srgb) {
        Ok(d) => {
            let img = rgba_of_f32(d.width, d.height, d.channels, &d.samples)?;
            Ok((d.width, d.height, img.into_raw()))
        }
        Err(_) => crate::decode_jxl_rgba8(jxl),
    }
}

fn fit(img: RgbaImage) -> RgbaImage {
    let (w, h) = img.dimensions();
    let long = w.max(h);
    if long <= PREVIEW_MAX {
        return img;
    }
    let scale = f64::from(PREVIEW_MAX) / f64::from(long);
    let (nw, nh) = (
        ((f64::from(w) * scale).round() as u32).max(1),
        ((f64::from(h) * scale).round() as u32).max(1),
    );
    imageops::resize(&img, nw, nh, imageops::FilterType::Triangle)
}

fn rgba_of_pixels(px: &Pixels) -> RgbaImage {
    let samples: Vec<u8> = if px.sixteen_bit {
        px.data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| (u32::from(u16::from_ne_bytes(*c)) * 255 / 65535) as u8)
            .collect()
    } else {
        px.data.clone()
    };
    expand(px.width, px.height, usize::from(px.channels), &samples)
}

fn rgba_of_f32(width: u32, height: u32, channels: u32, samples: &[f32]) -> Result<RgbaImage> {
    if !(1..=4).contains(&channels) {
        return Err(ImageError::Unsupported(format!(
            "no preview for {channels} channels"
        )));
    }
    let bytes: Vec<u8> = samples
        .iter()
        .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
        .collect();
    Ok(expand(width, height, channels as usize, &bytes))
}

/// Gray, gray+alpha, RGB or RGBA samples to RGBA.
fn expand(width: u32, height: u32, channels: usize, s: &[u8]) -> RgbaImage {
    let mut out = Vec::with_capacity(width as usize * height as usize * 4);
    for p in s.chunks_exact(channels) {
        out.extend_from_slice(&match *p {
            [g] => [g, g, g, 255],
            [g, a] => [g, g, g, a],
            [r, g, b] => [r, g, b, 255],
            [r, g, b, a] => [r, g, b, a],
            _ => [0, 0, 0, 255],
        });
    }
    RgbaImage::from_raw(width, height, out).unwrap_or_default()
}

fn png(img: &RgbaImage, icc: Option<&[u8]>) -> Result<Vec<u8>> {
    let opaque = img.pixels().all(|p| p.0[3] == 255);
    let mut out = Vec::new();
    let mut enc =
        PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive);
    if let Some(icc) = icc {
        enc.set_icc_profile(icc.to_vec())
            .map_err(|e| ImageError::Encode(e.to_string()))?;
    }
    let (w, h) = img.dimensions();
    let written = if opaque {
        let rgb: Vec<u8> = img
            .as_raw()
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect();
        enc.write_image(&rgb, w, h, ExtendedColorType::Rgb8)
    } else {
        enc.write_image(img.as_raw(), w, h, ExtendedColorType::Rgba8)
    };
    written.map_err(|e| ImageError::Encode(e.to_string()))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_photo_and_its_jpeg_xl_preview_line_up() {
        let png_in = {
            let img =
                image::RgbImage::from_fn(64, 48, |x, y| image::Rgb([x as u8 * 4, y as u8 * 5, 90]));
            let mut v = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut v), image::ImageFormat::Png)
                .unwrap();
            v
        };
        let jxl = crate::compress(&png_in, &crate::Options::default())
            .unwrap()
            .data;
        let px = crate::decode(&png_in, false).unwrap();
        let (before, after) = png_pair(&px, &jxl).unwrap();
        let b = image::load_from_memory(&before).unwrap().to_rgb8();
        let a = image::load_from_memory(&after).unwrap().to_rgb8();
        assert_eq!(b.dimensions(), (64, 48));
        assert_eq!(a.dimensions(), (64, 48));
        assert_eq!(b.get_pixel(10, 10), &image::Rgb([40, 50, 90]));
        let close = a
            .pixels()
            .zip(b.pixels())
            .all(|(p, q)| p.0.iter().zip(q.0).all(|(x, y)| x.abs_diff(y) <= 12));
        assert!(close, "the preview drifted from the original");
    }
}
