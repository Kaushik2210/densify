//! Phone media in a CLI job: classifying and pairing files when the job is
//! created, then HEIC photos, Motion Photos and Live Photo pairs.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result};
use densify_core::manifest::{DolbyVisionPolicy, LivePhotoPolicy, MotionPhotoPolicy};
use densify_core::verify::{Decision, decide, no_gain_reason};
use densify_core::{Category, Entry, EntryStatus, JobSettings, Manifest, MediaKind, paths};
use densify_phone::classify::{classify_file, content_identifier_file};
use densify_phone::live::{self, Candidate, Role};
use densify_phone::live_job::{LiveOutcome, LivePolicy, LiveSettings, Part};
use densify_phone::motion_job::{self, MotionOutcome};
use densify_phone::video::VideoSettings;
use densify_phone::{PhoneError, heic};
use densify_video::Tools;

use crate::commands::{WORK_DIR, tmp_path};
use crate::ticker::Ticker;

/// Give each entry its phone category (Motion Photo, Dolby Vision) and pair
/// Live Photos. Returns how many pairs were found.
pub fn classify(manifest: &mut Manifest) -> usize {
    for e in &mut manifest.entries {
        if let Ok(c) = classify_file(&e.input, e.kind) {
            e.category = c;
        }
    }
    let files: Vec<(String, MediaKind, Category, &Path)> = manifest
        .entries
        .iter()
        .map(|e| {
            (
                e.layout.to_string_lossy().into_owned(),
                e.kind,
                e.category,
                e.input.as_path(),
            )
        })
        .collect();
    let pairs = live_pairs(&files);
    for &(s, v) in &pairs {
        for (a, b) in [(s, v), (v, s)] {
            manifest.entries[a].category = Category::LivePhoto;
            manifest.entries[a].partner = Some(b);
        }
    }
    pairs.len()
}

/// Live Photo pairs (still, video) among files given by name (their path
/// inside the input), format, category and path.
pub fn live_pairs(files: &[(String, MediaKind, Category, &Path)]) -> Vec<(usize, usize)> {
    let is_still = |(_, kind, cat, _): &(String, MediaKind, Category, &Path)| {
        matches!(
            (kind, cat),
            (MediaKind::Jpeg, Category::Photo) | (MediaKind::Heic, Category::Heic)
        )
    };
    let is_video = |(_, kind, cat, _): &(String, MediaKind, Category, &Path)| {
        *kind == MediaKind::Mov && matches!(cat, Category::Video | Category::DolbyVision)
    };
    if !files.iter().any(is_video) || !files.iter().any(is_still) {
        return Vec::new();
    }
    let ids: Vec<usize> = (0..files.len())
        .filter(|&i| is_still(&files[i]) || is_video(&files[i]))
        .collect();
    let candidates: Vec<Candidate> = ids
        .iter()
        .map(|&i| {
            let f = &files[i];
            Candidate {
                name: f.0.clone(),
                role: if is_video(f) {
                    Role::Video
                } else {
                    Role::Still
                },
                content_id: content_identifier_file(f.3, f.1),
            }
        })
        .collect();
    live::pair(&candidates)
        .iter()
        .map(|p| (ids[p.still], ids[p.video]))
        .collect()
}

/// What the analyze step estimates with, for these settings.
pub fn estimate_settings(settings: &JobSettings) -> densify_phone::estimate::Settings {
    densify_phone::estimate::Settings {
        image: image_options(settings),
        motion_photo: settings.motion_photo,
        dolby_vision: settings.dolby_vision,
    }
}

pub fn plan_options(settings: &JobSettings) -> densify_video::PlanOptions {
    densify_video::PlanOptions {
        dolby_vision_base_layer: settings.dolby_vision == DolbyVisionPolicy::BaseLayer,
        strip_location: settings.strip_gps,
    }
}

