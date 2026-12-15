//! What's in a video file, from `ffprobe -of json`.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

use crate::run::{PROBE_TIMEOUT, args, capture};
use crate::{Result, Tools, VideoError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    Video,
    Audio,
    Subtitle,
    Data,
    Attachment,
    Other,
}

#[derive(Debug, Clone)]
pub struct Stream {
    pub index: u32,
    pub kind: StreamKind,
    pub codec: String,
    /// Container tag such as `avc1` or `tmcd`.
    pub tag: String,
    /// Cover art stored as a video stream.
    pub attached_pic: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Color {
    pub primaries: Option<String>,
    pub transfer: Option<String>,
    pub space: Option<String>,
    pub range: Option<String>,
}

impl Color {
    /// PQ (HDR10/HDR10+) or HLG.
    pub fn is_hdr(&self) -> bool {
        matches!(self.transfer.as_deref(), Some("smpte2084" | "arib-std-b67"))
    }
}

#[derive(Debug, Clone)]
pub struct Video {
    pub index: u32,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub pix_fmt: String,
    pub fps: f64,
    /// Display rotation in degrees from the display matrix, if any.
    pub rotation: i32,
    pub color: Color,
    pub interlaced: bool,
    pub dolby_vision: bool,
    /// Dolby Vision (profile, base-layer compatibility id), when the file
    /// has a configuration record.
    pub dolby_vision_config: Option<(u32, u32)>,
    /// HDR10 mastering display, normalised to one string so two files compare.
    pub mastering_display: Option<String>,
    /// (MaxCLL, MaxFALL).
    pub content_light: Option<(u32, u32)>,
}

impl Video {
    /// 4:2:0 chroma subsampling, the only kind SVT-AV1 encodes.
    pub fn is_420(&self) -> bool {
        let f = self.pix_fmt.as_str();
        f.contains("420") || matches!(f, "nv12" | "nv21") || f.starts_with("p01")
    }

    /// Bits per sample, read from the pixel format name (8 when it doesn't say).
    pub fn bit_depth(&self) -> u32 {
        bit_depth(&self.pix_fmt)
    }
}

fn bit_depth(pix_fmt: &str) -> u32 {
    // Semi-planar formats: p010le, p016le, p210le...
    if let Some(d) = pix_fmt
        .strip_prefix('p')
        .and_then(|rest| rest.get(1..3))
        .and_then(|d| d.parse().ok())
    {
        return d;
    }
    [16, 14, 12, 10, 9]
        .into_iter()
        .find(|d| pix_fmt.contains(&format!("p{d}")))
        .unwrap_or(8)
}

#[derive(Debug, Clone)]
pub struct Probe {
    /// ffprobe's `format_name`, e.g. `mov,mp4,m4a,3gp,3g2,mj2`.
    pub format: String,
    pub duration: f64,
    /// Where the file's timeline starts, in seconds; ffmpeg's `-ss` and
    /// timestamps in filters count from here.
    pub start: f64,
    pub streams: Vec<Stream>,
    /// The main video stream (first video that isn't cover art).
    pub video: Option<Video>,
    /// File-level metadata (title, creation time, location...), keys lowercased.
    pub tags: BTreeMap<String, String>,
}

impl Probe {
    pub fn stream(&self, index: u32) -> Option<&Stream> {
        self.streams.iter().find(|s| s.index == index)
    }
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .filter(|x| !x.is_empty() && *x != "unknown" && *x != "unspecified")
        .map(str::to_string)
}

fn ratio(x: &str) -> Option<f64> {
    match x.split_once('/') {
        Some((a, b)) => {
            let (a, b) = (a.parse::<f64>().ok()?, b.parse::<f64>().ok()?);
            (b != 0.0).then(|| a / b)
        }
        None => x.parse().ok(),
    }
}

fn side_data<'a>(v: &'a Value, kind: &str) -> Option<&'a Value> {
    v.get("side_data_list")?
        .as_array()?
        .iter()
        .find(|d| d.get("side_data_type").and_then(Value::as_str) == Some(kind))
}

/// `G(x,y)B(x,y)R(x,y)WP(x,y)L(max,min)` from ffprobe's mastering display side data.
fn mastering(d: &Value) -> Option<String> {
    let r = |k: &str| d.get(k).and_then(Value::as_str).and_then(ratio);
    Some(format!(
        "G({:.4},{:.4})B({:.4},{:.4})R({:.4},{:.4})WP({:.4},{:.4})L({:.4},{:.4})",
        r("green_x")?,
        r("green_y")?,
        r("blue_x")?,
        r("blue_y")?,
        r("red_x")?,
        r("red_y")?,
        r("white_point_x")?,
        r("white_point_y")?,
        r("max_luminance")?,
        r("min_luminance")?,
    ))
}

