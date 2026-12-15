//! The job manifest: a JSON file in the output directory recording every input,
//! the settings used, and each entry's outcome. It is rewritten atomically after
//! every state change, so an interrupted job resumes from where it stopped.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::kind::{Category, MediaKind};
use crate::verify::Verification;
use crate::{Error, Result};

/// Bumped on any incompatible change to the on-disk format.
pub const MANIFEST_VERSION: u32 = 1;
/// File name of the manifest inside an output directory.
pub const MANIFEST_FILE: &str = "densify-manifest.json";

/// Compression mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Visually lossless, verified with SSIMULACRA2 / VMAF.
    #[default]
    Visual,
    /// Bit-exact (or pixel-exact) recovery guaranteed.
    Exact,
}

/// What to do with iPhone Live Photo pairs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LivePhotoPolicy {
    /// Compress both parts, keeping the link intact (or neither).
    #[default]
    Compress,
    /// Leave Live Photo pairs untouched.
    Keep,
    /// Compress the still and drop the motion part from the output.
    StillOnly,
}

/// What to do with Motion Photos (a photo with a short video inside).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MotionPhotoPolicy {
    /// Keep the photo as it is and re-encode the video inside it.
    #[default]
    Rebuild,
    /// Write the photo and the video as two files.
    Split,
    /// Leave Motion Photos untouched.
    Keep,
}

/// What to do with Dolby Vision video.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DolbyVisionPolicy {
    /// Leave it untouched: re-encoding drops its dynamic metadata.
    #[default]
    Skip,
    /// Re-encode its HDR10, HLG or SDR base layer to AV1 (profile 8 only),
    /// dropping the Dolby Vision layer.
    BaseLayer,
}

/// Settings for a job. Stored in the manifest so `resume` uses the same ones.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobSettings {
    pub mode: Mode,
    /// JPEG XL Butteraugli distance for visual mode (0.5 – 3.0).
    pub distance: f32,
    /// Target VMAF for visual-mode video (90 – 98).
    pub vmaf_target: f32,
    /// Minimum fraction saved for an output to be kept. `None` uses the
    /// per-category default from [`JobSettings::min_gain_for`].
    pub min_gain: Option<f64>,
    /// Remove GPS tags from outputs.
    pub strip_gps: bool,
    /// Parallel workers (0 = number of CPUs).
    pub jobs: usize,
    /// SVT-AV1 preset (0 slowest/best – 13 fastest). `None` = densify default.
    pub preset: Option<u8>,
    pub live_photo: LivePhotoPolicy,
    #[serde(default)]
    pub motion_photo: MotionPhotoPolicy,
    #[serde(default)]
    pub dolby_vision: DolbyVisionPolicy,
}

impl Default for JobSettings {
    fn default() -> Self {
        Self {
            mode: Mode::Visual,
            distance: 1.0,
            vmaf_target: 95.0,
            min_gain: None,
            strip_gps: false,
            jobs: 0,
            preset: None,
            live_photo: LivePhotoPolicy::Compress,
            motion_photo: MotionPhotoPolicy::Rebuild,
            dolby_vision: DolbyVisionPolicy::Skip,
        }
    }
}

impl JobSettings {
    /// Effective minimum gain for a category. HEIC is already efficient, so a
    /// re-encode must save at least 10% to be worth the format change.
    pub fn min_gain_for(&self, category: Category) -> f64 {
        self.min_gain.unwrap_or(match category {
            Category::Heic => 0.10,
            _ => 0.0,
        })
    }
}

/// One input file and what happened to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: usize,
    /// Where the original lives. Read only, never written.
    pub input: PathBuf,
    /// Relative path that mirrors the input layout inside the output directory.
    pub layout: PathBuf,
    pub kind: MediaKind,
    pub category: Category,
    pub input_size: u64,
    /// BLAKE3 of the input when the job was created; `resume` refuses entries whose
    /// input has changed since.
    pub input_blake3: String,
    /// The other half of a Live Photo pair: the two are processed as one
    /// unit, and both succeed or both stay original.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner: Option<usize>,
    pub status: EntryStatus,
}

/// Outcome of one entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum EntryStatus {
    /// Not processed yet (or interrupted mid-way).
    Pending,
    /// A smaller, verified output exists at `output` (relative to the output dir).
    Done {
        output: PathBuf,
        output_size: u64,
        verification: Verification,
        /// Anything the user should know about this output, such as streams
        /// that could not be carried over.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        notes: Vec<String>,
        /// More files made from this input (a split Motion Photo's video).
        /// `output_size` counts them too.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        extra_outputs: Vec<PathBuf>,
    },
    /// Processed, but the result was not small enough; the original stands.
    NoGain { reason: String },
    /// Deliberately not processed (unsupported, already efficient, policy...).
    Skipped { reason: String },
    /// Processing failed; the original stands.
    Failed { error: String },
}

impl EntryStatus {
    pub fn is_pending(&self) -> bool {
        matches!(self, Self::Pending)
    }
}