fn video_settings(settings: &JobSettings) -> VideoSettings {
    VideoSettings {
        mode: settings.mode,
        options: densify_video::Options {
            vmaf_target: f64::from(settings.vmaf_target),
            preset: settings.preset.unwrap_or(densify_video::DEFAULT_PRESET),
            min_gain: settings.min_gain_for(Category::Video),
            workers: settings.jobs,
            ..Default::default()
        },
        plan: plan_options(settings),
    }
}

fn image_options(settings: &JobSettings) -> densify_image::Options {
    densify_image::Options {
        mode: settings.mode,
        distance: settings.distance,
        strip_gps: settings.strip_gps,
        ..densify_image::Options::default()
    }
}

/// An entry's bytes, or `None` if the file changed since the job was created.
fn read_checked(entry: &Entry) -> Result<Option<Vec<u8>>> {
    let bytes = std::fs::read(&entry.input).context("cannot read input")?;
    Ok((bytes.len() as u64 == entry.input_size
        && densify_core::verify::hash_bytes(&bytes) == entry.input_blake3)
        .then_some(bytes))
}

fn unchanged(entry: &Entry) -> Result<bool> {
    Ok(std::fs::metadata(&entry.input)?.len() == entry.input_size
        && densify_core::verify::hash_file(&entry.input)? == entry.input_blake3)
}

fn changed() -> EntryStatus {
    EntryStatus::Failed {
        error: "input changed since the job was created".into(),
    }
}

fn mtime(entry: &Entry) -> Option<SystemTime> {
    std::fs::metadata(&entry.input).ok()?.modified().ok()
}

fn failed(e: &anyhow::Error) -> EntryStatus {
    EntryStatus::Failed {
        error: format!("{e:#}"),
    }
}

/// Write several outputs as one unit: each to a temporary file first, then
/// all renamed into place. If any step fails, none of them is left behind.
fn write_group(
    out: &Path,
    files: &[(&Path, &[u8], Option<SystemTime>)],
    inputs: &[PathBuf],
) -> Result<()> {
    let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
    let clean = |staged: &[(PathBuf, PathBuf)], placed: &[PathBuf]| {
        for (tmp, _) in staged {
            let _ = std::fs::remove_file(tmp);
        }
        for p in placed {
            let _ = std::fs::remove_file(p);
        }
    };
    let staging = (|| -> Result<()> {
        for (rel, data, mtime) in files {
            let path = paths::safe_join(out, rel)?;
            paths::ensure_not_input(&path, inputs)?;
            let tmp = tmp_path(&path);
            paths::ensure_not_input(&tmp, inputs)?;
            let _ = std::fs::remove_file(&tmp);
            staged.push((tmp.clone(), path));
            let mut f = paths::create_new_output(&tmp)?;
            f.write_all(data)?;
            if let Some(t) = mtime {
                f.set_modified(*t)?;
            }
            f.sync_all()?;
        }
        Ok(())
    })();
    if let Err(e) = staging {
        clean(&staged, &[]);
        return Err(e);
    }
    let mut placed = Vec::new();
    for (tmp, path) in &staged {
        if let Err(e) = std::fs::rename(tmp, path) {
            clean(&staged, &placed);
            return Err(e).with_context(|| format!("cannot write {}", path.display()));
        }
        placed.push(path.clone());
    }
    Ok(())
}

/// Run `f` with a scratch folder for this entry, cleaned up afterwards.
fn with_work<T>(out: &Path, entry: &Entry, f: impl FnOnce(&Path) -> T) -> T {
    let work = out.join(WORK_DIR).join(entry.id.to_string());
    let result = f(&work);
    let _ = std::fs::remove_dir_all(&work);
    let _ = std::fs::remove_dir(out.join(WORK_DIR)); // only once empty
    result
}

