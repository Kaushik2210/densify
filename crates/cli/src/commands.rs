use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use densify_core::manifest::{
    EntryStatus, JobSettings, LivePhotoPolicy, MANIFEST_FILE, Manifest, Mode, Summary,
};
use densify_core::verify::{Decision, decide, no_gain_reason};
use densify_core::{Category, Entry, MediaKind, human_bytes, paths};

use crate::phone;
use densify_video::{Outcome, Planned, Progress as VideoProgress, Tools};
use rayon::prelude::*;

use crate::args::{AnalyzeArgs, Cli, Command, CompressArgs, OutDirArgs, ReportArgs, RestoreArgs};
use crate::ticker::Ticker;
use crate::walk;

/// Scratch space for video work (samples, logs), inside the output folder.
pub(crate) const WORK_DIR: &str = ".densify-work";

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
    let pairs = phone::classify(&mut manifest);
    manifest.save(&args.out)?;
    eprintln!(
        "job {} · {}{}",
        manifest.job_id,
        plural(manifest.entries.len(), "file"),
        if pairs > 0 {
            format!(" · {}", plural(pairs, "Live Photo"))
        } else {
            String::new()
        }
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

/// Process every pending entry: photos (and HEIC) on `settings.jobs` workers,
/// then what needs the video encoder one at a time (it already uses every
/// core): videos, Motion Photos and Live Photo pairs. The manifest is saved at
/// most once a second and after each encoder entry, so an interruption loses
/// little; entries in flight stay pending and are redone by `resume`.
fn process(manifest: &mut Manifest, out: &Path) -> Result<()> {
    let pending = manifest.pending();
    let inputs: Vec<PathBuf> = manifest.entries.iter().map(|e| e.input.clone()).collect();
    let settings = manifest.settings.clone();
    let (serial, entries): (Vec<Entry>, Vec<Entry>) = pending
        .iter()
        .map(|&id| manifest.entries[id].clone())
        .partition(|e| needs_encoder(e.category));
    // HEIC decodes through ffmpeg; the encoder itself isn't needed for it.
    let decoder = entries
        .iter()
        .any(|e| e.category == Category::Heic)
        .then(Tools::detect)
        .and_then(Result::ok);

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(settings.jobs)
        .build()
        .context("cannot start worker threads")?;
    let shared = Mutex::new(Progress {
        manifest,
        last_save: Instant::now(),
        waiting: 0,
        serial_waiting: None,
        error: None,
    });

    pool.install(|| {
        entries.par_iter().for_each(|entry| {
            let status = process_entry(entry, &settings, out, &inputs, decoder.as_ref());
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

    let mut p = shared.into_inner().unwrap_or_else(|e| e.into_inner());
    if !serial.is_empty() {
        process_serial(&mut p, &serial, &settings, out, &inputs);
    }
    p.manifest.save(out)?;
    if let Some(e) = p.error {
        return Err(e.context("could not record progress in the manifest"));
    }
    print_summary(&p.manifest.summary());
    if p.waiting > 0 {
        eprintln!(
            "{} need ffmpeg to decode, which wasn't found; they stay pending, and \
             `densify resume {}` will pick them up once it is on PATH.",
            plural(p.waiting, "HEIC file"),
            out.display()
        );
    }
    if let Some((n, why)) = p.serial_waiting {
        eprintln!(
            "{} can't be processed: {why}. They stay pending, and `densify resume {}` \
             will pick them up.",
            plural(n, "file"),
            out.display()
        );
    }
    Ok(())
}

/// Whether an entry goes through the video encoder.
fn needs_encoder(c: Category) -> bool {
    matches!(
        c,
        Category::Video | Category::DolbyVision | Category::MotionPhoto | Category::LivePhoto
    )
}

struct Progress<'a> {
    manifest: &'a mut Manifest,
    last_save: Instant,
    /// HEIC files left pending because ffmpeg is missing.
    waiting: usize,
    /// Encoder entries left pending because ffmpeg is missing or lacks
    /// something, and why.
    serial_waiting: Option<(usize, String)>,
    error: Option<anyhow::Error>,
}

impl Progress<'_> {
    fn record(&mut self, entry: &Entry, status: EntryStatus) {
        print_status(entry, &status);
        if let Err(e) = self.manifest.set_status(entry.id, status) {
            self.error.get_or_insert(e.into());
        }
    }

    fn save(&mut self, out: &Path) {
        if let Err(e) = self.manifest.save(out) {
            self.error.get_or_insert(e.into());
        }
        self.last_save = Instant::now();
    }
}

fn process_serial(
    p: &mut Progress,
    entries: &[Entry],
    settings: &JobSettings,
    out: &Path,
    inputs: &[PathBuf],
) {
    let tools = match Tools::detect().and_then(|t| t.require(settings.mode).map(|()| t)) {
        Ok(t) => t,
        Err(e) => {
            p.serial_waiting = Some((entries.len(), e.to_string()));
            return;
        }
    };
    let mut handled = std::collections::HashSet::new();
    for entry in entries {
        if !handled.insert(entry.id) {
            continue;
        }
        let partner = entry
            .partner
            .filter(|_| entry.category == Category::LivePhoto)
            .map(|id| p.manifest.entries[id].clone());
        if let Some(partner) = partner {
            handled.insert(partner.id);
            let (still, video) = if entry.kind == MediaKind::Mov {
                (&partner, entry)
            } else {
                (entry, &partner)
            };
            let (a, b) = phone::live_pair(still, video, settings, out, inputs, &tools);
            p.record(still, a);
            p.record(video, b);
        } else {
            let status = match entry.category {
                Category::MotionPhoto => phone::motion_photo(entry, settings, out, inputs, &tools),
                _ => compress_video(entry, settings, out, inputs, &tools),
            };
            p.record(entry, status);
        }
        p.save(out);
    }
}

fn compress_video(
    entry: &Entry,
    settings: &JobSettings,
    out: &Path,
    inputs: &[PathBuf],
    tools: &Tools,
) -> EntryStatus {
    let work = out.join(WORK_DIR).join(entry.id.to_string());
    let mut ticker = Ticker::new(entry.layout.display().to_string());
    let mut tmp_written = None;
    let result = (|| -> Result<EntryStatus> {
        ticker.update(VideoProgress::Stage(
            "checking the input is unchanged".into(),
        ));
        if std::fs::metadata(&entry.input)?.len() != entry.input_size
            || densify_core::verify::hash_file(&entry.input)? != entry.input_blake3
        {
            return Ok(EntryStatus::Failed {
                error: "input changed since the job was created".into(),
            });
        }
        // Anything already there is from an interrupted run of this entry:
        // finished chunks are reused, anything else is overwritten.
        std::fs::create_dir_all(&work)?;
        let plan = match densify_video::plan_with(
            tools,
            &entry.input,
            settings.mode,
            &work,
            &phone::plan_options(settings),
        )? {
            Planned::Skip(reason) => return Ok(EntryStatus::Skipped { reason }),
            Planned::Ready(plan) => plan,
        };
        let rel = paths::with_extension(&entry.layout, plan.extension());
        let path = paths::safe_join(out, &rel)?;
        paths::ensure_not_input(&path, inputs)?;
        let tmp = tmp_path(&path);
        paths::ensure_not_input(&tmp, inputs)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let _ = std::fs::remove_file(&tmp);
        tmp_written = Some(tmp.clone());
        let opts = densify_video::Options {
            vmaf_target: f64::from(settings.vmaf_target),
            preset: settings.preset.unwrap_or(densify_video::DEFAULT_PRESET),
            min_gain: settings.min_gain_for(entry.category),
            workers: settings.jobs,
            ..Default::default()
        };
        Ok(
            match plan.run(tools, &tmp, &work, &opts, &mut |p| ticker.update(p))? {
                Outcome::Done {
                    verification,
                    mut notes,
                    ..
                } => {
                    notes.extend(densify_phone::video::finish(
                        tools,
                        &entry.input,
                        &tmp,
                        settings.strip_gps,
                    )?);
                    let size = std::fs::metadata(&tmp)?.len();
                    set_mtime(&tmp, std::fs::metadata(&entry.input)?.modified()?)?;
                    std::fs::rename(&tmp, &path)
                        .with_context(|| format!("cannot write {}", path.display()))?;
                    EntryStatus::Done {
                        output: rel,
                        output_size: size,
                        verification,
                        notes,
                        extra_outputs: Vec::new(),
                    }
                }
                Outcome::NoGain { reason } => EntryStatus::NoGain { reason },
                Outcome::Skipped { reason } => EntryStatus::Skipped { reason },
            },
        )
    })();
    ticker.finish();
    if let Some(tmp) = tmp_written {
        let _ = std::fs::remove_file(tmp);
    }
    let _ = std::fs::remove_dir_all(&work);
    let _ = std::fs::remove_dir(out.join(WORK_DIR)); // only succeeds once empty
    result.unwrap_or_else(|e| EntryStatus::Failed {
        error: format!("{e:#}"),
    })
}

/// Decide and carry out an entry's fate. `None` means "a codec for this is not
/// built yet": the entry stays pending rather than being marked skipped for good.
fn process_entry(
    entry: &Entry,
    settings: &JobSettings,
    out: &Path,
    inputs: &[PathBuf],
    decoder: Option<&Tools>,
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
            return skip(
                "already efficient: HEIC has no bit-exact recompression, so it's left untouched",
            );
        }
        (Category::Heic, Mode::Visual) => {
            return Some(phone::heic(entry, settings, out, inputs, decoder?));
        }
        (Category::Photo, _) => {}
        // Encoder entries go through `process_serial`.
        _ => unreachable!("{:?} is not an image entry", entry.category),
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
        strip_gps: settings.strip_gps,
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
    if let Decision::NoGain { .. } = decide(entry.input_size, output_size, min_gain) {
        return Ok(EntryStatus::NoGain {
            reason: no_gain_reason("the best JPEG XL", entry.input_size, output_size, min_gain),
        });
    }
    let rel = paths::with_extension(&entry.layout, "jxl");
    let mtime = std::fs::metadata(&entry.input)?.modified().ok();
    write_output(out, &rel, &compressed.data, inputs, mtime)?;
    Ok(EntryStatus::Done {
        output: rel,
        output_size,
        verification: compressed.verification,
        notes: compressed.notes,
        extra_outputs: Vec::new(),
    })
}

/// Where an output is written before it is verified and renamed into place.
pub(crate) fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".densify-tmp");
    PathBuf::from(name)
}

