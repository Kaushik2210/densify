//! End-to-end checks on clips generated with ffmpeg. They need an ffmpeg with
//! libx264, libsvtav1, libvmaf and the streamhash muxer, and pass trivially
//! (saying so) when it isn't there.

use std::path::{Path, PathBuf};
use std::process::Command;

use densify_core::{Mode, Verification};
use densify_video::{Cancel, Options, Outcome, Plan, Planned, Progress, Tools, VideoError};

fn tools() -> Option<Tools> {
    let t = Tools::detect().ok()?;
    t.require(Mode::Visual).ok()?;
    Some(t)
}

/// Run ffmpeg to make a test input.
fn make(dir: &Path, name: &str, args: &[&str]) -> PathBuf {
    let path = dir.join(name);
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-y"])
        .args(args)
        .arg(&path)
        .status()
        .expect("ffmpeg runs");
    assert!(status.success(), "could not make {name}");
    path
}

fn plan(tools: &Tools, input: &Path, mode: Mode, work: &Path) -> Planned {
    densify_video::plan(tools, input, mode, work).expect("plan")
}

fn ready(planned: Planned) -> Plan {
    match planned {
        Planned::Ready(p) => *p,
        Planned::Skip(reason) => panic!("unexpectedly skipped: {reason}"),
    }
}

fn opts(min_gain: f64) -> Options {
    // Preset 12 keeps the tests quick; quality targeting works the same.
    Options {
        vmaf_target: 95.0,
        preset: 12,
        min_gain,
        ..Options::default()
    }
}

fn run(
    tools: &Tools,
    plan: &Plan,
    out: &Path,
    work: &Path,
    opts: &Options,
) -> (Outcome, Vec<Progress>) {
    let mut seen = Vec::new();
    let outcome = plan
        .run(tools, out, work, opts, &mut |p| seen.push(p))
        .expect("run");
    (outcome, seen)
}

/// A 4-second 640x360 clip with audio, rotation and metadata, stored at a
/// high bitrate like a camera would.
fn camera_clip(dir: &Path) -> PathBuf {
    let raw = make(
        dir,
        "raw.mp4",
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=640x360:r=30:d=4",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:d=4",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "8",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "96k",
            "-metadata",
            "title=Beach",
            "-metadata",
            "creation_time=2024-05-01T10:00:00Z",
            "-metadata",
            "location=+48.8577+002.2950/",
        ],
    );
    make(
        dir,
        "camera.mp4",
        &[
            "-display_rotation",
            "90",
            "-i",
            raw.to_str().unwrap(),
            "-c",
            "copy",
            "-map_metadata",
            "0",
        ],
    )
}

