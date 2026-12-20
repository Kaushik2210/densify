//! The web app's files (the Next.js static export in `STATIC_DIR`), served
//! from the API's own origin, as in the Docker image.
//!
//! A static export can't set headers, so the page's security headers live
//! here. The Content-Security-Policy is what makes "photos never leave the
//! device" checkable: the page may only talk to this origin. The pages also
//! carry it as a <meta> tag (web/src/lib/csp.ts); keep the two in step.

use std::path::Path;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderName, HeaderValue, Request, Response, header};
use axum::middleware::{self, Next};
use tower_http::services::{ServeDir, ServeFile};

use crate::AppState;

/// `'wasm-unsafe-eval'` lets the worker compile the codec; `blob:` workers
/// and images are how the page shows results it made itself. Server
/// downloads land in a hidden frame, the ZIP through a form post.
pub const CSP: &str = "default-src 'self'; \
    script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'; \
    worker-src 'self' blob:; \
    style-src 'self' 'unsafe-inline'; \
    img-src 'self' blob: data:; \
    connect-src 'self'; \
    frame-src 'self'; \
    form-action 'self'; \
    object-src 'none'; \
    base-uri 'self'; \
    frame-ancestors 'none'";

/// Files under `dir`, `dir/404.html` for anything missing.
pub fn router(dir: &Path) -> Router<AppState> {
    let files = ServeDir::new(dir)
        .append_index_html_on_directories(true)
        .not_found_service(ServeFile::new(dir.join("404.html")));
    Router::new()
        .fallback_service(files)
        .layer(middleware::from_fn(headers))
}

async fn headers(req: Request<Body>, next: Next) -> Response<Body> {
    // Next.js puts a content hash in every name under /_next/static/.
    let hashed = req.uri().path().starts_with("/_next/static/");
    let mut res = next.run(req).await;
    let cache = if hashed && res.status().is_success() {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    h.insert(
        HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static("camera=(), microphone=(), geolocation=()"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    res
}
