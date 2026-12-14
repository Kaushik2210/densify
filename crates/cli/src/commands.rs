use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use densify_core::manifest::{EntryStatus, JobSettings, MANIFEST_FILE, Manifest, Mode, Summary};
use densify_core::{Category, Entry, MediaKind};

use crate::args::{AnalyzeArgs, Cli, Command, CompressArgs, OutDirArgs, ReportArgs, RestoreArgs};
use crate::walk;

pub fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Compress(a) => compress(a),
        Command::Restore(a) => restore(a),
        Command::Analyze(a) => analyze(a),
        Command::Resume(a) => resume(a),
        Command::Report(a) => report(a),
    }
}

fn compress(args: CompressArgs) -> Result<()> {
    if args.out.join(MANIFEST_FILE).exists() {
        bail!(
            "{} already holds a densify job; use `densify resume {}` to continue it, \
             or choose another --out",
            args.out.display(),
            args.out.display()
        );
    }
    std::fs::create_dir_all(&args.out)
        .with_context(|| format!("cannot create {}", args.out.display()))?;

    let files = walk::collect(&args.inputs, Some(&args.out))?;
    if files.is_empty() {
        bail!("no files found in the given inputs");
    }

    let mut manifest = Manifest::new(JobSettings::from(args.settings));
    for f in &files {
        manifest
            .add_input(&f.path, f.layout.clone())
            .with_context(|| format!("cannot read {}", f.path.display()))?;
    }
    manifest.save(&args.out)?;
    eprintln!("job {} · {} files", manifest.job_id, manifest.entries.len());
    process(&mut manifest, &args.out)
}

fn resume(args: OutDirArgs) -> Result<()> {
    let mut manifest = Manifest::load(&args.out)
        .with_context(|| format!("no readable densify job in {}", args.out.display()))?;
    eprintln!(
        "resuming job {} · {} of {} files left",
        manifest.job_id,
        manifest.pending().len(),
        manifest.entries.len()
    );
    process(&mut manifest, &args.out)
}

/// Process every pending entry, saving the manifest after each so an interruption
/// loses at most the file in flight.
fn process(manifest: &mut Manifest, out: &Path) -> Result<()> {
    let mut waiting = 0usize;
    for id in manifest.pending() {
        let entry = manifest.entries[id].clone();
        let status = match input_unchanged(&entry) {
            Ok(true) => process_entry(&entry, &manifest.settings),
            Ok(false) => Some(EntryStatus::Failed {
                error: "input changed since the job was created".into(),
            }),
            Err(e) => Some(EntryStatus::Failed {
                error: format!("cannot read input: {e}"),
            }),
        };
        match status {
            Some(status) => {
                print_status(&entry, &status);
                manifest.set_status(id, status)?;
                manifest.save(out)?;
            }
            None => waiting += 1,
        }
    }
    print_summary(&manifest.summary());
    if waiting > 0 {
        eprintln!(
            "{waiting} file(s) need a codec this build does not have yet; they stay pending, \
             and `densify resume {}` will pick them up once it does.",
            out.display()
        );
    }
    Ok(())
}

fn input_unchanged(entry: &Entry) -> std::io::Result<bool> {
    let size = std::fs::metadata(&entry.input)?.len();
    if size != entry.input_size {
        return Ok(false);
    }
    Ok(densify_core::verify::hash_file(&entry.input)? == entry.input_blake3)
}

/// Decide an entry's fate. `None` means "a codec for this is not built yet":
/// the entry stays pending rather than being marked skipped for good.
fn process_entry(entry: &Entry, settings: &JobSettings) -> Option<EntryStatus> {
    let skip = |reason: &str| {
        Some(EntryStatus::Skipped {
            reason: reason.into(),
        })
    };
    match (entry.category, settings.mode) {
        (Category::Unsupported, _) => skip("unsupported format"),
        (Category::Jxl, _) => skip("already JPEG XL (use `densify restore` for exact-mode files)"),
        (Category::Heic, Mode::Exact) => {
            skip("HEIC has no bit-exact recompression; already efficient, left untouched")
        }
        (Category::Photo, Mode::Exact) if !entry.kind.has_exact_path() => {
            skip("lossy WebP has no bit-exact recompression; left untouched")
        }
        // Image codecs land in milestone 2, video in 4, phone media in 6.
        _ => None,
    }
}

