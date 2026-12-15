//! Jobs: start one from a finished upload, follow it, download the result,
//! delete it.

use std::convert::Infallible;
use std::time::Duration;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use densify_core::Mode;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tracing::info;
use uuid::Uuid;

use crate::AppState;
use crate::error::{ApiError, ApiResult};
use crate::hub::{JobView, Status, download_name, mode_str};
use crate::store::JobRow;
use crate::tus::parse_id;
use crate::util::{content_disposition, now, short};

/// A downloaded result is kept this much longer, in case saving it failed.
const AFTER_DOWNLOAD: i64 = 15 * 60;

/// `GET /api/info`: what this server does and its limits, for the web app.
pub async fn info(State(s): State<AppState>) -> Json<Value> {
    let modes: Vec<&str> = match &s.tools {
        Ok(t) => [Mode::Exact, Mode::Visual]
            .into_iter()
            .filter(|&m| t.require(m).is_ok())
            .map(mode_str)
            .collect(),
        Err(_) => Vec::new(),
    };
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "self_hosted": s.cfg.self_hosted,
        "modes": modes,
        "uploads": "/api/uploads",
        "max_upload_bytes": s.cfg.max_upload,
        "max_video_minutes": s.cfg.max_video_minutes,
        "retention_hours": s.cfg.retention.as_secs_f64() / 3600.0,
    }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewJob {
    upload_id: String,
    mode: Mode,
    /// VMAF target for visual mode, 90 to 98. Default 95.
    vmaf: Option<f64>,
    /// Smallest saving worth keeping, 0 to 0.9. Default 0.
    min_gain: Option<f64>,
}

async fn discard_upload(s: &AppState, id: Uuid) {
    let _ = s.store.delete_upload(id).await;
    let _ = tokio::fs::remove_file(s.dirs.upload(id)).await;
}

/// `POST /api/jobs`: queue a finished upload for compression.
pub async fn create(
    State(s): State<AppState>,
    body: Result<Json<NewJob>, JsonRejection>,
) -> ApiResult<Response> {
    let Json(req) = body.map_err(|e| ApiError::bad_request(e.body_text()))?;
    let vmaf = req.vmaf.unwrap_or(95.0);
    if !(90.0..=98.0).contains(&vmaf) {
        return Err(ApiError::bad_request("vmaf must be from 90 to 98"));
    }
    let min_gain = req.min_gain.unwrap_or(0.0);
    if !(0.0..=0.9).contains(&min_gain) {
        return Err(ApiError::bad_request("min_gain must be from 0 to 0.9"));
    }
    let unavailable = |why: String| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("this server can't process videos: {why}"),
        )
    };
    let tools = s.tools.clone().map_err(unavailable)?;
    tools
        .require(req.mode)
        .map_err(|e| unavailable(e.to_string()))?;

    let upload_id = parse_id(&req.upload_id, "upload")?;
    let _guard = s
        .lock_upload(upload_id)
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "the upload is still receiving data"))?;
    let upload = s
        .store
        .upload(upload_id)
        .await?
        .ok_or_else(|| ApiError::not_found("upload"))?;
    if upload.received < upload.length {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "the upload isn't finished: {} of {} bytes arrived",
                upload.received, upload.length
            ),
        ));
    }

    // Read the file now, so one that isn't a readable video, or is too long
    // for this server, is refused before it waits in the queue.
    let path = s.dirs.upload(upload_id);
    let probed = tokio::task::spawn_blocking({
        let (tools, path) = (tools.clone(), path.clone());
        move || densify_video::probe(&tools, &path)
    })
    .await?;
    let refuse = |message: String| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message);
    let probe = match probed {
        Ok(p) if p.video.is_some() => p,
        Ok(_) => {
            discard_upload(&s, upload_id).await;
            return Err(refuse("this file has no video stream".into()));
        }
        Err(e) => {
            discard_upload(&s, upload_id).await;
            return Err(refuse(format!(
                "couldn't read this video: {}",
                s.scrub(&e.to_string())
            )));
        }
    };
    if let Some(max) = s.cfg.max_video_minutes
        && probe.duration > max * 60.0
    {
        discard_upload(&s, upload_id).await;
        return Err(refuse(format!(
            "this video is {:.0} minutes long; this server takes videos up to {max} minutes",
            (probe.duration / 60.0).ceil()
        )));
    }

    let id = Uuid::new_v4();
    tokio::fs::create_dir_all(s.dirs.job(id)).await?;
    tokio::fs::rename(&path, s.dirs.input(id)).await?;
    let row = JobRow {
        id: id.to_string(),
        status: Status::Queued.as_str().into(),
        mode: mode_str(req.mode).into(),
        vmaf_target: vmaf,
        min_gain,
        name: upload.name,
        input_size: upload.length,
        duration: probe.duration,
        output_size: None,
        output_ext: None,
        verification: None,
        notes: "[]".into(),
        message: None,
        created_at: now(),
        started_at: None,
        finished_at: None,
        expires_at: None,
    };
    if let Err(e) = s.store.insert_job(&row).await {
        let _ = tokio::fs::rename(s.dirs.input(id), &path).await;
        let _ = tokio::fs::remove_dir_all(s.dirs.job(id)).await;
        return Err(e.into());
    }
    s.store.delete_upload(upload_id).await?;
    let view = JobView::from_row(&row).map_err(ApiError::internal)?;
    s.hub.publish(view.clone());
    s.refresh_queue().await;
    s.wake.notify_one();
    info!(
        job = %short(&id),
        upload = %short(&upload_id),
        mode = mode_str(req.mode),
        seconds = probe.duration.round(),
        "job queued"
    );
    let view = s.hub.get(id).unwrap_or(view);
    Ok((
        StatusCode::CREATED,
        [(header::LOCATION, format!("/api/jobs/{id}"))],
        Json(view),
    )
        .into_response())
}

