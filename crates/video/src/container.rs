//! Which container an output goes in, and whether it can hold the streams.

use std::ffi::OsString;
use std::path::Path;

use crate::Tools;
use crate::probe::Probe;
use crate::run::{PROBE_TIMEOUT, args, capture, maps};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Container {
    Mp4,
    Mov,
    Matroska,
    Webm,
}

impl Container {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mov => "mov",
            Self::Matroska => "mkv",
            Self::Webm => "webm",
        }
    }

    fn muxer(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mov => "mov",
            Self::Matroska => "matroska",
            Self::Webm => "webm",
        }
    }

    /// Output options: keep file metadata and chapters; for MP4/MOV also keep
    /// QuickTime metadata keys (camera make, location...) and put the index first
    /// so playback can start before the whole file is read.
    pub(crate) fn output_args(self, metadata_from: u32) -> Vec<OsString> {
        let from = metadata_from.to_string();
        let mut a = args!["-map_metadata", &from, "-map_chapters", &from];
        if matches!(self, Self::Mp4 | Self::Mov) {
            a.extend(args!["-movflags", "+faststart+use_metadata_tags"]);
        }
        a.extend(args!["-f", self.muxer()]);
        a
    }

    /// The input's own container, for a remux. AVI becomes Matroska, which holds
    /// anything AVI can.
    pub(crate) fn of_input(probe: &Probe, path: &Path) -> Option<Self> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let format = probe.format.as_str();
        if format.contains("matroska") || format.contains("webm") {
            Some(if ext == "webm" {
                Self::Webm
            } else {
                Self::Matroska
            })
        } else if format.starts_with("mov") {
            Some(if matches!(ext.as_str(), "mov" | "qt") {
                Self::Mov
            } else {
                Self::Mp4
            })
        } else if format == "avi" {
            Some(Self::Matroska)
        } else {
            None
        }
    }

    /// Where an AV1 re-encode can go, best first. ffmpeg won't put AV1 in MOV,
    /// so QuickTime files become MP4.
    pub(crate) fn for_av1(input: Self) -> &'static [Self] {
        match input {
            Self::Mp4 | Self::Mov => &[Self::Mp4, Self::Matroska],
            Self::Matroska => &[Self::Matroska],
            Self::Webm => &[Self::Webm, Self::Matroska],
        }
    }

    /// Try copying the first second of `streams` into this container. Cheap, and
    /// catches streams it can't hold before hours go into an encode.
    pub(crate) fn accepts(self, tools: &Tools, input: &Path, streams: &[u32], work: &Path) -> bool {
        if streams.is_empty() {
            return true;
        }
        let out = work.join(format!("mux-test.{}", self.extension()));
        let mut a = args!["-v", "error", "-nostdin", "-y", "-i", input];
        a.extend(maps(0, streams));
        a.extend(args!["-c", "copy", "-copy_unknown", "-t", "1"]);
        a.extend(self.output_args(0));
        a.push(out.clone().into());
        let ok = capture(&tools.ffmpeg, a, PROBE_TIMEOUT).is_ok();
        let _ = std::fs::remove_file(&out);
        ok
    }
}