fn content_light(d: &Value) -> Option<(u32, u32)> {
    let n = |k: &str| d.get(k).and_then(Value::as_u64).map(|x| x as u32);
    Some((n("max_content")?, n("max_average")?))
}

pub fn parse(json: &[u8]) -> Result<Probe> {
    let doc: Value = serde_json::from_slice(json).map_err(|e| VideoError::Probe(e.to_string()))?;
    let format = doc.get("format").cloned().unwrap_or(Value::Null);
    let mut streams = Vec::new();
    let mut video = None;
    for st in doc
        .get("streams")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let index = st.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
        let codec = s(st, "codec_name").unwrap_or_default();
        let tag = s(st, "codec_tag_string").unwrap_or_default();
        let kind = match st.get("codec_type").and_then(Value::as_str) {
            Some("video") => StreamKind::Video,
            Some("audio") => StreamKind::Audio,
            Some("subtitle") => StreamKind::Subtitle,
            Some("data") => StreamKind::Data,
            Some("attachment") => StreamKind::Attachment,
            _ => StreamKind::Other,
        };
        let attached_pic = st
            .pointer("/disposition/attached_pic")
            .and_then(Value::as_u64)
            == Some(1);
        if kind == StreamKind::Video && !attached_pic && video.is_none() {
            let rotation = side_data(st, "Display Matrix")
                .and_then(|d| d.get("rotation"))
                .and_then(Value::as_f64)
                .map(|r| r.round() as i32)
                .or_else(|| {
                    st.pointer("/tags/rotate")
                        .and_then(Value::as_str)
                        .and_then(|r| r.parse().ok())
                })
                .unwrap_or(0);
            video = Some(Video {
                index,
                codec: codec.clone(),
                width: st.get("width").and_then(Value::as_u64).unwrap_or(0) as u32,
                height: st.get("height").and_then(Value::as_u64).unwrap_or(0) as u32,
                pix_fmt: s(st, "pix_fmt").unwrap_or_default(),
                fps: s(st, "avg_frame_rate")
                    .and_then(|r| ratio(&r))
                    .filter(|f| f.is_finite() && *f > 0.0)
                    .or_else(|| s(st, "r_frame_rate").and_then(|r| ratio(&r)))
                    .unwrap_or(30.0),
                rotation,
                color: Color {
                    primaries: s(st, "color_primaries"),
                    transfer: s(st, "color_transfer"),
                    space: s(st, "color_space"),
                    range: s(st, "color_range"),
                },
                interlaced: matches!(
                    s(st, "field_order").as_deref(),
                    Some("tt" | "bb" | "tb" | "bt")
                ),
                dolby_vision: side_data(st, "DOVI configuration record").is_some()
                    || matches!(tag.as_str(), "dvh1" | "dvhe" | "dva1" | "dvav" | "dav1"),
                dolby_vision_config: side_data(st, "DOVI configuration record").and_then(|d| {
                    let n = |k: &str| d.get(k).and_then(Value::as_u64).map(|v| v as u32);
                    Some((
                        n("dv_profile")?,
                        n("dv_bl_signal_compatibility_id").unwrap_or(0),
                    ))
                }),
                mastering_display: side_data(st, "Mastering display metadata").and_then(mastering),
                content_light: side_data(st, "Content light level metadata")
                    .and_then(content_light),
            });
        }
        streams.push(Stream {
            index,
            kind,
            codec,
            tag,
            attached_pic,
        });
    }
    let tags = format
        .get("tags")
        .and_then(Value::as_object)
        .map(|t| {
            t.iter()
                .map(|(k, v)| (k.to_lowercase(), v.as_str().unwrap_or_default().to_string()))
                .collect()
        })
        .unwrap_or_default();
    Ok(Probe {
        tags,
        format: s(&format, "format_name").unwrap_or_default(),
        duration: s(&format, "duration")
            .and_then(|d| d.parse().ok())
            .unwrap_or(0.0),
        start: s(&format, "start_time")
            .and_then(|d| d.parse().ok())
            .unwrap_or(0.0),
        streams,
        video,
    })
}

