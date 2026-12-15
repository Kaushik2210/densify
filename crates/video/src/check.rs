//! Checks an output must pass before it replaces anything.

use std::ffi::OsString;
use std::path::Path;

use serde_json::Value;

use crate::probe::{Probe, StreamKind, Video};
use crate::run::{Cancel, args, capture, ffmpeg, maps, read_timeout};
use crate::{Result, Tools, VideoError};

/// Streams worth hashing: everything except attachments (fonts in Matroska),
/// which have no packets.
pub(crate) fn hashable(probe: &Probe, streams: impl IntoIterator<Item = u32>) -> Vec<u32> {
    streams
        .into_iter()
        .filter(|&i| {
            probe
                .stream(i)
                .is_some_and(|s| s.kind != StreamKind::Attachment)
        })
        .collect()
}

/// SHA-256 of every packet of each listed stream, as `type,SHA256=...` in order.
/// Two lists are equal exactly when the streams carry identical packet data.
pub(crate) fn stream_hashes(tools: &Tools, file: &Path, streams: &[u32]) -> Result<Vec<String>> {
    if streams.is_empty() {
        return Ok(Vec::new());
    }
    let mut a = args!["-v", "error", "-nostdin", "-i", file];
    a.extend(maps(0, streams));
    a.extend(args![
        "-c",
        "copy",
        "-copy_unknown",
        "-f",
        "streamhash",
        "-hash",
        "sha256",
        "-"
    ]);
    let size = std::fs::metadata(file)?.len();
    let out = capture(&tools.ffmpeg, a, read_timeout(size))?;
    Ok(String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|l| l.split_once(',').map(|(_, rest)| rest.trim().to_string()))
        .collect())
}

/// Whether a metadata key holds a location (QuickTime `©xyz` shows up as
/// "location", Apple's as `com.apple.quicktime.location.*`).
pub fn is_location_tag(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    k.contains("location") || k.contains("gps") || k == "\u{a9}xyz" || k == "xyz"
}

/// File-level tags that are allowed to change: they describe the muxer, not the media.
const VOLATILE_TAGS: [&str; 5] = [
    "encoder",
    "major_brand",
    "minor_version",
    "compatible_brands",
    "duration",
];

/// Metadata keys the input has and the output lost.
pub(crate) fn lost_tags(input: &Probe, output: &Probe) -> Vec<String> {
    input
        .tags
        .keys()
        .filter(|k| !VOLATILE_TAGS.contains(&k.as_str()) && !output.tags.contains_key(*k))
        .cloned()
        .collect()
}

/// What changed between the input's and the output's main video, beyond the
/// codec: size, rotation, colour description and HDR metadata must all survive.
pub(crate) fn video_changes(input: &Video, output: &Video) -> Vec<String> {
    let mut changes = Vec::new();
    if (input.width, input.height) != (output.width, output.height) {
        changes.push(format!(
            "frame size {}x{} became {}x{}",
            input.width, input.height, output.width, output.height
        ));
    }
    if input.rotation != output.rotation {
        changes.push(format!(
            "rotation {} became {}",
            input.rotation, output.rotation
        ));
    }
    let colour = [
        (
            "colour primaries",
            &input.color.primaries,
            &output.color.primaries,
        ),
        ("transfer", &input.color.transfer, &output.color.transfer),
        ("colour matrix", &input.color.space, &output.color.space),
        (
            "mastering display",
            &input.mastering_display,
            &output.mastering_display,
        ),
    ];
    for (what, a, b) in colour {
        if a.is_some() && a != b {
            changes.push(format!("{what} {a:?} became {b:?}"));
        }
    }
    if input.content_light.is_some() && input.content_light != output.content_light {
        changes.push(format!(
            "content light level {:?} became {:?}",
            input.content_light, output.content_light
        ));
    }
    changes
}

/// The two files last equally long (within half a second).
pub(crate) fn same_duration(input: &Probe, output: &Probe) -> bool {
    (input.duration - output.duration).abs() <= 0.5
}

/// A stretch of a file: a sample, or a chunk's frames.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Window {
    /// Seconds from the start of the file.
    pub start: f64,
    /// `None` runs to the end.
    pub len: Option<f64>,
}

impl Window {
    /// Input options that cut the same frames from any file: ffmpeg decodes
    /// from the keyframe before `start`, drops frames until `start`, and stops
    /// before `start + len`.
    pub(crate) fn input_args(self) -> Vec<OsString> {
        let mut a = Vec::new();
        if self.start > 0.0 {
            a.extend(args!["-ss", format!("{:.6}", self.start)]);
        }
        if let Some(len) = self.len {
            a.extend(args!["-t", format!("{len:.6}")]);
        }
        a
    }

