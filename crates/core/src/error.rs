use std::path::PathBuf;

/// Errors raised by densify-core.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("manifest is not valid JSON: {0}")]
    ManifestFormat(#[from] serde_json::Error),

    #[error("manifest version {found} is not supported (expected {expected})")]
    ManifestVersion { found: u32, expected: u32 },

    #[error("path escapes its base directory: {0}")]
    PathTraversal(PathBuf),

    #[error("output path would overwrite an input: {0}")]
    WouldOverwriteInput(PathBuf),

    #[error("no manifest entry with id {0}")]
    UnknownEntry(usize),
}

pub type Result<T> = std::result::Result<T, Error>;
