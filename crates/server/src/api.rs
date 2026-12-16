//! Jobs: start one from a finished upload, follow it, download the result,
//! delete it.

use std::convert::Infallible;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::{Form, Json};
use densify_core::kind::SNIFF_LEN;
use densify_core::{
    Category, DolbyVisionPolicy, LivePhotoPolicy, MediaKind, Mode, MotionPhotoPolicy,
};
use densify_video::Tools;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tracing::info;
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::hub::{ExtraOutput, Frame, JobOptions, JobView, Kind, Status, download_name, mode_str};
use crate::store::{JobRow, Upload};
use crate::tus::parse_id;
use crate::util::{content_disposition, now, short};
use crate::{AppState, frames, zip};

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
    /// A Live Photo's video, uploaded on its own. Makes the job a Live Photo
    /// pair whose still is `upload_id`: the two are processed as one unit.
    video_upload_id: Option<String>,
    mode: Mode,
    /// VMAF target for visual mode, 90 to 98. Default 95.
    vmaf: Option<f64>,
    /// Smallest saving worth keeping, 0 to 0.9. Default 0, or 0.1 for HEIC.
    min_gain: Option<f64>,
    /// JPEG XL distance for photos, 0.5 to 3. Default 1.
    distance: Option<f32>,
    /// Remove locations from the results.
    #[serde(default)]
    strip_gps: bool,
    live_photo: Option<LivePhotoPolicy>,
    motion_photo: Option<MotionPhotoPolicy>,
    dolby_vision: Option<DolbyVisionPolicy>,
}

async fn discard_upload(s: &AppState, id: Uuid) {
    let _ = s.store.delete_upload(id).await;
    let _ = tokio::fs::remove_file(s.dirs.upload(id)).await;
}

/// The largest photo the server reads whole.
const MAX_PHOTO: i64 = 256 << 20;

async fn finished_upload(s: &AppState, id: Uuid) -> ApiResult<Upload> {
    let upload = s
        .store
        .upload(id)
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
    Ok(upload)
}

async fn head(path: &std::path::Path) -> std::io::Result<MediaKind> {
    let mut buf = vec![0u8; SNIFF_LEN];
    let mut f = tokio::fs::File::open(path).await?;
    let mut filled = 0;
    while filled < buf.len() {
        match f.read(&mut buf[filled..]).await? {
            0 => break,
            n => filled += n,
        }
    }
    Ok(MediaKind::detect(&buf[..filled]))
}

/// Probe a video upload, refusing one that has no video or is too long.
async fn probe_video(
    s: &AppState,
    tools: &Tools,
    path: &std::path::Path,
) -> Result<densify_video::Probe, String> {
    let probed = tokio::task::spawn_blocking({
        let (tools, path) = (tools.clone(), path.to_path_buf());
        move || densify_video::probe(&tools, &path)
    })
    .await
    .map_err(|e| e.to_string())?;
    let probe = match probed {
        Ok(p) if p.video.is_some() => p,
        Ok(_) => return Err("this file has no video stream".into()),
        Err(e) => {
            return Err(format!(
                "couldn't read this video: {}",
                s.scrub(&e.to_string())
            ));
        }
    };
    if let Some(max) = s.cfg.max_video_minutes
        && probe.duration > max * 60.0
    {
        return Err(format!(
            "this video is {:.0} minutes long; this server takes videos up to {max} minutes",
            (probe.duration / 60.0).ceil()
        ));
    }
    Ok(probe)
}