/// Probe `path`. For HDR video, HDR10 metadata often lives in the first frames
/// rather than the stream header (HEVC SEI), so those are read too.
pub fn probe(tools: &Tools, path: &Path) -> Result<Probe> {
    let json = capture(
        &tools.ffprobe,
        args![
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            path
        ],
        PROBE_TIMEOUT,
    )?;
    let mut probe = parse(&json)?;
    if let Some(v) = probe.video.as_mut()
        && v.color.is_hdr()
        && (v.mastering_display.is_none() || v.content_light.is_none())
    {
        let frame = capture(
            &tools.ffprobe,
            args![
                "-v",
                "error",
                "-print_format",
                "json",
                "-select_streams",
                format!("{}", v.index),
                "-read_intervals",
                "%+#5",
                "-show_entries",
                "frame_side_data_list",
                path
            ],
            PROBE_TIMEOUT,
        )?;
        let doc: Value =
            serde_json::from_slice(&frame).map_err(|e| VideoError::Probe(e.to_string()))?;
        for f in doc
            .get("frames")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if v.mastering_display.is_none() {
                v.mastering_display =
                    side_data(f, "Mastering display metadata").and_then(mastering);
            }
            if v.content_light.is_none() {
                v.content_light =
                    side_data(f, "Content light level metadata").and_then(content_light);
            }
        }
    }
    Ok(probe)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IPHONE_HDR: &str = r#"{
      "streams": [
        {"index": 0, "codec_name": "hevc", "codec_type": "video", "codec_tag_string": "hvc1",
         "width": 3840, "height": 2160, "pix_fmt": "yuv420p10le", "avg_frame_rate": "30000/1001",
         "color_range": "tv", "color_space": "bt2020nc", "color_transfer": "arib-std-b67",
         "color_primaries": "bt2020", "field_order": "progressive",
         "disposition": {"attached_pic": 0},
         "side_data_list": [{"side_data_type": "Display Matrix", "rotation": -90}]},
        {"index": 1, "codec_name": "aac", "codec_type": "audio", "disposition": {"attached_pic": 0}},
        {"index": 2, "codec_name": "", "codec_type": "data", "disposition": {"attached_pic": 0}}
      ],
      "format": {"format_name": "mov,mp4,m4a,3gp,3g2,mj2", "duration": "12.345",
                 "tags": {"creation_time": "2024-05-01T10:00:00.000000Z",
                          "com.apple.quicktime.make": "Apple"}}
    }"#;

    #[test]
    fn reads_phone_hdr_video() {
        let p = parse(IPHONE_HDR.as_bytes()).unwrap();
        let v = p.video.clone().unwrap();
        assert_eq!((v.width, v.height, v.rotation), (3840, 2160, -90));
        assert!(v.color.is_hdr() && v.is_420() && !v.interlaced && !v.dolby_vision);
        assert!((v.fps - 29.97).abs() < 0.01);
        assert_eq!(p.duration, 12.345);
        assert_eq!(p.streams[2].kind, StreamKind::Data);
        assert_eq!(p.tags["com.apple.quicktime.make"], "Apple");
        assert_eq!(p.stream(1).unwrap().codec, "aac");
    }

    #[test]
    fn detects_dolby_vision_and_cover_art() {
        let json = r#"{"streams": [
            {"index": 0, "codec_name": "mjpeg", "codec_type": "video", "disposition": {"attached_pic": 1}},
            {"index": 1, "codec_name": "hevc", "codec_type": "video", "codec_tag_string": "dvh1",
             "pix_fmt": "yuv420p10le", "disposition": {"attached_pic": 0}}],
            "format": {"format_name": "mov,mp4", "duration": "1"}}"#;
        let v = parse(json.as_bytes()).unwrap().video.unwrap();
        assert_eq!(v.index, 1);
        assert!(v.dolby_vision);
    }

    #[test]
    fn reads_bit_depth_from_pixel_formats() {
        for (fmt, depth) in [
            ("yuv420p", 8),
            ("yuvj420p", 8),
            ("nv12", 8),
            ("yuv420p10le", 10),
            ("p010le", 10),
            ("yuv422p12le", 12),
            ("p016le", 16),
        ] {
            assert_eq!(bit_depth(fmt), depth, "{fmt}");
        }
    }

    #[test]
    fn normalises_mastering_display() {
        let d: Value = serde_json::from_str(
            r#"{"red_x": "34000/50000", "red_y": "16000/50000", "green_x": "13250/50000",
                "green_y": "34500/50000", "blue_x": "7500/50000", "blue_y": "3000/50000",
                "white_point_x": "15635/50000", "white_point_y": "16450/50000",
                "min_luminance": "50/10000", "max_luminance": "10000000/10000"}"#,
        )
        .unwrap();
        assert_eq!(
            mastering(&d).unwrap(),
            "G(0.2650,0.6900)B(0.1500,0.0600)R(0.6800,0.3200)WP(0.3127,0.3290)L(1000.0000,0.0050)"
        );
    }
}
