//! densify's HTTP server: videos arrive over tus (resumable uploads), wait in
//! a job queue kept in SQLite, are compressed by a pool of workers, and report
//! progress over server-sent events. Jobs survive restarts: one that was
//! running carries on from its finished chunks.
//!
//! Privacy: files are stored under random IDs, never their names; logs carry
//! an 8-character ID prefix, never a file name, a full ID or a URL; every
//! upload and result is deleted after download or after at most 24 hours.

mod api;
pub mod config;
mod error;
mod frames;
mod hub;
mod store;
mod sweep;
mod tus;
mod util;
mod worker;
mod zip;

use std::collections::{HashMap, HashSet};
use std::future::{Future, IntoFuture};
use std::net::{IpAddr, SocketAddr};
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result};
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, MatchedPath, State};
use axum::http::{HeaderName, HeaderValue, Method, Request, Response, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{MethodRouter, get, head, options, post};
use axum::{Router, middleware};
use densify_core::Mode;
use densify_video::{Cancel, Tools};
use tokio::net::TcpListener;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tower_governor::GovernorError;
use tower_governor::GovernorLayer;
use tower_governor::governor::GovernorConfigBuilder;
use tower_governor::key_extractor::{KeyExtractor, PeerIpKeyExtractor, SmartIpKeyExtractor};
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::{DefaultOnResponse, TraceLayer};
use tracing::{Level, info, warn};
use uuid::Uuid;

pub use config::Config;

use crate::error::{ApiError, ApiResult};
use crate::hub::{Hub, JobView};
use crate::store::Store;

/// Where files live, all named by ID.
pub(crate) struct Dirs {
    root: PathBuf,
}

impl Dirs {
    fn uploads(&self) -> PathBuf {
        self.root.join("uploads")
    }

    fn upload(&self, id: Uuid) -> PathBuf {
        self.uploads().join(id.to_string())
    }

    fn jobs(&self) -> PathBuf {
        self.root.join("jobs")
    }

    fn job(&self, id: Uuid) -> PathBuf {
        self.jobs().join(id.to_string())
    }

    fn input(&self, id: Uuid) -> PathBuf {
        self.job(id).join("input")
    }

    fn work(&self, id: Uuid) -> PathBuf {
        self.job(id).join("work")
    }

    fn output(&self, id: Uuid, ext: &str) -> PathBuf {
        self.job(id).join(format!("output.{ext}"))
    }

    /// A Live Photo's video, next to its still (`input`).
    fn pair_input(&self, id: Uuid) -> PathBuf {
        self.job(id).join("input-video")
    }

    /// Before/after comparison images (see [`frames`]).
    fn frames(&self, id: Uuid) -> PathBuf {
        self.job(id).join("frames")
    }

    /// Result `n` (1 and up) after the first.
    fn extra_output(&self, id: Uuid, n: usize, ext: &str) -> PathBuf {
        self.job(id).join(format!("output-{n}.{ext}"))
    }
}

pub(crate) struct Inner {
    cfg: Config,
    store: Store,
    dirs: Dirs,
    tools: std::result::Result<Arc<Tools>, String>,
    hub: Hub,
    /// Cancel tokens of the jobs being processed.
    running: Mutex<HashMap<Uuid, Cancel>>,
    /// Uploads receiving data or being turned into a job right now.
    uploading: Mutex<HashSet<Uuid>>,
    /// Wakes a worker when a job is queued.
    wake: Notify,
    /// Becomes true when the server is shutting down.
    shutdown: watch::Sender<bool>,
}

#[derive(Clone)]
pub(crate) struct AppState(Arc<Inner>);

impl Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Held while an upload is in use; dropping it frees the upload.
pub(crate) struct UploadGuard {
    state: AppState,
    id: Uuid,
}

impl Drop for UploadGuard {
    fn drop(&mut self) {
        lock(&self.state.uploading).remove(&self.id);
    }
}

impl AppState {
    fn stopping(&self) -> bool {
        *self.shutdown.borrow()
    }

    fn lock_upload(&self, id: Uuid) -> Option<UploadGuard> {
        lock(&self.uploading).insert(id).then(|| UploadGuard {
            state: self.clone(),
            id,
        })
    }

    /// A job's current view: live while queued or running, else from the
    /// database.
    async fn view(&self, id: Uuid) -> ApiResult<Option<JobView>> {
        if let Some(v) = self.hub.get(id) {
            return Ok(Some(v));
        }
        match self.store.job(id).await? {
            Some(row) => Ok(Some(JobView::from_row(&row).map_err(ApiError::internal)?)),
            None => Ok(None),
        }
    }

    /// Renumber the queue for clients following queued jobs.
    async fn refresh_queue(&self) {
        match self.store.queued().await {
            Ok(rows) => {
                let ids: Vec<Uuid> = rows.iter().filter_map(|r| r.id.parse().ok()).collect();
                self.hub.set_queue(&ids);
            }
            Err(e) => warn!(error = %e, "couldn't read the queue"),
        }
    }

    /// An error message fit for the client: without the server's paths.
    fn scrub(&self, message: &str) -> String {
        let root = self.dirs.root.display().to_string();
        let mut out = message.replace(&root, "");
        if root.contains('\\') {
            out = out.replace(&root.replace('\\', "/"), "");
        }
        out
    }

    fn signal(&self) -> impl Future<Output = ()> + Send + 'static {
        let mut rx = self.shutdown.subscribe();
        async move {
            let _ = rx.wait_for(|stop| *stop).await;
        }
    }
}