#[test]
fn visual_reencodes_to_av1_and_keeps_everything_else() {
    let Some(tools) = tools() else {
        eprintln!("skipped: no suitable ffmpeg");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = camera_clip(dir.path());
    let before = std::fs::read(&input).unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();

    let plan = ready(plan(&tools, &input, Mode::Visual, &work));
    assert_eq!(plan.extension(), "mp4");
    let out = dir.path().join("out.mp4.densify-tmp");
    let (outcome, seen) = run(&tools, &plan, &out, &work, &opts(0.0));
    let Outcome::Done {
        size,
        verification,
        notes,
    } = outcome
    else {
        panic!("expected an output, got {outcome:?}");
    };
    assert!(notes.is_empty(), "{notes:?}");
    let Verification::Vmaf { score, target } = verification else {
        panic!("expected a VMAF verification, got {verification:?}");
    };
    assert!(score >= target - 0.5, "VMAF {score}");
    assert!(size < before.len() as u64 / 2, "{size} vs {}", before.len());
    assert!(
        seen.iter()
            .any(|p| matches!(p, Progress::Stage(s) if s.starts_with("encoding AV1")))
    );

    let probe = densify_video::probe(&tools, &out).unwrap();
    let v = probe.video.as_ref().unwrap();
    assert_eq!((v.codec.as_str(), v.rotation), ("av1", 90));
    assert_eq!(probe.tags["title"], "Beach");
    assert!(probe.tags.contains_key("location"));
    assert_eq!(probe.streams[1].codec, "aac");
    assert_eq!(std::fs::read(&input).unwrap(), before, "input was modified");
}

#[test]
fn exact_remux_copies_every_stream_bit_for_bit() {
    let Some(tools) = tools() else {
        eprintln!("skipped: no suitable ffmpeg");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let clip = camera_clip(dir.path());
    // Reserve 256 KB of empty space in the index, as some cameras do, so a
    // remux has something to save.
    let padded = make(
        dir.path(),
        "padded.mp4",
        &[
            "-i",
            clip.to_str().unwrap(),
            "-map",
            "0",
            "-c",
            "copy",
            "-map_metadata",
            "0",
            "-moov_size",
            "262144",
        ],
    );
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();

    let plan = ready(plan(&tools, &padded, Mode::Exact, &work));
    assert_eq!(plan.extension(), "mp4");
    let out = dir.path().join("remux.mp4.densify-tmp");
    let (outcome, _) = run(&tools, &plan, &out, &work, &opts(0.0));
    let Outcome::Done {
        size, verification, ..
    } = outcome
    else {
        panic!("expected an output, got {outcome:?}");
    };
    assert_eq!(verification, Verification::Remux);
    assert!(size < std::fs::metadata(&padded).unwrap().len());
}

#[test]
fn exact_remux_without_savings_leaves_nothing_behind() {
    let Some(tools) = tools() else {
        eprintln!("skipped: no suitable ffmpeg");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let clip = camera_clip(dir.path());
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let plan = ready(plan(&tools, &clip, Mode::Exact, &work));
    let out = dir.path().join("same.mp4.densify-tmp");
    let (outcome, _) = run(&tools, &plan, &out, &work, &opts(0.05));
    assert!(matches!(outcome, Outcome::NoGain { .. }), "{outcome:?}");
    assert!(!out.exists());
}

#[test]
fn already_compact_video_stops_after_the_samples() {
    let Some(tools) = tools() else {
        eprintln!("skipped: no suitable ffmpeg");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    // Already squeezed hard: AV1 at VMAF 95 can't beat it by 90%.
    let tiny = make(
        dir.path(),
        "tiny.mp4",
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x240:r=30:d=3",
            "-c:v",
            "libx264",
            "-crf",
            "30",
            "-pix_fmt",
            "yuv420p",
        ],
    );
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let plan = ready(plan(&tools, &tiny, Mode::Visual, &work));
    let out = dir.path().join("tiny.out.densify-tmp");
    let (outcome, seen) = run(&tools, &plan, &out, &work, &opts(0.9));
    assert!(matches!(outcome, Outcome::NoGain { .. }), "{outcome:?}");
    assert!(
        !seen
            .iter()
            .any(|p| matches!(p, Progress::Stage(s) if s.starts_with("encoding AV1")))
    );
    assert!(!out.exists());
}

#[test]
fn hdr10_metadata_survives_the_reencode() {
    let Some(tools) = tools() else {
        eprintln!("skipped: no suitable ffmpeg");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let hdr = dir.path().join("hdr.mp4");
    let made = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=24:d=2",
            "-c:v", "libx265", "-pix_fmt", "yuv420p10le",
            "-color_primaries", "bt2020", "-color_trc", "smpte2084", "-colorspace", "bt2020nc",
            "-x265-params",
            "log-level=error:crf=4:hdr10=1:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:\
             master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,50):max-cll=1000,400"])
        .arg(&hdr)
        .status()
        .is_ok_and(|s| s.success());
    if !made {
        eprintln!("skipped: ffmpeg has no libx265");
        return;
    }
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let input = densify_video::probe(&tools, &hdr).unwrap();
    assert!(input.video.as_ref().unwrap().mastering_display.is_some());
    let plan = ready(plan(&tools, &hdr, Mode::Visual, &work));
    let out = dir.path().join("hdr.out.densify-tmp");
    let (outcome, _) = run(&tools, &plan, &out, &work, &opts(0.0));
    assert!(matches!(outcome, Outcome::Done { .. }), "{outcome:?}");
    let v = densify_video::probe(&tools, &out).unwrap().video.unwrap();
    let iv = input.video.unwrap();
    assert_eq!(v.color.transfer.as_deref(), Some("smpte2084"));
    assert_eq!(v.mastering_display, iv.mastering_display);
    assert_eq!(v.content_light, Some((1000, 400)));
}

#[test]
fn lossy_conversions_are_skipped_before_any_work() {
    let Some(tools) = tools() else {
        eprintln!("skipped: no suitable ffmpeg");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let src = ["-f", "lavfi", "-i", "testsrc2=s=320x240:r=30:d=1"];
    let cases = [
        (
            "444.mp4",
            vec!["-c:v", "libx264", "-pix_fmt", "yuv444p"],
            "4:2:0",
        ),
        (
            "interlaced.mp4",
            vec![
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-flags",
                "+ildct+ilme",
                "-field_order",
                "tt",
            ],
            "interlaced",
        ),
        (
            "av1.mp4",
            vec!["-c:v", "libsvtav1", "-preset", "12"],
            "already AV1",
        ),
    ];
    for (name, codec, reason) in cases {
        let args: Vec<&str> = src.iter().copied().chain(codec).collect();
        let input = make(dir.path(), name, &args);
        match plan(&tools, &input, Mode::Visual, &work) {
            Planned::Skip(why) => assert!(why.contains(reason), "{name}: {why}"),
            Planned::Ready(_) => panic!("{name} should be skipped"),
        }
    }
}

#[test]
fn timecode_tracks_that_mp4_cannot_hold_are_noted() {
    let Some(tools) = tools() else {
        eprintln!("skipped: no suitable ffmpeg");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mov = make(
        dir.path(),
        "tc.mov",
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x240:r=30:d=2",
            "-c:v",
            "libx264",
            "-crf",
            "5",
            "-timecode",
            "01:00:00:00",
        ],
    );
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let plan = ready(plan(&tools, &mov, Mode::Visual, &work));
    let out = dir.path().join("tc.out.densify-tmp");
    let (outcome, _) = run(&tools, &plan, &out, &work, &opts(0.0));
    let Outcome::Done { notes, .. } = outcome else {
        panic!("expected an output, got {outcome:?}");
    };
    assert_eq!(notes.len(), 1);
    assert!(notes[0].contains("tmcd"), "{notes:?}");
}

/// 48 seconds in three distinct 16-second scenes, with audio.
fn three_scenes(dir: &Path) -> PathBuf {
    make(
        dir,
        "scenes.mp4",
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=24:d=16",
            "-f",
            "lavfi",
            "-i",
            "smptehdbars=s=320x180:r=24:d=16",
            "-f",
            "lavfi",
            "-i",
            "testsrc=s=320x180:r=24:d=16",
            "-f",
            "lavfi",
            "-i",
            "sine=f=330:d=48",
            "-filter_complex",
            "[0:v][1:v][2:v]concat=n=3:v=1:a=0,format=yuv420p[v]",
            "-map",
            "[v]",
            "-map",
            "3:a",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "6",
            "-c:a",
            "aac",
        ],
    )
}

#[test]
fn scene_chunks_encode_separately_and_resume_after_an_interruption() {
    let Some(tools) = tools() else {
        eprintln!("skipped: no suitable ffmpeg");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let input = three_scenes(dir.path());
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let plan = ready(plan(&tools, &input, Mode::Visual, &work));
    let out = dir.path().join("scenes.out.densify-tmp");

    // First attempt: stopped once the first chunk is encoded, as if the
    // machine went down.
    let first = Options {
        workers: 1,
        ..opts(0.0)
    };
    let cancel = first.cancel.clone();
    let mut encoding = false;
    let result = plan.run(&tools, &out, &work, &first, &mut |p| match p {
        Progress::Stage(s) => encoding = s.starts_with("encoding AV1"),
        Progress::Fraction(f) if encoding && f > 0.34 => cancel.cancel(),
        Progress::Fraction(_) | Progress::Resumed { .. } => {}
    });
    assert!(matches!(result, Err(VideoError::Cancelled)), "{result:?}");
    assert!(!out.exists());

    // Second attempt carries on from the saved chunks.
    let second = Options {
        workers: 2,
        cancel: Cancel::new(),
        ..opts(0.0)
    };
    let (outcome, seen) = run(&tools, &plan, &out, &work, &second);
    let resumed = seen.iter().find_map(|p| match p {
        Progress::Stage(s) if s.starts_with("resuming") => Some(s.clone()),
        _ => None,
    });
    assert_eq!(
        resumed.as_deref(),
        Some("resuming: 1 of 3 chunks already encoded")
    );
    assert!(seen.contains(&Progress::Resumed { done: 1, total: 3 }));
    let Outcome::Done {
        verification,
        notes,
        ..
    } = outcome
    else {
        panic!("expected an output, got {outcome:?}");
    };
    assert!(
        notes
            .iter()
            .any(|n| n.starts_with("encoded as 3 scene chunks")),
        "{notes:?}"
    );
    let Verification::Vmaf { score, target } = verification else {
        panic!("expected VMAF, got {verification:?}");
    };
    assert!(score >= target - 0.5, "VMAF {score}");
    let probe = densify_video::probe(&tools, &out).unwrap();
    assert!((probe.duration - 48.0).abs() < 0.1, "{}", probe.duration);
    assert_eq!(probe.streams[1].codec, "aac");
}