/// `POST /api/jobs`: queue finished uploads for compression. One upload is a
/// video, a HEIC photo or a Motion Photo (the server tells which); a still
/// and its video make a Live Photo.
pub async fn create(
    State(s): State<AppState>,
    body: Result<Json<NewJob>, JsonRejection>,
) -> ApiResult<Response> {
    let Json(req) = body.map_err(|e| ApiError::bad_request(e.body_text()))?;
    let vmaf = req.vmaf.unwrap_or(95.0);
    if !(90.0..=98.0).contains(&vmaf) {
        return Err(ApiError::bad_request("vmaf must be from 90 to 98"));
    }
    if let Some(g) = req.min_gain
        && !(0.0..=0.9).contains(&g)
    {
        return Err(ApiError::bad_request("min_gain must be from 0 to 0.9"));
    }
    let distance = req.distance.unwrap_or(1.0);
    if !(0.5..=3.0).contains(&distance) {
        return Err(ApiError::bad_request("distance must be from 0.5 to 3"));
    }
    if req.live_photo == Some(LivePhotoPolicy::Keep)
        || req.motion_photo == Some(MotionPhotoPolicy::Keep)
    {
        return Err(ApiError::bad_request(
            "'keep' leaves the files as they are, so there's nothing to upload",
        ));
    }
    let options = JobOptions {
        strip_gps: req.strip_gps,
        live_photo: req.live_photo.unwrap_or_default(),
        motion_photo: req.motion_photo.unwrap_or_default(),
        dolby_vision: req.dolby_vision.unwrap_or_default(),
        distance,
        min_gain: req.min_gain,
    };
    let unavailable = |why: String| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("this server can't process these files: {why}"),
        )
    };
    let tools = s.tools.clone().map_err(unavailable)?;

    let upload_id = parse_id(&req.upload_id, "upload")?;
    let video_id = req
        .video_upload_id
        .as_deref()
        .map(|v| parse_id(v, "upload"))
        .transpose()?;
    if video_id == Some(upload_id) {
        return Err(ApiError::bad_request(
            "a Live Photo needs two different uploads",
        ));
    }
    let busy = || ApiError::new(StatusCode::CONFLICT, "the upload is still receiving data");
    let _guard = s.lock_upload(upload_id).ok_or_else(busy)?;
    let _video_guard = match video_id {
        Some(v) => Some(s.lock_upload(v).ok_or_else(busy)?),
        None => None,
    };
    let upload = finished_upload(&s, upload_id).await?;
    let video_upload = match video_id {
        Some(v) => Some(finished_upload(&s, v).await?),
        None => None,
    };

    // Read the files now, so one this server can't take is refused before
    // it waits in the queue.
    let path = s.dirs.upload(upload_id);
    let video_path = video_id.map(|v| s.dirs.upload(v));
    let refuse = |message: String| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message);
    let discard = async || {
        discard_upload(&s, upload_id).await;
        if let Some(v) = video_id {
            discard_upload(&s, v).await;
        }
    };
    let format = head(&path).await?;
    let photo = matches!(format, MediaKind::Jpeg | MediaKind::Heic);
    let category = if photo {
        if upload.length > MAX_PHOTO {
            discard().await;
            return Err(refuse("this photo is too large for this server".into()));
        }
        let bytes = tokio::fs::read(&path).await?;
        Some((densify_phone::classify::refine(format, &bytes), bytes))
    } else {
        None
    };
    let (kind, duration) = match (&video_path, category) {
        (Some(video_path), Some((Category::Photo | Category::Heic, still))) => {
            if let Err(why) = tools.require(req.mode) {
                return Err(unavailable(why.to_string()));
            }
            let probe = match probe_video(&s, &tools, video_path).await {
                Ok(p) => p,
                Err(why) => {
                    discard().await;
                    return Err(refuse(format!("the Live Photo's video: {why}")));
                }
            };
            let video_id = tokio::task::spawn_blocking({
                let p = video_path.clone();
                move || densify_phone::classify::content_identifier_file(&p, MediaKind::Mov)
            })
            .await?;
            if let (Some(a), Some(b)) = (densify_phone::live::still_identifier(&still), video_id)
                && a != b
            {
                discard().await;
                return Err(refuse(
                    "the photo and the video belong to different Live Photos".into(),
                ));
            }
            (Kind::LivePhoto, probe.duration)
        }
        (Some(_), _) => {
            discard().await;
            return Err(refuse(
                "a Live Photo's still must be a HEIC or JPEG photo".into(),
            ));
        }
        (None, Some((Category::MotionPhoto, _))) => {
            if format == MediaKind::Heic {
                discard().await;
                return Err(refuse(densify_phone::heic::MOTION_HEIC.into()));
            }
            if let Err(why) = tools.require(req.mode) {
                return Err(unavailable(why.to_string()));
            }
            (Kind::MotionPhoto, 0.0)
        }
        (None, Some((Category::Heic, _))) => {
            if req.mode == Mode::Exact {
                discard().await;
                return Err(refuse(
                    "already efficient: HEIC has no exact mode, so it stays as it is".into(),
                ));
            }
            (Kind::Heic, 0.0)
        }
        (None, Some(_)) => {
            discard().await;
            return Err(refuse(
                "photos are compressed in your browser; this server takes videos, HEIC \
                 photos, Motion Photos and Live Photos"
                    .into(),
            ));
        }
        (None, None) => {
            if let Err(why) = tools.require(req.mode) {
                return Err(unavailable(why.to_string()));
            }
            match probe_video(&s, &tools, &path).await {
                Ok(p) => (Kind::Video, p.duration),
                Err(why) => {
                    discard().await;
                    return Err(refuse(why));
                }
            }
        }
    };
    let min_gain = req
        .min_gain
        .unwrap_or(if kind == Kind::Heic { 0.1 } else { 0.0 });

    let id = Uuid::new_v4();
    tokio::fs::create_dir_all(s.dirs.job(id)).await?;
    tokio::fs::rename(&path, s.dirs.input(id)).await?;
    if let Some(v) = &video_path {
        tokio::fs::rename(v, s.dirs.pair_input(id)).await?;
    }
    let row = JobRow {
        id: id.to_string(),
        status: Status::Queued.as_str().into(),
        mode: mode_str(req.mode).into(),
        vmaf_target: vmaf,
        min_gain,
        name: upload.name,
        input_size: upload.length + video_upload.as_ref().map_or(0, |u| u.length),
        duration,
        output_size: None,
        output_ext: None,
        verification: None,
        notes: "[]".into(),
        message: None,
        created_at: now(),
        started_at: None,
        finished_at: None,
        expires_at: None,
        kind: kind.as_str().into(),
        options: serde_json::to_string(&options).map_err(ApiError::internal)?,
        pair_name: video_upload.as_ref().and_then(|u| u.name.clone()),
        extra_outputs: "[]".into(),
        frames: "[]".into(),
    };
    if let Err(e) = s.store.insert_job(&row).await {
        let _ = tokio::fs::rename(s.dirs.input(id), &path).await;
        if let Some(v) = &video_path {
            let _ = tokio::fs::rename(s.dirs.pair_input(id), v).await;
        }
        let _ = tokio::fs::remove_dir_all(s.dirs.job(id)).await;
        return Err(e.into());
    }
    s.store.delete_upload(upload_id).await?;
    if let Some(v) = video_id {
        s.store.delete_upload(v).await?;
    }
    let view = JobView::from_row(&row).map_err(ApiError::internal)?;
    s.hub.publish(view.clone());
    s.refresh_queue().await;
    s.wake.notify_one();
    info!(
        job = %short(&id),
        upload = %short(&upload_id),
        kind = kind.as_str(),
        mode = mode_str(req.mode),
        seconds = duration.round(),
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
        "jxl" => "image/jxl",
        "jpg" | "jpeg" => "image/jpeg",
        "heic" => "image/heic",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        _ => "application/octet-stream",
    }
}