/// Rate limits by client address: the peer, or with `TRUST_PROXY` the address
/// a proxy forwarded.
#[derive(Debug, Clone, Copy)]
struct ClientIp {
    trust_proxy: bool,
}

impl KeyExtractor for ClientIp {
    type Key = IpAddr;

    fn extract<T>(&self, req: &Request<T>) -> std::result::Result<IpAddr, GovernorError> {
        if self.trust_proxy {
            SmartIpKeyExtractor.extract(req)
        } else {
            PeerIpKeyExtractor.extract(req)
        }
    }
}

fn too_many_requests(e: GovernorError) -> Response<Body> {
    match e {
        GovernorError::TooManyRequests { wait_time, .. } => {
            let mut r = ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                format!("too many requests; try again in {wait_time} s"),
            )
            .into_response();
            r.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(wait_time));
            r
        }
        GovernorError::UnableToExtractKey => {
            ApiError::internal("couldn't tell the client's address").into_response()
        }
        GovernorError::Other { code, msg, .. } => {
            ApiError::new(code, msg.unwrap_or_default()).into_response()
        }
    }
}

/// tower-http's CORS layer answers every OPTIONS request as a preflight. A
/// plain OPTIONS to the upload endpoint is tus discovery, so answer it first.
async fn tus_discovery(
    State(s): State<AppState>,
    req: Request<Body>,
    next: middleware::Next,
) -> Response<Body> {
    if req.method() == Method::OPTIONS
        && !req
            .headers()
            .contains_key(header::ACCESS_CONTROL_REQUEST_METHOD)
        && req
            .extensions()
            .get::<MatchedPath>()
            .is_some_and(|p| p.as_str() == "/api/uploads")
    {
        return tus::add_headers(tus::discover(State(s)).await).await;
    }
    next.run(req).await
}

const TUS_HEADERS: [&str; 7] = [
    "tus-resumable",
    "tus-version",
    "tus-extension",
    "tus-max-size",
    "upload-length",
    "upload-offset",
    "upload-metadata",
];