/// `GET /api/jobs/{id}`.
pub async fn show(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Json<JobView>> {
    let id = parse_id(&id, "job")?;
    let view = s
        .view(id)
        .await?
        .ok_or_else(|| ApiError::not_found("job"))?;
    Ok(Json(view))
}

fn event(view: &JobView) -> Result<Event, Infallible> {
    Ok(Event::default()
        .event("status")
        .json_data(view)
        .unwrap_or_else(|_| Event::default().event("status").data("{}")))
}

/// `GET /api/jobs/{id}/events`: the job's status now and on every change, as
/// `status` events, until it finishes.
pub async fn events(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Response> {
    let id = parse_id(&id, "job")?;
    let first = s
        .view(id)
        .await?
        .ok_or_else(|| ApiError::not_found("job"))?;
    let live = s.hub.subscribe(id);
    let (tx, rx) = mpsc::channel(8);
    let stop = s.signal();
    tokio::spawn(async move {
        let Some(mut live) = live else {
            let _ = tx.send(event(&first)).await;
            return;
        };
        tokio::pin!(stop);
        loop {
            let view = live.borrow_and_update().clone();
            if tx.send(event(&view)).await.is_err() || view.status.is_finished() {
                return;
            }
            tokio::select! {
                changed = live.changed() => if changed.is_err() {
                    // No longer tracked; the database has how it ended.
                    if let Ok(Some(view)) = s.view(id).await {
                        let _ = tx.send(event(&view)).await;
                    }
                    return;
                },
                _ = tx.closed() => return,
                _ = &mut stop => return,
            }
        }
    });
    let sse = Sse::new(ReceiverStream::new(rx))
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)));
    // Ask proxies not to buffer the stream.
    Ok(([("x-accel-buffering", "no")], sse).into_response())
}

fn mime(ext: &str) -> &'static str {
    match ext {
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        _ => "application/octet-stream",
    }
}

/// `GET /api/jobs/{id}/download`: the result. Once it has been sent in full
/// it is deleted 15 minutes later.
pub async fn download(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Response> {
    let id = parse_id(&id, "job")?;
    let row = s
        .store
        .job(id)
        .await?
        .ok_or_else(|| ApiError::not_found("job"))?;
    let (Some(ext), "done") = (row.output_ext.as_deref(), row.status.as_str()) else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!("there's nothing to download: the job is {}", row.status),
        ));
    };
    let file = match tokio::fs::File::open(s.dirs.output(id, ext)).await {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(ApiError::not_found("result"));
        }
        Err(e) => return Err(e.into()),
    };
    let size = file.metadata().await?.len();
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(4);
    tokio::spawn(async move {
        let mut file = file;
        let mut buf = vec![0; 256 << 10];
        let mut sent = 0;
        loop {
            match file.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    if tx
                        .send(Ok(Bytes::copy_from_slice(&buf[..n])))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    sent += n as u64;
                }
                Err(e) => {
                    let _ = tx.send(Err(e)).await;
                    return;
                }
            }
        }
        if sent == size {
            let _ = s.store.expire_by(id, now() + AFTER_DOWNLOAD).await;
            info!(job = %short(&id), "result downloaded");
        }
    });
    let name = download_name(row.name.as_deref(), &id, ext);
    Ok((
        [
            (header::CONTENT_TYPE, mime(ext).to_owned()),
            (header::CONTENT_LENGTH, size.to_string()),
            (header::CONTENT_DISPOSITION, content_disposition(&name)),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        Body::from_stream(ReceiverStream::new(rx)),
    )
        .into_response())
}

/// `DELETE /api/jobs/{id}`: cancel the job if it hasn't finished, and delete
/// it and its files.
pub async fn remove(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let id = parse_id(&id, "job")?;
    let view = s.view(id).await?;
    if !s.store.delete_job(id).await? {
        return Err(ApiError::not_found("job"));
    }
    if let Some(mut view) = view {
        if !view.status.is_finished() {
            view.status = Status::Cancelled;
            view.stage = None;
            view.fraction = None;
            view.queue_position = None;
        }
        view.download = None;
        s.hub.finish(id, Some(view));
    }
    let running = crate::lock(&s.running).get(&id).cloned();
    match running {
        // The worker deletes the files once ffmpeg has stopped.
        Some(cancel) => cancel.cancel(),
        None => {
            let _ = tokio::fs::remove_dir_all(s.dirs.job(id)).await;
        }
    }
    s.refresh_queue().await;
    info!(job = %short(&id), "job deleted");
    Ok(StatusCode::NO_CONTENT)
}