/// `GET /api/jobs/{id}/download`: the (first) result. Once a result has
/// been sent in full, the job's results are deleted 15 minutes later.
pub async fn download(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<Response> {
    serve(s, &id, 0).await
}

/// `GET /api/jobs/{id}/download/{n}`: result `n`, counting from 0 (a Live
/// Photo's video, a split Motion Photo's video).
pub async fn download_nth(
    State(s): State<AppState>,
    Path((id, n)): Path<(String, usize)>,
) -> ApiResult<Response> {
    serve(s, &id, n).await
}

async fn serve(s: AppState, id: &str, n: usize) -> ApiResult<Response> {
    let id = parse_id(id, "job")?;
    let row = s
        .store
        .job(id)
        .await?
        .ok_or_else(|| ApiError::not_found("job"))?;
    let (Some(first), "done") = (row.output_ext.as_deref(), row.status.as_str()) else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!("there's nothing to download: the job is {}", row.status),
        ));
    };
    let (path, ext, stem) = if n == 0 {
        (s.dirs.output(id, first), first.to_owned(), row.name.clone())
    } else {
        let extra: Vec<ExtraOutput> =
            serde_json::from_str(&row.extra_outputs).map_err(ApiError::internal)?;
        let e = extra
            .get(n - 1)
            .ok_or_else(|| ApiError::not_found("result"))?;
        let stem = if e.pair {
            row.pair_name.clone()
        } else {
            row.name.clone()
        };
        (s.dirs.extra_output(id, n, &e.ext), e.ext.clone(), stem)
    };
    let ext = ext.as_str();
    let file = match tokio::fs::File::open(path).await {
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
    let name = download_name(stem.as_deref(), &id, ext);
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

/// `GET /api/jobs/{id}/frames/{n}/{before|after}`: one side of a finished
/// job's before/after comparison, as PNG.
pub async fn frame(
    State(s): State<AppState>,
    Path((id, n, side)): Path<(String, usize, String)>,
) -> ApiResult<Response> {
    let id = parse_id(&id, "job")?;
    let row = s
        .store
        .job(id)
        .await?
        .ok_or_else(|| ApiError::not_found("job"))?;
    let frames: Vec<Frame> = serde_json::from_str(&row.frames).map_err(ApiError::internal)?;
    if row.status != Status::Done.as_str() || n >= frames.len() {
        return Err(ApiError::not_found("frame"));
    }
    let dir = s.dirs.frames(id);
    let path = match side.as_str() {
        "before" => frames::before(&dir, n),
        "after" => frames::after(&dir, n),
        _ => return Err(ApiError::not_found("frame")),
    };
    let png = match tokio::fs::read(path).await {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(ApiError::not_found("frame"));
        }
        Err(e) => return Err(e.into()),
    };
    Ok((
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "private, max-age=3600"),
        ],
        png,
    )
        .into_response())
}

