//! Live Photo pairs end to end: synthetic stills and iPhone-style MOVs
//! (content identifier, location, still-image-time track) compressed as one
//! unit. Needs an ffmpeg with libx264, libx265, libsvtav1 and libvmaf.

use std::process::Command;

use densify_core::{Mode, Verification};
use densify_phone::live::{still_identifier, video_identifier};
use densify_phone::live_job::{LiveOutcome, LivePolicy, LiveSettings, process};
use densify_phone::quicktime::{self, STILL_IMAGE_TIME};
use densify_phone::testkit;
use densify_phone::video::VideoSettings;
use densify_video::Tools;

const ID: &str = "4C9D5B1E-7A2F-4E61-9B0C-2D8E3F4A5B6C";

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

fn settings(mode: Mode, policy: LivePolicy, strip_gps: bool) -> LiveSettings {
    LiveSettings {
        policy,
        image: densify_image::Options {
            mode,
            strip_gps,
            ..densify_image::Options::default()
        },
        heic_min_gain: 0.10,
        jpeg_min_gain: 0.0,
        video: VideoSettings {
            mode,
            options: densify_video::Options {
                preset: 12,
                ..Default::default()
            },
            plan: densify_video::PlanOptions {
                strip_location: strip_gps,
                ..Default::default()
            },
        },
    }
}

fn codec(tools: &Tools, bytes: &[u8], dir: &std::path::Path) -> String {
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
fn jpeg_pair_keeps_its_link_and_still_image_time() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let still = testkit::live_still_jpeg(Some(ID), false);
    let mov = testkit::live_mov(&tools, dir.path(), "IMG_0001.MOV", Some(ID), true);
    assert_eq!(still_identifier(&still).as_deref(), Some(ID));
    assert_eq!(
        video_identifier(&std::fs::read(&mov).unwrap()).as_deref(),
        Some(ID)
    );

    let s = settings(Mode::Visual, LivePolicy::Compress, false);
    let out = process(&tools, &still, &mov, &s, &dir.path().join("w"), &mut |_| {}).unwrap();
    let LiveOutcome::Done {
        still: p,
        video: Some(v),
        verification,
        notes,
    } = out
    else {
        panic!("not done: {out:?}");
    };
    assert_eq!(
        verification,
        Verification::LinkVerified {
            content_id: ID.into()
        }
    );
    assert_eq!(p.ext.as_deref(), Some("jxl"));
    assert_eq!(v.ext.as_deref(), Some("mp4"));
    assert_eq!(still_identifier(&p.data).as_deref(), Some(ID));
    assert_eq!(video_identifier(&v.data).as_deref(), Some(ID));
    assert_eq!(codec(&tools, &v.data, dir.path()), "av1");
    let tracks = quicktime::tracks(&v.data).unwrap();
    assert!(
        tracks.iter().any(|t| t.keys == [STILL_IMAGE_TIME]),
        "{tracks:?}"
    );
    // Apple's metadata (location included) is where Apple reads it.
    let md = quicktime::mdta(&v.data).unwrap().unwrap();
    assert!(md.get("com.apple.quicktime.location.ISO6709").is_some());
    assert!(
        notes.iter().any(|n| n.contains("timed metadata track")),
        "{notes:?}"
    );
}

#[test]
fn heic_pair_with_location_stripped() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let still = testkit::live_still_heic(&tools, Some(ID), true);
    let mov = testkit::live_mov(&tools, dir.path(), "IMG_0002.MOV", Some(ID), true);
    let s = settings(Mode::Visual, LivePolicy::Compress, true);
    let out = process(&tools, &still, &mov, &s, &dir.path().join("w"), &mut |_| {}).unwrap();
    let LiveOutcome::Done {
        still: p,
        video: Some(v),
        notes,
        ..
    } = out
    else {
        panic!("not done: {out:?}");
    };
    assert_eq!(still_identifier(&p.data).as_deref(), Some(ID));
    assert!(!densify_image::output_has_gps(&p.data) || p.ext.is_none());
    let md = quicktime::mdta(&v.data).unwrap().unwrap();
    assert!(md.items.iter().all(|i| !i.is_location()), "{:?}", md.items);
    assert!(
        notes
            .iter()
            .any(|n| n.contains("location removed from the video")),
        "{notes:?}"
    );
    // ffmpeg's own copy of the tags must not keep the location either.
    let probe_path = dir.path().join("check.mp4");
    std::fs::write(&probe_path, &v.data).unwrap();
    let tags = Command::new(&tools.ffprobe)
        .args(["-v", "error", "-show_entries", "format_tags", "-of", "json"])
        .arg(&probe_path)
        .output()
        .unwrap();
    let tags = String::from_utf8_lossy(&tags.stdout);
    assert!(
        !tags.contains("ISO6709") && !tags.contains("location"),
        "{tags}"
    );
}

#[test]
fn still_only_leaves_the_video_out() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let still = testkit::live_still_jpeg(Some(ID), false);
    let mov = testkit::live_mov(&tools, dir.path(), "IMG_0003.MOV", Some(ID), false);
    let s = settings(Mode::Visual, LivePolicy::StillOnly, false);
    let out = process(&tools, &still, &mov, &s, &dir.path().join("w"), &mut |_| {}).unwrap();
    let LiveOutcome::Done {
        still: p,
        video: None,
        ..
    } = out
    else {
        panic!("not still-only: {out:?}");
    };
    assert_eq!(still_identifier(&p.data).as_deref(), Some(ID));
}

#[test]
fn mismatched_identifiers_are_not_treated_as_a_pair() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let still = testkit::live_still_jpeg(Some(ID), false);
    let mov = testkit::live_mov(
        &tools,
        dir.path(),
        "IMG_0004.MOV",
        Some("SOMETHING-ELSE"),
        false,
    );
    let s = settings(Mode::Visual, LivePolicy::Compress, false);
    let out = process(&tools, &still, &mov, &s, &dir.path().join("w"), &mut |_| {}).unwrap();
    assert!(
        matches!(out, LiveOutcome::Skipped(ref m) if m.contains("different")),
        "{out:?}"
    );
}
