//! Round-trip tests. Fixtures are generated here so the repo carries no binaries.

use std::io::Cursor;

use densify_core::Verification;
use densify_image::{ImageError, Method, compress_exact, compress_visual, restore_jpeg};
use image::{ExtendedColorType, ImageEncoder};

const EFFORT: u8 = 3; // fast: correctness, not ratio, is under test

/// Deterministic photo-like content: smooth gradients plus fine noise.
fn photo_rgb(w: u32, h: u32) -> Vec<u8> {
    let mut seed = 0x2545_f491u32;
    let mut out = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let n = (seed % 17) as i32 - 8;
            let r = (x * 255 / w) as i32 + n;
            let g = (y * 255 / h) as i32 - n;
            let b = (((x + y) * 128 / (w + h)) as i32 + 64) + n / 2;
            out.extend([r, g, b].map(|v| v.clamp(0, 255) as u8));
        }
    }
    out
}

fn encode(f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut buf = Vec::new();
    f(&mut buf);
    buf
}

fn jpeg(w: u32, h: u32) -> Vec<u8> {
    encode(|b| {
        image::codecs::jpeg::JpegEncoder::new_with_quality(b, 90)
            .write_image(&photo_rgb(w, h), w, h, ExtendedColorType::Rgb8)
            .unwrap()
    })
}

fn png(data: &[u8], w: u32, h: u32, ty: ExtendedColorType) -> Vec<u8> {
    encode(|b| {
        image::codecs::png::PngEncoder::new(Cursor::new(b))
            .write_image(data, w, h, ty)
            .unwrap()
    })
}

/// Splice an APP1/EXIF segment holding only an orientation tag after the SOI marker.
fn with_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
    let mut tiff = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01".to_vec();
    tiff.extend_from_slice(&orientation.to_be_bytes());
    tiff.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend(tiff);
    let mut out = jpeg[..2].to_vec();
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
    out.extend(app1);
    out.extend_from_slice(&jpeg[2..]);
    out
}

fn decoded_dims(jxl: &[u8]) -> (u32, u32) {
    let (w, h, _) = densify_image::decode_jxl_rgba8(jxl).unwrap();
    (w, h)
}

#[test]
fn exact_jpeg_restores_byte_identical_and_is_smaller() {
    let input = jpeg(320, 240);
    let out = compress_exact(&input, EFFORT, false).unwrap();
    assert_eq!(out.method, Method::JpegRecompress);
    assert!(matches!(out.verification, Verification::BitExact { .. }));
    assert!(
        out.data.len() < input.len(),
        "{} !< {}",
        out.data.len(),
        input.len()
    );
    assert_eq!(restore_jpeg(&out.data).unwrap().bytes, input);
}

#[test]
fn exact_lossless_formats_are_pixel_identical() {
    let (w, h) = (64, 48);
    let rgb = photo_rgb(w, h);
    let rgba: Vec<u8> = rgb
        .chunks(3)
        .flat_map(|p| [p[0], p[1], p[2], p[0] ^ p[1]])
        .collect();
    let gray: Vec<u8> = rgb.chunks(3).map(|p| p[1]).collect();
    let rgb16: Vec<u8> = rgb
        .iter()
        .flat_map(|&v| ((u16::from(v) * 257) ^ 3).to_be_bytes())
        .collect();

    let inputs = [
        ("png rgb8", png(&rgb, w, h, ExtendedColorType::Rgb8)),
        ("png rgba8", png(&rgba, w, h, ExtendedColorType::Rgba8)),
        ("png gray8", png(&gray, w, h, ExtendedColorType::L8)),
        ("png rgb16", png(&rgb16, w, h, ExtendedColorType::Rgb16)),
        (
            "bmp",
            encode(|b| {
                image::codecs::bmp::BmpEncoder::new(b)
                    .write_image(&rgb, w, h, ExtendedColorType::Rgb8)
                    .unwrap()
            }),
        ),
        (
            "tiff",
            encode(|b| {
                image::codecs::tiff::TiffEncoder::new(Cursor::new(b))
                    .write_image(&rgb, w, h, ExtendedColorType::Rgb8)
                    .unwrap()
            }),
        ),
        (
            "webp lossless",
            encode(|b| {
                image::codecs::webp::WebPEncoder::new_lossless(b)
                    .write_image(&rgba, w, h, ExtendedColorType::Rgba8)
                    .unwrap()
            }),
        ),
    ];
    for (name, input) in inputs {
        let out = compress_exact(&input, EFFORT, false).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(out.method, Method::Lossless, "{name}");
        assert_eq!(out.verification, Verification::PixelExact, "{name}");
    }
}

