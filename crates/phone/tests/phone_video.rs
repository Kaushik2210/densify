//! Phone video metadata through the video pipeline: Android's `©xyz`
//! location survives (or goes, when asked), as do rotation and dates.

use std::process::Command;

use densify_core::Mode;
use densify_phone::quicktime;
use densify_phone::testkit;
use densify_phone::video::{VideoOutcome, VideoSettings, compress_file};
use densify_video::Tools;

const PLACE: &str = "+48.8584+002.2945/";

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

/// An Android-style clip: rotated 90°, with a creation date and a ©xyz location.
fn android_clip(tools: &Tools, dir: &std::path::Path) -> std::path::PathBuf {
    let raw = testkit::make_clip(
        tools,
        dir,
        "raw.mp4",
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x240:r=30:d=2",
            "-c:v",
            "libx264",
            "-crf",
            "12",
            "-pix_fmt",
            "yuv420p",
            "-metadata",
            "creation_time=2024-06-01T08:00:00Z",
        ],
    );
    let plain = testkit::make_clip(
        tools,
        dir,
        "plain.mp4",
        &[
            "-display_rotation",
            "90",
            "-i",
            raw.to_str().unwrap(),
            "-c",
            "copy",
            "-map_metadata",
            "0",
            "-movflags",
            "+faststart",
        ],
    );
    let with = quicktime::with_xyz(&std::fs::read(&plain).unwrap(), PLACE).unwrap();
    let path = dir.join("PXL_20240601_080000.mp4");
    std::fs::write(&path, with).unwrap();
    path
}

fn settings(strip: bool) -> VideoSettings {
    VideoSettings {
        mode: Mode::Visual,
        options: densify_video::Options {
            preset: 12,
            ..Default::default()
        },
        plan: densify_video::PlanOptions {
            strip_location: strip,
            ..Default::default()
        },
    }
}

fn tags(tools: &Tools, path: &std::path::Path) -> String {
    let out = Command::new(&tools.ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format_tags:stream_side_data",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn android_location_rotation_and_date_survive() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = android_clip(&tools, dir.path());
    let out = compress_file(
        &tools,
        &input,
        &dir.path().join("w"),
        &settings(false),
        &mut |_| {},
    )
    .unwrap();
    let VideoOutcome::Done { path, notes, .. } = out else {
        panic!("not done: {out:?}");
    };
    let (moov, ..) = quicktime::read_moov(&path).unwrap();
    assert_eq!(
        quicktime::xyz_location(&moov).unwrap().as_deref(),
        Some(PLACE)
    );
    assert!(notes.iter().any(|n| n.contains("©xyz")), "{notes:?}");
    let t = tags(&tools, &path);
    assert!(t.contains("2024-06-01T08:00:00"), "{t}");
    assert!(
        t.contains("\"rotation\": -90") || t.contains("\"rotation\": 90"),
        "{t}"
    );
}

#[test]
fn location_is_stripped_when_asked() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let input = android_clip(&tools, dir.path());
    let out = compress_file(
        &tools,
        &input,
        &dir.path().join("w"),
        &settings(true),
        &mut |_| {},
    )
    .unwrap();
    let VideoOutcome::Done { path, .. } = out else {
        panic!("not done: {out:?}");
    };
    let (moov, ..) = quicktime::read_moov(&path).unwrap();
    assert_eq!(quicktime::location(&moov).unwrap(), None);
    let t = tags(&tools, &path);
    assert!(!t.contains("location") && !t.contains("48.8584"), "{t}");
    assert!(t.contains("2024-06-01T08:00:00"), "{t}");
}

fn stream_info(tools: &Tools, path: &std::path::Path) -> String {
    let out = Command::new(&tools.ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_streams",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn dolby_vision_is_kept_unless_asked_then_converted_from_its_base_layer() {
    let Some(tools) = tools() else { return };
    let dir = tempfile::tempdir().unwrap();
    let hdr10 = testkit::make_clip(
        &tools,
        dir.path(),
        "hdr10.mp4",
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x240:r=30:d=2",
            "-c:v",
            "libx265",
            "-crf",
            "6",
            "-pix_fmt",
            "yuv420p10le",
            "-x265-params",
            "log-level=error:hdr10-opt=1:repeat-headers=1:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):max-cll=1000,400",
            "-color_primaries",
            "bt2020",
            "-color_trc",
            "smpte2084",
            "-colorspace",
            "bt2020nc",
            "-tag:v",
            "hvc1",
        ],
    );
    let bytes = std::fs::read(&hdr10).unwrap();
    let dv = dir.path().join("dv81.mp4");
    std::fs::write(&dv, testkit::with_dovi_config(&bytes, 8, 1)).unwrap();
    assert!(stream_info(&tools, &dv).contains("DOVI configuration record"));

    // By default: skipped, saying how to opt in.
    let skipped = compress_file(
        &tools,
        &dv,
        &dir.path().join("w1"),
        &settings(false),
        &mut |_| {},
    )
    .unwrap();
    assert!(
        matches!(&skipped, VideoOutcome::Skipped(r) if r.contains("--dolby-vision base-layer") && r.contains("HDR10")),
        "{skipped:?}"
    );

    // Opted in: AV1 from the HDR10 base layer, with no Dolby Vision left.
    let mut s = settings(false);
    s.plan.dolby_vision_base_layer = true;
    let out = compress_file(&tools, &dv, &dir.path().join("w2"), &s, &mut |_| {}).unwrap();
    let VideoOutcome::Done { path, notes, .. } = out else {
        panic!("not done: {out:?}");
    };
    let info = stream_info(&tools, &path);
    assert!(!info.contains("DOVI"), "{info}");
    assert!(
        info.contains("\"codec_name\": \"av1\"") && info.contains("smpte2084"),
        "{info}"
    );
    assert!(
        notes.iter().any(|n| n.contains("Dolby Vision left out")),
        "{notes:?}"
    );

    // Profile 5 has no base layer to keep.
    let p5 = dir.path().join("dv5.mp4");
    std::fs::write(&p5, testkit::with_dovi_config(&bytes, 5, 0)).unwrap();
    let out = compress_file(&tools, &p5, &dir.path().join("w3"), &s, &mut |_| {}).unwrap();
    assert!(
        matches!(&out, VideoOutcome::Skipped(r) if r.contains("profile 5")),
        "{out:?}"
    );
}
