//! Path handling that can never write outside the output directory or over an input.

use std::fs::{File, OpenOptions};
use std::path::{Component, Path, PathBuf};

use crate::{Error, Result};

/// Join `rel` onto `base`, refusing anything that could escape `base`:
/// absolute paths, drive prefixes, root components and `..`.
pub fn safe_join(base: &Path, rel: &Path) -> Result<PathBuf> {
    let mut out = base.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(Error::PathTraversal(rel.to_path_buf()));
            }
        }
    }
    if out == base {
        return Err(Error::PathTraversal(rel.to_path_buf()));
    }
    Ok(out)
}

/// The path of `file` relative to `root`, used to mirror input folder layout in the
/// output directory. Falls back to the bare file name when `file` is not under `root`.
pub fn layout_path(root: &Path, file: &Path) -> PathBuf {
    match file.strip_prefix(root) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel.to_path_buf(),
        _ => file
            .file_name()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("unnamed")),
    }
}

/// `rel` with its extension replaced, e.g. `a/b.jpg` -> `a/b.jxl`.
pub fn with_extension(rel: &Path, ext: &str) -> PathBuf {
    rel.with_extension(ext)
}

/// Best-effort absolute, normalised form of a path that may not exist yet:
/// canonicalise the deepest existing ancestor and append the rest.
fn normalise(path: &Path) -> PathBuf {
    let mut existing = path;
    let mut tail = Vec::new();
    loop {
        if let Ok(canon) = existing.canonicalize() {
            let mut out = canon;
            for part in tail.iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                existing = if parent.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    parent
                };
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// Refuse `output` if it resolves to any of `inputs`.
pub fn ensure_not_input(output: &Path, inputs: &[PathBuf]) -> Result<()> {
    let out = normalise(output);
    if inputs.iter().any(|input| normalise(input) == out) {
        return Err(Error::WouldOverwriteInput(output.to_path_buf()));
    }
    Ok(())
}

/// Create a brand-new output file. Fails if anything already exists at `path`,
/// so an output can never clobber an existing file (an original included).
pub fn create_new_output(path: &Path) -> Result<File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(OpenOptions::new().write(true).create_new(true).open(path)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_join_accepts_nested_relative_paths() {
        let base = Path::new("out");
        assert_eq!(
            safe_join(base, Path::new("a/./b.jxl")).unwrap(),
            Path::new("out").join("a").join("b.jxl")
        );
    }

    #[test]
    fn safe_join_rejects_escapes() {
        let base = Path::new("out");
        for bad in ["../x", "a/../../x", "/etc/passwd", "", "."] {
            assert!(safe_join(base, Path::new(bad)).is_err(), "{bad:?} accepted");
        }
        #[cfg(windows)]
        for bad in [r"C:\Windows\x", r"\\server\share\x", r"\x"] {
            assert!(safe_join(base, Path::new(bad)).is_err(), "{bad:?} accepted");
        }
    }

    #[test]
    fn layout_mirrors_input_tree() {
        let root = Path::new("photos");
        assert_eq!(
            layout_path(root, &root.join("2024").join("a.jpg")),
            Path::new("2024").join("a.jpg")
        );
        assert_eq!(
            layout_path(root, Path::new("elsewhere/b.jpg")),
            Path::new("b.jpg")
        );
    }

    #[test]
    fn refuses_to_target_an_input() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("a.jpg");
        std::fs::write(&input, b"x").unwrap();
        let sneaky = dir.path().join("sub").join("..").join("a.jpg");
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        assert!(ensure_not_input(&sneaky, std::slice::from_ref(&input)).is_err());
        assert!(ensure_not_input(&dir.path().join("a.jxl"), &[input]).is_ok());
    }

    #[test]
    fn create_new_output_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deep").join("x.jxl");
        create_new_output(&path).unwrap();
        assert!(create_new_output(&path).is_err());
    }
}