#[test]
fn exact_refuses_what_it_cannot_guarantee() {
    let rotated = with_orientation(&jpeg(64, 32), 6);
    assert!(matches!(
        compress_exact(&rotated, EFFORT, false),
        Err(ImageError::Unsupported(_))
    ));

    let mut lossy_webp = b"RIFF\0\0\0\0WEBPVP8 ".to_vec();
    lossy_webp.extend_from_slice(&[0; 16]);
    assert!(matches!(
        compress_exact(&lossy_webp, EFFORT, false),
        Err(ImageError::Unsupported(_))
    ));

    assert!(matches!(
        compress_exact(b"not an image", EFFORT, false),
        Err(ImageError::Unsupported(_))
    ));
}

#[test]
fn visual_photo_scores_well_and_distance_trades_size() {
    let (w, h) = (256, 192);
    let input = png(&photo_rgb(w, h), w, h, ExtendedColorType::Rgb8);
    let fine = compress_visual(&input, 0.5, EFFORT, false).unwrap();
    let coarse = compress_visual(&input, 3.0, EFFORT, false).unwrap();
    assert!(
        matches!(fine.method, Method::Lossy { .. }),
        "{:?}",
        fine.method
    );
    let Verification::Ssimulacra2 { score } = fine.verification else {
        panic!("expected a SSIMULACRA2 score, got {:?}", fine.verification)
    };
    assert!(score > 80.0, "distance 0.5 scored only {score}");
    assert!(coarse.data.len() < fine.data.len());
    assert!(fine.data.len() < input.len());
}

#[test]
fn visual_jpeg_takes_the_smaller_of_lossy_and_recompressed() {
    let input = jpeg(256, 192);
    let lossy_only_floor = compress_visual(&input, 3.0, EFFORT, false).unwrap();
    let recompressed = compress_exact(&input, EFFORT, false).unwrap();
    assert!(lossy_only_floor.data.len() <= recompressed.data.len());
}

#[test]
fn visual_rotates_pixels_upright_for_exif_orientation() {
    let input = with_orientation(&jpeg(64, 32), 6); // 90° clockwise
    let out = compress_visual(&input, 1.0, EFFORT, false).unwrap();
    assert!(matches!(out.method, Method::Lossy { .. }));
    assert_eq!(decoded_dims(&out.data), (32, 64));
}

#[test]
fn visual_prefers_lossless_for_graphics_and_tiny_images() {
    // Flat-colour "screenshot": lossless JXL beats lossy here.
    let (w, h) = (128, 96);
    let flat: Vec<u8> = (0..w * h)
        .flat_map(|i| {
            if (i % w) < w / 2 {
                [20, 120, 220]
            } else {
                [250, 250, 250]
            }
        })
        .collect();
    let out = compress_visual(
        &png(&flat, w, h, ExtendedColorType::Rgb8),
        1.0,
        EFFORT,
        false,
    )
    .unwrap();
    assert_eq!(out.method, Method::Lossless);

    let tiny = png(&photo_rgb(4, 4), 4, 4, ExtendedColorType::Rgb8);
    let out = compress_visual(&tiny, 1.0, EFFORT, false).unwrap();
    assert_eq!(out.verification, Verification::PixelExact);
}

#[test]
fn restore_rejects_jxl_not_made_from_jpeg() {
    let (w, h) = (32, 32);
    let input = png(&photo_rgb(w, h), w, h, ExtendedColorType::Rgb8);
    let out = compress_exact(&input, EFFORT, false).unwrap();
    assert!(matches!(
        restore_jpeg(&out.data),
        Err(ImageError::Unsupported(_))
    ));
}

