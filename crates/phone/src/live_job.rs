//! Compressing a Live Photo as one unit: the still becomes JPEG XL, the video
//! AV1, both keep the content identifier that links them, and the result
//! stands only if both read back with the same identifier.

use std::path::Path;

use densify_core::{
    Mode, Verification,
    verify::{Decision, decide},
};
use densify_video::{Progress, Tools};

use crate::error::{PhoneError, Result};
use crate::live::{still_identifier, video_identifier};
use crate::quicktime;
use crate::video::{VideoOutcome, VideoSettings, compress_file, describe};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LivePolicy {
    /// Compress both halves, keeping the link.
    Compress,
    /// Compress the still and leave the video out of the output.
    StillOnly,
}

#[derive(Debug, Clone)]
pub struct LiveSettings {
    pub policy: LivePolicy,
    pub image: densify_image::Options,
    /// Smallest saving worth swapping a HEIC for JPEG XL.
    pub heic_min_gain: f64,
    /// Smallest saving worth keeping for a JPEG still.
    pub jpeg_min_gain: f64,
    pub video: VideoSettings,
}

/// One half of the output.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub data: Vec<u8>,
    /// Extension of a re-encoded half; `None` for the original format (kept
    /// as it was, apart from a removed location).
    pub ext: Option<String>,
    pub verification: Option<Verification>,
}

