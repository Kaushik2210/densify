//! Motion Photos end to end: real H.264 clips inside synthetic Google and
//! Samsung Motion Photos, re-encoded with densify's video pipeline. Needs an
//! ffmpeg with libx264, libsvtav1 and libvmaf; passes (saying so) without one.

use std::process::Command;

use densify_core::{Mode, Verification};
use densify_phone::motion::MotionPhoto;
use densify_phone::motion_job::{MotionOutcome, Policy, process};
use densify_phone::testkit;
use densify_phone::video::VideoSettings;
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

fn settings(mode: Mode) -> (densify_image::Options, VideoSettings) {
    let image = densify_image::Options {
        mode,
        ..densify_image::Options::default()
    };
    let video = VideoSettings {
        mode,
        options: densify_video::Options {
            preset: 12,
            ..Default::default()
        },
        plan: densify_video::PlanOptions::default(),
    };
    (image, video)
}

fn video_codec(tools: &Tools, bytes: &[u8], dir: &std::path::Path) -> String {
    let path = dir.join("probe.mp4");
    std::fs::write(&path, bytes).unwrap();
    let out = Command::new(&tools.ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name",
            "-of",
            "csv=p=0",
        ])
        .arg(&path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn google_motion_photo_is_rebuilt_with_av1_video_and_the_same_photo() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let clip = testkit::phone_clip(&tools, dir.path(), 2);
    let file = testkit::google_motion_photo(&clip, false);
    let (image, video) = settings(Mode::Visual);
    let work = dir.path().join("work");
    let out = process(
        &tools,
        &file,
        Policy::Rebuild,
        &image,
        &video,
        &work,
        &mut |_| {},
    )
    .unwrap();
    let MotionOutcome::Rebuilt {
        data,
        verification,
        notes,
    } = out
    else {
        panic!("not rebuilt: {out:?}");
    };
    assert!(
        matches!(verification, Verification::Vmaf { score, .. } if score >= 90.0),
        "{verification:?}"
    );
    assert!(data.len() < file.len(), "{} >= {}", data.len(), file.len());
    let before = MotionPhoto::parse(&file).unwrap();
    let after = MotionPhoto::parse(&data).unwrap();
    assert_eq!(after.image_end, before.image_end);
    assert_eq!(video_codec(&tools, after.video_bytes(), dir.path()), "av1");
    // Same pixels: only numbers in the XMP differ.
    assert_eq!(
        densify_image::decode(&data[..after.image_end], false)
            .unwrap()
            .data,
        densify_image::decode(&file[..before.image_end], false)
            .unwrap()
            .data
    );
    assert!(
        notes.iter().any(|n| n.contains("photo is unchanged")),
        "{notes:?}"
    );
}

#[test]
fn samsung_motion_photo_is_rebuilt_and_location_can_be_stripped() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let clip = testkit::phone_clip(&tools, dir.path(), 2);
    let file = testkit::samsung_motion_photo(&clip, true);
    assert!(densify_image::jpeg::has_gps(&file));
    let (mut image, video) = settings(Mode::Visual);
    image.strip_gps = true;
    let out = process(
        &tools,
        &file,
        Policy::Rebuild,
        &image,
        &video,
        &dir.path().join("w"),
        &mut |_| {},
    )
    .unwrap();
    let MotionOutcome::Rebuilt { data, notes, .. } = out else {
        panic!("not rebuilt: {out:?}");
    };
    assert!(!densify_image::jpeg::has_gps(&data));
    assert!(
        notes.iter().any(|n| n.contains("location removed")),
        "{notes:?}"
    );
    let after = MotionPhoto::parse(&data).unwrap();
    assert_eq!(after.formats, vec!["Samsung Motion Photo"]);
    assert_eq!(video_codec(&tools, after.video_bytes(), dir.path()), "av1");
}

#[test]
fn split_gives_a_plain_photo_and_a_video() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let clip = testkit::phone_clip(&tools, dir.path(), 2);
    let file = testkit::google_motion_photo(&clip, false);
    let (image, video) = settings(Mode::Visual);
    let out = process(
        &tools,
        &file,
        Policy::Split,
        &image,
        &video,
        &dir.path().join("w"),
        &mut |_| {},
    )
    .unwrap();
    let MotionOutcome::Split {
        still,
        still_ext,
        video,
        video_ext,
        ..
    } = out
    else {
        panic!("not split: {out:?}");
    };
    assert_eq!((still_ext, video_ext.as_str()), ("jxl", "mp4"));
    assert_eq!(video_codec(&tools, &video, dir.path()), "av1");
    // The photo's XMP travels into the JPEG XL, no longer claiming a video.
    let xml = densify_image::jxl_boxes(&still)
        .into_iter()
        .find(|(k, _)| k == b"xml ")
        .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
        .expect("XMP kept");
    assert!(xml.contains("GCamera:MotionPhoto=\"0\""), "{xml}");
}

#[test]
fn exact_mode_has_nothing_to_gain_from_a_rebuild() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let clip = testkit::phone_clip(&tools, dir.path(), 1);
    let file = testkit::google_motion_photo(&clip, false);
    let (image, video) = settings(Mode::Exact);
    let out = process(
        &tools,
        &file,
        Policy::Rebuild,
        &image,
        &video,
        &dir.path().join("w"),
        &mut |_| {},
    )
    .unwrap();
    assert!(matches!(out, MotionOutcome::NoGain(_)), "{out:?}");
}
