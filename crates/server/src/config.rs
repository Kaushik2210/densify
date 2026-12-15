//! Settings, read from environment variables.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};

const GB: f64 = 1e9;

#[derive(Debug, Clone)]
pub struct Config {
    /// `BIND`, default `0.0.0.0:8080`.
    pub bind: SocketAddr,
    /// `DATA_DIR`: the database, uploads and job files. Default `./data`.
    pub data_dir: PathBuf,
    /// `SELF_HOSTED=true` lifts the hosted demo's default limits.
    pub self_hosted: bool,
    /// `WORKERS`: jobs processed at once. Default 1; each job already uses
    /// every core.
    pub workers: usize,
    /// `CHUNK_WORKERS`: scene chunks one job encodes at once; 0 (the default)
    /// picks from the CPU count and frame size.
    pub chunk_workers: usize,
    /// `PRESET`: SVT-AV1 preset, 0 (slowest, smallest) to 13. Default 6.
    pub preset: u8,
    /// `MAX_UPLOAD_GB`: largest upload. Default 2 GB hosted, none self-hosted.
    pub max_upload: Option<u64>,
    /// `MAX_VIDEO_MINUTES`: longest video. Default 30 hosted, none self-hosted.
    pub max_video_minutes: Option<f64>,
    /// `MAX_STORAGE_GB`: all uploads and results together. Default 20 GB
    /// hosted, none self-hosted.
    pub max_storage: Option<u64>,
    /// `JOB_TIMEOUT_MINUTES`: a job running longer is stopped. Default 360
    /// hosted, none self-hosted.
    pub job_timeout: Option<Duration>,
    /// `RETENTION_HOURS`: how long uploads and results are kept. Default 24,
    /// which is also the most a hosted server allows.
    pub retention: Duration,
    /// `ALLOWED_ORIGIN`: comma-separated origins allowed to call the API from a
    /// browser. Default `http://localhost:3000`.
    pub allowed_origins: Vec<String>,
    /// `TRUST_PROXY=true`: take the client address from `X-Forwarded-For` and
    /// similar headers. Only behind a proxy that sets them.
    pub trust_proxy: bool,
    /// `STATIC_DIR`: serve the web app from here too.
    pub static_dir: Option<PathBuf>,
    /// `RATE_LIMIT_PER_MINUTE`: API requests per client address; 0 turns the
    /// limit off. Default 600.
    pub rate_per_minute: u32,
    /// `CREATE_LIMIT_PER_HOUR`: uploads and jobs started per client address;
    /// 0 turns the limit off. Default 120.
    pub creates_per_hour: u32,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Self::from_vars(|k| std::env::var(k).ok())
    }

    /// Settings from `get`, which looks up a variable by name.
    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let get = |k: &str| {
            get(k)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let flag = |k: &str| -> Result<bool> {
            match get(k).map(|v| v.to_ascii_lowercase()).as_deref() {
                None | Some("0" | "false" | "no" | "off") => Ok(false),
                Some("1" | "true" | "yes" | "on") => Ok(true),
                Some(v) => bail!("{k} must be true or false, not {v:?}"),
            }
        };
        let num = |k: &str| -> Result<Option<f64>> {
            get(k)
                .map(|v| {
                    v.parse::<f64>()
                        .ok()
                        .filter(|n| n.is_finite() && *n >= 0.0)
                        .with_context(|| format!("{k} must be a number, not {v:?}"))
                })
                .transpose()
        };
        let self_hosted = flag("SELF_HOSTED")?;
        // Unset takes the hosted default, or no limit when self-hosted;
        // 0 or "unlimited" means no limit.
        let limit = |k: &str, hosted: f64| -> Result<Option<f64>> {
            if get(k).is_some_and(|v| v.eq_ignore_ascii_case("unlimited")) {
                return Ok(None);
            }
            Ok(match num(k)? {
                Some(0.0) => None,
                Some(n) => Some(n),
                None if self_hosted => None,
                None => Some(hosted),
            })
        };
        let count = |k: &str, default: f64| -> Result<f64> { Ok(num(k)?.unwrap_or(default)) };

        let retention_hours = count("RETENTION_HOURS", 24.0)?;
        if retention_hours < 0.01 || (!self_hosted && retention_hours > 24.0) {
            bail!("RETENTION_HOURS must be more than 0 and at most 24 unless SELF_HOSTED=true");
        }
        let preset = count("PRESET", f64::from(densify_video::DEFAULT_PRESET))?;
        if preset > 13.0 || preset.fract() != 0.0 {
            bail!("PRESET must be a whole number from 0 to 13");
        }
        Ok(Config {
            bind: get("BIND")
                .unwrap_or_else(|| "0.0.0.0:8080".into())
                .parse()
                .context("BIND must look like 0.0.0.0:8080")?,
            data_dir: get("DATA_DIR").unwrap_or_else(|| "data".into()).into(),
            self_hosted,
            workers: (count("WORKERS", 1.0)? as usize).max(1),
            chunk_workers: count("CHUNK_WORKERS", 0.0)? as usize,
            preset: preset as u8,
            max_upload: limit("MAX_UPLOAD_GB", 2.0)?.map(|g| (g * GB) as u64),
            max_video_minutes: limit("MAX_VIDEO_MINUTES", 30.0)?,
            max_storage: limit("MAX_STORAGE_GB", 20.0)?.map(|g| (g * GB) as u64),
            job_timeout: limit("JOB_TIMEOUT_MINUTES", 360.0)?
                .map(|m| Duration::from_secs_f64(m * 60.0)),
            retention: Duration::from_secs_f64(retention_hours * 3600.0),
            allowed_origins: get("ALLOWED_ORIGIN")
                .unwrap_or_else(|| "http://localhost:3000".into())
                .split(',')
                .map(|o| o.trim().trim_end_matches('/').to_owned())
                .filter(|o| !o.is_empty())
                .collect(),
            trust_proxy: flag("TRUST_PROXY")?,
            static_dir: get("STATIC_DIR").map(PathBuf::from),
            rate_per_minute: count("RATE_LIMIT_PER_MINUTE", 600.0)? as u32,
            creates_per_hour: count("CREATE_LIMIT_PER_HOUR", 120.0)? as u32,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn config(vars: &[(&str, &str)]) -> Result<Config> {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Config::from_vars(|k| vars.get(k).cloned())
    }

    #[test]
    fn hosted_defaults_are_limited() {
        let c = config(&[]).unwrap();
        assert_eq!(c.max_upload, Some(2_000_000_000));
        assert_eq!(c.max_video_minutes, Some(30.0));
        assert_eq!(c.retention, Duration::from_secs(24 * 3600));
        assert_eq!(c.allowed_origins, ["http://localhost:3000"]);
        assert!(c.job_timeout.is_some());
    }

    #[test]
    fn self_hosted_lifts_limits_unless_set() {
        let c = config(&[("SELF_HOSTED", "true"), ("MAX_VIDEO_MINUTES", "90")]).unwrap();
        assert_eq!(c.max_upload, None);
        assert_eq!(c.max_video_minutes, Some(90.0));
        assert_eq!(c.job_timeout, None);
        let c = config(&[("MAX_UPLOAD_GB", "unlimited"), ("MAX_STORAGE_GB", "0")]).unwrap();
        assert_eq!((c.max_upload, c.max_storage), (None, None));
    }

    #[test]
    fn bad_values_are_errors() {
        assert!(config(&[("MAX_UPLOAD_GB", "lots")]).is_err());
        assert!(config(&[("SELF_HOSTED", "maybe")]).is_err());
        assert!(config(&[("RETENTION_HOURS", "48")]).is_err());
        assert!(config(&[("RETENTION_HOURS", "48"), ("SELF_HOSTED", "1")]).is_ok());
        assert!(config(&[("PRESET", "14")]).is_err());
    }

    #[test]
    fn origins_are_trimmed() {
        let c = config(&[("ALLOWED_ORIGIN", "https://a.example/, https://b.example")]).unwrap();
        assert_eq!(
            c.allowed_origins,
            ["https://a.example", "https://b.example"]
        );
    }
}
