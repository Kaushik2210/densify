use densify_core::manifest::{EntryStatus, JobSettings, MANIFEST_FILE, Manifest, Mode};
use densify_core::verify::{Verification, hash_file};
use densify_core::{Category, MediaKind};
use std::path::PathBuf;

fn fixture_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.jpg"), [0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3]).unwrap();
    // Misleading extension: content is PNG.
    std::fs::write(dir.path().join("b.jpg"), b"\x89PNG\r\n\x1a\nrest").unwrap();
    std::fs::write(dir.path().join("notes.txt"), b"hello").unwrap();
    dir
}

#[test]
fn manifest_survives_save_and_load() {
    let inputs = fixture_dir();
    let out = tempfile::tempdir().unwrap();
    let mut m = Manifest::new(JobSettings {
        mode: Mode::Exact,
        ..JobSettings::default()
    });
    for name in ["a.jpg", "b.jpg", "notes.txt"] {
        m.add_input(&inputs.path().join(name), PathBuf::from(name))
            .unwrap();
    }
    assert_eq!(m.entries[0].kind, MediaKind::Jpeg);
    assert_eq!(
        m.entries[1].kind,
        MediaKind::Png,
        "extension must not matter"
    );
    assert_eq!(m.entries[2].category, Category::Unsupported);

    m.set_status(
        0,
        EntryStatus::Done {
            output: PathBuf::from("a.jxl"),
            output_size: 4,
            verification: Verification::BitExact {
                blake3: m.entries[0].input_blake3.clone(),
            },
            notes: vec!["kept for the test".into()],
            extra_outputs: Vec::new(),
        },
    )
    .unwrap();
    m.set_status(
        2,
        EntryStatus::Skipped {
            reason: "not media".into(),
        },
    )
    .unwrap();
    m.save(out.path()).unwrap();

    let loaded = Manifest::load(out.path()).unwrap();
    assert_eq!(loaded, m);
    assert_eq!(
        loaded.pending(),
        vec![1],
        "only the unprocessed entry resumes"
    );
    assert!(
        !out.path()
            .join(format!("{MANIFEST_FILE}.densify-tmp"))
            .exists()
    );

    let s = loaded.summary();
    assert_eq!((s.done, s.skipped, s.pending), (1, 1, 1));
    assert_eq!(s.bytes_before, 7 + 12 + 5);
    assert_eq!(s.bytes_after, 4 + 12 + 5);
    assert_eq!(s.bytes_saved(), 3);
}

#[test]
fn registering_inputs_never_touches_them() {
    let inputs = fixture_dir();
    let path = inputs.path().join("a.jpg");
    let before = (
        std::fs::read(&path).unwrap(),
        std::fs::metadata(&path).unwrap().modified().unwrap(),
    );
    let mut m = Manifest::new(JobSettings::default());
    let entry = m.add_input(&path, PathBuf::from("a.jpg")).unwrap().clone();
    assert_eq!(entry.input_blake3, hash_file(&path).unwrap());
    let after = (
        std::fs::read(&path).unwrap(),
        std::fs::metadata(&path).unwrap().modified().unwrap(),
    );
    assert_eq!(before, after);
}

#[test]
fn unknown_manifest_version_is_rejected() {
    let out = tempfile::tempdir().unwrap();
    let mut m = Manifest::new(JobSettings::default());
    m.version = 999;
    m.save(out.path()).unwrap();
    assert!(Manifest::load(out.path()).is_err());
}
