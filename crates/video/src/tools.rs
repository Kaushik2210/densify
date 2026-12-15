//! Finding ffmpeg/ffprobe and checking they have what densify needs.

use std::path::PathBuf;
use std::process::Command;

use densify_core::Mode;

use crate::{Result, VideoError};

#[derive(Debug, Clone)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    /// First line of `ffmpeg -version`.
    pub version: String,
    svtav1: bool,
    vmaf: bool,
    streamhash: bool,
}

fn output(cmd: &PathBuf, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Whether a `-encoders`/`-filters`/`-muxers` listing has an entry called `name`.
fn lists(listing: &str, name: &str) -> bool {
    listing
        .lines()
        .any(|l| l.split_whitespace().nth(1) == Some(name))
}

impl Tools {
    /// Find ffmpeg and ffprobe on PATH (or next to the densify binary) and note
    /// which of the pieces densify uses this build has.
    pub fn detect() -> Result<Self> {
        let ffmpeg = ffmpeg_sidecar::paths::ffmpeg_path();
        let ffprobe = ffmpeg_sidecar::ffprobe::ffprobe_path();
        let version = output(&ffmpeg, &["-hide_banner", "-version"])
            .ok_or_else(|| VideoError::ToolMissing("video needs ffmpeg on PATH".into()))?;
        output(&ffprobe, &["-hide_banner", "-version"])
            .ok_or_else(|| VideoError::ToolMissing("video needs ffprobe on PATH".into()))?;
        let list = |what| output(&ffmpeg, &["-hide_banner", what]).unwrap_or_default();
        let (encoders, filters, muxers) = (list("-encoders"), list("-filters"), list("-muxers"));
        Ok(Self {
            svtav1: lists(&encoders, "libsvtav1"),
            vmaf: lists(&filters, "libvmaf"),
            streamhash: lists(&muxers, "streamhash"),
            version: version.lines().next().unwrap_or_default().to_string(),
            ffmpeg,
            ffprobe,
        })
    }

    /// Check this ffmpeg can do `mode`: remuxing needs the streamhash muxer to
    /// verify copies; re-encoding also needs SVT-AV1 and libvmaf.
    pub fn require(&self, mode: Mode) -> Result<()> {
        let mut missing = Vec::new();
        if !self.streamhash {
            missing.push("the streamhash muxer");
        }
        if mode == Mode::Visual {
            if !self.svtav1 {
                missing.push("the libsvtav1 encoder");
            }
            if !self.vmaf {
                missing.push("the libvmaf filter");
            }
        }
        if missing.is_empty() {
            Ok(())
        } else {
            Err(VideoError::ToolMissing(format!(
                "this ffmpeg lacks {}; install a build that has them (a \"full\" build does)",
                missing.join(" and ")
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_names_in_ffmpeg_listings() {
        let listing = " V....D libsvtav1            SVT-AV1 encoder\n \
                       .. libvmaf           VV->V      Calculate the VMAF\n";
        assert!(super::lists(listing, "libsvtav1"));
        assert!(super::lists(listing, "libvmaf"));
        assert!(!super::lists(listing, "vmaf"));
    }
}
