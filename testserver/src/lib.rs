//! Local HTTP test server for YDM (SPEC §8).
//!
//! Phase 0 ("basic version") supports, via query parameters on `/file`:
//!
//! | param      | meaning                                                   | default |
//! |------------|-----------------------------------------------------------|---------|
//! | `size`     | file size, e.g. `1024`, `64K`, `10M`, `1G` (binary units) | `1M`    |
//! | `seed`     | content seed (see [`content`])                            | `1`     |
//! | `range`    | `1` honour `Range` (206), `0` ignore it (always 200)      | `1`     |
//! | `rate`     | per-connection limit in bytes/s, e.g. `1M`; `0` = none    | `0`     |
//! | `length`   | `1` send `Content-Length`, `0` omit it (chunked)          | `1`     |
//! | `etag`     | `1` send `ETag`                                           | `1`     |
//! | `lastmod`  | `1` send `Last-Modified`                                  | `1`     |
//! | `name`     | if set, sent as `Content-Disposition` attachment filename | none    |
//! | `drop`     | abort each response after sending this many body bytes    | none    |
//! | `key`      | counter key for `fail` and `/stats`                       | none    |
//! | `fail`     | the first N requests for `key` get `fail_status`          | `0`     |
//! | `fail_status` | status code used by `fail`                             | `503`   |
//! | `fail_after` | let this many requests for `key` through before `fail` starts | `0` |
//! | `slow_first` | the first N requests for `key` are limited to `slow_rate` | `0`    |
//! | `slow_rate`  | rate for `slow_first` requests                         | `16K`   |
//! | `retry_after` | `Retry-After` seconds sent with `fail` responses       | none    |
//! | `head`     | `0` answers HEAD with 405 (tests the GET probe fallback)  | `1`     |
//! | `auth`     | require `basic`, `digest` (MD5) or `digest-sha256` auth   | none    |
//! | `user`, `pass` | credentials for `auth`                                | `ydm`, `secret` |
//!
//! Requests sent through a proxy (absolute-form request target, e.g.
//! `GET http://any.host/file HTTP/1.1`) are served normally and counted;
//! `/stats/proxied` returns that count, so the server doubles as an HTTP
//! proxy for proxy tests. [`socks`] has a SOCKS5 proxy and [`ftp`] an FTP
//! server.
//!
//! `If-Range` is honoured: a Range is served only if the validator matches
//! the current ETag or Last-Modified, otherwise the full body is sent (200).
//!
//! `/stats?key=K` returns the number of `/file` requests seen for `key`;
//! `/stats/concurrent?key=K` returns the highest number of bodies that were
//! being streamed at the same time for `key`.
//!
//! `/redirect/{n}/{rest}` answers `302` to `/redirect/{n-1}/{rest}`, and
//! `/redirect/0/{rest}` redirects to `/{rest}`; the query string is kept.
//!
//! `/dl/{name}` is `/file` with a file name in the path (for link
//! extraction tests); `/site/{page}.html` serves a small linked site for
//! the site grabber.
//!
//! `/hls/...` serves synthetic HLS streams, see [`media`]. `/static/...`
//! serves files from a directory (see [`TestServer::spawn_local_with_static`]).

mod auth;
pub mod content;
mod crypt;
pub mod ftp;
pub mod media;
pub mod socks;

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::{Path, Query, RawQuery, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use bytes::Bytes;
use tokio::{net::TcpListener, task::JoinHandle, time::Instant};

/// Fixed Last-Modified value; content never changes for a given seed/size.
pub const LAST_MODIFIED: &str = "Wed, 21 Oct 2015 07:28:00 GMT";

/// Size of each body chunk written to the socket.
const CHUNK: usize = 16 * 1024;

/// Parse a size like `1024`, `64K`, `10M`, `1G` (binary multiples; an
/// optional trailing `B`/`iB` is accepted).
pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let s = s
        .strip_suffix("iB")
        .or_else(|| s.strip_suffix('B'))
        .unwrap_or(s);
    let (num, mult) = match s.chars().last()? {
        'k' | 'K' => (&s[..s.len() - 1], 1u64 << 10),
        'm' | 'M' => (&s[..s.len() - 1], 1 << 20),
        'g' | 'G' => (&s[..s.len() - 1], 1 << 30),
        _ => (s, 1),
    };
    num.trim().parse::<u64>().ok()?.checked_mul(mult)
}

