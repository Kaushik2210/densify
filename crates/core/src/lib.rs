//! Core of densify: shared by the CLI, the server and (in part) the browser build.
//!
//! - [`kind`] identifies media by magic bytes, never by extension.
//! - [`manifest`] is the persisted, resumable record of a job.
//! - [`verify`] holds the checks every output must pass before it is marked done.
//! - [`estimate`] has the typical sizes the analyze step shows for video and HEIC.
//! - [`paths`] keeps output paths inside their output directory and away from inputs.

pub mod error;
pub mod estimate;
pub mod kind;
pub mod manifest;
pub mod paths;
pub mod verify;

pub use error::{Error, Result};
pub use kind::{Category, MediaKind};
pub use manifest::{
    DolbyVisionPolicy, Entry, EntryStatus, JobSettings, LivePhotoPolicy, Manifest, Mode,
    MotionPhotoPolicy,
};
pub use verify::{Decision, Verification};

/// Byte count in decimal units, e.g. `1.5 MB`, as shown in reports.
pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut unit = 0;
    while v >= 1000.0 && unit < UNITS.len() - 1 {
        v /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::human_bytes;

    #[test]
    fn formats_bytes() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(999), "999 B");
        assert_eq!(human_bytes(1_500), "1.5 KB");
        assert_eq!(human_bytes(2_000_000_000), "2.0 GB");
    }
}
