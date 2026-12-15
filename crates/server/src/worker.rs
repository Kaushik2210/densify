//! Workers: each takes the oldest queued job, compresses it on a blocking
//! thread and records how it ended.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use densify_core::Mode;
use densify_video::{Cancel, Options, Outcome, Planned, Progress, Tools, VideoError};
use tokio::task::JoinHandle;
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::hub::{JobView, Resumed, Status, mode_str};
use crate::store::{Finish, JobRow};
use crate::util::{now, short};
use crate::{AppState, Dirs, lock};

pub fn spawn(state: &AppState) -> Vec<JoinHandle<()>> {
    (0..state.cfg.workers)
        .map(|_| tokio::spawn(work(state.clone())))
        .collect()
}

async fn work(s: AppState) {
    let stop = s.signal();
    tokio::pin!(stop);
    while !s.stopping() {
        match s.store.claim_next(now()).await {
            Ok(Some(row)) => {
                s.refresh_queue().await;
                run(&s, row).await;
            }
            Ok(None) => tokio::select! {
                _ = s.wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                _ = &mut stop => {}
            },
            Err(e) => {
                error!(error = %e, "couldn't read the job queue");
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                    _ = &mut stop => {}
                }
            }
        }
    }
}

/// Compress the job's input into `output.<ext>` next to it.
fn process(
    tools: &Tools,
    dirs: &Dirs,
    id: Uuid,
    mode: Mode,
    opts: &Options,
    progress: &mut dyn FnMut(Progress),
) -> densify_video::Result<(Outcome, Option<&'static str>)> {
    let input = dirs.input(id);
    let work = dirs.work(id);
    std::fs::create_dir_all(&work)?;
    match densify_video::plan(tools, &input, mode, &work)? {
        Planned::Skip(reason) => Ok((Outcome::Skipped { reason }, None)),
        Planned::Ready(plan) => {
            let ext = plan.extension();
            let tmp = dirs.job(id).join(format!("output.{ext}.densify-tmp"));
            let outcome = plan.run(tools, &tmp, &work, opts, progress)?;
            if matches!(outcome, Outcome::Done { .. }) {
                std::fs::rename(&tmp, dirs.output(id, ext))?;
            }
            Ok((outcome, Some(ext)))
        }
    }
}