fn router(state: &AppState) -> Result<(Router, Vec<JoinHandle<()>>)> {
    let cfg = &state.cfg;
    let mut tasks = Vec::new();
    // A per-address limiter allowing `burst` requests at once, refilled one
    // per `period`. Old addresses are forgotten every minute.
    macro_rules! limiter {
        ($period:expr, $burst:expr) => {{
            let config = GovernorConfigBuilder::default()
                .key_extractor(ClientIp {
                    trust_proxy: cfg.trust_proxy,
                })
                .period($period)
                .burst_size($burst)
                .finish()
                .context("rate limits must be above 0")?;
            let limiter = config.limiter().clone();
            let stop = state.signal();
            tasks.push(tokio::spawn(async move {
                tokio::pin!(stop);
                loop {
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(60)) => limiter.retain_recent(),
                        _ = &mut stop => break,
                    }
                }
            }));
            GovernorLayer::new(config).error_handler(too_many_requests)
        }};
    }
    let general = match cfg.rate_per_minute {
        0 => None,
        n => Some(limiter!(Duration::from_secs(60) / n, (n / 4).max(10))),
    };
    let create = match cfg.creates_per_hour {
        0 => None,
        n => Some(limiter!(Duration::from_secs(3600) / n, (n / 6).max(5))),
    };
    let creating = |route: MethodRouter<AppState>| match &create {
        Some(layer) => route.layer(layer.clone()),
        None => route,
    };

    let uploads = Router::new()
        .route(
            "/api/uploads",
            options(tus::discover).merge(creating(post(tus::create))),
        )
        .route(
            "/api/uploads/{id}",
            head(tus::offset)
                .patch(tus::append)
                .delete(tus::terminate)
                .layer(DefaultBodyLimit::disable()),
        )
        .layer(middleware::map_response(tus::add_headers));
    let mut api = Router::new()
        .route("/api/info", get(api::info))
        .route("/api/jobs", creating(post(api::create)))
        .route("/api/jobs/{id}", get(api::show).delete(api::remove))
        .route("/api/jobs/{id}/events", get(api::events))
        .route("/api/jobs/{id}/download", get(api::download))
        .route("/api/jobs/{id}/download/{n}", get(api::download_nth))
        .route("/api/jobs/{id}/frames/{n}/{side}", get(api::frame))
        .route("/api/zip", post(api::zip))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .merge(uploads);
    if let Some(layer) = general {
        api = api.layer(layer);
    }

    let origins = cfg
        .allowed_origins
        .iter()
        .map(|o| HeaderValue::from_str(o).with_context(|| format!("bad ALLOWED_ORIGIN {o:?}")))
        .collect::<Result<Vec<_>>>()?;
    let tus_headers = TUS_HEADERS.map(HeaderName::from_static);
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_methods([
            Method::GET,
            Method::HEAD,
            Method::POST,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(
            [
                header::CONTENT_TYPE,
                HeaderName::from_static("x-requested-with"),
            ]
            .into_iter()
            .chain(tus_headers.clone())
            .collect::<Vec<_>>(),
        )
        .expose_headers(
            [
                header::LOCATION,
                header::CONTENT_DISPOSITION,
                header::RETRY_AFTER,
                HeaderName::from_static("upload-expires"),
            ]
            .into_iter()
            .chain(tus_headers)
            .collect::<Vec<_>>(),
        )
        .max_age(Duration::from_secs(3600));

    let mut app = api;
    if let Some(dir) = &cfg.static_dir {
        app = app.fallback_service(ServeDir::new(dir).append_index_html_on_directories(true));
    }
    // Log the route template ("/api/jobs/{id}"), never the URL: it holds IDs.
    let trace = TraceLayer::new_for_http()
        .make_span_with(|req: &Request<Body>| {
            let route = req
                .extensions()
                .get::<MatchedPath>()
                .map_or("(static)", |p| p.as_str());
            tracing::info_span!("request", method = %req.method(), route)
        })
        .on_request(())
        .on_response(DefaultOnResponse::new().level(Level::INFO));
    let app = app
        .layer(cors)
        .layer(middleware::from_fn_with_state(state.clone(), tus_discovery))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ))
        .layer(trace)
        .with_state(state.clone());
    Ok((app, tasks))
}

