//! Browser bindings for densify-image. Runs inside a Web Worker: images are
//! compressed on the user's device and never uploaded.
//!
//! Sizes cross the boundary as `f64` (exact up to 2^53 bytes) to avoid BigInt.

use densify_core::manifest::Mode;
use densify_core::{Category, MediaKind, Verification};
use densify_image::{ImageError, Method, Options};
use wasm_bindgen::prelude::*;

/// Get this much memory now, for the work that follows. The allocator otherwise
/// grows it 64 KB at a time, which Chrome on Windows is slow at: that took most
/// of the time on a large photo. Without that much to be had, nothing changes.
#[wasm_bindgen]
pub fn reserve(bytes: f64) {
    // One allocation can't pass 2 GB. Freed together, the blocks become one.
    const BLOCK: usize = 1 << 30;
    let mut left = bytes as usize;
    let mut blocks = Vec::with_capacity(4);
    while left > 0 {
        let mut block = Vec::<u8>::new();
        if block.try_reserve_exact(left.min(BLOCK)).is_err() {
            break;
        }
        blocks.push(block);
        left = left.saturating_sub(BLOCK);
    }
    std::hint::black_box(&mut blocks);
}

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
/// to visual mode; `effort` is 1 (fast) – 9 (smallest); `strip_gps` removes
/// locations from the output's metadata.
#[wasm_bindgen]
pub fn compress(input: &[u8], exact: bool, distance: f32, effort: u8, strip_gps: bool) -> Outcome {
    let options = Options {
        mode: if exact { Mode::Exact } else { Mode::Visual },
        distance: distance.clamp(0.5, 3.0),
        effort: effort.clamp(1, 9),
        strip_gps,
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

fn category_name(c: Category) -> &'static str {
    match c {
        Category::Photo => "photo",
        Category::Heic => "heic",
        Category::Video => "video",
        Category::DolbyVision => "dolby-vision",
        Category::LivePhoto => "live-photo",
        Category::MotionPhoto => "motion-photo",
        Category::Jxl => "jxl",
        Category::Unsupported => "unsupported",
    }
}

/// Category of a file from its first bytes alone: `"photo"`, `"heic"`,
/// `"video"`, `"jxl"` or `"unsupported"`. Use [`classify`] when the whole
/// file is at hand: a Motion Photo looks like any JPEG at the start.
#[wasm_bindgen(js_name = detectCategory)]
pub fn detect_category(head: &[u8]) -> String {
    category_name(MediaKind::detect(head).category()).into()
}

/// Category of a whole file: also `"motion-photo"` (a photo with its video
/// inside, which must not be compressed as a plain photo) and
/// `"dolby-vision"`.
#[wasm_bindgen]
pub fn classify(data: &[u8]) -> String {
    category_name(densify_phone::classify::classify(data).1).into()
}

/// The Live Photo identifier of a still (HEIC, JPEG) or its video (MOV), if
/// it has one.
#[wasm_bindgen(js_name = contentIdentifier)]
pub fn content_identifier(data: &[u8]) -> Option<String> {
    match MediaKind::detect(&data[..data.len().min(densify_core::kind::SNIFF_LEN)]) {
        MediaKind::Jpeg | MediaKind::Heic => densify_phone::live::still_identifier(data),
        MediaKind::Mov | MediaKind::Mp4 => densify_phone::live::video_identifier(data),
        _ => None,
    }
}

/// Pair Live Photo stills with their videos: by identifier, then by the
/// same name in the same folder. `videos[i]` is 1 for a video, `ids[i]` empty
/// when a file has no identifier. Returns `[still, video, still, video, ...]`
/// as indexes into the lists.
#[wasm_bindgen(js_name = pairLivePhotos)]
pub fn pair_live_photos(names: Vec<String>, videos: Vec<u8>, ids: Vec<String>) -> Vec<u32> {
    use densify_phone::live::{Candidate, Role, pair};
    let candidates: Vec<Candidate> = names
        .into_iter()
        .zip(videos)
        .zip(ids)
        .map(|((name, video), id)| Candidate {
            name,
            role: if video == 1 { Role::Video } else { Role::Still },
            content_id: (!id.is_empty()).then_some(id),
        })
        .collect();
    pair(&candidates)
        .into_iter()
        .flat_map(|p| [p.still as u32, p.video as u32])
        .collect()
}

/// The analyze step's estimate for one file.
#[wasm_bindgen]
pub struct Estimate {
    category: &'static str,
    low: f64,
    high: f64,
    basis: &'static str,
    note: String,
}

#[wasm_bindgen]
impl Estimate {
    /// As [`classify`] names it.
    #[wasm_bindgen(getter)]
    pub fn category(&self) -> String {
        self.category.into()
    }

    /// Expected output size, lowest.
    #[wasm_bindgen(getter)]
    pub fn low(&self) -> f64 {
        self.low
    }

    /// Expected output size, highest (equal to `low` unless it's a typical range).
    #[wasm_bindgen(getter)]
    pub fn high(&self) -> f64 {
        self.high
    }

    /// `"measured"`, `"sampled"`, `"typical"` or `"kept"`.
    #[wasm_bindgen(getter)]
    pub fn basis(&self) -> String {
        self.basis.into()
    }

    /// What the estimate rests on, or why the file would be kept.
    #[wasm_bindgen(getter)]
    pub fn note(&self) -> String {
        self.note.clone()
    }
}

fn estimate_settings(
    exact: bool,
    distance: f32,
    effort: u8,
    motion_split: bool,
    dolby_vision_base_layer: bool,
) -> densify_phone::estimate::Settings {
    use densify_core::{DolbyVisionPolicy, MotionPhotoPolicy};
    densify_phone::estimate::Settings {
        image: Options {
            mode: if exact { Mode::Exact } else { Mode::Visual },
            distance: distance.clamp(0.5, 3.0),
            effort: effort.clamp(1, 9),
            strip_gps: false,
        },
        motion_photo: if motion_split {
            MotionPhotoPolicy::Split
        } else {
            MotionPhotoPolicy::Rebuild
        },
        dolby_vision: if dolby_vision_base_layer {
            DolbyVisionPolicy::BaseLayer
        } else {
            DolbyVisionPolicy::Skip
        },
    }
}

fn to_js(e: densify_phone::estimate::FileEstimate) -> Estimate {
    Estimate {
        category: category_name(e.category),
        low: e.output.low as f64,
        high: e.output.high as f64,
        basis: e.basis.as_str(),
        note: e.note,
    }
}

/// Estimate a whole file (photos, HEIC, Motion Photos, short videos) before
/// processing it: photos are measured on samples, the rest gets typical ranges.
#[wasm_bindgen]
pub fn estimate(
    data: &[u8],
    exact: bool,
    distance: f32,
    effort: u8,
    motion_split: bool,
    dolby_vision_base_layer: bool,
) -> Estimate {
    let s = estimate_settings(
        exact,
        distance,
        effort,
        motion_split,
        dolby_vision_base_layer,
    );
    to_js(densify_phone::estimate::estimate(data, &s))
}

/// Estimate a video from its `moov` box (empty when it has none, as with
/// Matroska), its first bytes and its size: large videos are never read whole.
#[wasm_bindgen(js_name = estimateVideo)]
pub fn estimate_video(
    moov: &[u8],
    head: &[u8],
    size: f64,
    exact: bool,
    dolby_vision_base_layer: bool,
) -> Estimate {
    let s = estimate_settings(exact, 1.0, 1, false, dolby_vision_base_layer);
    let kind = MediaKind::detect(head);
    let moov = (!moov.is_empty()).then_some(moov);
    to_js(densify_phone::estimate::video(moov, kind, size as u64, &s))
}

/// A video's length in seconds from its `moov` box, if it says.
#[wasm_bindgen(js_name = videoDuration)]
pub fn video_duration(moov: &[u8]) -> Option<f64> {
    densify_phone::estimate::duration(moov)
}

/// The Live Photo identifier in a MOV's `moov` box, if it has one.
#[wasm_bindgen(js_name = movIdentifier)]
pub fn mov_identifier(moov: &[u8]) -> Option<String> {
    densify_phone::live::video_identifier(moov)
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

/// Decode a `.jxl` to sRGB RGBA for previews (browsers can't display JXL
/// natively), matching how a canvas shows the original next to it.
#[wasm_bindgen(js_name = decodePreview)]
pub fn decode_preview(jxl: &[u8]) -> Result<Preview, JsError> {
    let (width, height, rgba) =
        densify_image::preview::jxl_srgb_rgba8(jxl).map_err(|e| JsError::new(&e.to_string()))?;
    Ok(Preview {
        width,
        height,
        rgba,
    })
}
