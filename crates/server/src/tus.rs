//! Resumable uploads: the tus 1.0.0 protocol with the creation, termination
//! and expiration extensions. tus-js-client talks to this from the browser.
//!
//! Only videos and phone photos (JPEG for Motion Photos and Live Photo
//! stills, HEIC) are accepted: the first bytes are checked as soon as they
//! arrive, so nothing else gets stored beyond a few hundred bytes.

use std::io::SeekFrom;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use densify_core::MediaKind;
use densify_core::kind::SNIFF_LEN;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_stream::StreamExt;
use tracing::info;
use uuid::Uuid;

use crate::AppState;
use crate::error::{ApiError, ApiResult};
use crate::store::Upload;
use crate::util::{clean_name, http_date, now, short, tus_metadata};

pub const VERSION: &str = "1.0.0";
/// A PATCH that sends nothing for this long is cut off, keeping what came.
const IDLE: Duration = Duration::from_secs(60);
/// Record progress at least this often during a PATCH, so a crash loses little.
const SAVE_EVERY: u64 = 32 << 20;

/// Every tus response says which version it speaks; refusals of other
/// versions also list the ones supported.
pub async fn add_headers(mut res: Response) -> Response {
    let h = res.headers_mut();
    h.insert("tus-resumable", HeaderValue::from_static(VERSION));
    if res.status() == StatusCode::PRECONDITION_FAILED {
        res.headers_mut()
            .insert("tus-version", HeaderValue::from_static(VERSION));
    }
    res
}

fn check_version(h: &HeaderMap) -> ApiResult<()> {
    match h.get("tus-resumable") {
        Some(v) if v == VERSION => Ok(()),
        _ => Err(ApiError::new(
            StatusCode::PRECONDITION_FAILED,
            "send Tus-Resumable: 1.0.0",
        )),
    }
}

fn number(h: &HeaderMap, name: &str) -> ApiResult<Option<u64>> {
    h.get(name)
        .map(|v| {
            v.to_str()
                .ok()
                .and_then(|v| v.trim().parse().ok())
                .ok_or_else(|| ApiError::bad_request(format!("{name} must be a whole number")))
        })
        .transpose()
}

pub(crate) fn parse_id(id: &str, what: &str) -> ApiResult<Uuid> {
    Uuid::parse_str(id).map_err(|_| ApiError::not_found(what))
}

fn expires(upload: &Upload) -> (&'static str, String) {
    ("upload-expires", http_date(upload.expires_at))
}

/// What the server takes, by its first bytes: videos, and the photos phone
/// media needs it for.
pub(crate) fn is_accepted(kind: MediaKind) -> bool {
    matches!(
        kind,
        MediaKind::Mp4
            | MediaKind::Mov
            | MediaKind::Matroska
            | MediaKind::Avi
            | MediaKind::Jpeg
            | MediaKind::Heic
    )
}

/// `OPTIONS /api/uploads`: what this server supports.
pub async fn discover(State(s): State<AppState>) -> Response {
    let mut h = HeaderMap::new();
    h.insert("tus-version", HeaderValue::from_static(VERSION));
    h.insert(
        "tus-extension",
        HeaderValue::from_static("creation,termination,expiration"),
    );
    if let Some(max) = s.cfg.max_upload {
        h.insert("tus-max-size", HeaderValue::from(max));
    }
    (StatusCode::NO_CONTENT, h).into_response()
}

/// `POST /api/uploads`: start an upload of `Upload-Length` bytes.
pub async fn create(State(s): State<AppState>, headers: HeaderMap) -> ApiResult<Response> {
    check_version(&headers)?;
    if headers.contains_key("upload-defer-length") {
        return Err(ApiError::bad_request(
            "uploads of unknown length aren't supported; send Upload-Length",
        ));
    }
    let length = number(&headers, "upload-length")?
        .ok_or_else(|| ApiError::bad_request("Upload-Length is required"))?;
    if length == 0 {
        return Err(ApiError::bad_request("the file is empty"));
    }
    if let Some(max) = s.cfg.max_upload
        && length > max
    {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "this server takes files up to {}",
                densify_core::human_bytes(max)
            ),
        ));
    }
    if let Some(cap) = s.cfg.max_storage {
        let used = s.store.reserved_bytes().await?.max(0) as u64;
        if used.saturating_add(length) > cap {
            return Err(ApiError::new(
                StatusCode::INSUFFICIENT_STORAGE,
                "the server is full right now; try again in a while",
            ));
        }
    }
    let name = headers
        .get("upload-metadata")
        .and_then(|v| v.to_str().ok())
        .map(tus_metadata)
        .and_then(|m| m.get("filename").cloned())
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|n| clean_name(&n));

    let id = Uuid::new_v4();
    let created_at = now();
    let upload = Upload {
        id: id.to_string(),
        length: length as i64,
        received: 0,
        name,
        created_at,
        expires_at: created_at + s.cfg.retention.as_secs() as i64,
    };
    tokio::fs::File::create(s.dirs.upload(id)).await?;
    if let Err(e) = s.store.create_upload(&upload).await {
        let _ = tokio::fs::remove_file(s.dirs.upload(id)).await;
        return Err(e.into());
    }
    info!(upload = %short(&id), bytes = length, "upload started");
    Ok((
        StatusCode::CREATED,
        [
            (header::LOCATION.as_str(), format!("/api/uploads/{id}")),
            expires(&upload),
        ],
    )
        .into_response())
}

