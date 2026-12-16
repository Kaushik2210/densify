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
    // A photo and a video never share an output name, so both keep theirs
    // (as a phone's pairs need).
    assert_ne!(outputs[0], outputs[1]);
    assert_eq!(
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

fn manifest(out: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(out.join("densify-manifest.json")).unwrap()).unwrap()
}

fn entry<'a>(m: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    m["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| {
            e["layout"]
                .as_str()
                .unwrap()
                .replace('\\', "/")
                .ends_with(name)
        })
        .unwrap_or_else(|| panic!("no entry for {name} in {:#}", m["entries"]))
}

fn output(out: &Path, e: &serde_json::Value) -> Vec<u8> {
    std::fs::read(out.join(e["status"]["output"].as_str().unwrap())).unwrap()
}

const LIVE_ID: &str = "8F0D4E2A-63B1-4C55-9E8E-0D3C8B7F11A2";

/// A phone's camera folder: a Live Photo pair, a Motion Photo, and a HEIC,
/// all with locations. Returns the folder.
fn camera_roll(tools: &densify_video::Tools, root: &Path) -> std::path::PathBuf {
    use densify_phone::testkit;
    let dcim = root.join("DCIM");
    std::fs::create_dir(&dcim).unwrap();
    let scratch = root.join("make");
    std::fs::create_dir(&scratch).unwrap();
    std::fs::write(
        dcim.join("IMG_0001.JPG"),
        testkit::live_still_jpeg(Some(LIVE_ID), true),
    )
    .unwrap();
    let mov = testkit::live_mov(tools, &scratch, "IMG_0001.MOV", Some(LIVE_ID), true);
    std::fs::rename(mov, dcim.join("IMG_0001.MOV")).unwrap();
    let clip = testkit::phone_clip(tools, &scratch, 2);
    std::fs::write(
        dcim.join("PXL_20240601.MP.jpg"),
        testkit::google_motion_photo(&clip, true),
    )
    .unwrap();
    std::fs::remove_dir_all(&scratch).unwrap();
    dcim
}

fn encoder() -> Option<densify_video::Tools> {
    let t = densify_video::Tools::detect().ok()?;
    t.require(densify_core::Mode::Visual).ok().map(|()| t)
}

fn hashes(dir: &Path) -> Vec<(std::path::PathBuf, String)> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .map(|p| {
            let h = densify_core::verify::hash_bytes(&std::fs::read(&p).unwrap());
            (p, h)
        })
        .collect();
    v.sort();
    v
}

