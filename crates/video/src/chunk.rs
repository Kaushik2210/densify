//! Cutting a video into chunks at scene changes. Each chunk gets its own CRF
//! and is encoded separately (several at once), and finished chunks are
//! recorded on disk so an interrupted job carries on where it stopped.
//!
//! Chunks are cut by frame, not by time: each one starts just before its first
//! frame's timestamp and stops just before the next chunk's first frame, so
//! every frame lands in exactly one chunk. Joined with the concat demuxer, each
//! chunk is placed at its first frame's original time.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::check::Window;
use crate::probe::Video;
use crate::run::{Cancel, args, capture, ffmpeg, read_timeout};
use crate::{Result, Tools, VideoError};

/// Scenes are merged until a chunk lasts at least this long: each chunk costs
/// a few sample encodes and a keyframe, so tiny chunks don't pay.
pub(crate) const MIN_CHUNK: f64 = 15.0;
/// Longer stretches without a scene change are split evenly.
pub(crate) const MAX_CHUNK: f64 = 90.0;
/// How far before a frame's timestamp a cut is placed, so rounding can't move
/// the frame to the wrong side.
const CUT_MARGIN: f64 = 0.001;

/// Presentation times of every frame of stream `index` of `file`, in seconds
/// from `start` (the file's start), ascending. Read from packet headers, so no
/// decoding. `None` if any frame lacks a timestamp.
pub(crate) fn frame_times(
    tools: &Tools,
    file: &Path,
    index: u32,
    start: f64,
) -> Result<Option<Vec<f64>>> {
    let size = std::fs::metadata(file)?.len();
    let out = capture(
        &tools.ffprobe,
        args![
            "-v",
            "error",
            "-select_streams",
            index.to_string(),
            "-show_entries",
            "packet=pts_time,flags",
            "-of",
            "csv=p=0",
            file
        ],
        read_timeout(size),
    )?;
    let mut times = Vec::new();
    for line in String::from_utf8_lossy(&out).lines() {
        let (pts, flags) = line.split_once(',').unwrap_or((line, ""));
        // Packets the demuxer marks for discard (edit lists) are never shown.
        if flags.contains('D') {
            continue;
        }
        match pts.trim().parse::<f64>() {
            Ok(t) => times.push(t - start),
            Err(_) => return Ok(None),
        }
    }
    times.sort_by(f64::total_cmp);
    Ok(Some(times))
}

/// Times of scene changes in the main video, in seconds from the file start.
/// Frames are shrunk before comparing, which is plenty to see a cut.
pub(crate) fn scene_cuts(
    tools: &Tools,
    input: &Path,
    video: &Video,
    duration: f64,
    work: &Path,
    cancel: &Cancel,
    on_fraction: &mut dyn FnMut(f64),
) -> Result<Vec<f64>> {
    let log = work.join("scenes.txt");
    let _ = std::fs::remove_file(&log);
    // Every frame passes through (so progress keeps moving through long
    // scenes); metadata is printed only for frames that start a scene.
    let filter = "scale=w=320:h=-2:flags=fast_bilinear,scdet=threshold=10,\
                  metadata=print:key=lavfi.scd.time:file=scenes.txt";
    let input = std::path::absolute(input)?;
    let a = args![
        "-noautorotate",
        "-i",
        input,
        "-map",
        format!("0:{}", video.index),
        "-an",
        "-sn",
        "-dn",
        "-vf",
        filter,
        "-fps_mode",
        "passthrough",
        "-f",
        "null",
        "null"
    ];
    let duration = duration.max(0.001);
    ffmpeg(tools, &a, Some(work), cancel, &mut |t, _| {
        on_fraction((t / duration).clamp(0.0, 1.0));
    })?;
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    let _ = std::fs::remove_file(&log);
    Ok(parse_scene_log(&text))
}

/// `pts_time` of each frame in a `metadata=print` log.
fn parse_scene_log(text: &str) -> Vec<f64> {
    text.lines()
        .filter_map(|l| l.split("pts_time:").nth(1))
        .filter_map(|t| t.split_whitespace().next()?.parse().ok())
        .collect()
}

