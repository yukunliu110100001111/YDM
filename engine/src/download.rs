//! The download itself: target selection, segmented (multi-connection)
//! download with positioned writes and dynamic splitting, single-stream
//! fallback, retries, slow-connection handling, per-host limits, speed
//! limits and saved state for resume (SPEC §3).

use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io,
    os::unix::fs::FileExt,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::Duration,
};

use futures_util::StreamExt;
use reqwest::{
    Client, Response, StatusCode, Url,
    header::{self, HeaderMap, HeaderName, HeaderValue},
};
use tokio::task::JoinSet;

use crate::{
    CancelToken, Error, Result,
    auth::{self, Authorizer, Credentials},
    checksum::Checksum,
    filename::{self, part_path},
    limit::{HostLimiter, HostSlot, RateLimiter},
    probe::{self, RemoteInfo, parse_content_range},
    progress::{Progress, Segment, SegmentState, plan_segments},
    proxy::ProxySettings,
    retry::RetryPolicy,
    state::{STATE_VERSION, SavedState},
    store::{FileStore, StateStore},
    targets::{TargetCheck, TargetGuard, Targets},
};

/// Data is buffered per connection up to this size before a positioned write.
pub(crate) const WRITE_BUF: usize = 256 * 1024;

/// Flush buffered data at least this often so progress stays live on slow
/// connections.
pub(crate) const FLUSH_INTERVAL: Duration = Duration::from_millis(200);

/// Slow connections are only reconnected if this much is left in their range.
const SLOW_MIN_REMAINING: u64 = 512 * 1024;

/// How often progress is persisted (SPEC §3.3: at least once per second).
const SAVE_INTERVAL: Duration = Duration::from_secs(1);

/// Engine-wide settings.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub user_agent: String,
    pub connect_timeout: Duration,
    /// Maximum time without receiving any data on a connection.
    pub read_timeout: Duration,
    /// Maximum simultaneous connections to one host, across all downloads.
    pub max_connections_per_host: usize,
    /// Global speed limit in bytes/s (0 = unlimited). Adjustable later via
    /// [`Engine::global_limit`].
    pub global_rate_limit: u64,
    pub slow: SlowPolicy,
    /// System proxy (default), no proxy or a manual HTTP/HTTPS/SOCKS5 proxy.
    /// Changeable later via [`Engine::set_proxy`].
    pub proxy: ProxySettings,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            user_agent: format!("YDM/{}", crate::VERSION),
            connect_timeout: Duration::from_secs(15),
            read_timeout: Duration::from_secs(30),
            max_connections_per_host: 16,
            global_rate_limit: 0,
            slow: SlowPolicy::default(),
            proxy: ProxySettings::default(),
        }
    }
}

/// Slow-connection detection (SPEC §3.2).
#[derive(Debug, Clone, PartialEq)]
pub struct SlowPolicy {
    /// A connection is "slow" when its speed is below this fraction of the
    /// average of all active connections.
    pub ratio: f64,
    /// ... for this many consecutive seconds; then it is reconnected.
    pub seconds: u32,
}

impl Default for SlowPolicy {
    fn default() -> Self {
        Self {
            ratio: 0.3,
            seconds: 5,
        }
    }
}

/// Where to save the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// Save into this directory under the server-provided name; on a name
    /// conflict append ` (1)`, ` (2)`, ...
    Dir(PathBuf),
    /// Save into `dir` under `name` (e.g. chosen by the user); on a name
    /// conflict append ` (1)`, ` (2)`, ... like [`Output::Dir`].
    Named { dir: PathBuf, name: String },
    /// Save to exactly this path (overwrites an existing file).
    File(PathBuf),
}

/// One download job.
#[derive(Debug, Clone)]
pub struct DownloadRequest {
    pub url: String,
    pub output: Output,
    /// Parallel connections (1–32, SPEC §3.2). Default 8.
    pub connections: usize,
    /// Initial segments are at least this big. Default 1 MiB.
    pub min_segment: u64,
    /// An idle connection splits another segment only if more than this is
    /// left in it. Default 1 MiB.
    pub min_split: u64,
    /// Extra request headers (Cookie, Referer, User-Agent, ...).
    pub headers: Vec<(String, String)>,
    pub retry: RetryPolicy,
    /// Ignore any saved state and start from scratch.
    pub restart: bool,
    /// Per-download speed limit; shared so it can be changed while running.
    pub rate_limit: Option<Arc<RateLimiter>>,
    /// User name and password for HTTP Basic/Digest or FTP. Credentials in
    /// the URL (`http://user:pass@host/`) are used when this is `None`.
    pub auth: Option<Credentials>,
    /// Verify the finished file against this MD5 / SHA-256.
    pub checksum: Option<Checksum>,
    /// Destinations used by downloads that are not running (e.g. paused
    /// tasks); never picked for this download.
    pub target_check: Option<Arc<dyn TargetCheck>>,
}

impl DownloadRequest {
    pub fn new(url: impl Into<String>, output: Output) -> Self {
        Self {
            url: url.into(),
            output,
            connections: 8,
            min_segment: 1 << 20,
            min_split: 1 << 20,
            headers: Vec::new(),
            retry: RetryPolicy::default(),
            restart: false,
            rate_limit: None,
            auth: None,
            checksum: None,
            target_check: None,
        }
    }
}

