use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use densify_core::manifest::{
    DolbyVisionPolicy, JobSettings, LivePhotoPolicy, Mode, MotionPhotoPolicy,
};

#[derive(Debug, Parser)]
#[command(
    name = "densify",
    version,
    about = "Shrink images and videos to the smallest size that keeps their content.",
    long_about = "Shrink images and videos to the smallest size that keeps their content.\n\n\
                  Inputs are never modified or deleted. Every output is verified before it is kept, \
                  and an output that is not smaller is discarded in favour of the original."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Compress files or folders into an output directory.
    Compress(CompressArgs),
    /// Turn exact-mode .jxl files back into their original JPEGs.
    Restore(RestoreArgs),
    /// Show what densify would do with some files, without writing anything.
    Analyze(AnalyzeArgs),
    /// Continue an interrupted job from its output directory.
    Resume(OutDirArgs),
    /// Summarise a finished (or partial) job.
    Report(ReportArgs),
}

#[derive(Debug, Args)]
pub struct CompressArgs {
    /// Files or folders to compress (folders are walked recursively).
    #[arg(required = true)]
    pub inputs: Vec<PathBuf>,

    /// Output directory. Created if missing; the input layout is mirrored inside it.
    #[arg(long, short)]
    pub out: PathBuf,

    #[command(flatten)]
    pub settings: SettingsArgs,
}

#[derive(Debug, Args)]
pub struct SettingsArgs {
    /// visual: visually lossless, measured. exact: bit-exact recovery guaranteed.
    #[arg(long, value_enum, default_value_t = ModeArg::Visual)]
    pub mode: ModeArg,

    /// JPEG XL Butteraugli distance for images in visual mode (0.5 = near-identical, 3.0 = smaller).
    #[arg(long, default_value_t = 1.0, value_parser = ranged_f32(0.5, 3.0))]
    pub distance: f32,

    /// Target VMAF for video in visual mode.
    #[arg(long, default_value_t = 95.0, value_parser = ranged_f32(90.0, 98.0))]
    pub vmaf: f32,

    /// Parallel workers: images compressed at once, or video chunks encoded at
    /// once (0 = one image per CPU; video chunks by CPU count and frame size).
    #[arg(long, short, default_value_t = 0)]
    pub jobs: usize,

    /// SVT-AV1 preset, 0 (slowest, smallest) to 13 (fastest).
    #[arg(long, value_parser = clap::value_parser!(u8).range(0..=13))]
    pub preset: Option<u8>,

    /// Keep an output only if it saves at least this fraction (0.10 = 10%).
    /// Default: any saving, or 10% for HEIC.
    #[arg(long, value_parser = ranged_f64(0.0, 0.99))]
    pub min_gain: Option<f64>,

    /// iPhone Live Photos (a still and its video, linked): compress both
    /// keeping the link, keep them untouched, or compress the still only.
    #[arg(long, value_enum, default_value_t = LivePhotoArg::Compress)]
    pub live_photo: LivePhotoArg,

    /// Motion Photos (Google, Samsung): re-encode the video inside and keep one
    /// file, write the photo and video as two files, or leave them untouched.
    #[arg(long, value_enum, default_value_t = MotionPhotoArg::Rebuild)]
    pub motion_photo: MotionPhotoArg,

    /// Dolby Vision video: leave it untouched (re-encoding drops its dynamic
    /// metadata), or re-encode its HDR10/HLG/SDR base layer to AV1 (profile 8).
    #[arg(long, value_enum, default_value_t = DolbyVisionArg::Skip)]
    pub dolby_vision: DolbyVisionArg,

