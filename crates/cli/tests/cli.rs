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