/// A finished download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completed {
    pub path: PathBuf,
    pub size: u64,
    /// Bytes that were already on disk from an earlier run.
    pub resumed_from: u64,
    /// Whether the server supported ranges (multi-connection + resume).
    pub resumable: bool,
    /// Number of connections used.
    pub connections: usize,
}

/// Information reported once the target file is known (before any data
/// is transferred).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    pub info: RemoteInfo,
    pub target: PathBuf,
    pub resumed_from: u64,
}

/// The download engine. Cheap to clone; share one per application so that
/// per-host limits and the global speed limit apply to all downloads.
#[derive(Debug, Clone)]
pub struct Engine {
    client: Arc<RwLock<Client>>,
    config: Arc<RwLock<EngineConfig>>,
    pub(crate) hosts: Arc<HostLimiter>,
    pub(crate) global: Arc<RateLimiter>,
    pub(crate) slow: SlowPolicy,
    /// Destinations of running downloads.
    pub(crate) targets: Arc<Targets>,
}

pub const MAX_CONNECTIONS: usize = 32;

/// Callback invoked once the target is known.
pub type OnStarted = Box<dyn FnOnce(&Started) + Send>;

impl Engine {
    pub fn new(config: EngineConfig) -> Result<Self> {
        let client = build_client(&config)?;
        Ok(Self {
            client: Arc::new(RwLock::new(client)),
            hosts: HostLimiter::new(config.max_connections_per_host),
            global: RateLimiter::new(config.global_rate_limit),
            slow: config.slow.clone(),
            targets: Arc::default(),
            config: Arc::new(RwLock::new(config)),
        })
    }

    /// The shared HTTP client (cheap to clone).
    pub(crate) fn client(&self) -> Client {
        match self.client.read() {
            Ok(c) => c.clone(),
            Err(p) => p.into_inner().clone(),
        }
    }

    /// Change the proxy. Downloads started afterwards use it; running
    /// downloads keep their connections until they reconnect.
    pub fn set_proxy(&self, proxy: ProxySettings) -> Result<()> {
        let mut cfg = match self.config.read() {
            Ok(c) => c.clone(),
            Err(p) => p.into_inner().clone(),
        };
        if cfg.proxy == proxy {
            return Ok(());
        }
        cfg.proxy = proxy;
        let client = build_client(&cfg)?;
        if let Ok(mut c) = self.client.write() {
            *c = client;
        }
        if let Ok(mut c) = self.config.write() {
            *c = cfg;
        }
        tracing::info!("proxy settings changed");
        Ok(())
    }

    /// The current proxy settings.
    pub fn proxy(&self) -> ProxySettings {
        match self.config.read() {
            Ok(c) => c.proxy.clone(),
            Err(p) => p.into_inner().proxy.clone(),
        }
    }

    /// The global speed limiter; call `set_rate` on it to change the limit
    /// immediately for all running downloads.
    pub fn global_limit(&self) -> &Arc<RateLimiter> {
        &self.global
    }

    /// Per-host connection limits.
    pub fn host_limits(&self) -> &Arc<HostLimiter> {
        &self.hosts
    }

    /// Probe a URL without downloading it.
    pub async fn probe(&self, url: &str, headers: &[(String, String)]) -> Result<RemoteInfo> {
        self.probe_auth(url, headers, None).await
    }

    /// Probe with optional credentials (also taken from the URL).
    pub async fn probe_auth(
        &self,
        url: &str,
        headers: &[(String, String)],
        creds: Option<Credentials>,
    ) -> Result<RemoteInfo> {
        let url = parse_any_url(url)?;
        if url.scheme() == "ftp" {
            return crate::ftp::probe(&url, creds).await;
        }
        let (url, auth) = split_auth(url, creds);
        let headers = header_map(headers)?;
        let cancel = CancelToken::new();
        if let Some(a) = &auth {
            self.authenticate(&url, &headers, a, &cancel).await?;
        }
        probe::probe(&self.client(), &url, &headers, auth.as_deref()).await
    }

    /// Learn the server's authentication scheme with one unauthenticated
    /// request.
    async fn authenticate(
        &self,
        url: &Url,
        headers: &HeaderMap,
        auth: &Authorizer,
        cancel: &CancelToken,
    ) -> Result<()> {
        let rb = self
            .client()
            .get(url.clone())
            .headers(headers.clone())
            .header(header::RANGE, "bytes=0-0");
        let resp = tokio::select! {
            r = rb.send() => r?,
            _ = cancel.cancelled() => return Err(Error::Cancelled),
        };
        if resp.status() == StatusCode::UNAUTHORIZED && !auth.challenge(resp.headers()) {
            // Unknown scheme: Basic is the only thing left to try.
            auth.assume_basic();
        }
        Ok(())
    }