/// `HEAD /api/uploads/{id}`: how much has arrived, to resume from there.
pub async fn offset(
    State(s): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    check_version(&headers)?;
    let id = parse_id(&id, "upload")?;
    let u = s
        .store
        .upload(id)
        .await?
        .ok_or_else(|| ApiError::not_found("upload"))?;
    Ok((
        StatusCode::OK,
        [
            ("upload-offset", u.received.to_string()),
            ("upload-length", u.length.to_string()),
            (header::CACHE_CONTROL.as_str(), "no-store".into()),
            expires(&u),
        ],
    )
        .into_response())
}

/// `PATCH /api/uploads/{id}`: append bytes at `Upload-Offset`.
pub async fn append(
    State(s): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Response> {
    check_version(&headers)?;
    if headers
        .get(header::CONTENT_TYPE)
        .is_none_or(|v| v != "application/offset+octet-stream")
    {
        return Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "send Content-Type: application/offset+octet-stream",
        ));
    }
    let offset = number(&headers, "upload-offset")?
        .ok_or_else(|| ApiError::bad_request("Upload-Offset is required"))?;
    let id = parse_id(&id, "upload")?;
    let _guard = s.lock_upload(id).ok_or_else(|| {
        ApiError::new(StatusCode::LOCKED, "this upload is already receiving data")
    })?;
    let upload = s
        .store
        .upload(id)
        .await?
        .ok_or_else(|| ApiError::not_found("upload"))?;
    let length = upload.length as u64;
    if offset != upload.received as u64 {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "Upload-Offset is {offset} but the server has {} bytes",
                upload.received
            ),
        ));
    }
    if let Some(n) = number(&headers, header::CONTENT_LENGTH.as_str())?
        && offset.saturating_add(n) > length
    {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "more data than Upload-Length announced",
        ));
    }

    let path = s.dirs.upload(id);
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .await?;
    // Bytes past the recorded offset are from an interrupted request whose
    // progress wasn't saved; they're sent again.
    file.set_len(offset).await?;
    file.seek(SeekFrom::Start(offset)).await?;
    let (mut received, mut saved, mut too_much) = (offset, offset, false);
    let mut stream = body.into_data_stream();
    // A dropped connection or a stall ends the request; what arrived is kept.
    while let Ok(Some(Ok(chunk))) = tokio::time::timeout(IDLE, stream.next()).await {
        if received + chunk.len() as u64 > length {
            too_much = true;
            break;
        }
        file.write_all(&chunk).await?;
        received += chunk.len() as u64;
        if received - saved >= SAVE_EVERY {
            file.flush().await?;
            s.store.set_received(id, received as i64).await?;
            saved = received;
        }
    }
    file.flush().await?;
    drop(file);
    if received != saved {
        s.store.set_received(id, received as i64).await?;
    }

    let sniff = (SNIFF_LEN as u64).min(length);
    if offset < sniff && received >= sniff {
        let mut head = vec![0; sniff as usize];
        tokio::fs::File::open(&path)
            .await?
            .read_exact(&mut head)
            .await?;
        if !is_accepted(MediaKind::detect(&head)) {
            s.store.delete_upload(id).await?;
            let _ = tokio::fs::remove_file(&path).await;
            info!(upload = %short(&id), "refused: not a video or phone photo");
            return Err(ApiError::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "this isn't a file this server processes; it takes MP4, MOV, MKV, WebM and \
                 AVI videos, HEIC photos, Motion Photos and Live Photos",
            ));
        }
    }
    if too_much {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "more data than Upload-Length announced",
        ));
    }
    if received == length {
        info!(upload = %short(&id), "upload complete");
    }
    Ok((
        StatusCode::NO_CONTENT,
        [("upload-offset", received.to_string()), expires(&upload)],
    )
        .into_response())
}

/// `DELETE /api/uploads/{id}`: abandon an upload.
pub async fn terminate(
    State(s): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<StatusCode> {
    check_version(&headers)?;
    let id = parse_id(&id, "upload")?;
    let _guard = s
        .lock_upload(id)
        .ok_or_else(|| ApiError::new(StatusCode::LOCKED, "this upload is receiving data"))?;
    if !s.store.delete_upload(id).await? {
        return Err(ApiError::not_found("upload"));
    }
    let _ = tokio::fs::remove_file(s.dirs.upload(id)).await;
    info!(upload = %short(&id), "upload abandoned");
    Ok(StatusCode::NO_CONTENT)
}
