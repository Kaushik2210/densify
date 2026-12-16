//! The analyze step on real phone media: H.264 clips, a Motion Photo, a
//! Live Photo video, HEIC with and without a gain map, and Dolby Vision.
//! Needs an ffmpeg with libx264 and libx265 to make them; passes (saying so)
//! without one.

use densify_core::{Category, DolbyVisionPolicy, Mode, MotionPhotoPolicy};
use densify_phone::estimate::{Basis, Settings, duration, estimate, video};
use densify_phone::testkit;
use densify_video::Tools;

fn tools() -> Option<Tools> {
    let t = Tools::detect().ok()?;
    match t.require(Mode::Visual) {
        Ok(()) => Some(t),
        Err(e) => {
            eprintln!("skipping: {e}");
            None
        }
    }
}

fn settings(mode: Mode) -> Settings {
    Settings {
        image: densify_image::Options {
            mode,
            effort: 3,
            ..densify_image::Options::default()
        },
        motion_photo: MotionPhotoPolicy::Rebuild,
        dolby_vision: DolbyVisionPolicy::Skip,
    }
}

#[test]
fn videos_and_motion_photos_get_typical_ranges_by_codec() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let clip = testkit::phone_clip(&tools, dir.path(), 2);

    let e = estimate(&clip, &settings(Mode::Visual));
    assert_eq!((e.category, e.basis), (Category::Video, Basis::Typical));
    assert!(e.note.contains("H.264"), "{}", e.note);
    assert!(e.output.low < e.output.high && e.output.high <= clip.len() as u64);
    assert!((duration(&clip).unwrap() - 2.0).abs() < 0.1);
    // Just the moov box is enough, as the browser sends.
    let top = densify_phone::bmff::top_level(&clip).unwrap();
    let moov = top.iter().find(|b| &b.kind == b"moov").unwrap();
    let from_moov = video(
        Some(&clip[moov.range()]),
        densify_core::MediaKind::Mp4,
        clip.len() as u64,
        &settings(Mode::Visual),
    );
    assert_eq!(from_moov, e);

    let exact = estimate(&clip, &settings(Mode::Exact));
    assert!(exact.note.contains("remux"), "{}", exact.note);

    // A Motion Photo: the photo stays, the video shrinks.
    let mp = testkit::google_motion_photo(&clip, false);
    let e = estimate(&mp, &settings(Mode::Visual));
    assert_eq!(
        (e.category, e.basis),
        (Category::MotionPhoto, Basis::Typical)
    );
    let photo = (mp.len() - clip.len()) as u64;
    assert!(
        e.output.low > photo && e.output.high < mp.len() as u64,
        "{e:?}"
    );
    let keep = Settings {
        motion_photo: MotionPhotoPolicy::Keep,
        ..settings(Mode::Visual)
    };
    assert_eq!(estimate(&mp, &keep).basis, Basis::Kept);
}

#[test]
fn heic_and_dolby_vision_are_kept_with_their_reason() {
    let Some(tools) = tools() else { return };
    let rgb = vec![128u8; 160 * 120 * 3];
    let plain = testkit::heic(&tools, &rgb, &testkit::HeicSpec::default());
    let e = estimate(&plain, &settings(Mode::Visual));
    assert_eq!((e.category, e.basis), (Category::Heic, Basis::Typical));
    let e = estimate(&plain, &settings(Mode::Exact));
    assert_eq!(e.basis, Basis::Kept);

    let gain_map = testkit::heic(
        &tools,
        &rgb,
        &testkit::HeicSpec {
            aux: vec!["urn:com:apple:photo:2020:aux:hdrgainmap".into()],
            ..testkit::HeicSpec::default()
        },
    );
    let e = estimate(&gain_map, &settings(Mode::Visual));
    assert_eq!(e.basis, Basis::Kept);
    assert!(e.note.contains("gain map"), "{}", e.note);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dv.mp4");
    let ok = std::process::Command::new(&tools.ffmpeg)
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x240:r=30:d=1",
        ])
        .args([
            "-c:v",
            "libx265",
            "-pix_fmt",
            "yuv420p10le",
            "-tag:v",
            "hvc1",
        ])
        .arg(&path)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let dv = testkit::with_dovi_config(&std::fs::read(&path).unwrap(), 8, 1);
    let e = estimate(&dv, &settings(Mode::Visual));
    assert_eq!((e.category, e.basis), (Category::DolbyVision, Basis::Kept));
    let opted_in = Settings {
        dolby_vision: DolbyVisionPolicy::BaseLayer,
        ..settings(Mode::Visual)
    };
    let e = estimate(&dv, &opted_in);
    assert_eq!(e.basis, Basis::Typical);
    assert!(e.note.contains("HEVC"), "{}", e.note);
}