#[test]
fn phone_folder_keeps_pairs_and_motion_photos_whole_and_strips_locations() {
    let Some(tools) = encoder() else {
        eprintln!("skipping: no ffmpeg with SVT-AV1 and VMAF");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let dcim = camera_roll(&tools, dir.path());
    let before = hashes(&dcim);
    let out = dir.path().join("out");
    let r = densify(&[
        "compress",
        s(&dcim),
        "--out",
        s(&out),
        "--strip-gps",
        "--preset",
        "12",
    ]);
    let log = format!(
        "{}\n{}",
        String::from_utf8_lossy(&r.stdout),
        String::from_utf8_lossy(&r.stderr)
    );
    assert!(r.status.success(), "{log}");
    assert!(log.contains("1 Live Photo"), "{log}");
    assert_eq!(hashes(&dcim), before, "inputs must not change");

    let m = manifest(&out);
    let still = entry(&m, "IMG_0001.JPG");
    let video = entry(&m, "IMG_0001.MOV");
    assert_eq!(
        (still["category"].as_str(), video["category"].as_str()),
        (Some("live_photo"), Some("live_photo"))
    );
    assert_eq!(still["partner"], video["id"]);
    assert_eq!(still["status"]["state"], "done", "{log}");
    assert_eq!(video["status"]["state"], "done", "{log}");
    let (s_out, v_out) = (output(&out, still), output(&out, video));
    assert_eq!(
        densify_phone::live::still_identifier(&s_out).as_deref(),
        Some(LIVE_ID)
    );
    assert_eq!(
        densify_phone::live::video_identifier(&v_out).as_deref(),
        Some(LIVE_ID)
    );
    assert_eq!(densify_phone::quicktime::location(&v_out).unwrap(), None);

    let motion = entry(&m, "PXL_20240601.MP.jpg");
    assert_eq!(motion["category"], "motion_photo");
    assert_eq!(motion["status"]["state"], "done", "{log}");
    let rebuilt = output(&out, motion);
    assert!(densify_phone::motion::is_motion_photo(&rebuilt));
    densify_phone::motion::MotionPhoto::parse(&rebuilt).unwrap();
    assert!(
        !densify_image::jpeg::has_gps(&rebuilt),
        "location left in the rebuilt photo"
    );
    assert!(
        !out.join(".densify-work").exists(),
        "scratch space left behind"
    );
}

#[test]
fn live_photos_can_be_kept_and_motion_photos_split() {
    let Some(tools) = encoder() else {
        eprintln!("skipping: no ffmpeg with SVT-AV1 and VMAF");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let dcim = camera_roll(&tools, dir.path());
    let out = dir.path().join("out");
    let r = densify(&[
        "compress",
        s(&dcim),
        "--out",
        s(&out),
        "--preset",
        "12",
        "--live-photo",
        "keep",
        "--motion-photo",
        "split",
    ]);
    let log = format!(
        "{}\n{}",
        String::from_utf8_lossy(&r.stdout),
        String::from_utf8_lossy(&r.stderr)
    );
    assert!(r.status.success(), "{log}");
    let m = manifest(&out);
    for name in ["IMG_0001.JPG", "IMG_0001.MOV"] {
        let e = entry(&m, name);
        assert_eq!(e["status"]["state"], "skipped", "{log}");
        assert!(
            e["status"]["reason"]
                .as_str()
                .unwrap()
                .contains("--live-photo keep")
        );
    }
    let motion = entry(&m, "PXL_20240601.MP.jpg");
    assert_eq!(motion["status"]["state"], "done", "{log}");
    let still = motion["status"]["output"].as_str().unwrap();
    let extra = motion["status"]["extra_outputs"][0].as_str().unwrap();
    assert!(
        still.ends_with(".jxl") && extra.ends_with(".mp4"),
        "{still} {extra}"
    );
    assert!(out.join(still).exists() && out.join(extra).exists());
}

#[test]
fn analyze_estimates_per_category_without_touching_anything() {
    let Some(tools) = encoder() else {
        eprintln!("skipping: no ffmpeg with SVT-AV1 and VMAF");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let dcim = camera_roll(&tools, dir.path());
    std::fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../image/tests/fixtures/ffmpeg-420-comment.jpg"
        ),
        dcim.join("plain.jpg"),
    )
    .unwrap();
    let before = hashes(&dcim);

    let out = densify(&["analyze", "--json", s(&dcim)]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let cats = &doc["categories"];
    assert_eq!(cats["live photos"]["files"], 2, "{doc:#}");
    assert_eq!(cats["motion photos"]["files"], 1, "{doc:#}");
    assert_eq!(cats["photos"]["files"], 1, "{doc:#}");
    let file = |name: &str| {
        doc["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"].as_str().unwrap().ends_with(name))
            .unwrap_or_else(|| panic!("no {name} in {doc:#}"))
            .clone()
    };
    let plain = file("plain.jpg");
    assert!(
        matches!(plain["basis"].as_str(), Some("sampled" | "measured")),
        "{plain}"
    );
    assert!(plain["estimate_low"].as_u64() < plain["size"].as_u64());
    let mov = file("IMG_0001.MOV");
    assert_eq!(mov["basis"], "typical", "{mov}");

    // Keeping Live Photos shows them as kept.
    let out = densify(&["analyze", "--json", "--live-photo", "keep", s(&dcim)]);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let live = &doc["categories"]["live photos"];
    assert_eq!(live["estimate_low"], live["bytes"], "{doc:#}");

    // The table says what the numbers rest on.
    let out = densify(&["analyze", s(&dcim)]);
    let table = String::from_utf8_lossy(&out.stdout);
    assert!(
        table.contains("estimated after") && table.contains("typical"),
        "{table}"
    );
    assert_eq!(hashes(&dcim), before, "analyze changed an input");
}