/// A running server. Stop it with [`Server::shutdown`]: jobs in progress stop
/// and resume on the next start.
pub struct Server {
    addr: SocketAddr,
    state: AppState,
    http: JoinHandle<std::io::Result<()>>,
    tasks: Vec<JoinHandle<()>>,
}

/// Open the data directory, queue again whatever was interrupted, and serve
/// on `listener`.
pub async fn start(cfg: Config, listener: TcpListener) -> Result<Server> {
    let root = std::path::absolute(&cfg.data_dir)
        .with_context(|| format!("bad DATA_DIR {}", cfg.data_dir.display()))?;
    let dirs = Dirs { root };
    for dir in [dirs.uploads(), dirs.jobs()] {
        tokio::fs::create_dir_all(&dir)
            .await
            .with_context(|| format!("can't create {}", dir.display()))?;
    }
    let store = Store::open(&dirs.root.join("densify.db"))
        .await
        .context("can't open the database")?;
    let tools = tokio::task::spawn_blocking(Tools::detect)
        .await?
        .map(Arc::new)
        .map_err(|e| e.to_string());
    match &tools {
        Ok(t) => info!(
            exact = t.require(Mode::Exact).is_ok(),
            visual = t.require(Mode::Visual).is_ok(),
            "found ffmpeg"
        ),
        Err(e) => warn!("no usable ffmpeg, so jobs can't run: {e}"),
    }
    let resumed = store.requeue_running().await?;
    if resumed > 0 {
        info!(
            jobs = resumed,
            "queued again the jobs that were running when the server stopped"
        );
    }

    let state = AppState(Arc::new(Inner {
        cfg,
        store,
        dirs,
        tools,
        hub: Hub::default(),
        running: Mutex::default(),
        uploading: Mutex::default(),
        wake: Notify::new(),
        shutdown: watch::channel(false).0,
    }));
    for row in state.store.queued().await? {
        match JobView::from_row(&row) {
            Ok(view) => state.hub.publish(view),
            Err(e) => warn!(error = %e, "skipping a job the database can't describe"),
        }
    }
    state.refresh_queue().await;
    sweep::run_once(&state).await;

    let (app, mut tasks) = router(&state)?;
    tasks.extend(worker::spawn(&state));
    tasks.push(sweep::spawn(&state));
    let addr = listener.local_addr()?;
    let http = tokio::spawn(
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(state.signal())
        .into_future(),
    );
    info!(%addr, "listening");
    Ok(Server {
        addr,
        state,
        http,
        tasks,
    })
}

impl Server {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Serve until `signal` completes, then shut down.
    pub async fn run_until(mut self, signal: impl Future<Output = ()>) -> Result<()> {
        tokio::select! {
            _ = signal => {}
            r = &mut self.http => {
                r??;
                anyhow::bail!("the HTTP server stopped unexpectedly");
            }
        }
        self.shutdown().await
    }

    /// Stop taking requests and stop running jobs; they stay queued in the
    /// database and resume from their finished chunks on the next start.
    pub async fn shutdown(self) -> Result<()> {
        info!("shutting down; jobs in progress resume on the next start");
        self.state.shutdown.send_replace(true);
        for cancel in lock(&self.state.running).values() {
            cancel.cancel();
        }
        let abort = self.http.abort_handle();
        match tokio::time::timeout(Duration::from_secs(10), self.http).await {
            Ok(r) => r.context("HTTP server task")?.context("HTTP server")?,
            Err(_) => {
                warn!("closing connections still open after 10 s");
                abort.abort();
            }
        }
        for task in self.tasks {
            if tokio::time::timeout(Duration::from_secs(60), task)
                .await
                .is_err()
            {
                warn!("a background task didn't stop within a minute");
            }
        }
        self.state.store.close().await;
        Ok(())
    }
}
