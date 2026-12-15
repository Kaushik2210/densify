//! End-to-end: run the real `densify` binary on a fixture.

use std::path::Path;
use std::process::Command;

const JPEG: &[u8] = include_bytes!("../../image/tests/fixtures/ffmpeg-420-comment.jpg");

fn densify(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_densify"))
        .args(args)
        .output()
        .unwrap()
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

#[test]
fn exact_compress_then_restore_is_byte_identical_and_inputs_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let input_dir = dir.path().join("photos");
    std::fs::create_dir(&input_dir).unwrap();
    let photo = input_dir.join("a.jpg");
    std::fs::write(&photo, JPEG).unwrap();
    std::fs::write(input_dir.join("notes.txt"), b"not media").unwrap();
    let out = dir.path().join("out");
    let restored = dir.path().join("restored");

    let r = densify(&[
        "compress",
        s(&input_dir),
        "--out",
        s(&out),
        "--mode",
        "exact",
    ]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let jxl = out.join("photos").join("a.jxl");
    assert!(jxl.exists());
    assert!(std::fs::metadata(&jxl).unwrap().len() < JPEG.len() as u64);

    let r = densify(&["restore", s(&out), "--out", s(&restored)]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stdout));
    let back = std::fs::read(restored.join("out").join("photos").join("a.jpg")).unwrap();
    assert_eq!(back, JPEG);

    assert_eq!(std::fs::read(&photo).unwrap(), JPEG, "input was modified");

    let report = densify(&["report", s(&out), "--json"]);
    let doc: serde_json::Value = serde_json::from_slice(&report.stdout).unwrap();
    assert_eq!(doc["summary"]["done"], 1);
    assert_eq!(doc["summary"]["skipped"], 1);
}

#[test]
fn unreachable_min_gain_keeps_the_original() {
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("a.jpg");
    std::fs::write(&photo, JPEG).unwrap();
    let out = dir.path().join("out");
    let r = densify(&[
        "compress",
        s(&photo),
        "-o",
        s(&out),
        "--mode",
        "exact",
        "--min-gain",
        "0.9",
    ]);
    assert!(r.status.success());
    assert!(
        !out.join("a.jxl").exists(),
        "output written despite no gain"
    );
    assert!(String::from_utf8_lossy(&r.stdout).contains("no gain"));
}

/// Needs an ffmpeg with libx264, libsvtav1 and libvmaf; passes (saying so) without.
#[test]
fn video_and_photo_side_by_side_get_distinct_outputs_with_original_times() {
    let dir = tempfile::tempdir().unwrap();
    let input_dir = dir.path().join("trip");
    std::fs::create_dir(&input_dir).unwrap();
    let clip = input_dir.join("beach.mp4");
    let made = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-nostdin",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x240:r=30:d=2",
        ])
        .args(["-c:v", "libx264", "-crf", "5", "-pix_fmt", "yuv420p"])
        .arg(&clip)
        .status()
        .is_ok_and(|s| s.success());
    if !made {
        eprintln!("skipped: no ffmpeg with libx264");
        return;
    }
    // Same name, different kind: outputs must not collide.
    std::fs::write(input_dir.join("beach.jpg"), JPEG).unwrap();
    let out = dir.path().join("out");

    // Relative paths, as people type them.
    let r = Command::new(env!("CARGO_BIN_EXE_densify"))
        .current_dir(dir.path())
        .args(["compress", "trip", "--out", "out", "--preset", "12"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&r.stdout);
    let stderr = String::from_utf8_lossy(&r.stderr);
    if stderr.contains("can't be processed") {
        eprintln!("skipped: {stderr}");
        return;
    }
    assert!(r.status.success(), "{stdout}\n{stderr}");

    let report = densify(&["report", s(&out), "--json"]);
    let doc: serde_json::Value = serde_json::from_slice(&report.stdout).unwrap();
    assert_eq!(doc["summary"]["done"], 2, "{stdout}");
    let outputs: Vec<&str> = doc["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["status"]["output"].as_str().unwrap())
        .collect();
    assert_ne!(
        Path::new(outputs[0]).file_stem(),
        Path::new(outputs[1]).file_stem(),
        "{outputs:?}"
    );
    let video = doc["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "mp4")
        .unwrap();
    assert_eq!(video["status"]["verification"]["kind"], "vmaf");

    let out_clip = out.join(video["status"]["output"].as_str().unwrap());
    let mtime = |p: &Path| std::fs::metadata(p).unwrap().modified().unwrap();
    assert_eq!(mtime(&out_clip), mtime(&clip));
    assert!(
        !out.join(".densify-work").exists(),
        "scratch space left behind"
    );
}

#[test]
fn strip_gps_refuses_to_start_rather_than_keep_locations() {
    let dir = tempfile::tempdir().unwrap();
    let input_dir = dir.path().join("photos");
    std::fs::create_dir(&input_dir).unwrap();
    std::fs::write(input_dir.join("a.jpg"), JPEG).unwrap();
    let out = dir.path().join("out");
    let r = densify(&["compress", s(&input_dir), "--out", s(&out), "--strip-gps"]);
    assert!(!r.status.success());
    assert!(String::from_utf8_lossy(&r.stderr).contains("--strip-gps isn't implemented yet"));
    assert!(!out.exists(), "nothing should be written");
}
