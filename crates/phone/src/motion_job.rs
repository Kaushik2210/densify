//! Compressing Motion Photos: rebuild one with a re-encoded video, or split it
//! into a photo and a video file.

use std::path::Path;

use densify_core::{Mode, Verification};
use densify_video::{Progress, Tools};

use crate::error::{PhoneError, Result};
use crate::motion::MotionPhoto;
use crate::video::{VideoOutcome, VideoSettings, compress_bytes, describe};

/// What to do with a Motion Photo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Re-encode the video and put it back: still one Motion Photo.
    Rebuild,
    /// Write the photo and the video as two files.
    Split,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MotionOutcome {
    /// One rebuilt Motion Photo (a JPEG).
    Rebuilt {
        data: Vec<u8>,
        verification: Verification,
        notes: Vec<String>,
    },
    /// Two files: the photo (`.jxl` or `.jpg`) and the video (`.mp4`, or
    /// what the video pipeline chose).
    Split {
        still: Vec<u8>,
        still_ext: &'static str,
        video: Vec<u8>,
        video_ext: String,
        verification: Verification,
        notes: Vec<String>,
    },
    NoGain(String),
    Skipped(String),
}

/// Set the Motion Photo flags in a photo's XMP to 0 (same length), for a
/// photo that no longer carries its video.
fn clear_motion_flags(jpeg: &mut [u8]) -> bool {
    let Some(r) = densify_image::jpeg::xmp_range(jpeg) else {
        return false;
    };
    let mut changed = false;
    let x = String::from_utf8_lossy(&jpeg[r.clone()]).into_owned();
    for name in ["MotionPhoto", "MicroVideo"] {
        if let Some(v) =
            crate::xmpscan::property(&x, "http://ns.google.com/photos/1.0/camera/", name)
            && v.text == "1"
        {
            jpeg[r.start + v.range.start] = b'0';
            changed = true;
        }
    }
    changed
}

/// Process a Motion Photo. `image` holds the photo settings (mode, distance,
/// GPS); the video settings must use the same mode.
pub fn process(
    tools: &Tools,
    data: &[u8],
    policy: Policy,
    image: &densify_image::Options,
    video: &VideoSettings,
    work: &Path,
    progress: &mut dyn FnMut(Progress),
) -> Result<MotionOutcome> {
    let mp = match MotionPhoto::parse(data) {
        Ok(mp) => mp,
        Err(PhoneError::Unsupported(why)) => return Ok(MotionOutcome::Skipped(why)),
        Err(e) => return Err(e),
    };
    let format = mp.formats.join(" + ");
    match policy {
        Policy::Rebuild => rebuild(tools, data, &mp, &format, image, video, work, progress),
        Policy::Split => split(tools, &mp, &format, image, video, work, progress),
    }
}

#[allow(clippy::too_many_arguments)]
fn rebuild(
    tools: &Tools,
    data: &[u8],
    mp: &MotionPhoto,
    format: &str,
    image: &densify_image::Options,
    video: &VideoSettings,
    work: &Path,
    progress: &mut dyn FnMut(Progress),
) -> Result<MotionOutcome> {
    if video.mode == Mode::Exact {
        return Ok(MotionOutcome::NoGain(
            "exact mode can only copy a Motion Photo's video as it is; nothing to gain \
             (use --motion-photo split to get a bit-exact JPEG XL of the photo)"
                .into(),
        ));
    }
    let new_video = match compress_bytes(tools, mp.video_bytes(), "mp4", work, video, progress)? {
        VideoOutcome::Done {
            path,
            verification,
            notes,
            ..
        } => (std::fs::read(&path)?, verification, notes),
        VideoOutcome::NoGain(why) => return Ok(MotionOutcome::NoGain(format!("its video: {why}"))),
        VideoOutcome::Skipped(why) => {
            return Ok(MotionOutcome::Skipped(format!("its video: {why}")));
        }
    };
    let (bytes, verification, mut notes) = new_video;
    // Location comes out of the photo in place (same size), so the layout
    // computed from the original still holds.
    let mut source = data.to_vec();
    if image.strip_gps && densify_image::jpeg::has_gps(&source) {
        let mut head = source[..mp.video.start].to_vec();
        densify_image::jpeg::strip_gps(&mut head);
        if densify_image::jpeg::has_gps(&head) {
            return Err(PhoneError::Verification(
                "the photo still holds a location".into(),
            ));
        }
        source[..mp.video.start].copy_from_slice(&head);
        notes.push("location removed from the photo".into());
    }
    let parsed = MotionPhoto::parse(&source)?;
    let out = parsed.rebuild(&bytes)?;
    notes.insert(
        0,
        format!(
            "{format}: the photo is unchanged; its video was re-encoded ({}) and the file re-read to check the video is found",
            describe(&verification)
        ),
    );
    if !mp.formats.iter().any(|f| f.starts_with("Google Motion")) {
        notes.push("older players may not play AV1 video inside a Motion Photo".into());
    }
    Ok(MotionOutcome::Rebuilt {
        data: out,
        verification,
        notes,
    })
}

fn split(
    tools: &Tools,
    mp: &MotionPhoto,
    format: &str,
    image: &densify_image::Options,
    video: &VideoSettings,
    work: &Path,
    progress: &mut dyn FnMut(Progress),
) -> Result<MotionOutcome> {
    let mut notes = vec![format!("{format} split into a photo and a video")];
    let mut still = mp.still_bytes().to_vec();
    if clear_motion_flags(&mut still) {
        notes.push("the photo's XMP no longer flags it as a Motion Photo".into());
    }
    let (still, still_ext, still_v) = match densify_image::compress(&still, image) {
        Ok(c) => {
            notes.extend(c.notes);
            (c.data, "jxl", Some(c.verification))
        }
        Err(densify_image::ImageError::Unsupported(why)) => {
            notes.push(format!("photo kept as JPEG: {why}"));
            (still, "jpg", None)
        }
        Err(e) => return Err(e.into()),
    };
    let (video_bytes, video_ext, video_v) =
        match compress_bytes(tools, mp.video_bytes(), "mp4", work, video, progress)? {
            VideoOutcome::Done {
                path,
                verification,
                notes: n,
                ..
            } => {
                notes.extend(n);
                let ext = path
                    .extension()
                    .map_or("mp4".into(), |e| e.to_string_lossy().into_owned());
                (std::fs::read(&path)?, ext, Some(verification))
            }
            VideoOutcome::NoGain(why) | VideoOutcome::Skipped(why) => {
                notes.push(format!("video kept as it was: {why}"));
                (mp.video_bytes().to_vec(), "mp4".to_string(), None)
            }
        };
    for (part, v) in [("photo", &still_v), ("video", &video_v)] {
        if let Some(v) = v {
            notes.push(format!("{part}: {}", describe(v)));
        }
    }
    // The video's check is the one that matters most when both were re-encoded.
    let verification = video_v.or(still_v).unwrap_or(Verification::Remux);
    Ok(MotionOutcome::Split {
        still,
        still_ext,
        video: video_bytes,
        video_ext,
        verification,
        notes,
    })
}