/// Options for one `/file` request, parsed from the query string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileOptions {
    pub size: u64,
    pub seed: u64,
    pub range: bool,
    pub rate: u64,
    pub length: bool,
    pub etag: bool,
    pub lastmod: bool,
    pub name: Option<String>,
    pub drop_after: Option<u64>,
    pub key: Option<String>,
    pub fail: u32,
    pub fail_status: u16,
    pub fail_after: u32,
    pub slow_first: u32,
    pub slow_rate: u64,
    pub retry_after: Option<u32>,
    pub head: bool,
    pub auth: Option<String>,
    pub user: String,
    pub pass: String,
}

impl Default for FileOptions {
    fn default() -> Self {
        Self {
            size: 1 << 20,
            seed: 1,
            range: true,
            rate: 0,
            length: true,
            etag: true,
            lastmod: true,
            name: None,
            drop_after: None,
            key: None,
            fail: 0,
            fail_status: 503,
            fail_after: 0,
            slow_first: 0,
            slow_rate: 16 * 1024,
            retry_after: None,
            head: true,
            auth: None,
            user: "ydm".into(),
            pass: "secret".into(),
        }
    }
}

impl FileOptions {
    fn from_query(q: &HashMap<String, String>) -> Result<Self, String> {
        let mut o = Self::default();
        let flag = |k: &str, default: bool| -> Result<bool, String> {
            match q.get(k).map(String::as_str) {
                None => Ok(default),
                Some("1" | "true" | "yes") => Ok(true),
                Some("0" | "false" | "no") => Ok(false),
                Some(v) => Err(format!("bad boolean for {k}: {v}")),
            }
        };
        if let Some(v) = q.get("size") {
            o.size = parse_size(v).ok_or(format!("bad size: {v}"))?;
        }
        if let Some(v) = q.get("seed") {
            o.seed = v.parse().map_err(|_| format!("bad seed: {v}"))?;
        }
        if let Some(v) = q.get("rate") {
            o.rate = parse_size(v).ok_or(format!("bad rate: {v}"))?;
        }
        o.range = flag("range", o.range)?;
        o.length = flag("length", o.length)?;
        o.etag = flag("etag", o.etag)?;
        o.lastmod = flag("lastmod", o.lastmod)?;
        if let Some(v) = q.get("drop") {
            o.drop_after = Some(parse_size(v).ok_or(format!("bad drop: {v}"))?);
        }
        if let Some(v) = q.get("fail") {
            o.fail = v.parse().map_err(|_| format!("bad fail: {v}"))?;
        }
        if let Some(v) = q.get("fail_status") {
            o.fail_status = v.parse().map_err(|_| format!("bad fail_status: {v}"))?;
        }
        if let Some(v) = q.get("fail_after") {
            o.fail_after = v.parse().map_err(|_| format!("bad fail_after: {v}"))?;
        }
        if let Some(v) = q.get("slow_first") {
            o.slow_first = v.parse().map_err(|_| format!("bad slow_first: {v}"))?;
        }
        if let Some(v) = q.get("slow_rate") {
            o.slow_rate = parse_size(v).ok_or(format!("bad slow_rate: {v}"))?;
        }
        if let Some(v) = q.get("retry_after") {
            o.retry_after = Some(v.parse().map_err(|_| format!("bad retry_after: {v}"))?);
        }
        o.head = flag("head", o.head)?;
        o.name = q.get("name").cloned();
        if let Some(a) = q.get("auth") {
            match a.as_str() {
                "basic" | "digest" | "digest-sha256" => o.auth = Some(a.clone()),
                _ => return Err(format!("bad auth: {a}")),
            }
        }
        if let Some(u) = q.get("user") {
            o.user = u.clone();
        }
        if let Some(p) = q.get("pass") {
            o.pass = p.clone();
        }
        o.key = q.get("key").cloned();
        Ok(o)
    }