    async fn probe_with_retry(
        &self,
        url: &Url,
        headers: &HeaderMap,
        auth: Option<&Authorizer>,
        retry: &RetryPolicy,
        cancel: &CancelToken,
    ) -> Result<RemoteInfo> {
        let mut attempt = 0;
        let mut authed = false;
        loop {
            let client = self.client();
            let res = tokio::select! {
                r = async {
                    if let (Some(a), false) = (auth, authed) {
                        self.authenticate(url, headers, a, cancel).await?;
                        authed = true;
                    }
                    probe::probe(&client, url, headers, auth).await
                } => r,
                _ = cancel.cancelled() => return Err(Error::Cancelled),
            };
            match res {
                Err(e) if e.is_retryable() && attempt < retry.max_retries => {
                    attempt += 1;
                    let delay = retry.delay(attempt);
                    tracing::warn!(error = %e, attempt, ?delay, "retrying probe");
                    tokio::select! {
                        _ = tokio::time::sleep(delay) => {}
                        _ = cancel.cancelled() => return Err(Error::Cancelled),
                    }
                }
                other => return other,
            }
        }
    }

    /// Download (or resume) `req`, keeping resume state in a `.ydm` file next
    /// to the target. Returns [`Error::Cancelled`] after `cancel` fires; the
    /// state is saved and the same request resumes later.
    pub async fn download(
        &self,
        req: DownloadRequest,
        progress: Arc<Progress>,
        cancel: CancelToken,
    ) -> Result<Completed> {
        self.download_with(req, progress, cancel, Arc::new(FileStore), None)
            .await
    }

    /// Like [`download`](Self::download) with a custom state store and an
    /// optional callback once the target file is known.
    pub async fn download_with(
        &self,
        req: DownloadRequest,
        progress: Arc<Progress>,
        cancel: CancelToken,
        store: Arc<dyn StateStore>,
        on_started: Option<OnStarted>,
    ) -> Result<Completed> {
        let url = parse_any_url(&req.url)?;
        let checksum = req.checksum.clone();
        let done = if url.scheme() == "ftp" {
            crate::ftp::download(self, &req, url, progress, cancel, store, on_started).await?
        } else {
            self.download_http(req, url, progress, cancel, store, on_started)
                .await?
        };
        if let Some(c) = &checksum {
            tracing::info!(path = %done.path.display(), algo = c.algo.name(), "verifying checksum");
            crate::checksum::verify_async(&done.path, c).await?;
        }
        Ok(done)
    }

    async fn download_http(
        &self,
        req: DownloadRequest,
        url: Url,
        progress: Arc<Progress>,
        cancel: CancelToken,
        store: Arc<dyn StateStore>,
        on_started: Option<OnStarted>,
    ) -> Result<Completed> {
        let (url, auth) = split_auth(url, req.auth.clone());
        let headers = header_map(&req.headers)?;
        let connections = req.connections.clamp(1, MAX_CONNECTIONS);

        let info = self
            .probe_with_retry(&url, &headers, auth.as_deref(), &req.retry, &cancel)
            .await?;
        tracing::info!(
            url = %info.final_url, size = ?info.size, ranges = info.accepts_ranges,
            name = %info.filename, "probed"
        );
        progress.set_total(info.size);

        // Held until the download ends: no other download may use the file.
        let (target, saved, _claim) = resolve_target(&req, &info, store.as_ref(), &self.targets)?;
        tracing::info!(target = %target.display(), resume = saved.is_some(), "target");

        let host = self
            .hosts
            .slot(info.final_url.host_str().unwrap_or_default());
        let mut limiters = vec![self.global.clone()];
        if let Some(l) = &req.rate_limit {
            limiters.push(l.clone());
        }
        let ctx = Ctx {
            client: self.client(),
            url: info.final_url.clone(),
            headers,
            auth,
            ftp: None,
            retry: req.retry.clone(),
            progress,
            cancel,
            host,
            limiters,
            store,
            slow: self.slow.clone(),
            min_split: req.min_split.max(64 * 1024),
            targets: self.targets.clone(),
            target_check: req.target_check.clone(),
        };

        if info.size == Some(0) {
            if let Some(cb) = on_started {
                cb(&Started {
                    info: info.clone(),
                    target: target.clone(),
                    resumed_from: 0,
                });
            }
            File::create(&target)?;
            ctx.store.clear(&target)?;
            return Ok(Completed {
                path: target,
                size: 0,
                resumed_from: 0,
                resumable: info.accepts_ranges,
                connections: 0,
            });
        }

        match info.size {
            Some(size) if info.accepts_ranges => {
                segmented(
                    ctx,
                    &req,
                    &info,
                    size,
                    connections,
                    target,
                    saved,
                    on_started,
                )
                .await
            }
            _ => single_stream(ctx, &info, target, &req.output, on_started).await,
        }
    }
}

fn build_client(config: &EngineConfig) -> Result<Client> {
    let b = Client::builder()
        // One TCP connection per segment: HTTP/2 would multiplex all
        // segments over one connection and defeat per-connection limits.
        .http1_only()
        .user_agent(config.user_agent.clone())
        .connect_timeout(config.connect_timeout)
        .read_timeout(config.read_timeout);
    config.proxy.apply(b)?.build().map_err(Error::Network)
}

