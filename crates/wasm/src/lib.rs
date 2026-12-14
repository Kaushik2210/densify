//! Browser bindings for densify-image. Runs inside a Web Worker: images are
//! compressed on the user's device and never uploaded.
//!
//! Sizes cross the boundary as `f64` (exact up to 2^53 bytes) to avoid BigInt.

use densify_core::manifest::Mode;
use densify_core::{Category, MediaKind, Verification};
use densify_image::{ImageError, Method, Options};
use wasm_bindgen::prelude::*;

/// Result of compressing one image.
#[wasm_bindgen]
pub struct Outcome {
    status: &'static str,
    reason: String,
    data: Vec<u8>,
    method: &'static str,
    verification: &'static str,
    score: Option<f64>,
}

#[wasm_bindgen]
impl Outcome {
    /// `"done"` (output verified), `"skipped"` (input kept on purpose) or
    /// `"failed"` (input kept because something went wrong).
    #[wasm_bindgen(getter)]
    pub fn status(&self) -> String {
        self.status.into()
    }

    /// Why the input was skipped or failed; empty when done.
    #[wasm_bindgen(getter)]
    pub fn reason(&self) -> String {
        self.reason.clone()
    }

    /// Moves the compressed bytes out (empty unless done). Call once.
    #[wasm_bindgen(js_name = takeData)]
    pub fn take_data(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.data)
    }

    /// `"jpeg-recompress"`, `"lossless"` or `"lossy"`.
    #[wasm_bindgen(getter)]
    pub fn method(&self) -> String {
        self.method.into()
    }

    /// `"bit-exact"`, `"pixel-exact"` or `"ssimulacra2"`.
    #[wasm_bindgen(getter)]
    pub fn verification(&self) -> String {
        self.verification.into()
    }

    /// SSIMULACRA2 score for lossy outputs.
    #[wasm_bindgen(getter)]
    pub fn score(&self) -> Option<f64> {
        self.score
    }
}

fn not_done(status: &'static str, reason: String) -> Outcome {
    Outcome {
        status,
        reason,
        data: Vec::new(),
        method: "",
        verification: "",
        score: None,
    }
}

/// Compress an image. `exact` selects exact mode; `distance` (0.5–3.0) applies
/// to visual mode; `effort` is 1 (fast) – 9 (smallest).
#[wasm_bindgen]
pub fn compress(input: &[u8], exact: bool, distance: f32, effort: u8) -> Outcome {
    let options = Options {
        mode: if exact { Mode::Exact } else { Mode::Visual },
        distance: distance.clamp(0.5, 3.0),
        effort: effort.clamp(1, 9),
    };
    match densify_image::compress(input, &options) {
        Ok(c) => {
            let (verification, score) = match c.verification {
                Verification::BitExact { .. } => ("bit-exact", None),
                Verification::PixelExact => ("pixel-exact", None),
                Verification::Ssimulacra2 { score } => ("ssimulacra2", Some(score)),
                _ => ("other", None),
            };
            Outcome {
                status: "done",
                reason: String::new(),
                data: c.data,
                method: match c.method {
                    Method::JpegRecompress => "jpeg-recompress",
                    Method::Lossless => "lossless",
                    Method::Lossy { .. } => "lossy",
                },
                verification,
                score,
            }
        }
        Err(ImageError::Unsupported(reason)) => not_done("skipped", reason),
        Err(e) => not_done("failed", e.to_string()),
    }
}

/// Whether an output is worth keeping (strictly smaller and at least `min_gain`
/// fraction saved), using densify-core's rule.
#[wasm_bindgen(js_name = isWorthKeeping)]
pub fn is_worth_keeping(input_size: f64, output_size: f64, min_gain: f64) -> bool {
    matches!(
        densify_core::verify::decide(input_size as u64, output_size as u64, min_gain),
        densify_core::verify::Decision::Keep { .. }
    )
}

/// Category of a file from its first bytes: `"photo"`, `"heic"`, `"video"`,
/// `"jxl"` or `"unsupported"`. Phone-specific categories come later.
#[wasm_bindgen(js_name = detectCategory)]
pub fn detect_category(head: &[u8]) -> String {
    match MediaKind::detect(head).category() {
        Category::Photo => "photo",
        Category::Heic => "heic",
        Category::Video | Category::DolbyVision => "video",
        Category::LivePhoto => "live-photo",
        Category::MotionPhoto => "motion-photo",
        Category::Jxl => "jxl",
        Category::Unsupported => "unsupported",
    }
    .into()
}

/// A JPEG rebuilt from an exact-mode `.jxl`.
#[wasm_bindgen]
pub struct Restored {
    bytes: Vec<u8>,
    hash_verified: bool,
}

#[wasm_bindgen]
impl Restored {
    #[wasm_bindgen(js_name = takeBytes)]
    pub fn take_bytes(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bytes)
    }

    /// True when the bytes match the BLAKE3 recorded at compression time.
    #[wasm_bindgen(getter, js_name = hashVerified)]
    pub fn hash_verified(&self) -> bool {
        self.hash_verified
    }
}

/// Rebuild the original JPEG from an exact-mode `.jxl`.
#[wasm_bindgen(js_name = restoreJpeg)]
pub fn restore_jpeg(jxl: &[u8]) -> Result<Restored, JsError> {
    let r = densify_image::restore_jpeg(jxl).map_err(|e| JsError::new(&e.to_string()))?;
    Ok(Restored {
        bytes: r.bytes,
        hash_verified: r.hash_verified,
    })
}

/// 8-bit RGBA pixels for showing a `.jxl` on a canvas.
#[wasm_bindgen]
pub struct Preview {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

#[wasm_bindgen]
impl Preview {
    #[wasm_bindgen(getter)]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[wasm_bindgen(getter)]
    pub fn height(&self) -> u32 {
        self.height
    }

    #[wasm_bindgen(js_name = takeRgba)]
    pub fn take_rgba(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.rgba)
    }
}

/// Decode a `.jxl` to RGBA for previews (browsers can't display JXL natively).
#[wasm_bindgen(js_name = decodePreview)]
pub fn decode_preview(jxl: &[u8]) -> Result<Preview, JsError> {
    let (width, height, rgba) =
        densify_image::decode_jxl_rgba8(jxl).map_err(|e| JsError::new(&e.to_string()))?;
    Ok(Preview {
        width,
        height,
        rgba,
    })
}
