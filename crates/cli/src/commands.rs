use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use densify_core::manifest::{EntryStatus, JobSettings, MANIFEST_FILE, Manifest, Mode, Summary};
use densify_core::verify::{Decision, decide};
use densify_core::{Category, Entry, MediaKind, paths};
use rayon::prelude::*;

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
    eprintln!(
        "job {} · {}",
        manifest.job_id,
        plural(manifest.entries.len(), "file")
    );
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

/// Process every pending entry on `settings.jobs` workers. The manifest is saved at
/// most once a second (and at the end), so an interruption loses little; entries
/// in flight stay pending and are redone by `resume`.
fn process(manifest: &mut Manifest, out: &Path) -> Result<()> {
    let pending = manifest.pending();
    let inputs: Vec<PathBuf> = manifest.entries.iter().map(|e| e.input.clone()).collect();
    let settings = manifest.settings.clone();
    let entries: Vec<Entry> = pending
        .iter()
        .map(|&id| manifest.entries[id].clone())
        .collect();

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(settings.jobs)
        .build()
        .context("cannot start worker threads")?;
    let shared = Mutex::new(Progress {
        manifest,
        last_save: Instant::now(),
        waiting: 0,
        error: None,
    });

    pool.install(|| {
        entries.par_iter().for_each(|entry| {
            let status = process_entry(entry, &settings, out, &inputs);
            let mut p = shared.lock().unwrap_or_else(|e| e.into_inner());
            match status {
                Some(status) => {
                    print_status(entry, &status);
                    if let Err(e) = p.manifest.set_status(entry.id, status) {
                        p.error.get_or_insert(e.into());
                    }
                    if p.last_save.elapsed() >= Duration::from_secs(1) {
                        if let Err(e) = p.manifest.save(out) {
                            p.error.get_or_insert(e.into());
                        }
                        p.last_save = Instant::now();
                    }
                }
                None => p.waiting += 1,
            }
        })
    });

    let p = shared.into_inner().unwrap_or_else(|e| e.into_inner());
    p.manifest.save(out)?;
    if let Some(e) = p.error {
        return Err(e.context("could not record progress in the manifest"));
    }
    print_summary(&p.manifest.summary());
    if p.waiting > 0 {
        eprintln!(
            "{} file(s) need a codec this build does not have yet; they stay pending, \
             and `densify resume {}` will pick them up once it does.",
            p.waiting,
            out.display()
        );
    }
    Ok(())
}

struct Progress<'a> {
    manifest: &'a mut Manifest,
    last_save: Instant,
    waiting: usize,
    error: Option<anyhow::Error>,
}

/// Decide and carry out an entry's fate. `None` means "a codec for this is not
/// built yet": the entry stays pending rather than being marked skipped for good.
fn process_entry(
    entry: &Entry,
    settings: &JobSettings,
    out: &Path,
    inputs: &[PathBuf],
) -> Option<EntryStatus> {
    let skip = |reason: &str| {
        Some(EntryStatus::Skipped {
            reason: reason.into(),
        })
    };
    match (entry.category, settings.mode) {
        (Category::Unsupported, _) => return skip("unsupported format"),
        (Category::Jxl, _) => {
            return skip("already JPEG XL (use `densify restore` for exact-mode files)");
        }
        (Category::Heic, Mode::Exact) => {
            return skip("HEIC has no bit-exact recompression; already efficient, left untouched");
        }
        (Category::Photo, _) => {}
        // Video lands in milestone 4, phone media in 6.
        _ => return None,
    }
    Some(match compress_image(entry, settings, out, inputs) {
        Ok(status) => status,
        Err(e) => EntryStatus::Failed {
            error: format!("{e:#}"),
        },
    })
}