/// Move credentials out of the URL (or use `creds`) into an authorizer.
fn split_auth(url: Url, creds: Option<Credentials>) -> (Url, Option<Arc<Authorizer>>) {
    let from_url = Credentials::from_url(&url);
    let url = if from_url.is_some() {
        auth::strip_credentials(&url)
    } else {
        url
    };
    let auth = creds.or(from_url).map(|c| Arc::new(Authorizer::new(c)));
    (url, auth)
}

/// Parse an http(s) or ftp URL.
pub(crate) fn parse_any_url(s: &str) -> Result<Url> {
    let url = Url::parse(s.trim()).map_err(|e| Error::InvalidUrl(format!("{s}: {e}")))?;
    match url.scheme() {
        "http" | "https" | "ftp" => Ok(url),
        other => Err(Error::InvalidUrl(format!("unsupported scheme {other}"))),
    }
}

pub(crate) fn parse_url(s: &str) -> Result<Url> {
    let url = Url::parse(s).map_err(|e| Error::InvalidUrl(format!("{s}: {e}")))?;
    match url.scheme() {
        "http" | "https" => Ok(url),
        other => Err(Error::InvalidUrl(format!("unsupported scheme {other}"))),
    }
}

pub(crate) fn header_map(headers: &[(String, String)]) -> Result<HeaderMap> {
    let mut map = HeaderMap::new();
    for (k, v) in headers {
        let name = HeaderName::from_bytes(k.trim().as_bytes())
            .map_err(|_| Error::InvalidHeader(k.clone()))?;
        let value = HeaderValue::from_str(v.trim())
            .map_err(|_| Error::InvalidHeader(format!("{k}: {v}")))?;
        map.append(name, value);
    }
    Ok(map)
}

pub(crate) fn remove_if_exists(p: &Path) -> Result<()> {
    match fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn load_state_lenient(store: &dyn StateStore, target: &Path) -> Option<SavedState> {
    match store.load(target) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "ignoring unreadable saved state");
            None
        }
    }
}

/// Directory and base file name for the numbered-name outputs.
fn numbered_base<'a>(output: &'a Output, info: &'a RemoteInfo) -> Option<(&'a Path, String)> {
    match output {
        Output::Dir(dir) => Some((dir, info.filename.clone())),
        Output::Named { dir, name } => Some((dir, filename::sanitize(name))),
        Output::File(_) => None,
    }
}

/// Pick the final path and any saved state to resume from, and claim the
/// path so that no other download writes to it while this one runs.
pub(crate) fn resolve_target(
    req: &DownloadRequest,
    info: &RemoteInfo,
    store: &dyn StateStore,
    targets: &Arc<Targets>,
) -> Result<(PathBuf, Option<SavedState>, TargetGuard)> {
    let check = req.target_check.as_deref();
    let Some((dir, name)) = numbered_base(&req.output, info) else {
        let Output::File(path) = &req.output else {
            return Err(Error::State("unexpected output".into()));
        };
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            fs::create_dir_all(dir)?;
        }
        let guard = targets.claim(path, check)?;
        if req.restart {
            store.clear(path)?;
            remove_if_exists(&part_path(path))?;
            return Ok((path.clone(), None, guard));
        }
        return Ok((path.clone(), load_state_lenient(store, path), guard));
    };
    fs::create_dir_all(dir)?;
    let candidates = (0..10_000).map(|n| dir.join(filename::numbered(&name, n)));
    let (path, saved, guard) = targets.claim_first(candidates, check, |cand| {
        let saved = store.load(cand);
        if let Ok(Some(s)) = &saved {
            if s.url == req.url {
                if req.restart {
                    store.clear(cand)?;
                    remove_if_exists(&part_path(cand))?;
                    return Ok(Some(None));
                }
                return Ok(Some(saved.ok().flatten()));
            }
        }
        let state_free = matches!(saved, Ok(None));
        let free = state_free && !cand.exists() && !part_path(cand).exists();
        Ok(free.then_some(None))
    })?;
    Ok((path, saved, guard))
}

/// Shared per-download context for the connection workers.
pub(crate) struct Ctx {
    pub(crate) client: Client,
    pub(crate) url: Url,
    pub(crate) headers: HeaderMap,
    pub(crate) auth: Option<Arc<Authorizer>>,
    /// Set for `ftp://` downloads: segments are fetched over FTP.
    pub(crate) ftp: Option<Arc<crate::ftp::FtpTarget>>,
    pub(crate) retry: RetryPolicy,
    pub(crate) progress: Arc<Progress>,
    pub(crate) cancel: CancelToken,
    pub(crate) host: Arc<HostSlot>,
    pub(crate) limiters: Vec<Arc<RateLimiter>>,
    pub(crate) store: Arc<dyn StateStore>,
    pub(crate) slow: SlowPolicy,
    pub(crate) min_split: u64,
    pub(crate) targets: Arc<Targets>,
    pub(crate) target_check: Option<Arc<dyn TargetCheck>>,
}