/// A HEIC photo to JPEG XL, when nothing would be lost and it saves enough.
pub fn heic(
    entry: &Entry,
    settings: &JobSettings,
    out: &Path,
    inputs: &[PathBuf],
    tools: &Tools,
) -> EntryStatus {
    let run = || -> Result<EntryStatus> {
        let Some(bytes) = read_checked(entry)? else {
            return Ok(changed());
        };
        let keep = |why: &str| EntryStatus::Skipped {
            reason: format!("kept as HEIC: {why}"),
        };
        if let Some(why) = heic::blocker(&bytes) {
            return Ok(keep(&why));
        }
        let options = heic::Options {
            distance: settings.distance,
            strip_gps: settings.strip_gps,
            ..heic::Options::default()
        };
        let c = match heic::compress(tools, &bytes, &options) {
            Ok(c) => c,
            Err(PhoneError::Unsupported(why)) => return Ok(keep(&why)),
            Err(e) => return Err(e.into()),
        };
        let min_gain = settings.min_gain_for(Category::Heic);
        let size = c.data.len() as u64;
        if let Decision::NoGain { .. } = decide(entry.input_size, size, min_gain) {
            return Ok(EntryStatus::NoGain {
                reason: format!(
                    "already efficient: {}",
                    no_gain_reason("the JPEG XL", entry.input_size, size, min_gain)
                ),
            });
        }
        let rel = paths::with_extension(&entry.layout, "jxl");
        write_group(out, &[(&rel, &c.data, mtime(entry))], inputs)?;
        Ok(EntryStatus::Done {
            output: rel,
            output_size: size,
            verification: c.verification,
            notes: c.notes,
            extra_outputs: Vec::new(),
        })
    };
    run().unwrap_or_else(|e| failed(&e))
}

/// A Motion Photo: rebuilt with a re-encoded video, or split in two.
pub fn motion_photo(
    entry: &Entry,
    settings: &JobSettings,
    out: &Path,
    inputs: &[PathBuf],
    tools: &Tools,
) -> EntryStatus {
    let policy = match settings.motion_photo {
        MotionPhotoPolicy::Keep => {
            return EntryStatus::Skipped {
                reason: "Motion Photo kept as it is (--motion-photo keep)".into(),
            };
        }
        MotionPhotoPolicy::Rebuild => motion_job::Policy::Rebuild,
        MotionPhotoPolicy::Split => motion_job::Policy::Split,
    };
    if entry.kind == MediaKind::Heic {
        return EntryStatus::Skipped {
            reason: format!("kept as it is: {}", heic::MOTION_HEIC),
        };
    }
    let mut ticker = Ticker::new(entry.layout.display().to_string());
    let result = with_work(out, entry, |work| -> Result<EntryStatus> {
        let Some(bytes) = read_checked(entry)? else {
            return Ok(changed());
        };
        let outcome = motion_job::process(
            tools,
            &bytes,
            policy,
            &image_options(settings),
            &video_settings(settings),
            work,
            &mut |p| ticker.update(p),
        )?;
        let min_gain = settings.min_gain_for(Category::MotionPhoto);
        let worth = |size: u64, what: &str| match decide(entry.input_size, size, min_gain) {
            Decision::Keep { .. } => None,
            Decision::NoGain { .. } => Some(EntryStatus::NoGain {
                reason: no_gain_reason(what, entry.input_size, size, min_gain),
            }),
        };
        Ok(match outcome {
            MotionOutcome::Rebuilt {
                data,
                verification,
                notes,
            } => {
                let size = data.len() as u64;
                if let Some(no) = worth(size, "the rebuilt Motion Photo") {
                    return Ok(no);
                }
                let rel = entry.layout.clone();
                write_group(out, &[(&rel, &data, mtime(entry))], inputs)?;
                EntryStatus::Done {
                    output: rel,
                    output_size: size,
                    verification,
                    notes,
                    extra_outputs: Vec::new(),
                }
            }
            MotionOutcome::Split {
                still,
                still_ext,
                video,
                video_ext,
                verification,
                notes,
            } => {
                let size = (still.len() + video.len()) as u64;
                if let Some(no) = worth(size, "the photo and video together") {
                    return Ok(no);
                }
                let still_rel = paths::with_extension(&entry.layout, still_ext);
                let video_rel = paths::with_extension(&entry.layout, &video_ext);
                let t = mtime(entry);
                write_group(
                    out,
                    &[(&still_rel, &still, t), (&video_rel, &video, t)],
                    inputs,
                )?;
                EntryStatus::Done {
                    output: still_rel,
                    output_size: size,
                    verification,
                    notes,
                    extra_outputs: vec![video_rel],
                }
            }
            MotionOutcome::NoGain(reason) => EntryStatus::NoGain { reason },
            MotionOutcome::Skipped(reason) => EntryStatus::Skipped { reason },
        })
    });
    ticker.finish();
    result.unwrap_or_else(|e| failed(&e))
}