fn compress_image(
    entry: &Entry,
    settings: &JobSettings,
    out: &Path,
    inputs: &[PathBuf],
) -> Result<EntryStatus> {
    let bytes = std::fs::read(&entry.input).context("cannot read input")?;
    if bytes.len() as u64 != entry.input_size
        || densify_core::verify::hash_bytes(&bytes) != entry.input_blake3
    {
        return Ok(EntryStatus::Failed {
            error: "input changed since the job was created".into(),
        });
    }
    let options = densify_image::Options {
        mode: settings.mode,
        distance: settings.distance,
        ..densify_image::Options::default()
    };
    let compressed = match densify_image::compress(&bytes, &options) {
        Ok(c) => c,
        Err(densify_image::ImageError::Unsupported(reason)) => {
            return Ok(EntryStatus::Skipped { reason });
        }
        Err(e) => return Err(e.into()),
    };
    let min_gain = settings.min_gain_for(entry.category);
    let output_size = compressed.data.len() as u64;
    if let Decision::NoGain { gain } = decide(entry.input_size, output_size, min_gain) {
        return Ok(EntryStatus::NoGain {
            reason: format!(
                "best output was {} ({:.1}% saved), minimum gain is {:.0}%",
                human_bytes(output_size),
                gain * 100.0,
                min_gain * 100.0
            ),
        });
    }
    let rel = paths::with_extension(&entry.layout, "jxl");
    write_output(out, &rel, &compressed.data, inputs)?;
    Ok(EntryStatus::Done {
        output: rel,
        output_size,
        verification: compressed.verification,
    })
}

/// Write an output inside `out`: to a temporary file first, then renamed into
/// place, so a half-written file never carries the final name. A file already at
/// the final name can only be a leftover from an interrupted run of this job
/// (its entry is still pending), so it is replaced.
fn write_output(out: &Path, rel: &Path, data: &[u8], inputs: &[PathBuf]) -> Result<()> {
    let path = paths::safe_join(out, rel)?;
    paths::ensure_not_input(&path, inputs)?;
    let mut tmp_name = path.clone().into_os_string();
    tmp_name.push(".densify-tmp");
    let tmp = PathBuf::from(tmp_name);
    let _ = std::fs::remove_file(&tmp);
    {
        let mut f = paths::create_new_output(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &path).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

fn restore(args: RestoreArgs) -> Result<()> {
    std::fs::create_dir_all(&args.out)
        .with_context(|| format!("cannot create {}", args.out.display()))?;
    let files = walk::collect(&args.inputs, Some(&args.out))?;
    let inputs: Vec<PathBuf> = files.iter().map(|f| f.path.clone()).collect();
    let (mut restored, mut skipped, mut failed) = (0usize, 0usize, 0usize);
    for f in &files {
        if !MediaKind::detect_file(&f.path).is_ok_and(|k| k == MediaKind::Jxl) {
            continue;
        }
        let result = (|| -> Result<Option<(PathBuf, bool)>> {
            let jxl = std::fs::read(&f.path)?;
            let restored = match densify_image::restore_jpeg(&jxl) {
                Ok(r) => r,
                // Lossless/lossy JXL from PNG etc.: nothing to restore, not an error.
                Err(densify_image::ImageError::Unsupported(_)) => return Ok(None),
                Err(e) => return Err(e.into()),
            };
            let rel = paths::with_extension(&f.layout, "jpg");
            if paths::safe_join(&args.out, &rel)?.exists() {
                bail!("{} already exists in the output folder", rel.display());
            }
            write_output(&args.out, &rel, &restored.bytes, &inputs)?;
            Ok(Some((rel, restored.hash_verified)))
        })();
        match result {
            Ok(Some((rel, hash_verified))) => {
                restored += 1;
                let how = if hash_verified {
                    "BLAKE3 matches the original"
                } else {
                    "no recorded hash; both decoders agree"
                };
                println!("  restored  {}  ({how})", rel.display());
            }
            Ok(None) => {
                skipped += 1;
                println!("  skipped   {}  (not made from a JPEG)", f.layout.display());
            }
            Err(e) => {
                failed += 1;
                println!("  failed    {}  ({e:#})", f.layout.display());
            }
        }
    }
    println!("{restored} restored, {skipped} skipped, {failed} failed");
    if restored + skipped + failed == 0 {
        bail!("no JPEG XL files found in the given inputs");
    }
    if failed > 0 {
        bail!("{failed} file(s) could not be restored");
    }
    Ok(())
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
        "{}: {} compressed, {} no gain, {} skipped, {} failed, {} pending · {} -> {} (saved {}, {:.1}%)",
        plural(s.files, "file"),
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

fn plural(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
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