/// Check that saved state still describes the remote file.
fn check_resume(saved: &SavedState, info: &RemoteInfo, size: u64, part: &Path) -> Result<bool> {
    if saved.size != size {
        return Err(Error::RemoteChanged);
    }
    let differs =
        |a: &Option<String>, b: &Option<String>| matches!((a, b), (Some(a), Some(b)) if a != b);
    if differs(&saved.etag, &info.etag) {
        return Err(Error::RemoteChanged);
    }
    if saved.etag.is_none() && differs(&saved.last_modified, &info.last_modified) {
        return Err(Error::RemoteChanged);
    }
    // The data file must still be there with the right length.
    match fs::metadata(part) {
        Ok(m) if m.len() == size => Ok(true),
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// Map local I/O errors to clearer messages where we can.
pub(crate) fn io_context(e: io::Error, what: &Path) -> Error {
    let msg = match e.kind() {
        io::ErrorKind::StorageFull => format!("disk full while writing {}", what.display()),
        io::ErrorKind::PermissionDenied => {
            format!("no permission to write {}", what.display())
        }
        io::ErrorKind::ReadOnlyFilesystem => {
            format!("read-only file system: {}", what.display())
        }
        _ => return Error::Io(e),
    };
    Error::Io(io::Error::new(e.kind(), msg))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn segmented(
    ctx: Ctx,
    req: &DownloadRequest,
    info: &RemoteInfo,
    size: u64,
    connections: usize,
    target: PathBuf,
    saved: Option<SavedState>,
    on_started: Option<OnStarted>,
) -> Result<Completed> {
    let part = part_path(&target);

    let resume = match &saved {
        Some(s) => check_resume(s, info, size, &part)?,
        None => false,
    };
    let (seg_states, etag, last_modified) = match (resume, saved) {
        (true, Some(s)) => (s.segments, s.etag, s.last_modified),
        _ => (
            plan_segments(size, connections, req.min_segment),
            info.etag.clone(),
            info.last_modified.clone(),
        ),
    };
    let resumed_from: u64 = seg_states.iter().map(SegmentState::downloaded).sum();
    if resume {
        tracing::info!(resumed_from, "resuming");
    }
    if let Some(cb) = on_started {
        cb(&Started {
            info: info.clone(),
            target: target.clone(),
            resumed_from,
        });
    }

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(!resume)
        .open(&part)
        .map_err(|e| io_context(e, &part))?;
    if !resume {
        // Preallocate: every connection writes at its own offset.
        file.set_len(size).map_err(|e| io_context(e, &part))?;
    }
    let file = Arc::new(file);

    let segments: Vec<Arc<Segment>> = seg_states
        .iter()
        .map(|s| Arc::new(Segment::new(s.start, s.pos, s.end)))
        .collect();
    ctx.progress.set_segments(segments);

    // Prefer a strong ETag as the If-Range validator, else Last-Modified.
    let validator = etag
        .clone()
        .filter(|e| !e.starts_with("W/"))
        .or(last_modified.clone());

    let base_state = SavedState {
        version: STATE_VERSION,
        url: req.url.clone(),
        size,
        etag,
        last_modified,
        segments: Vec::new(),
    };
    let snapshot_state = {
        let progress = ctx.progress.clone();
        let base = base_state.clone();
        move || SavedState {
            segments: progress.snapshot().segments,
            ..base.clone()
        }
    };
    ctx.store.save(&target, &snapshot_state())?;

    let ctx = Arc::new(ctx);
    let mut set = JoinSet::new();
    for _ in 0..connections {
        let (ctx, file, validator) = (ctx.clone(), file.clone(), validator.clone());
        set.spawn(async move { worker(&ctx, &file, validator.as_deref()).await });
    }

    // Persist progress periodically and watch for slow connections.
    // Stopped with a signal rather than `abort()`: aborting would not stop a
    // save already running on the blocking pool, which could then recreate
    // the state file after the download has finished and cleared it.
    let (stop_saver, mut saver_stopped) = tokio::sync::oneshot::channel::<()>();
    let saver = {
        let (ctx, file, target, snapshot_state) = (
            ctx.clone(),
            file.clone(),
            target.clone(),
            snapshot_state.clone(),
        );
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(SAVE_INTERVAL);
            tick.tick().await;
            let mut slow = SlowDetector::default();
            loop {
                tokio::select! {
                    _ = tick.tick() => {}
                    _ = &mut saver_stopped => break,
                }
                slow.tick(&ctx);
                let (file, target, st, store) = (
                    file.clone(),
                    target.clone(),
                    snapshot_state(),
                    ctx.store.clone(),
                );
                let res = tokio::task::spawn_blocking(move || -> Result<()> {
                    // Data first, then the state that refers to it.
                    file.sync_data()?;
                    store.save(&target, &st)
                })
                .await;
                if let Ok(Err(e)) = res {
                    tracing::warn!(error = %e, "failed to save progress");
                }
            }
        })
    };

    let mut first_err: Option<Error> = None;
    let mut used = 0;
    while let Some(res) = set.join_next().await {
        let err = match res {
            Ok(Ok(worked)) => {
                used += usize::from(worked);
                continue;
            }
            Ok(Err(e)) => e,
            Err(e) if e.is_cancelled() => continue,
            Err(e) => Error::State(format!("worker panicked: {e}")),
        };
        // Keep the most informative error: a real failure beats Cancelled.
        if first_err
            .as_ref()
            .is_none_or(|f| matches!(f, Error::Cancelled))
        {
            if !matches!(err, Error::Cancelled) {
                tracing::error!(error = %err, "connection failed, stopping download");
            }
            first_err = Some(err);
        }
        set.abort_all();
    }
    let _ = stop_saver.send(());
    let _ = saver.await;

    let finish_state = snapshot_state();
    if let Some(e) = first_err {
        let (f, store, t) = (file.clone(), ctx.store.clone(), target.clone());
        tokio::task::spawn_blocking(move || -> Result<()> {
            f.sync_data()?;
            store.save(&t, &finish_state)
        })
        .await
        .map_err(|e| Error::State(e.to_string()))??;
        return Err(e);
    }

    if finish_state.downloaded() != size {
        return Err(Error::SizeMismatch {
            expected: size,
            actual: finish_state.downloaded(),
        });
    }
    let f = file.clone();
    tokio::task::spawn_blocking(move || f.sync_all())
        .await
        .map_err(|e| Error::State(e.to_string()))??;
    let actual = fs::metadata(&part)?.len();
    if actual != size {
        return Err(Error::SizeMismatch {
            expected: size,
            actual,
        });
    }
    drop(file);
    let path = finalize(&ctx, &part, &target, &req.output, info)?;
    ctx.store.clear(&target)?;
    Ok(Completed {
        path,
        size,
        resumed_from,
        resumable: true,
        connections: used.max(1),
    })
}

/// Tracks per-segment speed between saver ticks (1 s apart).
#[derive(Default)]
struct SlowDetector {
    /// segment start → (pos at last tick, consecutive slow ticks)
    seen: HashMap<u64, (u64, u32)>,
    /// Best per-connection speed seen recently (decays 10% per tick), so a
    /// slow connection is still noticed after the fast ones have finished.
    peak: f64,
}

impl SlowDetector {
    fn tick(&mut self, ctx: &Ctx) {
        let active: Vec<Arc<Segment>> = ctx
            .progress
            .segments()
            .into_iter()
            .filter(|s| s.is_claimed() && !s.is_done())
            .collect();
        let mut deltas = Vec::with_capacity(active.len());
        for s in &active {
            let pos = s.pos();
            let entry = self.seen.entry(s.start).or_insert((pos, 0));
            deltas.push(pos.saturating_sub(entry.0));
            entry.0 = pos;
        }
        let max = deltas.iter().copied().max().unwrap_or(0) as f64;
        self.peak = (self.peak * 0.9).max(max);
        if active.is_empty() {
            return;
        }
        let avg = deltas.iter().sum::<u64>() as f64 / deltas.len() as f64;
        // Compare against the active average and the recent peak; with a
        // single connection that has always been slow nothing triggers.
        let reference = avg.max(self.peak);
        if reference <= 0.0 {
            return;
        }
        for (s, d) in active.iter().zip(deltas) {
            let Some(entry) = self.seen.get_mut(&s.start) else {
                continue;
            };
            if (d as f64) < reference * ctx.slow.ratio {
                entry.1 += 1;
            } else {
                entry.1 = 0;
            }
            // Not worth reconnecting for the last few hundred KiB.
            if entry.1 >= ctx.slow.seconds && s.remaining() > SLOW_MIN_REMAINING {
                tracing::info!(
                    start = s.start,
                    speed = d,
                    avg,
                    "slow connection, reconnecting"
                );
                s.request_restart();
                entry.1 = 0;
            }
        }
    }
}

/// Rename `.part` to the final name. With a numbered-name output, if the name
/// was taken meanwhile, pick the next free numbered name (never replace a
/// file).
fn finalize(
    ctx: &Ctx,
    part: &Path,
    target: &Path,
    output: &Output,
    info: &RemoteInfo,
) -> Result<PathBuf> {
    let Some((dir, name)) = numbered_base(output, info) else {
        fs::rename(part, target)?;
        return Ok(target.to_path_buf());
    };
    // Choose and rename under the lock so that no download starting right
    // now can pick the same name.
    let running = ctx.targets.lock();
    let check = ctx.target_check.as_deref();
    let taken = |p: &Path| {
        p.exists()
            || (p != target
                && (part_path(p).exists()
                    || running.contains(p)
                    || check.is_some_and(|c| c.is_taken(p))))
    };
    let mut dest = target.to_path_buf();
    let mut n = 1;
    while taken(&dest) {
        dest = dir.join(filename::numbered(&name, n));
        n += 1;
    }
    fs::rename(part, &dest)?;
    Ok(dest)
}

/// One connection: keep taking work (own segment, then splits of others)
/// until nothing is left. Returns whether it downloaded anything.
async fn worker(ctx: &Ctx, file: &Arc<File>, validator: Option<&str>) -> Result<bool> {
    let mut worked = false;
    while let Some(seg) = ctx.progress.claim_work(ctx.min_split) {
        worked = true;
        let res = run_segment(ctx, &seg, file, validator).await;
        seg.release();
        res?;
    }
    Ok(worked)
}

/// Download one segment to completion, retrying retryable errors.
async fn run_segment(
    ctx: &Ctx,
    seg: &Segment,
    file: &Arc<File>,
    validator: Option<&str>,
) -> Result<()> {
    let mut attempt = 0u32;
    loop {
        if seg.is_done() {
            return Ok(());
        }
        if ctx.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let before = seg.pos();
        let res = match &ctx.ftp {
            Some(t) => crate::ftp::fetch_range(ctx, t, seg, file).await,
            None => fetch_range(ctx, seg, file, validator).await,
        };
        let err = match res {
            Ok(()) => continue,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            // Deliberate reconnect of a slow connection: no back-off.
            Err(Error::SlowConnection) => continue,
            Err(e) => e,
        };
        if seg.pos() > before {
            attempt = 0;
        }
        if !err.is_retryable() || attempt >= ctx.retry.max_retries {
            return Err(err);
        }
        attempt += 1;
        let delay = ctx.retry.delay(attempt);
        tracing::warn!(error = %err, attempt, ?delay, start = seg.start, pos = seg.pos(), "retrying segment");
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
        }
    }
}