    /// Strong ETag identifying this file's content.
    pub fn etag_value(&self) -> String {
        format!("\"{:x}-{:x}\"", self.seed, self.size)
    }
}

/// Result of interpreting a `Range` header against a file of known size.
#[derive(Debug, PartialEq, Eq)]
enum RangeReq {
    /// Serve the whole file (no header, or one we choose to ignore).
    Full,
    /// Serve bytes `start..=end`.
    Partial { start: u64, end: u64 },
    /// 416 Range Not Satisfiable.
    Unsatisfiable,
}

/// Parse a single `bytes=` range. Multi-range requests are answered with the
/// full body (allowed by RFC 9110).
fn parse_range(value: &str, size: u64) -> RangeReq {
    let Some(spec) = value.trim().strip_prefix("bytes=") else {
        return RangeReq::Full;
    };
    if spec.contains(',') {
        return RangeReq::Full;
    }
    let Some((a, b)) = spec.split_once('-') else {
        return RangeReq::Full;
    };
    let (a, b) = (a.trim(), b.trim());
    let (start, end) = if a.is_empty() {
        // suffix range: last N bytes
        let Ok(n) = b.parse::<u64>() else {
            return RangeReq::Full;
        };
        if n == 0 || size == 0 {
            return RangeReq::Unsatisfiable;
        }
        (size.saturating_sub(n), size - 1)
    } else {
        let Ok(start) = a.parse::<u64>() else {
            return RangeReq::Full;
        };
        let end = if b.is_empty() {
            size.saturating_sub(1)
        } else {
            match b.parse::<u64>() {
                Ok(e) => e.min(size.saturating_sub(1)),
                Err(_) => return RangeReq::Full,
            }
        };
        (start, end)
    };
    if start >= size || start > end {
        return RangeReq::Unsatisfiable;
    }
    RangeReq::Partial { start, end }
}

/// Stream bytes `start..start+len` of file `seed`, paced to `rate` bytes/s.
fn body_stream(
    seed: u64,
    start: u64,
    len: u64,
    rate: u64,
    drop_after: Option<u64>,
    guard: Option<ActiveGuard>,
) -> Body {
    let began = Instant::now();
    let guard = Arc::new(guard);
    let stream = futures_util::stream::unfold(0u64, move |sent| {
        // Keep the concurrency guard alive as long as the body is streaming.
        let _g = guard.clone();
        async move {
            if sent >= len {
                return None;
            }
            let mut n = (len - sent).min(CHUNK as u64) as usize;
            if let Some(limit) = drop_after {
                if sent >= limit {
                    // Let hyper flush what was sent, then abort the connection.
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    return Some((Err(std::io::Error::other("injected disconnect")), u64::MAX));
                }
                n = n.min((limit - sent) as usize);
            }
            if rate > 0 {
                // Wait until sending this chunk keeps us at or under `rate`.
                let due = began + Duration::from_secs_f64((sent + n as u64) as f64 / rate as f64);
                tokio::time::sleep_until(due).await;
            }
            let chunk = Bytes::from(content::bytes(seed, start + sent, n));
            Some((Ok::<_, std::io::Error>(chunk), sent + n as u64))
        }
    });
    Body::from_stream(stream)
}

fn bad_request(msg: String) -> Response {
    (StatusCode::BAD_REQUEST, msg).into_response()
}

/// Shared server state: per-key request counters and concurrency gauges.
#[derive(Clone, Default)]
pub(crate) struct AppState {
    /// Directory served under `/static/` (real media for ffmpeg tests).
    static_root: Option<Arc<std::path::PathBuf>>,
    counters: Arc<Mutex<HashMap<String, u32>>>,
    /// key → (currently streaming, max seen)
    concurrent: Arc<Mutex<HashMap<String, (u32, u32)>>>,
}