fn restore(args: RestoreArgs) -> Result<()> {
    let files = walk::collect(&args.inputs, Some(&args.out))?;
    let jxl = files
        .iter()
        .filter(|f| MediaKind::detect_file(&f.path).is_ok_and(|k| k == MediaKind::Jxl))
        .count();
    bail!(
        "found {jxl} JPEG XL file(s), but this build has no JPEG XL decoder yet \
         (it arrives with the image codec)"
    )
}

#[derive(Default, serde::Serialize)]
struct CategoryStats {
    files: usize,
    bytes: u64,
}

fn analyze(args: AnalyzeArgs) -> Result<()> {
    let files = walk::collect(&args.inputs, None)?;
    let mut by_cat: BTreeMap<String, CategoryStats> = BTreeMap::new();
    for f in &files {
        let kind = MediaKind::detect_file(&f.path)
            .with_context(|| format!("cannot read {}", f.path.display()))?;
        let size = std::fs::metadata(&f.path)?.len();
        let stats = by_cat
            .entry(category_label(kind.category()).to_string())
            .or_default();
        stats.files += 1;
        stats.bytes += size;
    }
    if args.json {
        println!("{}", serde_json::to_string_pretty(&by_cat)?);
        return Ok(());
    }
    println!("{:<14} {:>7} {:>11}", "category", "files", "size");
    for (cat, s) in &by_cat {
        println!("{:<14} {:>7} {:>11}", cat, s.files, human_bytes(s.bytes));
    }
    println!("(savings estimates need the codecs and are not available in this build yet)");
    Ok(())
}

fn report(args: ReportArgs) -> Result<()> {
    let manifest = Manifest::load(&args.out)
        .with_context(|| format!("no readable densify job in {}", args.out.display()))?;
    let summary = manifest.summary();
    if args.json {
        let doc = serde_json::json!({
            "job_id": manifest.job_id,
            "settings": manifest.settings,
            "summary": summary,
            "entries": manifest.entries,
        });
        println!("{}", serde_json::to_string_pretty(&doc)?);
        return Ok(());
    }
    println!("job {}", manifest.job_id);
    for e in &manifest.entries {
        print_status(e, &e.status);
    }
    print_summary(&summary);
    Ok(())
}

fn print_status(entry: &Entry, status: &EntryStatus) {
    let name = entry.layout.display();
    match status {
        EntryStatus::Pending => println!("  pending   {name}"),
        EntryStatus::Done { output_size, .. } => println!(
            "  done      {name}  {} -> {}",
            human_bytes(entry.input_size),
            human_bytes(*output_size)
        ),
        EntryStatus::NoGain { reason } => println!("  no gain   {name}  ({reason})"),
        EntryStatus::Skipped { reason } => println!("  skipped   {name}  ({reason})"),
        EntryStatus::Failed { error } => println!("  failed    {name}  ({error})"),
    }
}

fn print_summary(s: &Summary) {
    println!(
        "{} files: {} compressed, {} no gain, {} skipped, {} failed, {} pending · {} -> {} (saved {}, {:.1}%)",
        s.files,
        s.done,
        s.no_gain,
        s.skipped,
        s.failed,
        s.pending,
        human_bytes(s.bytes_before),
        human_bytes(s.bytes_after),
        human_bytes(s.bytes_saved()),
        s.ratio_saved() * 100.0
    );
}

fn category_label(c: Category) -> &'static str {
    match c {
        Category::Photo => "photos",
        Category::Heic => "heic",
        Category::LivePhoto => "live photos",
        Category::MotionPhoto => "motion photos",
        Category::Video => "videos",
        Category::DolbyVision => "dolby vision",
        Category::Jxl => "jpeg xl",
        Category::Unsupported => "unsupported",
    }
}

pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut unit = 0;
    while v >= 1000.0 && unit < UNITS.len() - 1 {
        v /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::human_bytes;

    #[test]
    fn formats_bytes() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(999), "999 B");
        assert_eq!(human_bytes(1_500), "1.5 KB");
        assert_eq!(human_bytes(2_000_000_000), "2.0 GB");
    }
}
