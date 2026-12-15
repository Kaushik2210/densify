//! Deletes what has expired: uploads and results past their time, and any
//! file the database doesn't know about.

use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, SystemTime};

use tokio::task::JoinHandle;
use tracing::{info, warn};
use uuid::Uuid;

use crate::AppState;
use crate::util::now;

/// Files younger than this are never treated as strays: they may belong to a
/// job being created right now.
const GRACE: Duration = Duration::from_secs(600);

pub fn spawn(state: &AppState) -> JoinHandle<()> {
    let s = state.clone();
    tokio::spawn(async move {
        let stop = s.signal();
        tokio::pin!(stop);
        loop {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(60)) => run_once(&s).await,
                _ = &mut stop => return,
            }
        }
    })
}

pub async fn run_once(s: &AppState) {
    let now = now();
    let mut deleted = 0;
    for id in s.store.expired_uploads(now).await.unwrap_or_default() {
        let Ok(id) = id.parse::<Uuid>() else { continue };
        // One still receiving data goes on the next round.
        let Some(_guard) = s.lock_upload(id) else {
            continue;
        };
        if s.store.delete_upload(id).await.unwrap_or(false) {
            let _ = tokio::fs::remove_file(s.dirs.upload(id)).await;
            deleted += 1;
        }
    }
    for id in s.store.expired_jobs(now).await.unwrap_or_default() {
        let Ok(id) = id.parse::<Uuid>() else { continue };
        if s.store.delete_job(id).await.unwrap_or(false) {
            let _ = tokio::fs::remove_dir_all(s.dirs.job(id)).await;
            deleted += 1;
        }
    }
    let strays = match (s.store.upload_ids().await, s.store.job_ids().await) {
        (Ok(uploads), Ok(jobs)) => {
            remove_strays(&s.dirs.uploads(), &uploads.into_iter().collect()).await
                + remove_strays(&s.dirs.jobs(), &jobs.into_iter().collect()).await
        }
        (Err(e), _) | (_, Err(e)) => {
            warn!(error = %e, "couldn't list uploads and jobs");
            0
        }
    };
    if deleted + strays > 0 {
        info!(expired = deleted, strays, "deleted old files");
    }
}

/// Delete entries of `dir` not named in `known`. Returns how many went.
async fn remove_strays(dir: &Path, known: &HashSet<String>) -> usize {
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return 0;
    };
    let mut removed = 0;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        if known.contains(&name) {
            continue;
        }
        let Ok(meta) = entry.metadata().await else {
            continue;
        };
        let age = meta
            .modified()
            .ok()
            .and_then(|m| SystemTime::now().duration_since(m).ok())
            .unwrap_or_default();
        if age < GRACE {
            continue;
        }
        let result = if meta.is_dir() {
            tokio::fs::remove_dir_all(entry.path()).await
        } else {
            tokio::fs::remove_file(entry.path()).await
        };
        if result.is_ok() {
            removed += 1;
        }
    }
    removed
}
