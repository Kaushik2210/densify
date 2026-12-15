//! Running densify's video pipeline on the video part of phone media.

use std::path::{Path, PathBuf};

use densify_core::{Mode, Verification};
use densify_video::{Outcome, Planned, Progress, Tools};

use crate::error::{PhoneError, Result};
use crate::quicktime;

#[derive(Debug, Clone)]
pub struct VideoSettings {
    pub mode: Mode,
    pub options: densify_video::Options,
    pub plan: densify_video::PlanOptions,
}

#[derive(Debug, Clone, PartialEq)]
pub enum VideoOutcome {
    /// A verified output at `path` (inside the work folder).
    Done {
        path: PathBuf,
        size: u64,
        verification: Verification,
        notes: Vec<String>,
    },
    NoGain(String),
    Skipped(String),
}

/// What densify adds to a phone video's output after the video pipeline,
/// which already kept (or blanked) its metadata tags: in MP4 and MOV, a
/// location also goes into a `©xyz` box, where Android and Google Photos read
/// it (ffmpeg writes only the 3GPP `loci` box). With `strip_location`, checks
/// no location box is left. `output` is rewritten in place.
pub fn finish(
    tools: &Tools,
    input: &Path,
    output: &Path,
    strip_location: bool,
) -> Result<Vec<String>> {
    if !matches!(
        densify_core::MediaKind::detect_file(output)?,
        densify_core::MediaKind::Mp4 | densify_core::MediaKind::Mov
    ) {
        return Ok(Vec::new());
    }
    let (moov, ..) = quicktime::read_moov(output)?;
    if strip_location {
        if quicktime::location(&moov)?.is_some() {
            return Err(PhoneError::Verification(
                "the output still holds a location".into(),
            ));
        }
        return Ok(Vec::new());
    }
    let probe = densify_video::probe(tools, input)?;
    let Some(loc) = ["com.apple.quicktime.location.ISO6709", "location"]
        .iter()
        .find_map(|k| probe.tags.get(*k).filter(|v| v.starts_with(['+', '-'])))
    else {
        return Ok(Vec::new());
    };
    if quicktime::xyz_location(&moov)?.is_some() {
        return Ok(Vec::new());
    }
    let mut tmp = output.as_os_str().to_owned();
    tmp.push(".xyz-tmp");
    let tmp = std::path::PathBuf::from(tmp);
    let result = quicktime::add_xyz_to_file(output, &tmp, loc);
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, output)?;
    Ok(vec!["location also written as ©xyz, for Android".into()])
}

/// Compress `input` into `work` (a folder the caller owns and removes).
pub fn compress_file(
    tools: &Tools,
    input: &Path,
    work: &Path,
    settings: &VideoSettings,
    progress: &mut dyn FnMut(Progress),
) -> Result<VideoOutcome> {
    let chunks = work.join("encode");
    std::fs::create_dir_all(&chunks)?;
    let plan = match densify_video::plan_with(tools, input, settings.mode, &chunks, &settings.plan)?
    {
        Planned::Skip(reason) => return Ok(VideoOutcome::Skipped(reason)),
        Planned::Ready(plan) => plan,
    };
    let path = work.join(format!("out.{}", plan.extension()));
    Ok(
        match plan.run(tools, &path, &chunks, &settings.options, progress)? {
            Outcome::Done {
                verification,
                mut notes,
                ..
            } => {
                notes.extend(finish(tools, input, &path, settings.plan.strip_location)?);
                VideoOutcome::Done {
                    size: std::fs::metadata(&path)?.len(),
                    path,
                    verification,
                    notes,
                }
            }
            Outcome::NoGain { reason } => VideoOutcome::NoGain(reason),
            Outcome::Skipped { reason } => VideoOutcome::Skipped(reason),
        },
    )
}

/// Compress video held in memory (written to `work` first).
pub fn compress_bytes(
    tools: &Tools,
    video: &[u8],
    ext: &str,
    work: &Path,
    settings: &VideoSettings,
    progress: &mut dyn FnMut(Progress),
) -> Result<VideoOutcome> {
    std::fs::create_dir_all(work)?;
    let input = work.join(format!("in.{ext}"));
    std::fs::write(&input, video)?;
    let out = compress_file(tools, &input, work, settings, progress);
    let _ = std::fs::remove_file(&input);
    out
}

/// A short description of a verification, for notes.
pub fn describe(v: &Verification) -> String {
    match v {
        Verification::BitExact { .. } => "bit-exact".into(),
        Verification::PixelExact => "pixel-exact".into(),
        Verification::Ssimulacra2 { score } => format!("SSIMULACRA2 {score:.1}"),
        Verification::Vmaf { score, target } => format!("VMAF {score:.1} (target {target})"),
        Verification::Remux => "streams copied".into(),
        Verification::LinkVerified { content_id } => format!("link {content_id} verified"),
    }
}