/// Split `frames` (sorted times) into chunks `[first, end)` of frame indices:
/// boundaries at scene cuts, merged to at least [`MIN_CHUNK`] seconds, long
/// ones split to at most [`MAX_CHUNK`].
pub(crate) fn plan(frames: &[f64], cuts: &[f64]) -> Vec<(usize, usize)> {
    let n = frames.len();
    if n < 2 {
        return vec![(0, n)];
    }
    let frame_len = frames[n - 1] - frames[n - 2];
    let time = |i: usize| {
        if i < n {
            frames[i]
        } else {
            frames[n - 1] + frame_len
        }
    };
    let mut cut_frames: Vec<usize> = cuts
        .iter()
        .map(|&t| frames.partition_point(|&f| f < t - frame_len / 2.0))
        .filter(|&i| i > 0 && i < n)
        .collect();
    cut_frames.sort_unstable();
    cut_frames.dedup();

    let mut starts = vec![0];
    for c in cut_frames {
        if time(c) - time(*starts.last().unwrap()) >= MIN_CHUNK {
            starts.push(c);
        }
    }
    if starts.len() > 1 && time(n) - time(*starts.last().unwrap()) < MIN_CHUNK {
        starts.pop();
    }

    let mut chunks = Vec::new();
    for (k, &first) in starts.iter().enumerate() {
        let end = starts.get(k + 1).copied().unwrap_or(n);
        let len = time(end) - time(first);
        let parts = ((len / MAX_CHUNK).ceil() as usize).clamp(1, end - first);
        let mut from = first;
        for p in 1..parts {
            let t = time(first) + len * p as f64 / parts as f64;
            let to = frames.partition_point(|&f| f < t).clamp(from + 1, end - 1);
            chunks.push((from, to));
            from = to;
        }
        chunks.push((from, end));
    }
    chunks
}

/// The sample-measured CRF for a chunk.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub(crate) struct Probed {
    /// `None` when even the lowest CRF misses the target.
    pub crf: Option<u8>,
    /// Estimated encoded bytes of the whole chunk at that CRF.
    pub bytes: f64,
}

/// A chunk encoded and verified.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub(crate) struct Encoded {
    pub crf: u8,
    pub vmaf: f64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct Chunk {
    /// Frame indices `[first, end)`.
    pub first: usize,
    pub end: usize,
    /// Seconds from the file start of the first frame.
    pub start: f64,
    /// Seconds from the first frame to the next chunk's; `None` for the last.
    pub len: Option<f64>,
    #[serde(default)]
    pub probed: Option<Probed>,
    #[serde(default)]
    pub encoded: Option<Encoded>,
}

impl Chunk {
    pub fn frames(&self) -> usize {
        self.end - self.first
    }

    /// The input options that cut exactly this chunk's frames from the input.
    pub fn window(&self) -> Window {
        let start = if self.first == 0 {
            0.0
        } else {
            self.start - CUT_MARGIN
        };
        Window {
            start,
            len: self.len,
        }
    }

    pub fn secs(&self, duration: f64) -> f64 {
        self.len.unwrap_or(duration - self.start).max(0.0)
    }
}

pub(crate) fn chunks_from(frames: &[f64], bounds: &[(usize, usize)]) -> Vec<Chunk> {
    bounds
        .iter()
        .map(|&(first, end)| Chunk {
            first,
            end,
            start: frames[first],
            len: frames.get(end).map(|&next| next - frames[first]),
            probed: None,
            encoded: None,
        })
        .collect()
}

/// Everything about a job's chunks, saved after each step so a restart can
/// pick up from it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct State {
    /// Identifies the input and settings; a saved state with another key is ignored.
    pub key: String,
    pub chunks: Vec<Chunk>,
}

impl State {
    const FILE: &'static str = "chunks.json";

    pub fn chunk_path(work: &Path, i: usize) -> PathBuf {
        work.join(format!("chunk-{i:05}.mp4"))
    }

    /// The saved state in `work` for `key`, with chunks whose file has gone
    /// missing or changed marked as not encoded.
    pub fn load(work: &Path, key: &str) -> Option<State> {
        let mut state: State =
            serde_json::from_slice(&std::fs::read(work.join(Self::FILE)).ok()?).ok()?;
        if state.key != key {
            return None;
        }
        for (i, c) in state.chunks.iter_mut().enumerate() {
            if let Some(e) = c.encoded {
                let size = std::fs::metadata(Self::chunk_path(work, i)).map(|m| m.len());
                if size.ok() != Some(e.bytes) {
                    c.encoded = None;
                }
            }
        }
        Some(state)
    }