/// Decrements the active-connection counter when dropped.
pub(crate) struct ActiveGuard<'a>(&'a Progress);

impl<'a> ActiveGuard<'a> {
    pub(crate) fn new(p: &'a Progress) -> Self {
        p.connection_started();
        Self(p)
    }
}

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.0.connection_finished();
    }
}

/// Write `buf` at `offset` on a blocking thread.
pub(crate) async fn write_at(file: &Arc<File>, buf: Vec<u8>, offset: u64) -> Result<()> {
    let file = file.clone();
    tokio::task::spawn_blocking(move || file.write_all_at(&buf, offset))
        .await
        .map_err(|e| Error::State(format!("write task failed: {e}")))?
        .map_err(|e| io_context(e, Path::new("the download file")))?;
    Ok(())
}

pub(crate) fn retry_after(resp: &Response) -> Option<Duration> {
    resp.headers()
        .get(header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

/// Apply all speed limits to `n` bytes.
pub(crate) async fn throttle(ctx: &Ctx, n: usize) {
    for l in &ctx.limiters {
        l.acquire(n).await;
    }
}

/// One HTTP request for the remaining part of `seg`.
// `flush!` resets `last_flush` also right before returning.
#[allow(unused_assignments)]
async fn fetch_range(
    ctx: &Ctx,
    seg: &Segment,
    file: &Arc<File>,
    validator: Option<&str>,
) -> Result<()> {
    let _permit = tokio::select! {
        p = ctx.host.acquire() => p,
        _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
    };
    let pos = seg.pos();
    let end = seg.end();
    if pos >= end {
        return Ok(());
    }
    let rb = ctx.client.get(ctx.url.clone()).headers(ctx.headers.clone());
    let mut rb = auth::apply(ctx.auth.as_deref(), rb, "GET", &ctx.url)
        .header(header::RANGE, format!("bytes={pos}-{}", end - 1));
    if let Some(v) = validator {
        rb = rb.header(header::IF_RANGE, v);
    }
    let resp = tokio::select! {
        r = rb.send() => match r {
            Ok(r) => r,
            Err(e) => {
                if e.is_connect() {
                    ctx.host.throttle(None);
                }
                return Err(e.into());
            }
        },
        _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
    };

    match resp.status() {
        StatusCode::PARTIAL_CONTENT => {
            let start = resp
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range)
                .map(|(s, _, _)| s);
            if start != Some(pos) {
                return Err(Error::InvalidResponse(format!(
                    "asked for range starting at {pos}, got {start:?}"
                )));
            }
        }
        StatusCode::OK if validator.is_some() => return Err(Error::RemoteChanged),
        StatusCode::OK => return Err(Error::RangeIgnored),
        s => {
            if s == StatusCode::TOO_MANY_REQUESTS || s == StatusCode::SERVICE_UNAVAILABLE {
                ctx.host.throttle(retry_after(&resp));
            }
            return Err(Error::Http {
                status: s.as_u16(),
                url: resp.url().to_string(),
            });
        }
    }

    let _active = ActiveGuard::new(&ctx.progress);
    let mut stream = resp.bytes_stream();
    let mut buf: Vec<u8> = Vec::with_capacity(WRITE_BUF);
    let mut write_pos = pos;
    let mut last_flush = tokio::time::Instant::now();

    // Write the buffer, clipped to the segment's *current* end (it may have
    // been shortened by a split), then publish the new position.
    macro_rules! flush {
        () => {{
            let limit = seg.end().saturating_sub(write_pos) as usize;
            buf.truncate(limit);
            if !buf.is_empty() {
                let n = buf.len() as u64;
                let data = std::mem::replace(&mut buf, Vec::with_capacity(WRITE_BUF));
                write_at(file, data, write_pos).await?;
                write_pos += n;
                seg.set_pos(write_pos);
            }
            last_flush = tokio::time::Instant::now();
        }};
    }

    loop {
        let next = tokio::select! {
            n = stream.next() => n,
            _ = ctx.cancel.cancelled() => {
                flush!();
                return Err(Error::Cancelled);
            }
        };
        match next {
            Some(Ok(chunk)) => {
                throttle(ctx, chunk.len()).await;
                buf.extend_from_slice(&chunk);
                let reached_end = write_pos + buf.len() as u64 >= seg.end();
                if buf.len() >= WRITE_BUF || reached_end || last_flush.elapsed() >= FLUSH_INTERVAL {
                    flush!();
                }
                if write_pos >= seg.end() {
                    // Done (or the range was shortened by a split).
                    ctx.host.success();
                    return Ok(());
                }
                if seg.take_restart() {
                    flush!();
                    return Err(Error::SlowConnection);
                }
            }
            Some(Err(e)) => {
                flush!();
                return Err(e.into());
            }
            None => {
                flush!();
                return if write_pos >= seg.end() {
                    ctx.host.success();
                    Ok(())
                } else {
                    Err(Error::InvalidResponse(format!(
                        "connection closed at {write_pos}, expected data up to {}",
                        seg.end()
                    )))
                };
            }
        }
    }
}

/// Plain single-connection download for servers without range support or
/// without a known size. Cannot resume; a retry starts from byte 0.
pub(crate) async fn single_stream(
    ctx: Ctx,
    info: &RemoteInfo,
    target: PathBuf,
    output: &Output,
    on_started: Option<OnStarted>,
) -> Result<Completed> {
    let part = part_path(&target);
    ctx.store.clear(&target)?;
    if let Some(cb) = on_started {
        cb(&Started {
            info: info.clone(),
            target: target.clone(),
            resumed_from: 0,
        });
    }
    let mut attempt = 0u32;
    let written = loop {
        let file = Arc::new(File::create(&part).map_err(|e| io_context(e, &part))?);
        ctx.progress.set_stream_bytes(0);
        let res = match &ctx.ftp {
            Some(t) => crate::ftp::stream_once(&ctx, t, &file).await,
            None => stream_once(&ctx, &file).await,
        };
        match res {
            Ok(n) => break n,
            Err(Error::Cancelled) => {
                remove_if_exists(&part)?;
                return Err(Error::Cancelled);
            }
            Err(e) if e.is_retryable() && attempt < ctx.retry.max_retries => {
                attempt += 1;
                let delay = ctx.retry.delay(attempt);
                tracing::warn!(error = %e, attempt, ?delay, "retrying from start (no range support)");
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = ctx.cancel.cancelled() => {
                        remove_if_exists(&part)?;
                        return Err(Error::Cancelled);
                    }
                }
            }
            Err(e) => return Err(e),
        }
    };
    if let Some(expected) = info.size {
        if written != expected {
            return Err(Error::SizeMismatch {
                expected,
                actual: written,
            });
        }
    }
    let path = finalize(&ctx, &part, &target, output, info)?;
    Ok(Completed {
        path,
        size: written,
        resumed_from: 0,
        resumable: false,
        connections: 1,
    })
}

