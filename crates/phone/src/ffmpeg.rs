//! Running ffmpeg/ffprobe on data in memory, with a time limit and a cap on
//! how much output is accepted (a crafted file must not exhaust memory).

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::error::{PhoneError, Result};

/// Run `program` with `args`, feeding `input` on stdin; returns stdout.
pub(crate) fn pipe(
    program: &Path,
    args: &[&str],
    input: Vec<u8>,
    timeout: Duration,
    max_output: usize,
) -> Result<Vec<u8>> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| PhoneError::Unsupported(format!("couldn't run {}: {e}", program.display())))?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let writer = std::thread::spawn(move || {
        // A decoder that gives up early closes its stdin; that's reported
        // through its exit status instead.
        let _ = stdin.write_all(&input);
    });
    let mut stdout = child.stdout.take().expect("piped stdout");
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let limit = (max_output as u64).saturating_add(1);
        let _ = (&mut stdout).take(limit).read_to_end(&mut out);
        out
    });
    let mut stderr = child.stderr.take().expect("piped stderr");
    let errors = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = (&mut stderr).take(64 * 1024).read_to_string(&mut s);
        s
    });

    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if started.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let _ = writer.join();
    let out = reader.join().unwrap_or_default();
    let errors = errors.join().unwrap_or_default();
    let name = program
        .file_stem()
        .map_or_else(|| "ffmpeg".into(), |s| s.to_string_lossy());
    match status {
        None => Err(PhoneError::Unsupported(format!(
            "{name} took longer than {} s and was stopped",
            timeout.as_secs()
        ))),
        Some(_) if out.len() > max_output => Err(PhoneError::Malformed(format!(
            "{name} produced more output than the image can hold"
        ))),
        Some(s) if !s.success() => {
            let last: Vec<&str> = errors
                .lines()
                .filter(|l| !l.trim().is_empty())
                .rev()
                .take(2)
                .collect();
            Err(PhoneError::Malformed(format!(
                "{name} failed: {}",
                if last.is_empty() {
                    s.to_string()
                } else {
                    last.into_iter().rev().collect::<Vec<_>>().join("; ")
                }
            )))
        }
        Some(_) => Ok(out),
    }
}