/// A structurally valid ICC v2 display profile whose description is `desc`.
fn icc_profile(desc: &str) -> Vec<u8> {
    let mut tag = b"desc\0\0\0\0".to_vec();
    tag.extend_from_slice(&((desc.len() + 1) as u32).to_be_bytes());
    tag.extend_from_slice(desc.as_bytes());
    tag.push(0);
    tag.resize(tag.len() + 79, 0); // unicode + scriptcode sections, empty
    while !tag.len().is_multiple_of(4) {
        tag.push(0);
    }
    let tag_off = 128 + 4 + 12;
    let size = tag_off + tag.len();
    let mut icc = vec![0u8; 128];
    icc[0..4].copy_from_slice(&(size as u32).to_be_bytes());
    icc[8..12].copy_from_slice(&[2, 0x10, 0, 0]);
    icc[12..16].copy_from_slice(b"mntr");
    icc[16..20].copy_from_slice(b"RGB ");
    icc[20..24].copy_from_slice(b"XYZ ");
    icc[36..40].copy_from_slice(b"acsp");
    icc.extend_from_slice(&1u32.to_be_bytes());
    icc.extend_from_slice(b"desc");
    icc.extend_from_slice(&(tag_off as u32).to_be_bytes());
    icc.extend_from_slice(&(tag.len() as u32).to_be_bytes());
    icc.extend(tag);
    icc
}

#[test]
fn visual_never_goes_lossy_on_profiles_it_cannot_identify() {
    let (w, h) = (128, 96);
    let rgb = photo_rgb(w, h);
    let input = encode(|b| {
        let mut enc = image::codecs::png::PngEncoder::new(Cursor::new(b));
        enc.set_icc_profile(icc_profile("Display P3")).unwrap();
        enc.write_image(&rgb, w, h, ExtendedColorType::Rgb8)
            .unwrap();
    });
    match compress_visual(&input, 1.0, EFFORT, false) {
        Ok(out) => assert_eq!(out.method, Method::Lossless),
        Err(e) => assert!(
            matches!(e, ImageError::Unsupported(_) | ImageError::Encode(_)),
            "{e}"
        ),
    }
}

#[test]
fn visual_output_keeps_exif() {
    let input = with_orientation(&jpeg(96, 64), 1);
    let out = compress_visual(&input, 2.0, EFFORT, false).unwrap();
    assert!(
        out.data.windows(4).any(|w| w == b"Exif"),
        "no Exif box in {:?} output",
        out.method
    );
}

/// Regression: jxl-oxide rebuilds COM segments with a doubled 0xFE byte. This
/// ffmpeg JPEG (4:2:0, "Lavc" comment) must still round-trip, via zenjxl.
#[test]
fn exact_jpeg_with_comment_segment_restores_byte_identical() {
    let input = include_bytes!("fixtures/ffmpeg-420-comment.jpg");
    assert!(
        input.windows(2).any(|w| w == [0xFF, 0xFE]),
        "fixture lost its COM segment"
    );
    let out = compress_exact(input, EFFORT, false).unwrap();
    assert_eq!(restore_jpeg(&out.data).unwrap().bytes, input);
}

/// Regression: multi-group JPEG with a COM segment. jxl-oxide fails on the COM,
/// threaded zenjxl on the groups; single-threaded zenjxl must rebuild it.
#[test]
fn exact_multi_group_jpeg_with_comment_round_trips() {
    let plain = jpeg(320, 240);
    let comment = b"written by a camera";
    let mut input = plain[..2].to_vec();
    input.extend_from_slice(&[0xFF, 0xFE]);
    input.extend_from_slice(&((comment.len() + 2) as u16).to_be_bytes());
    input.extend_from_slice(comment);
    input.extend_from_slice(&plain[2..]);
    let out = compress_exact(&input, EFFORT, false).unwrap();
    assert_eq!(restore_jpeg(&out.data).unwrap().bytes, input);
}

/// Regression: jxl-oxide failed to decode some valid multi-group lossless files.
#[test]
fn exact_lossless_spanning_many_groups() {
    let (w, h) = (600, 300); // > 256 px in both directions: several groups
    let input = png(&photo_rgb(w, h), w, h, ExtendedColorType::Rgb8);
    for effort in [3, 7] {
        let out = compress_exact(&input, effort, false)
            .unwrap_or_else(|e| panic!("effort {effort}: {e}"));
        assert_eq!(out.verification, Verification::PixelExact);
    }
}

#[test]
fn restore_refuses_when_recorded_hash_does_not_match() {
    let input = jpeg(64, 48);
    let mut out = compress_exact(&input, EFFORT, false).unwrap().data;
    let at = out
        .windows(7)
        .position(|w| w == b"blake3:")
        .expect("hash box present")
        + 7;
    out[at] = if out[at] == b'0' { b'1' } else { b'0' };
    assert!(matches!(
        restore_jpeg(&out),
        Err(ImageError::Verification(_))
    ));
}