    /// Remove GPS locations from outputs (EXIF, XMP, video location tags).
    /// Originals are never changed; files left as they are keep theirs.
    #[arg(long)]
    pub strip_gps: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum MotionPhotoArg {
    Rebuild,
    Split,
    Keep,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum DolbyVisionArg {
    Skip,
    BaseLayer,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ModeArg {
    Visual,
    Exact,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum LivePhotoArg {
    Compress,
    Keep,
    StillOnly,
}

impl From<SettingsArgs> for JobSettings {
    fn from(a: SettingsArgs) -> Self {
        JobSettings {
            mode: match a.mode {
                ModeArg::Visual => Mode::Visual,
                ModeArg::Exact => Mode::Exact,
            },
            distance: a.distance,
            vmaf_target: a.vmaf,
            min_gain: a.min_gain,
            strip_gps: a.strip_gps,
            jobs: a.jobs,
            preset: a.preset,
            live_photo: match a.live_photo {
                LivePhotoArg::Compress => LivePhotoPolicy::Compress,
                LivePhotoArg::Keep => LivePhotoPolicy::Keep,
                LivePhotoArg::StillOnly => LivePhotoPolicy::StillOnly,
            },
            motion_photo: match a.motion_photo {
                MotionPhotoArg::Rebuild => MotionPhotoPolicy::Rebuild,
                MotionPhotoArg::Split => MotionPhotoPolicy::Split,
                MotionPhotoArg::Keep => MotionPhotoPolicy::Keep,
            },
            dolby_vision: match a.dolby_vision {
                DolbyVisionArg::Skip => DolbyVisionPolicy::Skip,
                DolbyVisionArg::BaseLayer => DolbyVisionPolicy::BaseLayer,
            },
        }
    }
}

#[derive(Debug, Args)]
pub struct RestoreArgs {
    /// Exact-mode .jxl files or folders containing them.
    #[arg(required = true)]
    pub inputs: Vec<PathBuf>,

    /// Directory to write restored JPEGs into.
    #[arg(long, short)]
    pub out: PathBuf,
}

#[derive(Debug, Args)]
pub struct AnalyzeArgs {
    /// Files or folders to analyse.
    #[arg(required = true)]
    pub inputs: Vec<PathBuf>,

    /// Print machine-readable JSON (per category and per file) instead of a table.
    #[arg(long)]
    pub json: bool,

    /// The settings `compress` would run with; estimates follow them.
    #[command(flatten)]
    pub settings: SettingsArgs,
}

#[derive(Debug, Args)]
pub struct OutDirArgs {
    /// Output directory of an earlier `densify compress`.
    pub out: PathBuf,
}

#[derive(Debug, Args)]
pub struct ReportArgs {
    /// Output directory of an earlier `densify compress`.
    pub out: PathBuf,

    /// Print machine-readable JSON instead of a table.
    #[arg(long)]
    pub json: bool,
}

fn ranged_f32(min: f32, max: f32) -> impl Fn(&str) -> Result<f32, String> + Clone {
    move |s| {
        let v: f32 = s.parse().map_err(|_| format!("`{s}` is not a number"))?;
        if (min..=max).contains(&v) {
            Ok(v)
        } else {
            Err(format!("must be between {min} and {max}"))
        }
    }
}

fn ranged_f64(min: f64, max: f64) -> impl Fn(&str) -> Result<f64, String> + Clone {
    move |s| {
        let v: f64 = s.parse().map_err(|_| format!("`{s}` is not a number"))?;
        if (min..=max).contains(&v) {
            Ok(v)
        } else {
            Err(format!("must be between {min} and {max}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn rejects_out_of_range_quality() {
        assert!(
            Cli::try_parse_from(["densify", "compress", "a.jpg", "-o", "o", "--distance", "5"])
                .is_err()
        );
        assert!(
            Cli::try_parse_from(["densify", "compress", "a.jpg", "-o", "o", "--vmaf", "80"])
                .is_err()
        );
        assert!(
            Cli::try_parse_from(["densify", "compress", "a.jpg", "-o", "o", "--preset", "14"])
                .is_err()
        );
        assert!(
            Cli::try_parse_from([
                "densify",
                "compress",
                "a.jpg",
                "-o",
                "o",
                "--distance",
                "0.5"
            ])
            .is_ok()
        );
    }
}