/// Counts a streaming body for `/stats/concurrent`; decrements on drop.
struct ActiveGuard {
    state: AppState,
    key: String,
}

impl ActiveGuard {
    fn new(state: &AppState, key: &str) -> Self {
        let mut map = state.concurrent.lock().unwrap_or_else(|e| e.into_inner());
        let e = map.entry(key.to_string()).or_insert((0, 0));
        e.0 += 1;
        e.1 = e.1.max(e.0);
        drop(map);
        Self {
            state: state.clone(),
            key: key.to_string(),
        }
    }
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        let mut map = self
            .state
            .concurrent
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(e) = map.get_mut(&self.key) {
            e.0 = e.0.saturating_sub(1);
        }
    }
}

impl AppState {
    /// Increment and return the request count for `key`.
    fn hit(&self, key: &str) -> u32 {
        let mut map = self.counters.lock().unwrap_or_else(|e| e.into_inner());
        let c = map.entry(key.to_string()).or_insert(0);
        *c += 1;
        *c
    }

    fn get(&self, key: &str) -> u32 {
        let map = self.counters.lock().unwrap_or_else(|e| e.into_inner());
        map.get(key).copied().unwrap_or(0)
    }
}

/// Does the `If-Range` validator (if any) still match the current file?
fn if_range_matches(headers: &HeaderMap, opts: &FileOptions) -> bool {
    let Some(v) = headers.get(header::IF_RANGE) else {
        return true;
    };
    let v = v.to_str().unwrap_or("").trim();
    (opts.etag && v == opts.etag_value()) || (opts.lastmod && v == LAST_MODIFIED)
}

pub(crate) async fn file_handler(
    State(state): State<AppState>,
    method: Method,
    uri: axum::http::Uri,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let opts = match FileOptions::from_query(&q) {
        Ok(o) => o,
        Err(e) => return bad_request(e),
    };
    let size = opts.size;
    if let Some(scheme) = &opts.auth {
        let target = uri
            .path_and_query()
            .map(|p| p.as_str().to_string())
            .unwrap_or_default();
        if let Err(r) = auth::check(
            scheme,
            &opts.user,
            &opts.pass,
            method.as_str(),
            &target,
            &headers,
        ) {
            if let Some(key) = &opts.key {
                state.hit(&format!("{key}:401"));
            }
            return r;
        }
    }

    let mut rate = opts.rate;
    if let Some(key) = &opts.key {
        let n = state.hit(key);
        if n > opts.fail_after && n <= opts.fail_after + opts.fail {
            let status =
                StatusCode::from_u16(opts.fail_status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
            let mut h = HeaderMap::new();
            if let Some(ra) = opts.retry_after {
                h.insert(header::RETRY_AFTER, HeaderValue::from(ra));
            }
            return (status, h, "injected failure").into_response();
        }
        if n <= opts.slow_first && method != Method::HEAD {
            rate = opts.slow_rate;
        }
    }
    if method == Method::HEAD && !opts.head {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }

    let range = match (opts.range, headers.get(header::RANGE)) {
        (true, Some(v)) if if_range_matches(&headers, &opts) => {
            parse_range(v.to_str().unwrap_or(""), size)
        }
        _ => RangeReq::Full,
    };

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    resp_headers.insert(
        header::ACCEPT_RANGES,
        HeaderValue::from_static(if opts.range { "bytes" } else { "none" }),
    );
    if opts.etag {
        if let Ok(v) = HeaderValue::from_str(&opts.etag_value()) {
            resp_headers.insert(header::ETAG, v);
        }
    }
    if opts.lastmod {
        resp_headers.insert(
            header::LAST_MODIFIED,
            HeaderValue::from_static(LAST_MODIFIED),
        );
    }
    if let Some(name) = &opts.name {
        match HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
            Ok(v) => {
                resp_headers.insert(header::CONTENT_DISPOSITION, v);
            }
            Err(_) => return bad_request(format!("bad name: {name}")),
        }
    }

    let (status, start, len) = match range {
        RangeReq::Full => (StatusCode::OK, 0, size),
        RangeReq::Partial { start, end } => {
            let cr = format!("bytes {start}-{end}/{size}");
            if let Ok(v) = HeaderValue::from_str(&cr) {
                resp_headers.insert(header::CONTENT_RANGE, v);
            }
            (StatusCode::PARTIAL_CONTENT, start, end - start + 1)
        }
        RangeReq::Unsatisfiable => {
            if let Ok(v) = HeaderValue::from_str(&format!("bytes */{size}")) {
                resp_headers.insert(header::CONTENT_RANGE, v);
            }
            return (StatusCode::RANGE_NOT_SATISFIABLE, resp_headers).into_response();
        }
    };

    if opts.length {
        resp_headers.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    }

    let body = if method == Method::HEAD {
        if opts.length {
            Body::empty()
        } else {
            // An empty body would make hyper add `Content-Length: 0`; an
            // empty *stream* keeps the length unknown, like a chunked GET.
            Body::from_stream(futures_util::stream::empty::<Result<Bytes, std::io::Error>>())
        }
    } else {
        let guard = opts.key.as_deref().map(|k| ActiveGuard::new(&state, k));
        body_stream(opts.seed, start, len, rate, opts.drop_after, guard)
    };
    (status, resp_headers, body).into_response()
}