/// Totals for a report. Entries that were not compressed count at their
/// original size on both sides, because the original is what the user keeps.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub files: usize,
    pub done: usize,
    pub no_gain: usize,
    pub skipped: usize,
    pub failed: usize,
    pub pending: usize,
    pub bytes_before: u64,
    pub bytes_after: u64,
}

impl Summary {
    pub fn bytes_saved(&self) -> u64 {
        self.bytes_before.saturating_sub(self.bytes_after)
    }

    /// Fraction saved, 0.0 – 1.0.
    pub fn ratio_saved(&self) -> f64 {
        if self.bytes_before == 0 {
            0.0
        } else {
            self.bytes_saved() as f64 / self.bytes_before as f64
        }
    }
}

/// The persisted record of a job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub job_id: Uuid,
    /// Seconds since the Unix epoch.
    pub created_unix: u64,
    pub settings: JobSettings,
    pub entries: Vec<Entry>,
}

impl Manifest {
    /// A new, empty job with a random (UUIDv4) id.
    pub fn new(settings: JobSettings) -> Self {
        let created_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Self {
            version: MANIFEST_VERSION,
            job_id: Uuid::new_v4(),
            created_unix,
            settings,
            entries: Vec::new(),
        }
    }

    /// Register an input: detect its kind, hash it, and add a pending entry.
    pub fn add_input(&mut self, input: &Path, layout: PathBuf) -> Result<&Entry> {
        let kind = MediaKind::detect_file(input)?;
        let input_size = std::fs::metadata(input)?.len();
        let input_blake3 = crate::verify::hash_file(input)?;
        let id = self.entries.len();
        self.entries.push(Entry {
            id,
            input: input.to_path_buf(),
            layout,
            kind,
            category: kind.category(),
            input_size,
            input_blake3,
            partner: None,
            status: EntryStatus::Pending,
        });
        Ok(&self.entries[id])
    }

    /// Record a new status for an entry.
    pub fn set_status(&mut self, id: usize, status: EntryStatus) -> Result<()> {
        let entry = self.entries.get_mut(id).ok_or(Error::UnknownEntry(id))?;
        entry.status = status;
        Ok(())
    }

    /// Ids of entries still to process.
    pub fn pending(&self) -> Vec<usize> {
        self.entries
            .iter()
            .filter(|e| e.status.is_pending())
            .map(|e| e.id)
            .collect()
    }

    pub fn summary(&self) -> Summary {
        let mut s = Summary {
            files: self.entries.len(),
            ..Summary::default()
        };
        for e in &self.entries {
            s.bytes_before += e.input_size;
            match &e.status {
                EntryStatus::Done { output_size, .. } => {
                    s.done += 1;
                    s.bytes_after += output_size;
                }
                other => {
                    s.bytes_after += e.input_size;
                    match other {
                        EntryStatus::Pending => s.pending += 1,
                        EntryStatus::NoGain { .. } => s.no_gain += 1,
                        EntryStatus::Skipped { .. } => s.skipped += 1,
                        EntryStatus::Failed { .. } => s.failed += 1,
                        EntryStatus::Done { .. } => unreachable!(),
                    }
                }
            }
        }
        s
    }

    /// Write the manifest to `out_dir/densify-manifest.json` atomically
    /// (temporary file, then rename), so a crash never leaves a torn manifest.
    pub fn save(&self, out_dir: &Path) -> Result<()> {
        std::fs::create_dir_all(out_dir)?;
        let path = out_dir.join(MANIFEST_FILE);
        let tmp = out_dir.join(format!("{MANIFEST_FILE}.densify-tmp"));
        let json = serde_json::to_vec_pretty(self)?;
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Load the manifest from an output directory.
    pub fn load(out_dir: &Path) -> Result<Self> {
        let bytes = std::fs::read(out_dir.join(MANIFEST_FILE))?;
        let manifest: Self = serde_json::from_slice(&bytes)?;
        if manifest.version != MANIFEST_VERSION {
            return Err(Error::ManifestVersion {
                found: manifest.version,
                expected: MANIFEST_VERSION,
            });
        }
        Ok(manifest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outputs_recorded_before_notes_existed_still_load() {
        let old = r#"{"state": "done", "output": "a.jxl", "output_size": 4,
                      "verification": {"kind": "pixel_exact"}}"#;
        let status: EntryStatus = serde_json::from_str(old).unwrap();
        assert!(matches!(&status, EntryStatus::Done { notes, .. } if notes.is_empty()));
        let json = serde_json::to_string(&status).unwrap();
        assert!(!json.contains("notes"), "{json}");
    }

    #[test]
    fn heic_has_a_higher_default_min_gain() {
        let s = JobSettings::default();
        assert_eq!(s.min_gain_for(Category::Heic), 0.10);
        assert_eq!(s.min_gain_for(Category::Photo), 0.0);
        let s = JobSettings {
            min_gain: Some(0.05),
            ..s
        };
        assert_eq!(s.min_gain_for(Category::Heic), 0.05);
    }

    #[test]
    fn job_ids_are_random() {
        let a = Manifest::new(JobSettings::default());
        let b = Manifest::new(JobSettings::default());
        assert_ne!(a.job_id, b.job_id);
        assert_eq!(a.job_id.get_version_num(), 4);
    }
}
