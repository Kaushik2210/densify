//! HEIC decoding and conversion, on HEIC files built with ffmpeg's libx265.

use densify_core::Verification;
use densify_image::{Method, Pixels, exif::build::camera_exif, ssimulacra2};
use densify_phone::heic::{self, Options};
use densify_phone::testkit::{HeicSpec, heic as make_heic, photo};
use densify_phone::{PhoneError, heif::Heif};
use densify_video::Tools;

fn tools() -> Option<Tools> {
    let t = Tools::detect().ok();
    if t.is_none() {
        eprintln!("skipped: no ffmpeg");
    }
    t
}

fn floats(rgb: &[u8]) -> Vec<f32> {
    rgb.iter().map(|&v| f32::from(v) / 255.0).collect()
}

fn decoded_floats(px: &Pixels) -> Vec<f32> {
    if px.sixteen_bit {
        px.samples_u16()
            .iter()
            .map(|&v| f32::from(v) / 65535.0)
            .collect()
    } else {
        floats(&px.data)
    }
}

/// SSIMULACRA2 of decoded pixels against an 8-bit RGB original.
fn score(px: &Pixels, rgb: &[u8]) -> f64 {
    ssimulacra2(
        px.width,
        px.height,
        (&floats(rgb), 3),
        (&decoded_floats(px), 3),
    )
    .unwrap()
}

/// `rgb` (w x h) turned a quarter anticlockwise.
fn rotate_left(rgb: &[u8], w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgb.len());
    for y in 0..w {
        for x in 0..h {
            let (sx, sy) = (w - 1 - y, x);
            let s = (sy * w + sx) as usize * 3;
            out.extend_from_slice(&rgb[s..s + 3]);
        }
    }
    out
}