async fn redirect_handler(Path((n, rest)): Path<(u32, String)>, RawQuery(q): RawQuery) -> Response {
    let query = q.map(|q| format!("?{q}")).unwrap_or_default();
    let target = if n == 0 {
        format!("/{rest}{query}")
    } else {
        format!("/redirect/{}/{rest}{query}", n - 1)
    };
    match HeaderValue::from_str(&target) {
        Ok(v) => (StatusCode::FOUND, [(header::LOCATION, v)]).into_response(),
        Err(_) => bad_request("bad redirect target".into()),
    }
}

/// Build the test server's router.
async fn stats_handler(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> String {
    q.get("key").map(|k| state.get(k)).unwrap_or(0).to_string()
}

async fn concurrent_handler(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> String {
    let map = state.concurrent.lock().unwrap_or_else(|e| e.into_inner());
    q.get("key")
        .and_then(|k| map.get(k))
        .map(|e| e.1)
        .unwrap_or(0)
        .to_string()
}

/// Three linked pages for the site grabber tests.
async fn site_handler(Path(page): Path<String>) -> Response {
    let body = match page.as_str() {
        "index.html" => {
            r#"<html><body><h1>Files</h1>
            <a href="/dl/a.zip?size=10K&amp;seed=1">Archive A</a>
            <a href="/dl/b.pdf?size=5K&seed=2">Doc B</a>
            <a href="page2.html">More</a>
            <a href="http://external.test/x.zip">External</a>
            <img src="/dl/pic.png?size=1K">
            </body></html>"#
        }
        "page2.html" => {
            r#"<html><body><a href="/dl/c.zip?size=20K&seed=3">C</a>
            <a href="/site/page3.html">Deeper</a><a href="index.html">Back</a></body></html>"#
        }
        "page3.html" => {
            r#"<a href="/dl/d.zip?size=1K&seed=4">D</a><a href="/site/missing.html">x</a>"#
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], body).into_response()
}

async fn proxied_handler(State(state): State<AppState>) -> String {
    state.get(PROXIED).to_string()
}

const PROXIED: &str = "\0proxied";

/// Count requests that arrived in absolute form (through a proxy).
async fn count_proxied(
    State(state): State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if req.uri().authority().is_some() {
        state.hit(PROXIED);
    }
    next.run(req).await
}

async fn static_handler(State(state): State<AppState>, Path(path): Path<String>) -> Response {
    let Some(root) = &state.static_root else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if path.split('/').any(|c| c == "..") {
        return StatusCode::FORBIDDEN.into_response();
    }
    match tokio::fs::read(root.join(&path)).await {
        Ok(b) => b.into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

pub fn router() -> Router {
    router_with(AppState::default())
}

fn router_with(state: AppState) -> Router {
    Router::new()
        .route("/hls/master.m3u8", get(media::master))
        .route("/dash/manifest.mpd", get(media::dash))
        .route("/hls/key.bin", get(media::key))
        .route("/hls/{track}/index.m3u8", get(media::media))
        .route("/hls/{track}/init.mp4", get(media::init))
        .route("/hls/{track}/all.bin", get(media::all))
        .route("/hls/{track}/seg/{i}", get(media::segment))
        .route("/static/{*path}", get(static_handler))
        .route("/stats", get(stats_handler))
        .route("/stats/concurrent", get(concurrent_handler))
        .route("/file", get(file_handler).head(file_handler))
        .route("/dl/{*name}", get(file_handler).head(file_handler))
        .route("/site/{page}", get(site_handler))
        .route(
            "/redirect/{n}/{*rest}",
            get(redirect_handler).head(redirect_handler),
        )
        .route("/stats/proxied", get(proxied_handler))
        .route("/health", get(|| async { "ok" }))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            count_proxied,
        ))
        .with_state(state)
}

/// A running test server.
pub struct TestServer {
    pub addr: SocketAddr,
    handle: JoinHandle<()>,
}

impl TestServer {
    /// Bind to `addr` (use port 0 for a random free port) and serve in the
    /// background.
    pub async fn spawn(addr: SocketAddr) -> std::io::Result<Self> {
        Self::spawn_with(addr, AppState::default()).await
    }

    /// Also serve files from `dir` under `/static/`.
    pub async fn spawn_local_with_static(dir: std::path::PathBuf) -> std::io::Result<Self> {
        let state = AppState {
            static_root: Some(Arc::new(dir)),
            ..AppState::default()
        };
        Self::spawn_with(SocketAddr::from(([127, 0, 0, 1], 0)), state).await
    }

    async fn spawn_with(addr: SocketAddr, state: AppState) -> std::io::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        let addr = listener.local_addr()?;
        let handle = tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, router_with(state)).await {
                tracing::error!("testserver stopped: {e}");
            }
        });
        Ok(Self { addr, handle })
    }

    /// Spawn on `127.0.0.1` with a random port.
    pub async fn spawn_local() -> std::io::Result<Self> {
        Self::spawn(SocketAddr::from(([127, 0, 0, 1], 0))).await
    }

    /// Base URL, e.g. `http://127.0.0.1:12345`.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(parse_size("1024"), Some(1024));
        assert_eq!(parse_size("64K"), Some(64 * 1024));
        assert_eq!(parse_size("10M"), Some(10 << 20));
        assert_eq!(parse_size("1MiB"), Some(1 << 20));
        assert_eq!(parse_size("2GB"), Some(2 << 30));
        assert_eq!(parse_size("x"), None);
        assert_eq!(parse_size(""), None);
    }

    #[test]
    fn ranges() {
        use RangeReq::*;
        assert_eq!(
            parse_range("bytes=0-99", 1000),
            Partial { start: 0, end: 99 }
        );
        assert_eq!(
            parse_range("bytes=900-", 1000),
            Partial {
                start: 900,
                end: 999
            }
        );
        assert_eq!(
            parse_range("bytes=-100", 1000),
            Partial {
                start: 900,
                end: 999
            }
        );
        assert_eq!(
            parse_range("bytes=990-5000", 1000),
            Partial {
                start: 990,
                end: 999
            }
        );
        assert_eq!(parse_range("bytes=1000-", 1000), Unsatisfiable);
        assert_eq!(parse_range("bytes=5-3", 1000), Unsatisfiable);
        assert_eq!(parse_range("bytes=0-1,5-6", 1000), Full);
        assert_eq!(parse_range("items=0-1", 1000), Full);
    }
}