impl Part {
    pub fn reencoded(&self) -> bool {
        self.ext.is_some()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LiveOutcome {
    Done {
        still: Part,
        /// `None` with [`LivePolicy::StillOnly`].
        video: Option<Part>,
        verification: Verification,
        notes: Vec<String>,
    },
    NoGain(String),
    Skipped(String),
}

fn kept(
    data: &[u8],
    strip_gps: bool,
    heic: bool,
    notes: &mut Vec<String>,
    why: String,
) -> Result<Part> {
    let mut data = data.to_vec();
    if strip_gps {
        let removed = if heic {
            crate::heic::strip_gps_in_place(&mut data)?
        } else if data.starts_with(&[0xFF, 0xD8]) {
            let r = densify_image::jpeg::strip_gps(&mut data);
            if densify_image::jpeg::has_gps(&data) {
                return Err(PhoneError::Verification(
                    "the photo still holds a location".into(),
                ));
            }
            r
        } else {
            false
        };
        if removed {
            notes.push("location removed from the photo".into());
        }
    }
    notes.push(format!("photo kept as it was: {why}"));
    Ok(Part {
        data,
        ext: None,
        verification: None,
    })
}

fn still_part(
    tools: &Tools,
    still: &[u8],
    s: &LiveSettings,
    notes: &mut Vec<String>,
) -> Result<Part> {
    let heic = crate::heif::is_heic(still);
    let strip = s.image.strip_gps;
    let (result, min_gain) = if heic {
        if s.image.mode == Mode::Exact {
            return kept(
                still,
                strip,
                true,
                notes,
                "HEIC has no bit-exact recompression; already efficient".into(),
            );
        }
        let o = crate::heic::Options {
            distance: s.image.distance,
            effort: s.image.effort,
            strip_gps: strip,
        };
        (crate::heic::compress(tools, still, &o), s.heic_min_gain)
    } else {
        (
            densify_image::compress(still, &s.image).map_err(PhoneError::from),
            s.jpeg_min_gain,
        )
    };
    let c = match result {
        Ok(c) => c,
        Err(
            PhoneError::Unsupported(why)
            | PhoneError::Image(densify_image::ImageError::Unsupported(why)),
        ) => {
            return kept(still, strip, heic, notes, why);
        }
        Err(e) => return Err(e),
    };
    if let Decision::NoGain { gain } = decide(still.len() as u64, c.data.len() as u64, min_gain) {
        return kept(
            still,
            strip,
            heic,
            notes,
            format!("JPEG XL would save only {:.1}%", gain * 100.0),
        );
    }
    notes.extend(c.notes);
    Ok(Part {
        data: c.data,
        ext: Some("jxl".into()),
        verification: Some(c.verification),
    })
}

fn video_part(
    tools: &Tools,
    mov: &Path,
    original: &[u8],
    s: &LiveSettings,
    work: &Path,
    notes: &mut Vec<String>,
    progress: &mut dyn FnMut(Progress),
) -> Result<Part> {
    let strip = s.image.strip_gps;
    let why = match compress_file(tools, mov, work, &s.video, progress)? {
        VideoOutcome::Done {
            path,
            verification,
            notes: n,
            ..
        } => {
            notes.extend(n.into_iter().filter(|n| !n.contains("data stream")));
            let encoded = std::fs::read(&path)?;
            let carried = quicktime::carry(original, &encoded, strip)?;
            if !carried.tracks.is_empty() {
                notes.push(format!(
                    "copied {} timed metadata track{} ({})",
                    carried.tracks.len(),
                    if carried.tracks.len() == 1 { "" } else { "s" },
                    carried
                        .tracks
                        .iter()
                        .flatten()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            if carried.dropped_location {
                notes.push("location removed from the video".into());
            }
            let ext = path
                .extension()
                .map_or("mp4".into(), |e| e.to_string_lossy().into_owned());
            return Ok(Part {
                data: carried.data,
                ext: Some(ext),
                verification: Some(verification),
            });
        }
        VideoOutcome::NoGain(why) | VideoOutcome::Skipped(why) => why,
    };
    if strip
        && quicktime::mdta(original)?
            .is_some_and(|m| m.items.iter().any(quicktime::Item::is_location))
    {
        return Err(PhoneError::Unsupported(format!(
            "its video can't be shrunk ({why}), and its location can't be removed without re-encoding it"
        )));
    }
    notes.push(format!("video kept as it was: {why}"));
    Ok(Part {
        data: original.to_vec(),
        ext: None,
        verification: None,
    })
}

/// Compress a Live Photo pair. Any failure leaves both halves as they were
/// (an `Err`, or a `NoGain`/`Skipped` outcome); the caller writes nothing.
pub fn process(
    tools: &Tools,
    still: &[u8],
    mov: &Path,
    settings: &LiveSettings,
    work: &Path,
    progress: &mut dyn FnMut(Progress),
) -> Result<LiveOutcome> {
    let original = std::fs::read(mov)?;
    let still_id = still_identifier(still);
    let video_id = video_identifier(&original);
    let link = match (&still_id, &video_id) {
        (Some(a), Some(b)) if a == b => Some(a.clone()),
        (Some(_), Some(_)) => {
            return Ok(LiveOutcome::Skipped(
                "its photo and video carry different Live Photo identifiers".into(),
            ));
        }
        _ => None,
    };
    let had_still_time = quicktime::tracks(&original)?
        .iter()
        .any(|t| t.keys.iter().any(|k| k == quicktime::STILL_IMAGE_TIME));
    let mut notes = Vec::new();
    let still_out = match still_part(tools, still, settings, &mut notes) {
        Ok(p) => p,
        Err(PhoneError::Unsupported(why)) => {
            return Ok(LiveOutcome::Skipped(format!("its photo: {why}")));
        }
        Err(e) => return Err(e),
    };
    let video_out = match settings.policy {
        LivePolicy::StillOnly => {
            notes.push("video left out (still-only); the original video is untouched".into());
            None
        }
        LivePolicy::Compress => {
            match video_part(tools, mov, &original, settings, work, &mut notes, progress) {
                Ok(p) => Some(p),
                Err(PhoneError::Unsupported(why)) => return Ok(LiveOutcome::Skipped(why)),
                Err(e) => return Err(e),
            }
        }
    };
    if !still_out.reencoded() && !video_out.as_ref().is_some_and(Part::reencoded) {
        return Ok(LiveOutcome::NoGain(notes.join("; ")));
    }

    // The link: each output must carry the identifier its original had.
    let broken =
        |what: &str| PhoneError::Verification(format!("Live Photo link would break: {what}"));
    if still_identifier(&still_out.data) != still_id {
        return Err(broken("the photo lost its identifier"));
    }
    if let Some(v) = &video_out {
        if video_identifier(&v.data) != video_id {
            return Err(broken("the video lost its identifier"));
        }
        let has_still_time = quicktime::tracks(&v.data)?
            .iter()
            .any(|t| t.keys.iter().any(|k| k == quicktime::STILL_IMAGE_TIME));
        if had_still_time && !has_still_time {
            return Err(broken("the video lost its still-image time"));
        }
    }
    let verification = match &link {
        Some(id) if video_out.is_some() => {
            for (part, p) in [("photo", Some(&still_out)), ("video", video_out.as_ref())] {
                if let Some(v) = p.and_then(|p| p.verification.as_ref()) {
                    notes.push(format!("{part}: {}", describe(v)));
                }
            }
            Verification::LinkVerified {
                content_id: id.clone(),
            }
        }
        _ => {
            if link.is_none() && video_out.is_some() {
                notes.push(
                    "paired by file name: there are no Live Photo identifiers to keep".into(),
                );
            }
            video_out
                .as_ref()
                .and_then(|v| v.verification.clone())
                .or_else(|| still_out.verification.clone())
                .unwrap_or(Verification::Remux)
        }
    };
    Ok(LiveOutcome::Done {
        still: still_out,
        video: video_out,
        verification,
        notes,
    })
}