async fn stream_once(ctx: &Ctx, file: &Arc<File>) -> Result<u64> {
    let _permit = tokio::select! {
        p = ctx.host.acquire() => p,
        _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
    };
    let resp = tokio::select! {
        r = auth::apply(
            ctx.auth.as_deref(),
            ctx.client.get(ctx.url.clone()).headers(ctx.headers.clone()),
            "GET",
            &ctx.url,
        ).send() => r?,
        _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
    };
    if !resp.status().is_success() {
        let s = resp.status();
        if s == StatusCode::TOO_MANY_REQUESTS || s == StatusCode::SERVICE_UNAVAILABLE {
            ctx.host.throttle(retry_after(&resp));
        }
        return Err(Error::Http {
            status: s.as_u16(),
            url: resp.url().to_string(),
        });
    }
    let expected = resp.content_length();
    let _active = ActiveGuard::new(&ctx.progress);
    let mut stream = resp.bytes_stream();
    let mut buf = Vec::with_capacity(WRITE_BUF);
    let mut written = 0u64;
    let mut last_flush = tokio::time::Instant::now();
    loop {
        let next = tokio::select! {
            n = stream.next() => n,
            _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
        };
        let done = match next {
            Some(Ok(chunk)) => {
                throttle(ctx, chunk.len()).await;
                buf.extend_from_slice(&chunk);
                false
            }
            Some(Err(e)) => return Err(e.into()),
            None => true,
        };
        let due = last_flush.elapsed() >= FLUSH_INTERVAL;
        if !buf.is_empty() && (buf.len() >= WRITE_BUF || done || due) {
            last_flush = tokio::time::Instant::now();
            let n = buf.len() as u64;
            let data = std::mem::replace(&mut buf, Vec::with_capacity(WRITE_BUF));
            write_at(file, data, written).await?;
            written += n;
            ctx.progress.set_stream_bytes(written);
        }
        if done {
            break;
        }
    }
    if let Some(exp) = expected {
        if written != exp {
            return Err(Error::InvalidResponse(format!(
                "body ended after {written} of {exp} bytes"
            )));
        }
    }
    ctx.host.success();
    Ok(written)
}