/// Give `path` the original's modification time, so outputs sort and sync
/// like the files they replace.
fn set_mtime(path: &Path, modified: SystemTime) -> Result<()> {
    std::fs::File::options()
        .write(true)
        .open(path)?
        .set_modified(modified)
        .with_context(|| format!("cannot set the time of {}", path.display()))
}

/// Write an output inside `out`: to a temporary file first, then renamed into
/// place, so a half-written file never carries the final name. A file already at
/// the final name can only be a leftover from an interrupted run of this job
/// (its entry is still pending), so it is replaced. `mtime` is the original's.
fn write_output(
    out: &Path,
    rel: &Path,
    data: &[u8],
    inputs: &[PathBuf],
    mtime: Option<SystemTime>,
) -> Result<()> {
    let path = paths::safe_join(out, rel)?;
    paths::ensure_not_input(&path, inputs)?;
    let tmp = tmp_path(&path);
    let _ = std::fs::remove_file(&tmp);
    {
        let mut f = paths::create_new_output(&tmp)?;
        f.write_all(data)?;
        if let Some(t) = mtime {
            f.set_modified(t)?;
        }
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
            let mtime = std::fs::metadata(&f.path)?.modified().ok();
            write_output(&args.out, &rel, &restored.bytes, &inputs, mtime)?;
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
    /// Expected output, from `estimate_low` to `estimate_high`.
    estimate_low: u64,
    estimate_high: u64,
}

#[derive(serde::Serialize)]
struct FileEstimateRow {
    path: String,
    category: &'static str,
    size: u64,
    estimate_low: u64,
    estimate_high: u64,
    /// `measured`, `sampled`, `typical` or `kept`.
    basis: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    note: String,
}

fn analyze(args: AnalyzeArgs) -> Result<()> {
    use densify_phone::estimate::{self, Basis, FileEstimate};
    let settings = JobSettings::from(args.settings);
    let est = phone::estimate_settings(&settings);
    let files = walk::collect(&args.inputs, None)?;
    // Category first (cheap), so Live Photos can be paired before estimating.
    let kinds: Vec<(MediaKind, Category, u64)> = files
        .par_iter()
        .map(|f| {
            let kind = MediaKind::detect_file(&f.path)
                .with_context(|| format!("cannot read {}", f.path.display()))?;
            let size = std::fs::metadata(&f.path)?.len();
            let cat = densify_phone::classify::classify_file(&f.path, kind)
                .unwrap_or_else(|_| kind.category());
            Ok((kind, cat, size))
        })
        .collect::<Result<_>>()?;
    let named: Vec<(String, MediaKind, Category, &Path)> = files
        .iter()
        .zip(&kinds)
        .map(|(f, &(k, c, _))| {
            (
                f.layout.to_string_lossy().into_owned(),
                k,
                c,
                f.path.as_path(),
            )
        })
        .collect();
    let mut partner = vec![None; files.len()];
    for (s, v) in phone::live_pairs(&named) {
        partner[s] = Some(false);
        partner[v] = Some(true);
    }
    let rows: Vec<FileEstimateRow> = files
        .par_iter()
        .zip(&kinds)
        .zip(&partner)
        .map(|((f, &(kind, category, size)), &pair)| {
            let kept = |note: &str| FileEstimate {
                category,
                output: densify_core::estimate::Range::exact(size),
                basis: Basis::Kept,
                note: note.into(),
            };
            let mut e = match (pair, settings.live_photo) {
                (Some(_), LivePhotoPolicy::Keep) => kept("Live Photos are left as they are (keep)"),
                (Some(true), LivePhotoPolicy::StillOnly) => {
                    kept("left out of the output (--live-photo still-only)")
                }
                _ if category.is_video() => {
                    let moov = densify_phone::quicktime::read_moov(&f.path).ok();
                    estimate::video(moov.as_ref().map(|m| m.0.as_slice()), kind, size, &est)
                }
                _ => estimate::estimate(
                    &std::fs::read(&f.path)
                        .with_context(|| format!("cannot read {}", f.path.display()))?,
                    &est,
                ),
            };
            if pair.is_some() {
                e.category = Category::LivePhoto;
            }
            Ok(FileEstimateRow {
                path: f.layout.to_string_lossy().into_owned(),
                category: category_label(e.category),
                size,
                estimate_low: e.output.low,
                estimate_high: e.output.high,
                basis: e.basis.as_str(),
                note: e.note,
            })
        })
        .collect::<Result<_>>()?;

    let mut by_cat: BTreeMap<&str, CategoryStats> = BTreeMap::new();
    for r in &rows {
        let s = by_cat.entry(r.category).or_default();
        s.files += 1;
        s.bytes += r.size;
        s.estimate_low += r.estimate_low;
        s.estimate_high += r.estimate_high;
    }
    if args.json {
        let doc = serde_json::json!({ "categories": by_cat, "files": rows });
        println!("{}", serde_json::to_string_pretty(&doc)?);
        return Ok(());
    }
    let range = |lo: u64, hi: u64| {
        if lo == hi {
            human_bytes(lo)
        } else {
            format!("{} – {}", human_bytes(lo), human_bytes(hi))
        }
    };
    let saved = |size: u64, lo: u64, hi: u64| {
        let pct = |out: u64| {
            if size == 0 {
                0
            } else {
                ((size.saturating_sub(out)) as f64 / size as f64 * 100.0).round() as u64
            }
        };
        if pct(hi) == pct(lo) {
            format!("{}%", pct(lo))
        } else {
            format!("{}–{}%", pct(hi), pct(lo))
        }
    };
    println!(
        "{:<14} {:>6} {:>10}  {:<23} {:>8}",
        "category", "files", "size", "estimated after", "saving"
    );
    let mut total = CategoryStats::default();
    for (cat, s) in &by_cat {
        println!(
            "{:<14} {:>6} {:>10}  {:<23} {:>8}",
            cat,
            s.files,
            human_bytes(s.bytes),
            range(s.estimate_low, s.estimate_high),
            saved(s.bytes, s.estimate_low, s.estimate_high)
        );
        total.files += s.files;
        total.bytes += s.bytes;
        total.estimate_low += s.estimate_low;
        total.estimate_high += s.estimate_high;
    }
    println!(
        "{:<14} {:>6} {:>10}  {:<23} {:>8}",
        "total",
        total.files,
        human_bytes(total.bytes),
        range(total.estimate_low, total.estimate_high),
        saved(total.bytes, total.estimate_low, total.estimate_high)
    );
    println!(
        "Photos are measured on samples; video and HEIC show typical ranges. \
         `densify compress` measures and verifies every file (inputs are never changed)."
    );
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
        EntryStatus::Done {
            output_size, notes, ..
        } => {
            println!(
                "  done      {name}  {} -> {}",
                human_bytes(entry.input_size),
                human_bytes(*output_size)
            );
            for note in notes {
                println!("            note: {note}");
            }
        }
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