#[test]
fn tiled_heic_decodes_to_the_original_pixels_and_metadata() {
    let Some(tools) = tools() else { return };
    let rgb = photo(200, 150);
    let exif = camera_exif(6, Some("A1B2-C3"), true, false);
    let xmp = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:Description xmlns:tiff="http://ns.adobe.com/tiff/1.0/" tiff:Orientation="6"/></x:xmpmeta>"#;
    let spec = HeicSpec {
        width: 200,
        height: 150,
        exif: Some(exif),
        xmp: Some(xmp.to_vec()),
        thumbnail: true,
        ..HeicSpec::default()
    };
    let file = make_heic(&tools, &rgb, &spec);
    let h = Heif::parse(&file).unwrap();
    assert_eq!(h.grid(h.primary).unwrap().columns, 4);
    assert_eq!(heic::blocker(&file), None);

    let px = heic::decode(&tools, &file).unwrap();
    assert_eq!(
        (px.width, px.height, px.channels, px.sixteen_bit),
        (200, 150, 3, false)
    );
    assert_eq!(px.icc, None, "sRGB nclx needs no profile");
    let s = score(&px, &rgb);
    assert!(s > 85.0, "decoded tiles should match the source: {s}");
    let exif = px.exif.as_deref().unwrap();
    assert_eq!(
        densify_image::exif::orientation(exif),
        Some(1),
        "rotation lives in the pixels now"
    );
    assert_eq!(
        densify_image::exif::apple_content_identifier(exif).as_deref(),
        Some("A1B2-C3")
    );
    assert!(
        String::from_utf8_lossy(px.xmp.as_deref().unwrap()).contains(r#"tiff:Orientation="1""#)
    );
}

#[test]
fn rotation_and_mirroring_are_applied() {
    let Some(tools) = tools() else { return };
    let (w, h) = (96, 64);
    let rgb = photo(w, h);
    let spec = HeicSpec {
        width: w,
        height: h,
        tile: None,
        irot: 1,
        ..HeicSpec::default()
    };
    let px = heic::decode(&tools, &make_heic(&tools, &rgb, &spec)).unwrap();
    assert_eq!((px.width, px.height), (h, w));
    let s = score(&px, &rotate_left(&rgb, w, h));
    assert!(s > 85.0, "{s}");

    let mirrored = HeicSpec {
        irot: 0,
        imir: Some(1),
        ..spec
    };
    let px = heic::decode(&tools, &make_heic(&tools, &rgb, &mirrored)).unwrap();
    let flipped: Vec<u8> = rgb
        .chunks_exact(w as usize * 3)
        .rev()
        .flatten()
        .copied()
        .collect();
    assert!(score(&px, &flipped) > 85.0);
}

#[test]
fn ten_bit_display_p3_heic_becomes_lossy_jxl_in_p3() {
    let Some(tools) = tools() else { return };
    let rgb = photo(128, 96);
    let spec = HeicSpec {
        width: 128,
        height: 96,
        ten_bit: true,
        nclx: Some((12, 13, 1, true)),
        exif: Some(camera_exif(1, None, true, true)),
        ..HeicSpec::default()
    };
    let file = make_heic(&tools, &rgb, &spec);
    let px = heic::decode(&tools, &file).unwrap();
    assert!(px.sixteen_bit);
    assert_eq!(
        px.icc.as_deref().and_then(densify_image::icc::identify),
        Some(densify_image::icc::Space::DisplayP3)
    );
    assert!(score(&px, &rgb) > 85.0);

    let out = heic::compress(
        &tools,
        &file,
        &Options {
            strip_gps: true,
            ..Options::default()
        },
    )
    .unwrap();
    assert!(matches!(out.method, Method::Lossy { .. }));
    let Verification::Ssimulacra2 { score } = out.verification else {
        panic!()
    };
    assert!(score > 80.0, "{score}");
    assert!(!densify_image::output_has_gps(&out.data));
    assert!(
        out.notes.iter().any(|n| n.contains("location removed")),
        "{:?}",
        out.notes
    );
    let kept = heic::compress(&tools, &file, &Options::default()).unwrap();
    assert!(densify_image::output_has_gps(&kept.data));
}

#[test]
fn gain_maps_and_depth_keep_the_original() {
    let Some(tools) = tools() else { return };
    let rgb = photo(64, 64);
    for (urn, expect) in [
        ("urn:com:apple:photo:2020:aux:hdrgainmap", "HDR gain map"),
        (
            "urn:com:apple:photo:2018:aux:portraiteffectsmatte",
            "portrait matte",
        ),
        ("urn:mpeg:hevc:2015:auxid:2", "depth map"),
    ] {
        let spec = HeicSpec {
            width: 64,
            height: 64,
            tile: None,
            aux: vec![urn.into()],
            ..HeicSpec::default()
        };
        let file = make_heic(&tools, &rgb, &spec);
        let why = heic::blocker(&file).unwrap();
        assert!(why.contains(expect), "{why}");
        assert!(matches!(
            heic::decode(&tools, &file),
            Err(PhoneError::Unsupported(_))
        ));
    }
    let hdr = HeicSpec {
        width: 64,
        height: 64,
        tile: None,
        nclx: Some((9, 16, 9, true)),
        ..HeicSpec::default()
    };
    assert!(
        heic::blocker(&make_heic(&tools, &rgb, &hdr))
            .unwrap()
            .contains("HDR")
    );
}

#[test]
fn damaged_files_fail_cleanly() {
    let Some(tools) = tools() else { return };
    let rgb = photo(64, 64);
    let file = make_heic(
        &tools,
        &rgb,
        &HeicSpec {
            width: 64,
            height: 64,
            ..HeicSpec::default()
        },
    );
    for cut in [file.len() / 2, file.len() - 10, 40] {
        assert!(heic::decode(&tools, &file[..cut]).is_err());
    }
    assert!(heic::decode(&tools, b"\0\0\0\x18ftypheic\0\0\0\0mif1heic").is_err());
}

/// The file's nclx box decides how YCbCr becomes RGB, even when the HEVC
/// stream says otherwise (the stream here is always BT.709, full range). With
/// no nclx box, the stream's own description is used.
#[test]
fn the_nclx_box_overrides_the_stream() {
    let Some(tools) = tools() else { return };
    let rgb = photo(128, 96);
    let decode = |nclx| {
        let spec = HeicSpec {
            width: 128,
            height: 96,
            nclx,
            ..HeicSpec::default()
        };
        score(
            &heic::decode(&tools, &make_heic(&tools, &rgb, &spec)).unwrap(),
            &rgb,
        )
    };
    assert!(decode(Some((1, 13, 1, true))) > 90.0);
    assert!(decode(None) > 90.0, "falls back to the stream's VUI");
    assert!(
        decode(Some((1, 13, 6, true))) < 80.0,
        "BT.601 matrix applied"
    );
    assert!(
        decode(Some((1, 13, 1, false))) < 80.0,
        "limited range applied"
    );
}