    /// Write atomically: a crash mid-write leaves the previous state.
    pub fn save(&self, work: &Path) -> Result<()> {
        let json = serde_json::to_vec_pretty(self)
            .map_err(|e| VideoError::Ffmpeg(format!("cannot save chunk state: {e}")))?;
        let tmp = work.join(format!("{}.tmp", Self::FILE));
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, work.join(Self::FILE))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(secs: f64, fps: f64) -> Vec<f64> {
        (0..(secs * fps).round() as usize)
            .map(|i| i as f64 / fps)
            .collect()
    }

    fn lengths(f: &[f64], chunks: &[(usize, usize)]) -> Vec<f64> {
        let step = f[1] - f[0];
        chunks
            .iter()
            .map(|&(a, b)| {
                let end = f.get(b).copied().unwrap_or(f[f.len() - 1] + step);
                ((end - f[a]) * 10.0).round() / 10.0
            })
            .collect()
    }

    #[test]
    fn chunks_cover_every_frame_once() {
        let f = frames(600.0, 30.0);
        let cuts = [4.0, 20.0, 21.0, 50.0, 300.0, 599.0];
        let c = plan(&f, &cuts);
        assert_eq!(c[0].0, 0);
        assert_eq!(c.last().unwrap().1, f.len());
        for w in c.windows(2) {
            assert_eq!(w[0].1, w[1].0);
        }
    }

    #[test]
    fn cuts_close_together_are_merged_and_long_scenes_split() {
        let f = frames(240.0, 25.0);
        // Scenes at 4 s and 10 s are too short to stand alone; 20 s is a cut;
        // the scene from 20 s runs 220 s and is split into three.
        let c = plan(&f, &[4.0, 10.0, 20.0]);
        let l = lengths(&f, &c);
        assert_eq!(l.len(), 4, "{l:?}");
        assert_eq!(l[0], 20.0);
        assert!(l[1..].iter().all(|&x| (x - 73.3).abs() <= 0.11), "{l:?}");
        assert_eq!(c[1].0, 500); // starts exactly at the cut
    }

    #[test]
    fn a_short_tail_joins_the_chunk_before_it() {
        let f = frames(40.0, 30.0);
        let c = plan(&f, &[18.0, 35.0]);
        assert_eq!(lengths(&f, &c), vec![18.0, 22.0]);
    }

    #[test]
    fn short_clips_are_one_chunk() {
        let f = frames(8.0, 30.0);
        assert_eq!(plan(&f, &[2.0, 4.0]), vec![(0, 240)]);
        assert_eq!(plan(&[0.0], &[]), vec![(0, 1)]);
    }

    #[test]
    fn chunk_windows_start_just_before_their_first_frame() {
        let f = frames(40.0, 30.0);
        let chunks = chunks_from(&f, &plan(&f, &[18.0]));
        assert_eq!(chunks[0].window().start, 0.0);
        let w = chunks[1].window();
        assert!(w.start < 18.0 && w.start > 18.0 - 1.0 / 30.0);
        assert_eq!(w.len, None);
        assert!((chunks[0].len.unwrap() - 18.0).abs() < 1e-9);
    }

    #[test]
    fn reads_scene_change_times_from_the_log() {
        let log = "frame:0    pts:120120  pts_time:4.004\nlavfi.scd.time=4.004\n\
                   frame:1    pts:240240  pts_time:8.008\nlavfi.scd.time=8.008\n";
        assert_eq!(parse_scene_log(log), vec![4.004, 8.008]);
    }

    #[test]
    fn saved_state_is_ignored_for_other_settings_or_lost_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let f = frames(40.0, 30.0);
        let mut chunks = chunks_from(&f, &plan(&f, &[18.0]));
        chunks[0].encoded = Some(Encoded {
            crf: 30,
            vmaf: 95.5,
            bytes: 5,
        });
        chunks[1].encoded = Some(Encoded {
            crf: 32,
            vmaf: 95.1,
            bytes: 7,
        });
        std::fs::write(State::chunk_path(dir.path(), 0), b"12345").unwrap();
        let state = State {
            key: "k".into(),
            chunks,
        };
        state.save(dir.path()).unwrap();
        assert!(State::load(dir.path(), "other").is_none());
        let loaded = State::load(dir.path(), "k").unwrap();
        assert!(loaded.chunks[0].encoded.is_some());
        assert!(loaded.chunks[1].encoded.is_none(), "its file is missing");
    }
}
