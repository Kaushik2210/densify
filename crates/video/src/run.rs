//! Running ffmpeg/ffprobe with progress reporting, time limits and useful errors.

use std::ffi::OsString;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ffmpeg_sidecar::command::FfmpegCommand;
use ffmpeg_sidecar::event::{FfmpegEvent, LogLevel};

use crate::{Result, Tools, VideoError};

/// ffmpeg is stopped if its output position doesn't move for this long: a
/// malformed file can make a decoder spin or wait forever.
const STALL: Duration = Duration::from_secs(10 * 60);

/// Limit for commands that read only a file's headers or first frames.
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(120);

/// Stops a running job from another thread: ffmpeg is killed and the job
/// returns [`VideoError::Cancelled`].
#[derive(Debug, Clone, Default)]
pub struct Cancel {
    own: Arc<AtomicBool>,
    parent: Option<Arc<AtomicBool>>,
}

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.own.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.own.load(Ordering::SeqCst)
            || self
                .parent
                .as_ref()
                .is_some_and(|p| p.load(Ordering::SeqCst))
    }

    /// A token cancelled by this one, or on its own (without cancelling this).
    pub(crate) fn child(&self) -> Self {
        Self {
            own: Arc::new(AtomicBool::new(false)),
            parent: Some(self.own.clone()),
        }
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            Err(VideoError::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// Seconds in an ffmpeg progress time such as `01:02:03.45`.
pub(crate) fn parse_time(t: &str) -> Option<f64> {
    let mut secs = 0.0;
    for part in t.trim().split(':') {
        secs = secs * 60.0 + part.parse::<f64>().ok()?;
    }
    Some(secs)
}

/// Run ffmpeg with `args` (inputs, outputs and all), in `cwd` if given, calling
/// `on_progress` with the output position in seconds and the frame number.
/// Outputs are overwritten: callers only ever name files densify owns.
pub(crate) fn ffmpeg(
    tools: &Tools,
    args: &[OsString],
    cwd: Option<&Path>,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(f64, u32),
) -> Result<()> {
    cancel.check()?;
    let mut cmd = FfmpegCommand::new_with_path(&tools.ffmpeg);
    cmd.hide_banner().args(["-nostdin", "-y"]).args(args);
    if let Some(dir) = cwd {
        cmd.as_inner_mut().current_dir(dir);
    }
    let mut child = cmd.spawn()?;
    let events = child
        .iter()
        .map_err(|e| VideoError::Ffmpeg(e.to_string()))?;
    // The event iterator blocks on ffmpeg's output, so a separate thread
    // watches for cancellation and stalls and kills the process.
    let child = Arc::new(Mutex::new(child));
    let moved = Arc::new(Mutex::new(Instant::now()));
    let finished = Arc::new(AtomicBool::new(false));
    let stalled = Arc::new(AtomicBool::new(false));
    let watchdog = {
        let (child, moved, finished, stalled) = (
            child.clone(),
            moved.clone(),
            finished.clone(),
            stalled.clone(),
        );
        let cancel = cancel.clone();
        std::thread::spawn(move || {
            while !finished.load(Ordering::SeqCst) {
                let stuck = moved.lock().is_ok_and(|t| t.elapsed() > STALL);
                if cancel.is_cancelled() || stuck {
                    stalled.store(stuck, Ordering::SeqCst);
                    if let Ok(mut c) = child.lock() {
                        let _ = c.kill();
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        })
    };
    let mut errors = Vec::new();
    let mut furthest = (f64::MIN, 0u32);
    for event in events {
        match event {
            FfmpegEvent::Progress(p) => {
                let t = parse_time(&p.time);
                if t.is_some_and(|t| t > furthest.0) || p.frame > furthest.1 {
                    furthest = (t.unwrap_or(furthest.0).max(furthest.0), p.frame);
                    if let Ok(mut m) = moved.lock() {
                        *m = Instant::now();
                    }
                }
                on_progress(t.unwrap_or(0.0), p.frame);
            }
            FfmpegEvent::Log(LogLevel::Error | LogLevel::Fatal, line) => errors.push(line),
            FfmpegEvent::Error(e) => errors.push(e),
            _ => {}
        }
    }
    let status = child
        .lock()
        .map_err(|_| VideoError::Ffmpeg("lost track of ffmpeg".into()))?
        .wait();
    finished.store(true, Ordering::SeqCst);
    let _ = watchdog.join();
    let status = status?;
    cancel.check()?;
    if stalled.load(Ordering::SeqCst) {
        return Err(VideoError::Ffmpeg(format!(
            "ffmpeg made no progress for {} minutes and was stopped",
            STALL.as_secs() / 60
        )));
    }
    if status.success() {
        Ok(())
    } else {
        let tail: Vec<_> = errors.iter().rev().take(3).rev().cloned().collect();
        Err(VideoError::Ffmpeg(if tail.is_empty() {
            format!("exited with {status}")
        } else {
            tail.join("; ")
        }))
    }
}

/// Time to allow a command that reads a whole file of `bytes`, such as hashing
/// every packet: generous for slow disks, but finite.
pub(crate) fn read_timeout(bytes: u64) -> Duration {
    Duration::from_secs(120 + bytes / 20_000_000)
}

/// Run a short ffmpeg/ffprobe command and return its stdout. It is killed if
/// it runs longer than `timeout`.
pub(crate) fn capture(program: &Path, args: Vec<OsString>, timeout: Duration) -> Result<Vec<u8>> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let out = std::thread::spawn(move || {
        let mut b = Vec::new();
        stdout.read_to_end(&mut b).map(|_| b)
    });
    let err = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = stderr.read_to_end(&mut b);
        b
    });
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(VideoError::Ffmpeg(format!(
                "{} took longer than {} s and was stopped",
                program.file_stem().unwrap_or_default().to_string_lossy(),
                timeout.as_secs()
            )));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let stdout = out
        .join()
        .map_err(|_| VideoError::Ffmpeg("output reader failed".into()))??;
    let stderr = err.join().unwrap_or_default();
    if status.success() {
        Ok(stdout)
    } else {
        let err = String::from_utf8_lossy(&stderr);
        let last = err
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        Err(VideoError::Ffmpeg(format!("{status} ({last})")))
    }
}

/// Shorthand for building argument lists.
macro_rules! args {
    ($($a:expr),* $(,)?) => { vec![$(std::ffi::OsString::from($a)),*] };
}
pub(crate) use args;

/// `-map INPUT:N` for each stream index.
pub(crate) fn maps(input: u32, streams: &[u32]) -> Vec<OsString> {
    streams
        .iter()
        .flat_map(|i| args!["-map", format!("{input}:{i}")])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::Cancel;

    #[test]
    fn child_tokens_follow_their_parent_but_not_the_reverse() {
        let parent = Cancel::new();
        let child = parent.child();
        child.cancel();
        assert!(child.is_cancelled() && !parent.is_cancelled());
        let other = parent.child();
        parent.cancel();
        assert!(other.is_cancelled());
    }

    #[test]
    fn parses_progress_times() {
        assert_eq!(super::parse_time("00:00:01.50"), Some(1.5));
        assert_eq!(super::parse_time("01:02:03.25"), Some(3723.25));
        assert_eq!(super::parse_time("N/A"), None);
    }
}
