//! Image compression for densify: JPEG XL encode/decode and SSIMULACRA2 scoring.
//!
//! Bytes in, bytes out: no filesystem, no threads required, so the same code runs
//! natively (CLI, server) and in the browser (`densify-wasm`).
//!
//! - **Exact mode**: JPEG → JXL lossless recompression (original bytes restorable,
//!   checked by BLAKE3); PNG/TIFF/BMP/lossless WebP → JXL lossless (decoded pixels
//!   checked identical).
//! - **Visual mode**: JXL lossy at a Butteraugli distance, scored with SSIMULACRA2.
//!   For JPEG inputs the lossless recompression is also tried and the smaller wins.

mod decode;
mod error;
mod exact;
mod exif;
mod icc;
mod jxl;
mod score;
mod visual;

pub use decode::{Pixels, decode};
pub use error::{ImageError, Result};
pub use exact::compress_exact;
pub use jxl::{RestoredJpeg, decode_jxl_rgba8, restore_jpeg};
pub use score::ssimulacra2;
pub use visual::compress_visual;

use densify_core::Verification;
use densify_core::manifest::Mode;

/// How an output was produced.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Method {
    /// JPEG bitstream recompressed losslessly; `restore_jpeg` gives back the original bytes.
    JpegRecompress,
    /// Lossless JPEG XL from decoded pixels.
    Lossless,
    /// Lossy JPEG XL at this Butteraugli distance.
    Lossy { distance: f32 },
}

/// A compressed image and the proof that it is acceptable.
#[derive(Debug, Clone)]
pub struct Compressed {
    pub data: Vec<u8>,
    pub method: Method,
    pub verification: Verification,
}

/// Encoder settings.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub mode: Mode,
    /// Butteraugli distance for visual mode (0.5 – 3.0).
    pub distance: f32,
    /// JPEG XL encoder effort, 1 (fast) – 9 (slow, smaller).
    pub effort: u8,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            mode: Mode::Visual,
            distance: 1.0,
            effort: 7,
        }
    }
}

/// Compress an image in the given mode. The result is verified but not yet
/// size-checked: callers apply [`densify_core::verify::decide`] against the input.
pub fn compress(input: &[u8], options: &Options) -> Result<Compressed> {
    match options.mode {
        Mode::Exact => compress_exact(input, options.effort),
        Mode::Visual => compress_visual(input, options.distance, options.effort),
    }
}
