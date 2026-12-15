//! Running ffmpeg/ffprobe with progress reporting and useful errors.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

use ffmpeg_sidecar::command::FfmpegCommand;
use ffmpeg_sidecar::event::{FfmpegEvent, LogLevel};

use crate::{Result, Tools, VideoError};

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
    on_progress: &mut dyn FnMut(f64, u32),
) -> Result<()> {
    let mut cmd = FfmpegCommand::new_with_path(&tools.ffmpeg);
    cmd.hide_banner().args(["-nostdin", "-y"]).args(args);
    if let Some(dir) = cwd {
        cmd.as_inner_mut().current_dir(dir);
    }
    let mut child = cmd.spawn()?;
    let mut errors = Vec::new();
    let events = child
        .iter()
        .map_err(|e| VideoError::Ffmpeg(e.to_string()))?;
    for event in events {
        match event {
            FfmpegEvent::Progress(p) => {
                if let Some(t) = parse_time(&p.time) {
                    on_progress(t, p.frame);
                }
            }
            FfmpegEvent::Log(LogLevel::Error | LogLevel::Fatal, line) => errors.push(line),
            FfmpegEvent::Error(e) => errors.push(e),
            _ => {}
        }
    }
    let status = child.wait()?;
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

/// Run a short ffmpeg/ffprobe command and return its stdout.
pub(crate) fn capture(program: &Path, args: Vec<OsString>) -> Result<Vec<u8>> {
    let out = Command::new(program).args(args).output()?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let last = err
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        Err(VideoError::Ffmpeg(format!("{} ({last})", out.status)))
    }
}

/// Shorthand for building argument lists.
macro_rules! args {
    ($($a:expr),* $(,)?) => { vec![$(std::ffi::OsString::from($a)),*] };
}
pub(crate) use args;

/// `-map 0:N` for each stream index.
pub(crate) fn maps(streams: &[u32]) -> Vec<OsString> {
    streams
        .iter()
        .flat_map(|i| args!["-map", format!("0:{i}")])
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_progress_times() {
        assert_eq!(super::parse_time("00:00:01.50"), Some(1.5));
        assert_eq!(super::parse_time("01:02:03.25"), Some(3723.25));
        assert_eq!(super::parse_time("N/A"), None);
    }
}