    /// Seconds covered, in a file `duration` long.
    pub(crate) fn secs(self, duration: f64) -> f64 {
        self.len.unwrap_or(duration - self.start).max(0.0)
    }
}

pub(crate) struct VmafRun<'a> {
    pub reference: &'a Path,
    pub ref_stream: u32,
    pub window: Option<Window>,
    pub video: &'a Video,
    pub work: &'a Path,
    /// Score one frame in this many (all frames are still decoded and aligned).
    pub subsample: u32,
    /// Length of the reference, for progress when there is no window.
    pub duration: f64,
    /// Threads for libvmaf.
    pub threads: usize,
    pub cancel: &'a Cancel,
}

/// Pooled (mean) VMAF of the first video stream of `distorted` against the
/// reference. Frames are paired by position, not timestamp, so variable frame
/// rate video lines up; a dropped or duplicated frame would misalign everything
/// after it and show up as a collapsed score.
pub(crate) fn vmaf(
    tools: &Tools,
    distorted: &Path,
    run: &VmafRun,
    on_fraction: &mut dyn FnMut(f64),
) -> Result<f64> {
    let v = run.video;
    let model = if u64::from(v.width) * u64::from(v.height) > 2560 * 1440 {
        "vmaf_4k_v0.6.1"
    } else {
        "vmaf_v0.6.1"
    };
    let prep = "settb=1/1000,setpts=N,format=yuv420p10le";
    let graph = format!(
        "[0:v:0]{prep}[d];[1:{ref}]{prep}[r];[d][r]libvmaf=model=version={model}:\
         log_fmt=json:log_path=vmaf.json:n_threads={threads}:n_subsample={sub}",
        ref = run.ref_stream,
        threads = run.threads.max(1),
        sub = run.subsample.max(1),
    );
    let log = run.work.join("vmaf.json");
    let _ = std::fs::remove_file(&log);
    // ffmpeg runs inside `work` (so the log path needs no escaping in the filter
    // graph), so relative input paths would resolve against the wrong folder.
    let distorted = std::path::absolute(distorted)?;
    let reference = std::path::absolute(run.reference)?;
    let mut a = args!["-noautorotate", "-i", distorted];
    if let Some(w) = run.window {
        a.extend(w.input_args());
    }
    a.extend(args!["-noautorotate", "-i", reference]);
    a.extend(args![
        "-lavfi",
        graph,
        "-an",
        "-sn",
        "-dn",
        "-fps_mode",
        "passthrough",
        "-f",
        "null",
        "null"
    ]);
    let secs = run.window.map_or(run.duration, |w| w.secs(run.duration));
    let expected = (secs * v.fps).max(1.0);
    ffmpeg(tools, &a, Some(run.work), run.cancel, &mut |_, frame| {
        on_fraction((f64::from(frame) / expected).min(1.0));
    })?;
    let doc: Value = serde_json::from_slice(&std::fs::read(&log)?)
        .map_err(|e| VideoError::Verification(format!("unreadable VMAF log: {e}")))?;
    let _ = std::fs::remove_file(&log);
    doc.pointer("/pooled_metrics/vmaf/mean")
        .and_then(Value::as_f64)
        .ok_or_else(|| VideoError::Verification("VMAF log has no pooled score".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::Color;

    fn video() -> Video {
        Video {
            index: 0,
            codec: "hevc".into(),
            width: 1920,
            height: 1080,
            pix_fmt: "yuv420p10le".into(),
            fps: 30.0,
            rotation: 90,
            color: Color {
                primaries: Some("bt2020".into()),
                transfer: Some("smpte2084".into()),
                space: Some("bt2020nc".into()),
                range: Some("tv".into()),
            },
            interlaced: false,
            dolby_vision: false,
            dolby_vision_config: None,
            mastering_display: Some("G(0.2650,0.6900)...".into()),
            content_light: Some((1000, 400)),
        }
    }

    #[test]
    fn identical_video_has_no_changes() {
        assert!(video_changes(&video(), &video()).is_empty());
    }

    #[test]
    fn lost_rotation_and_hdr_are_reported() {
        let mut out = video();
        out.rotation = 0;
        out.color.transfer = Some("bt709".into());
        out.content_light = None;
        let changes = video_changes(&video(), &out);
        assert_eq!(changes.len(), 3, "{changes:?}");
    }

    #[test]
    fn untagged_input_colour_does_not_need_matching() {
        let mut input = video();
        input.color.primaries = None;
        let mut out = video();
        out.color.primaries = Some("bt709".into());
        assert!(video_changes(&input, &out).is_empty());
    }
}
