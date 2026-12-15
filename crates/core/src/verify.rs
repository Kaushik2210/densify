//! Output verification. Nothing is marked done until it passes one of these checks.

use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Proof recorded for a finished output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Verification {
    /// Exact mode, byte-level: restoring the output reproduces the input exactly.
    /// `blake3` is the hash both sides share.
    BitExact { blake3: String },
    /// Exact mode, pixel-level: decoded pixels are identical (lossless image formats
    /// whose container bytes are not preserved, e.g. PNG -> JXL lossless).
    PixelExact,
    /// Visual mode for images: SSIMULACRA2 score of output against input
    /// (90+ is visually lossless; 100 is identical).
    Ssimulacra2 { score: f64 },
    /// Visual mode for video: pooled VMAF of output against input, and the target.
    Vmaf { score: f64, target: f64 },
    /// Video exact mode: container remux only, streams copied untouched.
    Remux,
    /// Phone pair (Live Photo / Motion Photo): link identifiers re-read from the
    /// outputs and found to match.
    LinkVerified { content_id: String },
}

/// Whether an output is worth keeping, given the user's minimum gain.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum Decision {
    /// Keep the output. `gain` is the fraction saved, in `(0, 1]`.
    Keep { saved_bytes: u64, gain: f64 },
    /// Return the original. `gain` may be zero or negative (output grew).
    NoGain { gain: f64 },
}

/// Decide whether `output_size` is a worthwhile improvement on `input_size`.
///
/// An output is kept only if it is strictly smaller **and** the fraction saved is at
/// least `min_gain` (e.g. `0.10` for "at least 10% smaller").
pub fn decide(input_size: u64, output_size: u64, min_gain: f64) -> Decision {
    if input_size == 0 {
        return Decision::NoGain { gain: 0.0 };
    }
    let gain = 1.0 - output_size as f64 / input_size as f64;
    // Compare in whole bytes: `1.0 - 900/1000` is 0.0999.., which would wrongly
    // reject an exact 10% saving. The tiny epsilon absorbs `input * min_gain`
    // landing a hair above an integer.
    let required = (input_size as f64 * min_gain.max(0.0) - 1e-6)
        .ceil()
        .max(0.0) as u64;
    let saved = input_size.saturating_sub(output_size);
    if output_size < input_size && saved >= required {
        Decision::Keep {
            saved_bytes: input_size - output_size,
            gain,
        }
    } else {
        Decision::NoGain { gain }
    }
}

/// Why an output of `output_size` was not kept, e.g. "the AV1 file was 2.1 MB,
/// no smaller than the original".
pub fn no_gain_reason(what: &str, input_size: u64, output_size: u64, min_gain: f64) -> String {
    let size = crate::human_bytes(output_size);
    if output_size >= input_size {
        format!("{what} was {size}, no smaller than the original")
    } else {
        let gain = 1.0 - output_size as f64 / input_size as f64;
        format!(
            "{what} was {size}, only {:.1}% smaller; the minimum is {:.0}%",
            gain * 100.0,
            min_gain * 100.0
        )
    }
}

/// BLAKE3 of a byte slice, as lowercase hex.
pub fn hash_bytes(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// BLAKE3 of anything readable, streamed in fixed-size blocks so multi-gigabyte
/// videos never sit in memory.
pub fn hash_reader(mut reader: impl Read) -> std::io::Result<String> {
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// BLAKE3 of a file on disk, streamed.
pub fn hash_file(path: &Path) -> std::io::Result<String> {
    hash_reader(std::fs::File::open(path)?)
}

/// Check that `restored` is byte-for-byte `original`, returning the proof if so.
pub fn verify_bit_exact(original: &[u8], restored: &[u8]) -> Option<Verification> {
    if original.len() != restored.len() {
        return None;
    }
    let a = hash_bytes(original);
    (a == hash_bytes(restored)).then_some(Verification::BitExact { blake3: a })
}

/// Check that two decoded images are identical: same dimensions, same channel layout,
/// same samples. `samples` may be any sample type (u8, u16, f32 bits...).
pub fn verify_pixel_exact<T: PartialEq>(
    a: (u32, u32, &[T]),
    b: (u32, u32, &[T]),
) -> Option<Verification> {
    (a.0 == b.0 && a.1 == b.1 && a.2 == b.2).then_some(Verification::PixelExact)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_gain_reasons_read_naturally() {
        assert_eq!(
            no_gain_reason("the remuxed file", 1000, 1000, 0.0),
            "the remuxed file was 1.0 KB, no smaller than the original"
        );
        assert_eq!(
            no_gain_reason("as JPEG XL it", 1000, 950, 0.10),
            "as JPEG XL it was 950 B, only 5.0% smaller; the minimum is 10%"
        );
    }

    #[test]
    fn decide_requires_strictly_smaller() {
        assert!(matches!(decide(100, 100, 0.0), Decision::NoGain { .. }));
        assert!(matches!(decide(100, 120, 0.0), Decision::NoGain { gain } if gain < 0.0));
        assert!(matches!(
            decide(100, 99, 0.0),
            Decision::Keep { saved_bytes: 1, .. }
        ));
    }

    #[test]
    fn decide_honours_min_gain() {
        // 9% saved, 10% required: keep the original.
        assert!(matches!(decide(1000, 910, 0.10), Decision::NoGain { .. }));
        // Exactly 10%: keep the output.
        assert!(matches!(
            decide(1000, 900, 0.10),
            Decision::Keep {
                saved_bytes: 100,
                ..
            }
        ));
    }

    #[test]
    fn decide_empty_input_is_no_gain() {
        assert!(matches!(decide(0, 0, 0.0), Decision::NoGain { .. }));
    }

    #[test]
    fn bit_exact_detects_any_difference() {
        let a = b"the quick brown fox".to_vec();
        let mut b = a.clone();
        assert!(matches!(
            verify_bit_exact(&a, &b),
            Some(Verification::BitExact { .. })
        ));
        b[3] ^= 1;
        assert_eq!(verify_bit_exact(&a, &b), None);
        assert_eq!(verify_bit_exact(&a, &a[..5]), None);
    }

    #[test]
    fn pixel_exact_checks_dimensions_too() {
        let px = [1u16, 2, 3, 4];
        assert!(verify_pixel_exact((2, 2, &px[..]), (2, 2, &px[..])).is_some());
        assert!(verify_pixel_exact((4, 1, &px[..]), (2, 2, &px[..])).is_none());
        assert!(verify_pixel_exact((2, 2, &px[..]), (2, 2, &[1u16, 2, 3, 5][..])).is_none());
    }

    #[test]
    fn streamed_hash_matches_one_shot() {
        let data: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        assert_eq!(hash_reader(&data[..]).unwrap(), hash_bytes(&data));
    }
}
