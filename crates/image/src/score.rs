//! SSIMULACRA2 scoring of a decoded output against its source.

use ssimulacra2::{ColorPrimaries, Rgb, TransferCharacteristic, compute_frame_ssimulacra2};

use crate::{ImageError, Result};

/// Smallest dimension SSIMULACRA2 accepts.
pub const MIN_DIM: u32 = 8;

/// SSIMULACRA2 between two images of equal size, given as interleaved samples
/// normalised to `[0, 1]` with `channels` per pixel (gray, gray+alpha, RGB, RGBA).
/// Alpha is ignored: the score is about the colour content. 100 = identical,
/// 90+ = visually lossless at normal viewing, 70 = high quality.
pub fn ssimulacra2(
    width: u32,
    height: u32,
    source: (&[f32], u32),
    distorted: (&[f32], u32),
) -> Result<f64> {
    let a = to_rgb(width, height, source.0, source.1)?;
    let b = to_rgb(width, height, distorted.0, distorted.1)?;
    compute_frame_ssimulacra2(a, b)
        .map_err(|e| ImageError::Verification(format!("SSIMULACRA2: {e:?}")))
}

fn to_rgb(width: u32, height: u32, samples: &[f32], channels: u32) -> Result<Rgb> {
    let data: Vec<[f32; 3]> = samples
        .chunks_exact(channels as usize)
        .map(|p| match p.len() {
            1 | 2 => [p[0], p[0], p[0]],
            _ => [p[0], p[1], p[2]],
        })
        .collect();
    Rgb::new(
        data,
        width as usize,
        height as usize,
        TransferCharacteristic::SRGB,
        ColorPrimaries::BT709,
    )
    .map_err(|e| ImageError::Verification(format!("SSIMULACRA2 input: {e:?}")))
}
