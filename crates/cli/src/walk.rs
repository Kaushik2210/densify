//! Input discovery: expand files and folders into a sorted list of files, each with
//! the relative path its output will take inside the output directory.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// A file to process and where its output goes, relative to the output directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    pub layout: PathBuf,
}

/// Expand `inputs` into files. Folders are walked recursively; symlinks are skipped
/// (no loops, no escaping the tree); anything under `exclude` (the output directory)
/// is ignored so a re-run never picks up its own outputs.
pub fn collect(inputs: &[PathBuf], exclude: Option<&Path>) -> Result<Vec<Found>> {
    let exclude = exclude.and_then(|p| p.canonicalize().ok());
    let mut found = Vec::new();
    for input in inputs {
        let meta = std::fs::symlink_metadata(input)
            .with_context(|| format!("cannot read {}", input.display()))?;
        let canon = input.canonicalize()?;
        if exclude.as_ref().is_some_and(|ex| canon.starts_with(ex)) {
            continue;
        }
        if meta.is_dir() {
            let name = canon
                .file_name()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("input"));
            let mut files = Vec::new();
            walk_dir(&canon, exclude.as_deref(), &mut files)?;
            files.sort();
            for path in files {
                let layout = name.join(densify_core::paths::layout_path(&canon, &path));
                found.push(Found { path, layout });
            }
        } else if meta.is_file() {
            let layout = canon
                .file_name()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("unnamed"));
            found.push(Found {
                path: canon,
                layout,
            });
        } else {
            bail!("{} is neither a file nor a folder", input.display());
        }
    }
    dedupe_layouts(&mut found);
    Ok(found)
}

fn walk_dir(dir: &Path, exclude: Option<&Path>, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("cannot list {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        if exclude.is_some_and(|ex| path.starts_with(ex)) {
            continue;
        }
        let ty = entry.file_type()?;
        if ty.is_dir() {
            walk_dir(&path, exclude, out)?;
        } else if ty.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

/// Two inputs can map to the same output name: `a/x.jpg` and `b/x.jpg` passed as
/// files, `x.jpg` and `x.png` side by side (both become `x.jxl`), or names that
/// differ only in case (the same file on Windows and macOS). Give later ones a
/// numeric suffix so no output ever collides with another.
fn dedupe_layouts(found: &mut [Found]) {
    let key = |p: &Path| p.with_extension("").to_string_lossy().to_lowercase();
    let mut seen = HashSet::new();
    for f in found.iter_mut() {
        if seen.insert(key(&f.layout)) {
            continue;
        }
        let stem = f
            .layout
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let ext = f
            .layout
            .extension()
            .map(|e| e.to_string_lossy().into_owned());
        for n in 1.. {
            let name = match &ext {
                Some(ext) => format!("{stem}-{n}.{ext}"),
                None => format!("{stem}-{n}"),
            };
            let candidate = f.layout.with_file_name(name);
            if seen.insert(key(&candidate)) {
                f.layout = candidate;
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_folders_mirrors_layout_and_skips_output_dir() {
        let root = tempfile::tempdir().unwrap();
        let photos = root.path().join("photos");
        std::fs::create_dir_all(photos.join("2024")).unwrap();
        std::fs::create_dir_all(photos.join("out")).unwrap();
        std::fs::write(photos.join("a.jpg"), b"a").unwrap();
        std::fs::write(photos.join("2024").join("b.jpg"), b"b").unwrap();
        std::fs::write(photos.join("out").join("old.jxl"), b"c").unwrap();

        let found = collect(std::slice::from_ref(&photos), Some(&photos.join("out"))).unwrap();
        let layouts: Vec<_> = found.iter().map(|f| f.layout.clone()).collect();
        assert_eq!(
            layouts,
            vec![
                Path::new("photos").join("2024").join("b.jpg"),
                Path::new("photos").join("a.jpg"),
            ]
        );
    }

    #[test]
    fn colliding_file_names_get_suffixes() {
        let root = tempfile::tempdir().unwrap();
        for d in ["x", "y"] {
            std::fs::create_dir(root.path().join(d)).unwrap();
            std::fs::write(root.path().join(d).join("img.jpg"), d).unwrap();
        }
        let found = collect(
            &[root.path().join("x/img.jpg"), root.path().join("y/img.jpg")],
            None,
        )
        .unwrap();
        assert_eq!(found[0].layout, Path::new("img.jpg"));
        assert_eq!(found[1].layout, Path::new("img-1.jpg"));
    }

    #[test]
    fn names_that_differ_only_in_extension_or_case_get_suffixes() {
        let root = tempfile::tempdir().unwrap();
        for name in ["clip.MOV", "clip.mp4", "IMG.jpg", "img.png"] {
            std::fs::write(root.path().join(name), name).unwrap();
        }
        let found = collect(&[root.path().to_path_buf()], None).unwrap();
        let mut names: Vec<_> = found
            .iter()
            .map(|f| f.layout.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["IMG.jpg", "clip-1.mp4", "clip.MOV", "img-1.png"]);
    }

    #[test]
    fn missing_input_is_an_error() {
        assert!(collect(&[PathBuf::from("definitely/not/here.jpg")], None).is_err());
    }
}