/// A Live Photo pair, as one unit: both halves are written, or neither.
/// Returns the still's status and the video's.
pub fn live_pair(
    still: &Entry,
    video: &Entry,
    settings: &JobSettings,
    out: &Path,
    inputs: &[PathBuf],
    tools: &Tools,
) -> (EntryStatus, EntryStatus) {
    let both = |s: EntryStatus| (s.clone(), s);
    let policy = match settings.live_photo {
        LivePhotoPolicy::Keep => {
            return both(EntryStatus::Skipped {
                reason: "Live Photo kept as it is (--live-photo keep)".into(),
            });
        }
        LivePhotoPolicy::Compress => LivePolicy::Compress,
        LivePhotoPolicy::StillOnly => LivePolicy::StillOnly,
    };
    let live = LiveSettings {
        policy,
        image: image_options(settings),
        heic_min_gain: settings.min_gain_for(Category::Heic),
        jpeg_min_gain: settings.min_gain_for(Category::Photo),
        video: video_settings(settings),
    };
    let mut ticker = Ticker::new(format!("{} + video", still.layout.display()));
    let result = with_work(out, still, |work| -> Result<(EntryStatus, EntryStatus)> {
        let Some(bytes) = read_checked(still)? else {
            return Ok(both(changed()));
        };
        if !unchanged(video)? {
            return Ok(both(changed()));
        }
        let outcome =
            densify_phone::live_job::process(tools, &bytes, &video.input, &live, work, &mut |p| {
                ticker.update(p)
            })?;
        Ok(match outcome {
            LiveOutcome::Done {
                still: s,
                video: v,
                verification,
                notes,
            } => {
                let rel = |entry: &Entry, part: &Part| match &part.ext {
                    Some(ext) => paths::with_extension(&entry.layout, ext),
                    None => entry.layout.clone(),
                };
                let still_rel = rel(still, &s);
                let video_rel = v.as_ref().map(|v| rel(video, v));
                let mut files = vec![(still_rel.as_path(), s.data.as_slice(), mtime(still))];
                if let (Some(r), Some(v)) = (&video_rel, &v) {
                    files.push((r.as_path(), v.data.as_slice(), mtime(video)));
                }
                write_group(out, &files, inputs)?;
                let done = |output: PathBuf, part: &Part, notes: Vec<String>| EntryStatus::Done {
                    output,
                    output_size: part.data.len() as u64,
                    verification: part
                        .verification
                        .clone()
                        .unwrap_or_else(|| verification.clone()),
                    notes,
                    extra_outputs: Vec::new(),
                };
                let still_status = done(still_rel.clone(), &s, notes);
                let video_status = match (video_rel, &v) {
                    (Some(r), Some(v)) => done(
                        r,
                        v,
                        vec![format!("the video of Live Photo {}", still_rel.display())],
                    ),
                    _ => EntryStatus::Skipped {
                        reason: "left out of the output (--live-photo still-only)".into(),
                    },
                };
                (still_status, video_status)
            }
            LiveOutcome::NoGain(reason) => both(EntryStatus::NoGain { reason }),
            LiveOutcome::Skipped(reason) => both(EntryStatus::Skipped { reason }),
        })
    });
    ticker.finish();
    result.unwrap_or_else(|e| both(failed(&e)))
}
