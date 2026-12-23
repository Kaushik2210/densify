//! The real server on a local port, driven over plain HTTP/1.0 (so responses
//! end when the connection closes, which keeps the client here tiny).
//! Video jobs need an ffmpeg with libsvtav1, libvmaf and streamhash and pass
//! trivially, saying so, without one.

use std::collections::HashMap;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use densify_core::Mode;
use densify_server::{Config, Server};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const TUS: (&str, &str) = ("Tus-Resumable", "1.0.0");
const PATCH: (&str, &str) = ("Content-Type", "application/offset+octet-stream");

/// Everything the servers in this test binary log.
fn logs() -> Arc<Mutex<Vec<u8>>> {
    static LOGS: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    LOGS.get_or_init(|| {
        let buf = Arc::new(Mutex::new(Vec::new()));
        struct Capture(Arc<Mutex<Vec<u8>>>);
        impl Write for Capture {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let sink = buf.clone();
        let _ = tracing_subscriber::fmt()
            .with_env_filter("info,sqlx=warn")
            .with_ansi(false)
            .with_writer(move || Capture(sink.clone()))
            .try_init();
        buf
    })
    .clone()
}

async fn server(data: &Path, vars: &[(&str, &str)]) -> Server {
    logs();
    let env: HashMap<String, String> = [
        ("DATA_DIR", data.to_str().unwrap()),
        ("PRESET", "12"),
        ("ALLOWED_ORIGIN", "https://densify.example"),
    ]
    .iter()
    .chain(vars)
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let cfg = Config::from_vars(|k| env.get(k).cloned()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    densify_server::start(cfg, listener).await.unwrap()
}

#[derive(Debug)]
struct Resp {
    status: u16,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl Resp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|_| panic!("not JSON: {}", String::from_utf8_lossy(&self.body)))
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn parse_head(head: &[u8]) -> (u16, HashMap<String, String>) {
    let text = String::from_utf8_lossy(head);
    let mut lines = text.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    (status, headers)
}

async fn send(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> TcpStream {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut req = format!("{method} {path} HTTP/1.0\r\nHost: localhost\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !body.is_empty() || matches!(method, "POST" | "PATCH") {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");
    // One write: the server may refuse a request without reading its body, and on
    // Windows a body that arrives after that can abort the connection.
    let mut req = req.into_bytes();
    req.extend_from_slice(body);
    s.write_all(&req).await.unwrap();
    s
}

async fn http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Resp {
    let mut s = send(addr, method, path, headers, body).await;
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(300), s.read_to_end(&mut raw))
        .await
        .expect("response in time")
        .unwrap();
    let split = find(&raw, b"\r\n\r\n").expect("a complete response");
    let (status, headers) = parse_head(&raw[..split]);
    Resp {
        status,
        headers,
        body: raw[split + 4..].to_vec(),
    }
}

/// Follow a job's events until `stop` says so or the stream ends.
async fn follow(addr: SocketAddr, id: &str, mut stop: impl FnMut(&Value) -> bool) -> Vec<Value> {
    let mut s = send(addr, "GET", &format!("/api/jobs/{id}/events"), &[], b"").await;
    let (mut buf, mut events, mut body) = (Vec::new(), Vec::new(), false);
    let mut chunk = [0; 4096];
    loop {
        let n = tokio::time::timeout(Duration::from_secs(300), s.read(&mut chunk))
            .await
            .expect("an event in time")
            .unwrap();
        if n == 0 {
            return events;
        }
        buf.extend_from_slice(&chunk[..n]);
        if !body {
            let Some(p) = find(&buf, b"\r\n\r\n") else {
                continue;
            };
            let (status, headers) = parse_head(&buf[..p]);
            assert_eq!(status, 200);
            assert_eq!(headers["content-type"], "text/event-stream");
            buf.drain(..p + 4);
            body = true;
        }
        while let Some(p) = find(&buf, b"\n\n") {
            let block: Vec<u8> = buf.drain(..p + 2).collect();
            let block = String::from_utf8(block).unwrap();
            let Some(data) = block.lines().find_map(|l| l.strip_prefix("data:")) else {
                continue;
            };
            let event: Value = serde_json::from_str(data.trim()).unwrap();
            let done = stop(&event);
            events.push(event);
            if done {
                return events;
            }
        }
    }
}

/// Upload `bytes` with tus in two requests; returns the upload ID.
async fn upload(addr: SocketAddr, bytes: &[u8], name: &str) -> String {
    let meta = format!("filename {}", base64(name.as_bytes()));
    let len = bytes.len().to_string();
    let r = http(
        addr,
        "POST",
        "/api/uploads",
        &[TUS, ("Upload-Length", &len), ("Upload-Metadata", &meta)],
        b"",
    )
    .await;
    assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
    let location = r.header("location").unwrap().to_owned();
    let half = bytes.len() / 2;
    for (offset, part) in [(0, &bytes[..half]), (half, &bytes[half..])] {
        let off = offset.to_string();
        let r = http(
            addr,
            "PATCH",
            &location,
            &[TUS, PATCH, ("Upload-Offset", &off)],
            part,
        )
        .await;
        assert_eq!(r.status, 204, "{}", String::from_utf8_lossy(&r.body));
    }
    location.rsplit('/').next().unwrap().to_owned()
}

fn base64(bytes: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = c
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | (b as u32) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= c.len() {
                A[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

/// A few hundred bytes that start like an MP4.
fn fake_mp4(len: usize) -> Vec<u8> {
    let mut v = vec![0, 0, 0, 24];
    v.extend_from_slice(b"ftypisom\0\0\x02\0isomiso2");
    v.resize(len, 7);
    v
}

#[tokio::test(flavor = "multi_thread")]
async fn uploads_speak_tus_and_refuse_what_is_not_video() {
    let dir = tempfile::tempdir().unwrap();
    let srv = server(dir.path(), &[("MAX_UPLOAD_GB", "0.001")]).await;
    let addr = srv.addr();

    let r = http(addr, "OPTIONS", "/api/uploads", &[], b"").await;
    assert_eq!(r.status, 204);
    assert_eq!(r.header("tus-version"), Some("1.0.0"));
    assert_eq!(r.header("tus-max-size"), Some("1000000"));
    assert!(r.header("tus-extension").unwrap().contains("termination"));
    assert_eq!(r.header("x-content-type-options"), Some("nosniff"));

    let r = http(
        addr,
        "POST",
        "/api/uploads",
        &[("Upload-Length", "10")],
        b"",
    )
    .await;
    assert_eq!((r.status, r.header("tus-version")), (412, Some("1.0.0")));
    let r = http(
        addr,
        "POST",
        "/api/uploads",
        &[TUS, ("Upload-Length", "2000000")],
        b"",
    )
    .await;
    assert_eq!(r.status, 413);
    assert!(r.json()["error"].as_str().unwrap().contains("1.0 MB"));

    let r = http(
        addr,
        "POST",
        "/api/uploads",
        &[TUS, ("Upload-Length", "1000")],
        b"",
    )
    .await;
    assert_eq!(r.status, 201);
    assert!(r.header("upload-expires").unwrap().ends_with("GMT"));
    let at = r.header("location").unwrap().to_owned();
    let r = http(addr, "HEAD", &at, &[TUS], b"").await;
    assert_eq!(
        (
            r.status,
            r.header("upload-offset"),
            r.header("upload-length")
        ),
        (200, Some("0"), Some("1000"))
    );
    assert_eq!(r.header("tus-resumable"), Some("1.0.0"));

    let video = fake_mp4(1000);
    let r = http(
        addr,
        "PATCH",
        &at,
        &[TUS, ("Content-Type", "text/plain"), ("Upload-Offset", "0")],
        &video[..10],
    )
    .await;
    assert_eq!(r.status, 415);
    let r = http(
        addr,
        "PATCH",
        &at,
        &[TUS, PATCH, ("Upload-Offset", "5")],
        &video[..10],
    )
    .await;
    assert_eq!(r.status, 409);
    let r = http(
        addr,
        "PATCH",
        &at,
        &[TUS, PATCH, ("Upload-Offset", "0")],
        &video[..300],
    )
    .await;
    assert_eq!((r.status, r.header("upload-offset")), (204, Some("300")));
    let r = http(
        addr,
        "PATCH",
        &at,
        &[TUS, PATCH, ("Upload-Offset", "300")],
        &video[300..],
    )
    .await;
    assert_eq!((r.status, r.header("upload-offset")), (204, Some("1000")));
    let r = http(
        addr,
        "PATCH",
        &at,
        &[TUS, PATCH, ("Upload-Offset", "1000")],
        b"x",
    )
    .await;
    assert_eq!(r.status, 413);
    let r = http(addr, "DELETE", &at, &[TUS], b"").await;
    assert_eq!(r.status, 204);
    assert_eq!(http(addr, "HEAD", &at, &[TUS], b"").await.status, 404);

    // Not a video: refused as soon as its first bytes arrive, and deleted.
    let r = http(
        addr,
        "POST",
        "/api/uploads",
        &[TUS, ("Upload-Length", "1000")],
        b"",
    )
    .await;
    let at = r.header("location").unwrap().to_owned();
    let r = http(
        addr,
        "PATCH",
        &at,
        &[TUS, PATCH, ("Upload-Offset", "0")],
        &[b'%'; 400],
    )
    .await;
    assert_eq!(r.status, 415);
    assert_eq!(http(addr, "HEAD", &at, &[TUS], b"").await.status, 404);
    let leftover = std::fs::read_dir(dir.path().join("uploads"))
        .unwrap()
        .count();
    assert_eq!(leftover, 0, "refused and abandoned uploads leave no files");

    // IDs that aren't IDs look like expired ones.
    assert_eq!(
        http(
            addr,
            "HEAD",
            "/api/uploads/..%2f..%2fdensify.db",
            &[TUS],
            b""
        )
        .await
        .status,
        404
    );
    assert_eq!(
        http(addr, "GET", "/api/jobs/nope", &[], b"").await.status,
        404
    );
    let r = http(
        addr,
        "GET",
        &format!("/api/jobs/{}", uuid::Uuid::new_v4()),
        &[],
        b"",
    )
    .await;
    assert_eq!(r.status, 404);
    assert!(r.json()["error"].as_str().unwrap().contains("expired"));

    let r = http(addr, "GET", "/api/info", &[], b"").await;
    assert_eq!(r.json()["max_upload_bytes"], 1_000_000);
    assert_eq!(r.json()["retention_hours"], 24.0);

    srv.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_web_app_is_served_with_its_security_headers() {
    let dir = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    std::fs::write(web.path().join("index.html"), "<h1>densify</h1>").unwrap();
    std::fs::write(web.path().join("404.html"), "<h1>not here</h1>").unwrap();
    std::fs::create_dir_all(web.path().join("about")).unwrap();
    std::fs::write(web.path().join("about/index.html"), "<h1>about</h1>").unwrap();
    std::fs::create_dir_all(web.path().join("_next/static/chunks")).unwrap();
    std::fs::write(web.path().join("_next/static/chunks/app-1f2e.js"), "1").unwrap();
    let srv = server(dir.path(), &[("STATIC_DIR", web.path().to_str().unwrap())]).await;
    let get = |path: &'static str| http(srv.addr(), "GET", path, &[], b"");

    let page = get("/").await;
    assert_eq!(page.status, 200);
    assert_eq!(page.body, b"<h1>densify</h1>");
    let csp = page.header("content-security-policy").expect("a CSP");
    assert!(csp.contains("connect-src 'self';"), "{csp}");
    assert!(csp.contains("frame-ancestors 'none'"), "{csp}");
    assert_eq!(page.header("cache-control"), Some("no-cache"));
    assert_eq!(page.header("x-content-type-options"), Some("nosniff"));

    let about = get("/about/").await;
    assert_eq!(
        (about.status, about.body.as_slice()),
        (200, &b"<h1>about</h1>"[..])
    );

    let chunk = get("/_next/static/chunks/app-1f2e.js").await;
    assert_eq!(chunk.status, 200);
    assert!(chunk.header("cache-control").unwrap().contains("immutable"));

    let missing = get("/nope").await;
    assert_eq!(
        (missing.status, missing.body.as_slice()),
        (404, &b"<h1>not here</h1>"[..])
    );
    assert!(missing.header("content-security-policy").is_some());
    assert_eq!(get("/../Cargo.toml").await.status, 404);

    // The API keeps its own answers, without the page's CSP.
    let info = get("/api/info").await;
    assert_eq!(info.status, 200);
    assert!(info.header("content-security-policy").is_none());
    let unknown = get("/api/jobs/not-a-uuid").await;
    assert_eq!(unknown.status, 404);
    assert!(
        unknown.json()["error"].is_string(),
        "the API's own error, not the 404 page"
    );
    srv.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn browsers_from_other_origins_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let srv = server(dir.path(), &[]).await;
    let preflight = |origin: &'static str| {
        [
            ("Origin", origin),
            ("Access-Control-Request-Method", "PATCH"),
            (
                "Access-Control-Request-Headers",
                "tus-resumable,upload-offset,content-type",
            ),
        ]
    };
    let r = http(
        srv.addr(),
        "OPTIONS",
        "/api/uploads/x",
        &preflight("https://densify.example"),
        b"",
    )
    .await;
    assert_eq!(
        r.header("access-control-allow-origin"),
        Some("https://densify.example")
    );
    assert!(
        r.header("access-control-allow-methods")
            .unwrap()
            .contains("PATCH")
    );
    let r = http(
        srv.addr(),
        "OPTIONS",
        "/api/uploads/x",
        &preflight("https://evil.example"),
        b"",
    )
    .await;
    assert_eq!(r.header("access-control-allow-origin"), None);
    let r = http(
        srv.addr(),
        "GET",
        "/api/info",
        &[("Origin", "https://densify.example")],
        b"",
    )
    .await;
    assert!(
        r.header("access-control-expose-headers")
            .unwrap()
            .contains("upload-offset")
    );
    srv.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn too_many_new_uploads_are_rate_limited() {
    let dir = tempfile::tempdir().unwrap();
    let srv = server(dir.path(), &[("CREATE_LIMIT_PER_HOUR", "6")]).await;
    let mut statuses = Vec::new();
    for _ in 0..6 {
        let r = http(
            srv.addr(),
            "POST",
            "/api/uploads",
            &[TUS, ("Upload-Length", "10")],
            b"",
        )
        .await;
        statuses.push(r.status);
        if r.status == 429 {
            assert!(r.header("retry-after").is_some());
            assert!(r.json()["error"].as_str().unwrap().contains("too many"));
        }
    }
    assert_eq!(statuses, [201, 201, 201, 201, 201, 429]);
    // Other requests have their own, larger allowance.
    assert_eq!(
        http(srv.addr(), "GET", "/api/info", &[], b"").await.status,
        200
    );
    srv.shutdown().await.unwrap();
}

fn has_ffmpeg() -> bool {
    densify_video::Tools::detect().is_ok_and(|t| t.require(Mode::Visual).is_ok())
}

fn ffmpeg(out: &Path, args: &[&str]) -> Vec<u8> {
    let ok = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-y"])
        .args(args)
        .arg(out)
        .status()
        .unwrap()
        .success();
    assert!(ok, "ffmpeg couldn't make {}", out.display());
    std::fs::read(out).unwrap()
}

fn short_clip(dir: &Path) -> Vec<u8> {
    ffmpeg(
        &dir.join("clip.mp4"),
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x240:r=30:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:d=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "8",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
        ],
    )
}

fn job_dirs(data: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(data.join("jobs"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_video_job_runs_reports_progress_and_downloads() {
    if !has_ffmpeg() {
        eprintln!("skipped: no suitable ffmpeg");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let clip = short_clip(dir.path());
    let srv = server(&data, &[]).await;
    let addr = srv.addr();

    // A job needs a finished upload.
    let len = clip.len().to_string();
    let r = http(
        addr,
        "POST",
        "/api/uploads",
        &[TUS, ("Upload-Length", &len)],
        b"",
    )
    .await;
    let partial = r
        .header("location")
        .unwrap()
        .rsplit('/')
        .next()
        .unwrap()
        .to_owned();
    let body = format!(r#"{{"upload_id":"{partial}","mode":"visual"}}"#);
    let r = http(
        addr,
        "POST",
        "/api/jobs",
        &[("Content-Type", "application/json")],
        body.as_bytes(),
    )
    .await;
    assert_eq!(r.status, 409, "{}", String::from_utf8_lossy(&r.body));
    let r = http(
        addr,
        "POST",
        "/api/jobs",
        &[("Content-Type", "application/json")],
        br#"{"upload_id":"x","mode":"visual","vmaf":99}"#,
    )
    .await;
    assert_eq!(r.status, 400);

    let upload_id = upload(addr, &clip, "Beach Day.mp4").await;
    let body = format!(r#"{{"upload_id":"{upload_id}","mode":"visual","vmaf":93}}"#);
    let r = http(
        addr,
        "POST",
        "/api/jobs",
        &[("Content-Type", "application/json")],
        body.as_bytes(),
    )
    .await;
    assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
    let job = r.json();
    let id = job["id"].as_str().unwrap().to_owned();
    assert_eq!(r.header("location").unwrap(), format!("/api/jobs/{id}"));
    assert!(matches!(job["status"].as_str(), Some("queued" | "running")));
    assert_eq!(job["vmaf_target"], 93.0);
    assert!((job["duration"].as_f64().unwrap() - 2.0).abs() < 0.1);

    let events = follow(addr, &id, |_| false).await;
    let last = events.last().unwrap();
    assert_eq!(last["status"], "done", "{last}");
    let stages: Vec<&str> = events.iter().filter_map(|e| e["stage"].as_str()).collect();
    assert!(
        stages.iter().any(|s| s.starts_with("encoding AV1")),
        "{stages:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| e["fraction"].as_f64().is_some_and(|f| f > 0.0 && f < 1.0))
    );
    assert_eq!(last["file_name"], "Beach Day.mp4");
    assert!(last["verification"]["score"].as_f64().unwrap() >= 92.5);

    let r = http(addr, "GET", last["download"].as_str().unwrap(), &[], b"").await;
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-type"), Some("video/mp4"));
    assert_eq!(
        r.header("content-disposition"),
        Some("attachment; filename=\"Beach Day.mp4\"; filename*=UTF-8''Beach%20Day.mp4")
    );
    assert_eq!(r.body.len() as u64, last["output_size"].as_u64().unwrap());
    assert_eq!(&r.body[4..8], b"ftyp");
    assert!(r.body.len() < clip.len());
    let result = r.body;

    // Frames to compare, at a quarter, half and three quarters through.
    let frames = last["frames"].as_array().expect("frames");
    let at: Vec<f64> = frames.iter().map(|f| f["at"].as_f64().unwrap()).collect();
    assert_eq!(at.len(), 3, "{last}");
    assert!((at[1] - 1.0).abs() < 0.05, "{at:?}");
    let mut sizes = Vec::new();
    for side in ["before", "after"] {
        let r = http(addr, "GET", frames[1][side].as_str().unwrap(), &[], b"").await;
        assert_eq!(r.status, 200);
        assert_eq!(r.header("content-type"), Some("image/png"));
        assert_eq!(&r.body[..8], b"\x89PNG\r\n\x1a\n");
        sizes.push(r.body[16..24].to_vec());
    }
    assert_eq!(sizes[0], sizes[1], "the two sides differ in size");
    for bad in ["3/before", "0/sideways"] {
        let r = http(
            addr,
            "GET",
            &format!("/api/jobs/{id}/frames/{bad}"),
            &[],
            b"",
        )
        .await;
        assert_eq!(r.status, 404, "{bad}");
    }

    // Every result as one ZIP, its length known up front.
    let form = [("Content-Type", "application/x-www-form-urlencoded")];
    let r = http(
        addr,
        "POST",
        "/api/zip",
        &form,
        format!("jobs={id}").as_bytes(),
    )
    .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.header("content-type"), Some("application/zip"));
    assert_eq!(
        r.header("content-length"),
        Some(r.body.len().to_string().as_str())
    );
    assert!(r.header("content-disposition").unwrap().contains(".zip"));
    assert_eq!(&r.body[..4], b"PK\x03\x04");
    let name_len = u16::from_le_bytes([r.body[26], r.body[27]]) as usize;
    assert_eq!(&r.body[30..30 + name_len], b"Beach Day.mp4");
    let at = 30 + name_len;
    assert_eq!(&r.body[at..at + result.len()], result.as_slice());
    assert_eq!(&r.body[r.body.len() - 22..][..4], b"PK\x05\x06");
    for bad in ["jobs=", "jobs=not-a-job", "nothing=1"] {
        let r = http(addr, "POST", "/api/zip", &form, bad.as_bytes()).await;
        // Malformed IDs are unknown jobs (404), as everywhere else.
        assert!(matches!(r.status, 400 | 404 | 422), "{bad}: {}", r.status);
    }

    // Downloaded: kept 15 more minutes, in case saving it failed.
    let r = http(addr, "GET", &format!("/api/jobs/{id}"), &[], b"").await;
    let left = r.json()["expires_at"].as_i64().unwrap() - densify_now();
    assert!((800..=900).contains(&left), "{left}");
    // Only the result and its frames are left on disk.
    let mut files: Vec<_> = std::fs::read_dir(&job_dirs(&data)[0])
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    files.sort();
    assert_eq!(files, ["frames", "output.mp4"]);

    assert_eq!(
        http(addr, "DELETE", &format!("/api/jobs/{id}"), &[], b"")
            .await
            .status,
        204
    );
    assert_eq!(
        http(addr, "GET", &format!("/api/jobs/{id}"), &[], b"")
            .await
            .status,
        404
    );
    assert!(job_dirs(&data).is_empty());
    srv.shutdown().await.unwrap();

    // Nothing identifying went to the log.
    let log = String::from_utf8(logs().lock().unwrap().clone()).unwrap();
    assert!(log.contains("job finished"));
    assert!(!log.contains("Beach"), "the file name was logged");
    assert!(!log.contains(&id), "a full job ID was logged");
    assert!(!log.contains(&upload_id), "a full upload ID was logged");
}

fn densify_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[tokio::test(flavor = "multi_thread")]
async fn videos_over_the_length_limit_are_refused_up_front() {
    if !has_ffmpeg() {
        eprintln!("skipped: no suitable ffmpeg");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let clip = short_clip(dir.path());
    let srv = server(&data, &[("MAX_VIDEO_MINUTES", "0.01")]).await;
    let upload_id = upload(srv.addr(), &clip, "long.mp4").await;
    let body = format!(r#"{{"upload_id":"{upload_id}","mode":"exact"}}"#);
    let r = http(
        srv.addr(),
        "POST",
        "/api/jobs",
        &[("Content-Type", "application/json")],
        body.as_bytes(),
    )
    .await;
    assert_eq!(r.status, 422);
    assert!(
        r.json()["error"]
            .as_str()
            .unwrap()
            .contains("up to 0.01 minutes")
    );
    let r = http(
        srv.addr(),
        "HEAD",
        &format!("/api/uploads/{upload_id}"),
        &[TUS],
        b"",
    )
    .await;
    assert_eq!(r.status, 404, "the refused upload is deleted");
    srv.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_interrupted_by_a_restart_resumes_from_its_chunks() {
    if !has_ffmpeg() {
        eprintln!("skipped: no suitable ffmpeg");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    // Three distinct 16-second scenes: three chunks.
    let video = ffmpeg(
        &dir.path().join("scenes.mp4"),
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=24:d=16",
            "-f",
            "lavfi",
            "-i",
            "smptehdbars=s=320x180:r=24:d=16",
            "-f",
            "lavfi",
            "-i",
            "testsrc=s=320x180:r=24:d=16",
            "-filter_complex",
            "[0:v][1:v][2:v]concat=n=3:v=1:a=0,format=yuv420p[v]",
            "-map",
            "[v]",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "6",
        ],
    );
    let vars = [("CHUNK_WORKERS", "1")];
    let srv = server(&data, &vars).await;
    let upload_id = upload(srv.addr(), &video, "scenes.mp4").await;
    let body = format!(r#"{{"upload_id":"{upload_id}","mode":"visual"}}"#);
    let r = http(
        srv.addr(),
        "POST",
        "/api/jobs",
        &[("Content-Type", "application/json")],
        body.as_bytes(),
    )
    .await;
    let id = r.json()["id"].as_str().unwrap().to_owned();

    // Stop the server once the first chunk is encoded and checked.
    let mut encoding = false;
    follow(srv.addr(), &id, |e| {
        encoding |= e["stage"]
            .as_str()
            .is_some_and(|s| s.starts_with("encoding AV1"));
        encoding && e["fraction"].as_f64().is_some_and(|f| f > 0.34)
    })
    .await;
    srv.shutdown().await.unwrap();

    let srv = server(&data, &vars).await;
    let events = follow(srv.addr(), &id, |_| false).await;
    let last = events.last().unwrap();
    assert_eq!(last["status"], "done", "{last}");
    let resumed = events
        .iter()
        .find_map(|e| e.get("resumed"))
        .expect("the job resumed");
    assert_eq!(resumed["total"], 3);
    assert!(resumed["done"].as_u64().unwrap() >= 1, "{resumed}");
    let stages: Vec<&str> = events.iter().filter_map(|e| e["stage"].as_str()).collect();
    assert!(!stages.contains(&"finding scene changes"), "{stages:?}");
    let notes: Vec<&str> = last["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap())
        .collect();
    assert!(
        notes
            .iter()
            .any(|n| n.starts_with("encoded as 3 scene chunks")),
        "{notes:?}"
    );
    assert!(
        notes
            .iter()
            .any(|n| n.starts_with("carried on after a server restart")),
        "{notes:?}"
    );
    srv.shutdown().await.unwrap();
}

async fn post_job(addr: SocketAddr, body: &str) -> Resp {
    http(
        addr,
        "POST",
        "/api/jobs",
        &[("Content-Type", "application/json")],
        body.as_bytes(),
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn phone_media_jobs_keep_live_photos_whole_and_split_motion_photos() {
    use densify_phone::testkit;
    if !has_ffmpeg() {
        eprintln!("skipped: no suitable ffmpeg");
        return;
    }
    let tools = densify_video::Tools::detect().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let srv = server(&data, &[("PRESET", "12")]).await;
    let addr = srv.addr();
    const ID: &str = "0B7C2D9E-4A61-4F3B-8C0D-5E6F7A8B9C0D";

    // A plain photo belongs to the browser.
    let photo = densify_image::jpeg::build::jpeg_with(None, None);
    let up = upload(addr, &photo, "plain.jpg").await;
    let r = post_job(addr, &format!(r#"{{"upload_id":"{up}","mode":"visual"}}"#)).await;
    assert_eq!(r.status, 422, "{}", String::from_utf8_lossy(&r.body));
    assert!(String::from_utf8_lossy(&r.body).contains("in your browser"));

    // A Live Photo: two uploads, one job, both results carry the link.
    let still = testkit::live_still_jpeg(Some(ID), true);
    let mov = std::fs::read(testkit::live_mov(
        &tools,
        dir.path(),
        "IMG_0001.MOV",
        Some(ID),
        true,
    ))
    .unwrap();
    let still_up = upload(addr, &still, "IMG_0001.JPG").await;
    let mov_up = upload(addr, &mov, "IMG_0001.MOV").await;
    let r = post_job(
        addr,
        &format!(r#"{{"upload_id":"{still_up}","video_upload_id":"{mov_up}","mode":"visual","strip_gps":true}}"#),
    )
    .await;
    assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
    let job = r.json();
    assert_eq!(job["kind"], "live_photo");
    let id = job["id"].as_str().unwrap().to_owned();
    let last = follow(addr, &id, |_| false).await.pop().unwrap();
    assert_eq!(last["status"], "done", "{last}");
    assert_eq!(last["verification"]["content_id"], ID, "{last}");
    let outputs = last["outputs"].as_array().unwrap();
    assert_eq!(outputs.len(), 2, "{last}");
    assert_eq!(outputs[0]["file_name"], "IMG_0001.jxl");
    let video_name = outputs[1]["file_name"].as_str().unwrap();
    assert!(video_name.starts_with("IMG_0001."), "{video_name}");
    let s = http(
        addr,
        "GET",
        outputs[0]["download"].as_str().unwrap(),
        &[],
        b"",
    )
    .await;
    let v = http(
        addr,
        "GET",
        outputs[1]["download"].as_str().unwrap(),
        &[],
        b"",
    )
    .await;
    assert_eq!((s.status, v.status), (200, 200));
    assert_eq!(s.header("content-type"), Some("image/jxl"));
    assert_eq!(
        densify_phone::live::still_identifier(&s.body).as_deref(),
        Some(ID)
    );
    assert_eq!(
        densify_phone::live::video_identifier(&v.body).as_deref(),
        Some(ID)
    );
    assert_eq!(densify_phone::quicktime::location(&v.body).unwrap(), None);
    assert_eq!(
        (s.body.len() + v.body.len()) as u64,
        last["output_size"].as_u64().unwrap()
    );
    assert_eq!(last["frames"].as_array().map(Vec::len), Some(3), "{last}");
    let live_id = id.clone();

    // A Motion Photo, split in two.
    let clip = testkit::phone_clip(&tools, dir.path(), 2);
    let mp = testkit::google_motion_photo(&clip, false);
    let up = upload(addr, &mp, "PXL_20240601.MP.jpg").await;
    let r = post_job(
        addr,
        &format!(r#"{{"upload_id":"{up}","mode":"visual","motion_photo":"split"}}"#),
    )
    .await;
    assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.json()["kind"], "motion_photo");
    let id = r.json()["id"].as_str().unwrap().to_owned();
    let last = follow(addr, &id, |_| false).await.pop().unwrap();
    assert_eq!(last["status"], "done", "{last}");
    let names: Vec<&str> = last["outputs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["file_name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["PXL_20240601.MP.jxl", "PXL_20240601.MP.mp4"]);
    let r = http(addr, "GET", &format!("/api/jobs/{id}/download/2"), &[], b"").await;
    assert_eq!(r.status, 404);
    assert_eq!(last["frames"].as_array().map(Vec::len), Some(3), "{last}");

    // Both jobs in one ZIP: all four files.
    let r = http(
        addr,
        "POST",
        "/api/zip",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        format!("jobs={live_id}%2C{id}").as_bytes(),
    )
    .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(
        r.header("content-length"),
        Some(r.body.len().to_string().as_str())
    );
    let entries = r.body.windows(4).filter(|w| w == b"PK\x01\x02").count();
    assert_eq!(entries, 4);
    for name in [
        "IMG_0001.jxl",
        video_name,
        "PXL_20240601.MP.jxl",
        "PXL_20240601.MP.mp4",
    ] {
        assert!(find(&r.body, name.as_bytes()).is_some(), "{name} missing");
    }
    srv.shutdown().await.unwrap();
}
