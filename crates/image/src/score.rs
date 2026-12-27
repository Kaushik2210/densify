//! SSIMULACRA2 scoring of a decoded output against its source.

use ssimulacra2::compute_srgb_ssimulacra2_by_rows;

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
    let pixels = width as usize * height as usize;
    for (samples, channels) in [source, distorted] {
        if samples.len() != pixels * channels as usize {
            return Err(ImageError::Verification(
                "SSIMULACRA2: samples don't match the image size".into(),
            ));
        }
    }
    score_samples(
        width,
        height,
        (|i| source.0[i], source.1),
        (|i| distorted.0[i], distorted.1),
    )
}

/// [`ssimulacra2`] with each image's samples read by index, so neither has to
/// be copied: only a few rows are held at a time.
pub(crate) fn score_samples(
    width: u32,
    height: u32,
    source: (impl Fn(usize) -> f32, u32),
    distorted: (impl Fn(usize) -> f32, u32),
) -> Result<f64> {
    let width = width as usize;
    compute_srgb_ssimulacra2_by_rows(width, height as usize, |first, rows, a, b| {
        let pixels = first * width..(first + rows) * width;
        a.extend(pixels.clone().map(|p| rgb(&source.0, source.1, p)));
        b.extend(pixels.map(|p| rgb(&distorted.0, distorted.1, p)));
    })
    .map_err(|e| ImageError::Verification(format!("SSIMULACRA2: {e:?}")))
}

fn rgb(sample: &impl Fn(usize) -> f32, channels: u32, pixel: usize) -> [f32; 3] {
    let at = pixel * channels as usize;
    if channels < 3 {
        [sample(at); 3]
    } else {
        [sample(at), sample(at + 1), sample(at + 2)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decoded samples can fall outside 0 to 1, and black has no light at all.
    #[test]
    fn samples_at_and_past_the_ends_still_score() {
        let a: Vec<f32> = (0..64 * 64 * 3).map(|i| (i % 7) as f32 / 6.0).collect();
        let b: Vec<f32> = a.iter().map(|v| (v - 0.5) * 1.02 + 0.5).collect();
        let score = |b: &[f32]| ssimulacra2(64, 64, (&a, 3), (b, 3)).unwrap();
        assert!((score(&a) - 100.0).abs() < 1e-6);
        let off = score(&b);
        assert!(off.is_finite() && off < 100.0, "{off}");
        let black = vec![0.0; a.len()];
        let same = ssimulacra2(64, 64, (&black, 3), (&black, 3)).unwrap();
        assert!((same - 100.0).abs() < 1e-6, "{same}");
    }

    use ssimulacra2::{ColorPrimaries, Rgb, TransferCharacteristic, compute_frame_ssimulacra2};

    /// Reading by rows gives what the original whole-image version gives, for
    /// sizes around every edge: odd, under one band, and too small for all scales.
    #[test]
    fn scoring_by_rows_matches_the_whole_image_version() {
        for (w, h) in [(8, 8), (9, 33), (161, 97), (300, 64), (257, 255), (40, 700)] {
            let mut seed = 0x2545_f491_u32;
            let mut noise = || {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed % 1000) as f32 / 1000.0
            };
            let a: Vec<f32> = (0..w * h * 3)
                .map(|i| {
                    let (x, y) = (i / 3 % w, i / 3 / w);
                    let wave = ((x as f32 / 9.0).sin() * (y as f32 / 13.0).cos() + 1.0) / 2.0;
                    (wave * 0.8 + noise() * 0.2).clamp(0.0, 1.0)
                })
                .collect();
            let b: Vec<f32> = a
                .iter()
                .map(|v| (v + (noise() - 0.5) * 0.06).clamp(0.0, 1.0))
                .collect();
            let whole = |s: &[f32]| {
                Rgb::new(
                    s.as_chunks::<3>().0.to_vec(),
                    w,
                    h,
                    TransferCharacteristic::SRGB,
                    ColorPrimaries::BT709,
                )
                .unwrap()
            };
            let expected = compute_frame_ssimulacra2(whole(&a), whole(&b)).unwrap();
            let got = ssimulacra2(w as u32, h as u32, (&a, 3), (&b, 3)).unwrap();
            assert!(
                (got - expected).abs() < 1e-3,
                "{w}x{h}: {got} by rows, {expected} whole"
            );
            assert!((20.0..99.0).contains(&got), "{w}x{h}: {got}");
        }
    }
}