/// The most jobs one ZIP may hold.
const ZIP_MAX_JOBS: usize = 2000;

#[derive(Deserialize)]
pub struct ZipForm {
    /// Job IDs, separated by commas.
    jobs: String,
}

/// `POST /api/zip`, a form with `jobs` (IDs separated by commas): every
/// result of those finished jobs as one ZIP, streamed. A form rather than
/// JSON so a page can submit it and let the browser save the download.
pub async fn zip(State(s): State<AppState>, Form(form): Form<ZipForm>) -> ApiResult<Response> {
    let ids = form
        .jobs
        .split(',')
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(|id| parse_id(id, "job"))
        .collect::<ApiResult<Vec<Uuid>>>()?;
    if ids.is_empty() || ids.len() > ZIP_MAX_JOBS {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("a ZIP takes 1 to {ZIP_MAX_JOBS} jobs"),
        ));
    }
    let mut entries = Vec::new();
    let mut taken = std::collections::HashSet::new();
    let mut seen = std::collections::HashSet::new();
    for &id in &ids {
        if !seen.insert(id) {
            continue;
        }
        let row = s
            .store
            .job(id)
            .await?
            .ok_or_else(|| ApiError::not_found("job"))?;
        let view = JobView::from_row(&row).map_err(ApiError::internal)?;
        let (Some(ext), Status::Done) = (row.output_ext.as_deref(), view.status) else {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                format!(
                    "job {} has nothing to download: it is {}",
                    short(&id),
                    row.status
                ),
            ));
        };
        let extra: Vec<ExtraOutput> =
            serde_json::from_str(&row.extra_outputs).map_err(ApiError::internal)?;
        let paths = std::iter::once(s.dirs.output(id, ext)).chain(
            extra
                .iter()
                .enumerate()
                .map(|(n, e)| s.dirs.extra_output(id, n + 1, &e.ext)),
        );
        for (path, out) in paths.zip(&view.outputs) {
            let size = match tokio::fs::metadata(&path).await {
                Ok(m) => m.len(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Err(ApiError::not_found("result"));
                }
                Err(e) => return Err(e.into()),
            };
            entries.push(zip::Entry {
                name: zip::unique(&out.file_name, &mut taken),
                path,
                size,
                modified: row.finished_at.unwrap_or_else(now),
            });
        }
    }
    let plan = zip::Plan::new(entries);
    let len = plan.len();
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(4);
    tokio::spawn(async move {
        if plan.send(&tx).await {
            for id in seen {
                let _ = s.store.expire_by(id, now() + AFTER_DOWNLOAD).await;
            }
            info!(jobs = ids.len(), bytes = len, "results downloaded as a ZIP");
        }
    });
    let (year, month, day, ..) = crate::util::civil(now());
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip".to_owned()),
            (header::CONTENT_LENGTH, len.to_string()),
            (
                header::CONTENT_DISPOSITION,
                content_disposition(&format!("densify-{year}-{month:02}-{day:02}.zip")),
            ),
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