async fn run(s: &AppState, row: JobRow) {
    let mut view = match JobView::from_row(&row) {
        Ok(v) => v,
        Err(e) => {
            error!(error = %e, "can't run a job the database can't describe");
            return;
        }
    };
    let id = view.id;
    let cancel = Cancel::new();
    lock(&s.running).insert(id, cancel.clone());
    if s.stopping() {
        cancel.cancel();
    }
    // Deleted between being claimed and now: its files may still be there.
    if !matches!(s.store.job(id).await, Ok(Some(_))) {
        lock(&s.running).remove(&id);
        let _ = tokio::fs::remove_dir_all(s.dirs.job(id)).await;
        return;
    }
    view.status = Status::Running;
    view.stage = Some("starting".into());
    view.fraction = None;
    view.queue_position = None;
    s.hub.publish(view.clone());
    info!(job = %short(&id), mode = mode_str(view.mode), "job started");

    let timed_out = Arc::new(AtomicBool::new(false));
    let timer = s.cfg.job_timeout.map(|limit| {
        let (cancel, timed_out) = (cancel.clone(), timed_out.clone());
        tokio::spawn(async move {
            tokio::time::sleep(limit).await;
            timed_out.store(true, Ordering::SeqCst);
            cancel.cancel();
        })
    });
    let opts = Options {
        vmaf_target: row.vmaf_target,
        preset: s.cfg.preset,
        min_gain: row.min_gain,
        workers: s.cfg.chunk_workers,
        cancel,
    };
    let result = tokio::task::spawn_blocking({
        let (s, mode) = (s.clone(), view.mode);
        move || {
            let tools = s.tools.clone().map_err(VideoError::ToolMissing)?;
            process(&tools, &s.dirs, id, mode, &opts, &mut |p| {
                s.hub.update(id, |v| match p {
                    Progress::Stage(stage) => {
                        v.stage = Some(stage);
                        v.fraction = None;
                    }
                    Progress::Fraction(f) => v.fraction = Some((f * 1000.0).round() / 1000.0),
                    Progress::Resumed { done, total } => v.resumed = Some(Resumed { done, total }),
                })
            })
        }
    })
    .await;
    if let Some(timer) = timer {
        timer.abort();
    }
    lock(&s.running).remove(&id);

    let mut fin = Finish {
        status: Status::Failed.as_str(),
        output_size: None,
        output_ext: None,
        verification: None,
        notes: "[]".into(),
        message: None,
        finished_at: now(),
        expires_at: now() + s.cfg.retention.as_secs() as i64,
    };
    match result {
        Ok(Ok((
            Outcome::Done {
                size,
                verification,
                mut notes,
            },
            ext,
        ))) => {
            if let Some(r) = s.hub.get(id).and_then(|v| v.resumed) {
                notes.push(format!(
                    "carried on after a server restart: {} of {} chunks were already encoded",
                    r.done, r.total
                ));
            }
            fin.status = Status::Done.as_str();
            fin.output_size = Some(size as i64);
            fin.output_ext = ext;
            fin.verification = serde_json::to_string(&verification).ok();
            fin.notes = serde_json::to_string(&notes).unwrap_or_else(|_| "[]".into());
        }
        Ok(Ok((Outcome::NoGain { reason }, _))) => {
            fin.status = Status::NoGain.as_str();
            fin.message = Some(s.scrub(&reason));
        }
        Ok(Ok((Outcome::Skipped { reason }, _))) => {
            fin.status = Status::Skipped.as_str();
            fin.message = Some(s.scrub(&reason));
        }
        Ok(Err(VideoError::Cancelled)) if timed_out.load(Ordering::SeqCst) => {
            let hours = s.cfg.job_timeout.unwrap_or_default().as_secs_f64() / 3600.0;
            fin.message = Some(format!(
                "stopped: this server gives one job at most {hours:.1} hours"
            ));
        }
        Ok(Err(VideoError::Cancelled)) if s.stopping() => {
            // Left as running in the database: queued again on the next start,
            // carrying on from the chunks already encoded.
            info!(job = %short(&id), "job paused for shutdown");
            s.hub.finish(id, None);
            return;
        }
        Ok(Err(VideoError::Cancelled)) => fin.status = Status::Cancelled.as_str(),
        Ok(Err(e)) => fin.message = Some(s.scrub(&e.to_string())),
        Err(e) => {
            error!(job = %short(&id), error = %e, "job crashed");
            fin.message = Some("the job crashed on the server".into());
        }
    }

    let recorded = match s.store.finish(id, &fin).await {
        Ok(r) => r,
        Err(e) => {
            error!(job = %short(&id), error = %e, "couldn't record how a job ended");
            false
        }
    };
    // The input and scratch files go now; only a result stays, until it
    // expires.
    if recorded && fin.status == Status::Done.as_str() {
        let _ = tokio::fs::remove_file(s.dirs.input(id)).await;
        let _ = tokio::fs::remove_dir_all(s.dirs.work(id)).await;
    } else if let Err(e) = tokio::fs::remove_dir_all(s.dirs.job(id)).await
        && e.kind() != std::io::ErrorKind::NotFound
    {
        warn!(job = %short(&id), error = %e, "couldn't delete a job's files; the sweeper will");
    }
    let last = match s.store.job(id).await {
        Ok(Some(row)) => JobView::from_row(&row).ok(),
        _ => None,
    };
    s.hub.finish(id, last);
    info!(job = %short(&id), status = fin.status, "job finished");
}
