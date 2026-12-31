//! The download itself: target selection, segmented (multi-connection)
//! download with positioned writes and dynamic splitting, single-stream
//! fallback, retries, slow-connection handling, per-host limits, speed
//! limits and saved state for resume (SPEC §3).

use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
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
    file_identity::Identity,
    filename::{self, part_path},
    limit::{HostLimiter, HostSlot, RateLimiter},
    multipath::{Attempt, Pool},
    network::NetworkLink,
    probe::{self, RemoteInfo, parse_content_range},
    progress::{Progress, Segment, plan_segments},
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
    /// Reopen an exact partial download without granting overwrite permission.
    Resume(PathBuf),
}

/// One download job.
#[derive(Clone)]
pub struct DownloadRequest {
    pub url: String,
    /// Explicit direct HTTP interfaces, primarily for controlled benchmarks.
    /// Empty uses the engine's automatic discovery policy.
    pub links: Vec<NetworkLink>,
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

impl std::fmt::Debug for DownloadRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DownloadRequest")
            .field("connections", &self.connections)
            .field("restart", &self.restart)
            .finish_non_exhaustive()
    }
}

impl DownloadRequest {
    pub fn new(url: impl Into<String>, output: Output) -> Self {
        Self {
            url: url.into(),
            links: Vec::new(),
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
    /// Captured before publication. Never adopt a later occupant of this path.
    pub(crate) file_stamp: String,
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
    multipath: Arc<AtomicBool>,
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
            multipath: Arc::default(),
            client: Arc::new(RwLock::new(client)),
            hosts: HostLimiter::new(config.max_connections_per_host),
            global: RateLimiter::new(config.global_rate_limit),
            slow: config.slow.clone(),
            targets: Arc::default(),
            config: Arc::new(RwLock::new(config)),
        })
    }

    /// Opt in to direct multi-interface HTTP downloads, starting with the next job.
    pub fn set_multipath(&self, enabled: bool) {
        self.multipath.store(enabled, Ordering::Release);
    }

    async fn paths(
        &self,
        req: &DownloadRequest,
        auth: bool,
        automatic: Option<&Url>,
    ) -> Result<Option<Arc<Pool>>> {
        let explicit = !req.links.is_empty();
        if !explicit && (!self.multipath.load(Ordering::Acquire) || req.connections < 2) {
            return Ok(None);
        }
        let cfg = self
            .config
            .read()
            .map_err(|_| Error::State("network configuration unavailable".into()))?
            .clone();
        if cfg.proxy.mode != crate::ProxyMode::None || auth || !req.headers.is_empty() {
            if explicit {
                return Err(Error::State("interface selection requires direct HTTP(S) without credentials or custom headers".into()));
            }
            return Ok(None);
        }
        let found;
        let links = if explicit {
            &req.links
        } else {
            found = match tokio::task::spawn_blocking(crate::network::discover).await {
                Ok(Ok(links)) if links.len() >= 2 => links,
                _ => return Ok(None),
            };
            &found
        };
        // Resolve once on the ordinary route. Pin this public destination
        // across connection pools, keeping the hostname for TLS and Host.
        let destination = if let Some(url) = automatic {
            let Some(dest) = crate::multipath::destination(url).await else {
                return Ok(None);
            };
            Some(dest)
        } else {
            None
        };
        let pool = Pool::new(links, |link| {
            let b = client_builder(&cfg)
                .no_proxy()
                .local_address(std::net::IpAddr::V4(link.address));
            let b = if let Some((host, addr)) = destination {
                b.resolve(host, addr)
            } else {
                b
            };
            // Winsock source binding uses the per-NIC unicast IPv4 address.
            // Unix additionally binds the actual device. Loopback is used
            // only in tests, where interface names differ between platforms.
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            let b = if link.address.is_loopback() {
                b
            } else {
                b.interface(&link.name)
            };
            b.build().map_err(Error::Network)
        });
        match pool {
            Err(_) if !explicit => Ok(None),
            result => result.map(Some),
        }
    }

    /// The shared HTTP client (cheap to clone).
    pub(crate) fn client(&self) -> Client {
        match self.client.read() {
            Ok(c) => c.clone(),
            Err(p) => p.into_inner().clone(),
        }
    }

    pub(crate) async fn send_scoped(&self, url: &Url, headers: &HeaderMap) -> Result<Response> {
        crate::probe::send(
            &self.client(),
            url,
            headers,
            None,
            reqwest::Method::GET,
            true,
        )
        .await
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
        let mut ranged = headers.clone();
        ranged.insert(header::RANGE, HeaderValue::from_static("bytes=0-0"));
        let resp = tokio::select! {
            r = self.send_scoped(url, &ranged) => r?,
            _ = cancel.cancelled() => return Err(Error::Cancelled),
        };
        if resp.url().origin() == url.origin()
            && resp.status() == StatusCode::UNAUTHORIZED
            && !auth.challenge(resp.headers())
        {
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
        pool: Option<&Pool>,
    ) -> Result<(RemoteInfo, Client)> {
        let mut attempt = 0;
        let mut authed = false;
        loop {
            let path = pool.map(Pool::take);
            let client = path
                .as_ref()
                .map(|p| p.client().clone())
                .unwrap_or_else(|| self.client());
            let res = tokio::select! {
                r = async {
                    if let (Some(a), false) = (auth, authed) {
                        self.authenticate(url, headers, a, cancel).await?;
                        authed = true;
                    }
                    probe::probe_with_redirects(&client, url, headers, auth, pool.is_none()).await
                } => r,
                _ = cancel.cancelled() => return Err(Error::Cancelled),
            };
            if let Some(path) = path {
                path.finish(&res);
            }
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
                other => return other.map(|info| (info, client)),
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
        self.download_with(req, progress, cancel, Arc::new(FileStore::default()), None)
            .await
    }

    /// Like [`download`](Self::download) with a custom state store and an
    /// optional callback once the target file is known.
    pub async fn download_with(
        &self,
        mut req: DownloadRequest,
        progress: Arc<Progress>,
        cancel: CancelToken,
        store: Arc<dyn StateStore>,
        on_started: Option<OnStarted>,
    ) -> Result<Completed> {
        let url = parse_any_url(&req.url)?;
        // Keep inline HTTP/FTP login details in the in-memory request only.
        // Transfer also uses req.url as the persisted sidecar identity.
        if !url.username().is_empty() || url.password().is_some() {
            if url.username().is_empty() {
                return Err(Error::InvalidUrl("password requires a user name".into()));
            }
            req.url = auth::strip_credentials(&url).to_string();
        }
        if url.scheme() == "ftp" {
            if !req.links.is_empty() {
                return Err(Error::State("interface selection requires HTTP(S)".into()));
            }
            crate::ftp::download(self, &req, url, progress, cancel, store, on_started).await
        } else {
            self.download_http(req, url, progress, cancel, store, on_started)
                .await
        }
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

        let explicit = !req.links.is_empty();
        // Keep the default path for private/signed URLs. Explicit interface
        // selection may also be used for a controlled local test.
        let mut links = if explicit {
            self.paths(&req, auth.is_some(), None).await?
        } else {
            None
        };
        let (info, probe_client) = self
            .probe_with_retry(
                &url,
                &headers,
                auth.as_deref(),
                &req.retry,
                &cancel,
                links.as_deref(),
            )
            .await?;
        let strong = info
            .etag
            .as_deref()
            .is_some_and(crate::multipath::strong_tag);
        if !explicit
            && strong
            && info.resumable()
            && url.query().is_none()
            && info.final_url.query().is_none()
            && info.size.is_some_and(|n| n > req.min_segment)
            && crate::multipath::eligible_origin(&info.final_url)
        {
            links = self
                .paths(&req, auth.is_some(), Some(&info.final_url))
                .await?;
        }
        // The probe may have succeeded only on a secondary adapter.
        // On single-route fallback keep that exact client, even if a failed
        // adapter's cooldown expired while we waited for the response.
        let client = if explicit {
            probe_client
        } else {
            self.client()
        };
        if !info.resumable() || !strong || req.connections < 2 {
            links = None;
        }
        progress.set_links(links.clone());
        tracing::info!(
            url = %crate::error::diagnostic_url(&info.final_url), size = ?info.size, ranges = info.accepts_ranges,
            name = %info.filename, "probed"
        );
        let host = self
            .hosts
            .slot(info.final_url.host_str().unwrap_or_default());
        let mut limiters = vec![self.global.clone()];
        if let Some(l) = &req.rate_limit {
            limiters.push(l.clone());
        }
        let ctx = Ctx {
            client,
            links,
            headers: scoped_headers(&headers, &url, &info.final_url),
            auth: auth.filter(|_| url.origin() == info.final_url.origin()),
            remote: info,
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

        transfer(ctx, &req, on_started).await
    }
}

/// Do not replay site credentials when issuing a fresh request after a redirect.
pub(crate) fn scoped_headers(headers: &HeaderMap, origin: &Url, target: &Url) -> HeaderMap {
    if origin.origin() == target.origin() {
        return headers.clone();
    }
    // Caller-supplied headers can include arbitrary site-specific secrets.
    // Only forward representation preferences and engine-generated ranges.
    let mut scoped = HeaderMap::new();
    for key in [
        header::ACCEPT,
        header::ACCEPT_ENCODING,
        header::ACCEPT_LANGUAGE,
        header::USER_AGENT,
        header::RANGE,
        header::IF_RANGE,
    ] {
        for value in headers.get_all(&key) {
            scoped.append(key.clone(), value.clone());
        }
    }
    scoped
}

fn client_builder(config: &EngineConfig) -> reqwest::ClientBuilder {
    Client::builder()
        // One TCP connection per segment: HTTP/2 would multiplex all
        // segments over one connection and defeat per-connection limits.
        .http1_only()
        // Discovery follows redirects explicitly. No data request may switch
        // resources after the probe, even when two paths share an ETag.
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(config.user_agent.clone())
        .connect_timeout(config.connect_timeout)
        .read_timeout(config.read_timeout)
}

fn build_client(config: &EngineConfig) -> Result<Client> {
    config
        .proxy
        .apply(client_builder(config))?
        .build()
        .map_err(Error::Network)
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
    let url = Url::parse(s.trim()).map_err(|e| Error::InvalidUrl(e.to_string()))?;
    match url.scheme() {
        "http" | "https" | "ftp" => Ok(url),
        other => Err(Error::InvalidUrl(format!("unsupported scheme {other}"))),
    }
}

pub(crate) fn parse_url(s: &str) -> Result<Url> {
    let url = Url::parse(s).map_err(|e| Error::InvalidUrl(e.to_string()))?;
    match url.scheme() {
        "http" | "https" => Ok(url),
        other => Err(Error::InvalidUrl(format!("unsupported scheme {other}"))),
    }
}

pub(crate) fn header_map(headers: &[(String, String)]) -> Result<HeaderMap> {
    let mut map = HeaderMap::new();
    for (k, v) in headers {
        let name = HeaderName::from_bytes(k.trim().as_bytes())
            .map_err(|_| Error::InvalidHeader("invalid name".into()))?;
        if matches!(
            name,
            header::RANGE
                | header::IF_RANGE
                | header::HOST
                | header::CONTENT_LENGTH
                | header::TRANSFER_ENCODING
        ) {
            return Err(Error::InvalidHeader("reserved transfer header".into()));
        }
        let mut value = HeaderValue::from_str(v.trim())
            .map_err(|_| Error::InvalidHeader("invalid value".into()))?;
        value.set_sensitive(true);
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

/// Directory and base file name for the numbered-name outputs.
fn numbered_base<'a>(output: &'a Output, info: &'a RemoteInfo) -> Option<(&'a Path, String)> {
    match output {
        Output::Dir(dir) => Some((dir, info.filename.clone())),
        Output::Named { dir, name } => Some((dir, filename::sanitize(name))),
        Output::File(_) | Output::Resume(_) => None,
    }
}

/// Pick the final path and any saved state to resume from, and claim the
/// path so that no other download writes to it while this one runs.
fn resolve_target(
    req: &DownloadRequest,
    info: &RemoteInfo,
    store: &dyn StateStore,
    targets: &Arc<Targets>,
) -> Result<(PathBuf, Option<SavedState>, TargetGuard)> {
    let check = req.target_check.as_deref();
    let Some((dir, name)) = numbered_base(&req.output, info) else {
        let (Output::File(path) | Output::Resume(path)) = &req.output else {
            return Err(Error::State("unexpected output".into()));
        };
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            fs::create_dir_all(dir)?;
        }
        let guard = targets.claim(path, check)?;
        let saved = store.load(path)?;
        if req.restart
            && let Some(s) = &saved
        {
            discard_part(&part_path(path), s.file_stamp.as_deref())?;
            store.clear(path)?;
            return Ok((path.clone(), None, guard));
        }
        return Ok((path.clone(), saved, guard));
    };
    fs::create_dir_all(dir)?;
    let candidates = (0..10_000).map(|n| dir.join(filename::numbered(&name, n)));
    let (path, saved, guard) = targets.claim_first(candidates, check, |cand| {
        let saved = store.load(cand);
        if let Ok(Some(s)) = &saved
            && s.url == req.url
        {
            if req.restart {
                discard_part(&part_path(cand), s.file_stamp.as_deref())?;
                store.clear(cand)?;
                return Ok(Some(None));
            }
            return Ok(Some(saved.ok().flatten()));
        }
        let state_free = matches!(saved, Ok(None));
        let free = state_free && !cand.exists() && !part_path(cand).exists();
        Ok(free.then_some(None))
    })?;
    Ok((path, saved, guard))
}

/// Shared per-download context for the connection workers.
pub(crate) struct Ctx {
    pub(crate) links: Option<Arc<Pool>>,
    pub(crate) client: Client,
    pub(crate) remote: RemoteInfo,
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

/// Validate before any transfer mode (including an empty response or a
/// server that no longer supports ranges) can touch the saved bytes.
pub(crate) fn check_resume(
    saved: &SavedState,
    url: &str,
    info: &RemoteInfo,
    part: &Path,
) -> Result<bool> {
    saved.validate()?;
    if info.size != Some(saved.size) || !info.accepts_ranges {
        return Err(Error::RemoteChanged);
    }
    // A newly appearing validator cannot retroactively verify saved bytes.
    let strong = saved
        .etag
        .as_deref()
        .is_some_and(crate::multipath::strong_tag);
    if saved.etag != info.etag || !strong && saved.last_modified != info.last_modified {
        return Err(Error::RemoteChanged);
    }
    if saved.url != url {
        // A date or a byte count can match unrelated objects. A strong ETag
        // is scoped to the resource, not globally unique across sites.
        let old = parse_any_url(&saved.url)?;
        let new = parse_any_url(url)?;
        if !strong || old.origin() != new.origin() || old.path() != new.path() {
            return Err(Error::State("cannot verify refreshed link; partial download kept, restart explicitly to download from scratch".into()));
        }
    }
    // A legacy checkpoint identifies only its requested URL. Keep direct
    // resumes compatible, but never guess a previous redirect destination.
    let current = crate::state::resource_id(&info.final_url, info.etag.as_deref());
    let matches = match &saved.resource_id {
        Some(previous) => previous == &current,
        None => {
            crate::state::resource_id(&parse_any_url(&saved.url)?, saved.etag.as_deref()) == current
        }
    };
    if !matches {
        return Err(Error::RemoteChanged);
    }
    match Identity::at(part, false) {
        Ok(id) if id.size == saved.size => {
            check_stamp(id, saved.file_stamp.as_deref())?;
            Ok(true)
        }
        Ok(_) => Err(unverified_part()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => Err(unverified_part()),
        Err(e) => Err(e.into()),
    }
}

fn unverified_part() -> Error {
    Error::State("cannot verify partial file identity; files kept. Choose a new output name or move the old .part and .ydm files aside before retrying".into())
}

fn check_stamp(id: Identity, expected: Option<&str>) -> Result<()> {
    match expected {
        Some(stamp) if id.stamp() == stamp => Ok(()),
        // Keep v1 Unix sidecars resumable after a size and single-link check.
        // Windows previously recorded only creation time or no stamp at all.
        #[cfg(unix)]
        None => Ok(()),
        _ => Err(unverified_part()),
    }
}

/// A live worker writes through a handle. Never assume that the path still
/// names that handle after a pause, network wait or checksum calculation.
fn check_part(file: &File, part: &Path) -> Result<Identity> {
    let open = Identity::opened(file, false).map_err(|_| unverified_part())?;
    check_path(part, open)?;
    Ok(open)
}

fn check_path(part: &Path, expected: Identity) -> Result<()> {
    if Identity::at(part, false).ok() != Some(expected) {
        return Err(unverified_part());
    }
    Ok(())
}

/// All writers, including blocking writes, share this lock through an Arc.
pub(crate) struct PartFile(File);

impl std::ops::Deref for PartFile {
    type Target = File;

    fn deref(&self) -> &File {
        &self.0
    }
}

#[cfg(unix)]
impl Drop for PartFile {
    fn drop(&mut self) {
        // A concurrent process launch can inherit the descriptor until exec.
        // close alone would leave the lock held after the last writer stopped.
        if let Err(error) = self.0.unlock() {
            tracing::warn!(%error, "could not explicitly unlock partial file");
        }
    }
}

fn open_locked_part(part: &Path, create: bool) -> Result<PartFile> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create_new(create);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Deny other writers and deletes/renames. File::try_lock on Windows
        // would also block the independent read handle used for checksums.
        const FILE_SHARE_READ: u32 = 1;
        opts.share_mode(FILE_SHARE_READ)
            .custom_flags(crate::file_identity::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = match opts.open(part) {
        Ok(file) => file,
        #[cfg(windows)]
        Err(e) if e.raw_os_error() == Some(32) => return Err(Error::TargetBusy(part.to_owned())), // ERROR_SHARING_VIOLATION
        Err(e) => return Err(io_context(e, part)),
    };
    #[cfg(unix)]
    match file.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Err(Error::TargetBusy(part.to_owned())),
        Err(fs::TryLockError::Error(e)) => return Err(e.into()),
    }
    let file = PartFile(file);
    check_part(&file, part)?;
    Ok(file)
}

pub(crate) fn discard_part(part: &Path, expected: Option<&str>) -> Result<()> {
    let file = match open_locked_part(part, false) {
        Ok(f) => f,
        Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let id = check_part(&file, part)?;
    check_stamp(id, expected)?;
    #[cfg(windows)]
    {
        drop(file);
        check_path(part, id)?;
    }
    remove_if_exists(part)
}

fn open_part(target: &Path, resume: bool, resumable: bool) -> Result<(PathBuf, Arc<PartFile>)> {
    let mut part = part_path(target);
    for n in 0..10_000 {
        match open_locked_part(&part, !resume) {
            Ok(f) => return Ok((part, Arc::new(f))),
            // Streams have no saved segment table. A previous crash may
            // have left a file that cannot be safely identified or removed.
            Err(Error::Io(e)) if !resumable && e.kind() == io::ErrorKind::AlreadyExists => {
                part =
                    target.with_file_name(format!(".ydm-stream-{}-{n}.part", std::process::id()));
            }
            Err(e) => return Err(e),
        }
    }
    Err(Error::TargetBusy(target.to_owned()))
}

/// Keep the target guard from the first state check through checksum and publication.
pub(crate) async fn transfer(
    mut ctx: Ctx,
    req: &DownloadRequest,
    on_started: Option<OnStarted>,
) -> Result<Completed> {
    let info = ctx.remote.clone();
    ctx.progress.set_total(info.size);
    let (target, mut saved, _claim) = resolve_target(req, &info, ctx.store.as_ref(), &ctx.targets)?;
    let part = part_path(&target);
    if let Some(s) = &saved
        && !check_resume(s, &req.url, &info, &part)?
    {
        saved = None;
    }
    if ctx.ftp.is_none()
        && info.validator().is_none()
        && saved.as_ref().is_some_and(|state| state.downloaded() > 0)
    {
        return Err(Error::State(
            "server provided no usable validator; partial download kept, restart explicitly".into(),
        ));
    }
    let (part, file) = open_part(
        &target,
        saved.is_some(),
        info.has_ranges() && info.size != Some(0),
    )?;
    // A replacement may have occurred after the path check but before open.
    // Compare the actual locked writer before the first callback or write.
    if let Some(s) = &saved {
        let id = check_part(&file, &part)?;
        if id.size != s.size {
            return Err(unverified_part());
        }
        check_stamp(id, s.file_stamp.as_deref())?;
    }
    let resumed_from = saved.as_ref().map_or(0, SavedState::downloaded);
    tracing::info!(target = %target.display(), resumed_from, "target");
    if let Some(cb) = on_started {
        cb(&Started {
            info: info.clone(),
            target: target.clone(),
            resumed_from,
        });
    }
    // A worker failure must stop its sibling connections without cancelling
    // other downloads that may share the caller's token.
    let caller = if info.has_ranges() {
        std::mem::take(&mut ctx.cancel)
    } else {
        ctx.cancel.clone()
    };
    let ctx = Arc::new(ctx);
    let (size, connections) = match info.size {
        Some(0) => {
            file.sync_all()?;
            (0, 0)
        }
        Some(size) if info.accepts_ranges => {
            let workers = segmented(ctx.clone(), req, size, &target, saved, file.clone());
            tokio::pin!(workers);
            let used = tokio::select! {
                result = &mut workers => result?,
                _ = caller.cancelled() => {
                    ctx.cancel.cancel();
                    workers.await?
                }
            };
            (size, used)
        }
        _ => match single_stream(&ctx, file.clone()).await {
            Ok(bytes) => (bytes, 1),
            Err(e) => {
                let id = check_part(&file, &part)?;
                #[cfg(windows)]
                drop(file);
                check_path(&part, id)?;
                remove_if_exists(&part)?;
                return Err(e);
            }
        },
    };
    if caller.is_cancelled() && info.has_ranges() && size > 0 {
        return Err(Error::Cancelled);
    }
    check_part(&file, &part)?;
    let verification = match &req.checksum {
        Some(c) => crate::checksum::verify_async(&part, c).await,
        None => Ok(()),
    };
    // Preserve a mismatch for inspection as before, but it can never replace an existing file.
    let mismatch = match verification {
        Ok(()) => None,
        Err(e @ Error::Checksum { .. }) => Some(e),
        Err(e) => return Err(e),
    };
    let id = check_part(&file, &part)?;
    #[cfg(not(windows))]
    let finished = Identity::opened(&file, true)?;
    #[cfg(windows)]
    let finished = {
        // Windows commits the last-write time when the final writable handle closes.
        drop(file);
        check_path(&part, id)?;
        Identity::at(&part, true)?
    };
    let path = finalize(
        &ctx,
        &part,
        id,
        &target,
        &req.output,
        &info,
        mismatch.is_none(),
    )?;
    if Identity::at(&path, true)? != finished {
        return Err(unverified_part());
    }
    ctx.store.clear(&target)?;
    if let Some(e) = mismatch {
        tracing::warn!(path = %path.display(), "kept failed checksum file for inspection");
        return Err(e);
    }
    Ok(Completed {
        file_stamp: finished.stamp(),
        path,
        size,
        resumed_from,
        resumable: info.resumable(),
        connections,
    })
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

async fn segmented(
    ctx: Arc<Ctx>,
    req: &DownloadRequest,
    size: u64,
    target: &Path,
    saved: Option<SavedState>,
    file: Arc<PartFile>,
) -> Result<usize> {
    let part = part_path(target);
    // With no validator, use a single representation and never stitch a
    // second HTTP response onto bytes from the first.
    let unverified = ctx.ftp.is_none() && ctx.remote.validator().is_none();
    let connections = if unverified {
        1
    } else {
        req.connections.clamp(1, MAX_CONNECTIONS)
    };
    let resume = saved.is_some();
    let seg_states = match saved {
        Some(s) if !unverified => s.segments,
        _ => plan_segments(size, connections, req.min_segment),
    };
    let etag = ctx.remote.etag.clone();
    let last_modified = ctx.remote.last_modified.clone();
    if !resume {
        // Preallocate: every connection writes at its own offset.
        file.set_len(size).map_err(|e| io_context(e, &part))?;
    }

    let segments: Vec<Arc<Segment>> = seg_states
        .iter()
        .map(|s| Arc::new(Segment::new(s.start, s.pos, s.end)))
        .collect();
    ctx.progress.set_segments(segments);

    // Prefer a strong ETag as the If-Range validator, else Last-Modified.
    let validator = ctx.remote.validator().map(str::to_owned);

    let base_state = SavedState {
        version: STATE_VERSION,
        url: req.url.clone(),
        resource_id: Some(crate::state::resource_id(
            &ctx.remote.final_url,
            etag.as_deref(),
        )),
        size,
        etag,
        last_modified,
        file_stamp: Some(check_part(&file, &part)?.stamp()),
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
    ctx.store.save(target, &snapshot_state())?;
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
            target.to_path_buf(),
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
                    check_part(&file, &part_path(&target))?;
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
        // Aborting a future would detach any outstanding blocking write,
        // allowing it to outlive the checkpoint and the target guard.
        ctx.cancel.cancel();
    }
    let _ = stop_saver.send(());
    let _ = saver.await;

    let finish_state = snapshot_state();
    if let Some(e) = first_err {
        let (f, store, t) = (file.clone(), ctx.store.clone(), target.to_path_buf());
        tokio::task::spawn_blocking(move || -> Result<()> {
            f.sync_data()?;
            check_part(&f, &part_path(&t))?;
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
    let actual = file.metadata()?.len();
    if actual != size {
        return Err(Error::SizeMismatch {
            expected: size,
            actual,
        });
    }
    Ok(used.max(1))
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

/// Atomic create-if-absent on the destination filesystem. A failed unlink
/// must not turn a successfully published file into a failed download.
pub(crate) fn publish_new(part: &Path, target: &Path) -> io::Result<()> {
    fs::hard_link(part, target)?;
    if let Err(error) = fs::remove_file(part) {
        tracing::warn!(%error, path = %part.display(), "could not unlink published part");
    }
    Ok(())
}

fn finalize(
    ctx: &Ctx,
    part: &Path,
    id: Identity,
    target: &Path,
    output: &Output,
    info: &RemoteInfo,
    verified: bool,
) -> Result<PathBuf> {
    if verified && matches!(output, Output::File(_)) {
        check_path(part, id)?;
        fs::rename(part, target)?;
        return Ok(target.to_path_buf());
    }
    let (dir, name) = numbered_base(output, info).unwrap_or_else(|| {
        (
            target.parent().unwrap_or_else(|| Path::new(".")),
            target
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        )
    });
    let running = ctx.targets.lock();
    let check = ctx.target_check.as_deref();
    for n in 0..10_000 {
        let dest = if n == 0 {
            target.to_path_buf()
        } else {
            dir.join(filename::numbered(&name, n))
        };
        if dest != target
            && (part_path(&dest).try_exists()?
                || running.contains(&dest)
                || running.contains(&part_path(&dest))
                || check.is_some_and(|c| c.is_taken(&dest)))
        {
            continue;
        }
        check_path(part, id)?;
        match publish_new(part, &dest) {
            Ok(()) => return Ok(dest),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(Error::Io(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free file name",
    )))
}

/// One connection: keep taking work (own segment, then splits of others)
/// until nothing is left. Returns whether it downloaded anything.
async fn worker(ctx: &Ctx, file: &Arc<PartFile>, validator: Option<&str>) -> Result<bool> {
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
    file: &Arc<PartFile>,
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
        if ctx.ftp.is_none() && validator.is_none() && before != seg.start {
            return Err(Error::RemoteChanged);
        }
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

// Windows exposes seek_write, which may complete only part of the buffer.
#[cfg(any(windows, test))]
fn write_all_positioned(
    mut buf: &[u8],
    mut offset: u64,
    mut write: impl FnMut(&[u8], u64) -> io::Result<usize>,
) -> io::Result<()> {
    while !buf.is_empty() {
        match write(buf, offset) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                offset = offset
                    .checked_add(n as u64)
                    .ok_or(io::ErrorKind::InvalidInput)?;
                buf = &buf[n..];
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Transfer ownership to the blocking thread until the complete positioned
/// write succeeds. Reuse this allocation for the next chunk on this connection.
pub(crate) async fn write_at(file: &Arc<PartFile>, buf: &mut Vec<u8>, offset: u64) -> Result<()> {
    let file = file.clone();
    let data = std::mem::take(buf);
    *buf = tokio::task::spawn_blocking(move || -> io::Result<Vec<u8>> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileExt;
            file.write_all_at(&data, offset)?;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileExt;
            write_all_positioned(&data, offset, |bytes, pos| file.seek_write(bytes, pos))?;
        }
        Ok(data)
    })
    .await
    .map_err(|e| Error::State(format!("write task failed: {e}")))?
    .map_err(|e| io_context(e, Path::new("the download file")))?;
    buf.clear();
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
pub(crate) async fn throttle(ctx: &Ctx, n: usize) -> Result<()> {
    for l in &ctx.limiters {
        l.acquire_or_cancel(n, &ctx.cancel).await?;
    }
    Ok(())
}

/// Require the representation advertised at discovery, on every response.
fn verify_version(remote: &RemoteInfo, resp: &Response) -> Result<()> {
    let matches = |key: HeaderName, expected: &str| {
        let mut values = resp.headers().get_all(key).iter();
        values.next().is_some_and(|header| header == expected) && values.next().is_none()
    };
    if remote
        .etag
        .as_deref()
        .is_some_and(|v| !matches(header::ETAG, v))
        || (!remote
            .etag
            .as_deref()
            .is_some_and(crate::multipath::strong_tag)
            && remote
                .last_modified
                .as_deref()
                .is_some_and(|v| !matches(header::LAST_MODIFIED, v)))
    {
        return Err(Error::RemoteChanged);
    }
    Ok(())
}

async fn fetch_range(
    ctx: &Ctx,
    seg: &Segment,
    file: &Arc<PartFile>,
    validator: Option<&str>,
) -> Result<()> {
    let _permit = tokio::select! {
        p = ctx.host.acquire() => p,
        _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
    };
    let mut path = ctx.links.as_ref().map(|pool| pool.take());
    let result = fetch_on_path(ctx, seg, file, validator, path.as_mut()).await;
    if let Some(p) = path {
        p.finish(&result);
    }
    result
}

// `flush!` resets `last_flush` also right before returning.
#[allow(unused_assignments)]
async fn fetch_on_path(
    ctx: &Ctx,
    seg: &Segment,
    file: &Arc<PartFile>,
    validator: Option<&str>,
    mut path: Option<&mut Attempt<'_>>,
) -> Result<()> {
    let pos = seg.pos();
    let end = seg.end();
    let end = path.as_deref().map_or(end, |p| p.request_end(pos, end));
    if pos >= end {
        return Ok(());
    }
    let rb = path
        .as_deref()
        .map_or(&ctx.client, Attempt::client)
        .get(ctx.remote.final_url.clone())
        .headers(ctx.headers.clone());
    let mut rb = auth::apply(ctx.auth.as_deref(), rb, "GET", &ctx.remote.final_url)
        .header(header::RANGE, format!("bytes={pos}-{}", end - 1));
    if let Some(v) = validator {
        rb = rb.header(header::IF_RANGE, v);
    }
    let resp = tokio::select! {
        r = rb.send() => match r {
            Ok(r) => r,
            Err(e) => {
                if path.is_none() && e.is_connect() {
                    ctx.host.throttle(None);
                }
                return Err(e.into());
            }
        },
        _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
    };

    if let Some(p) = path.as_deref_mut() {
        p.headers();
    }
    if resp.status().is_redirection() {
        return Err(Error::RemoteChanged);
    }
    match resp.status() {
        StatusCode::PARTIAL_CONTENT => {
            let range = resp
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range);
            if range != Some((pos, end - 1, ctx.remote.size))
                || resp.headers().get_all(header::CONTENT_RANGE).iter().count() != 1
            {
                return Err(Error::InvalidResponse(format!(
                    "expected range {pos}-{} of {:?}, got {range:?}",
                    end - 1,
                    ctx.remote.size
                )));
            }
            verify_version(&ctx.remote, &resp)?;
            if resp.content_length().is_some_and(|len| len != end - pos) {
                return Err(Error::InvalidResponse("range body length mismatch".into()));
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
    let chunked = resp.content_length().is_none();
    let mut stream = resp.bytes_stream();
    let mut buf: Vec<u8> = Vec::with_capacity(WRITE_BUF);
    let mut write_pos = pos;
    let mut last_flush = tokio::time::Instant::now();

    // Write the buffer, clipped to the segment's *current* end (it may have
    // been shortened by a split), then publish the new position.
    macro_rules! flush {
        () => {{
            let limit = seg.reserve_write(write_pos, buf.len());
            buf.truncate(limit);
            if !buf.is_empty() {
                let n = buf.len() as u64;
                write_at(file, &mut buf, write_pos).await?;
                write_pos += n;
                seg.set_pos(write_pos);
                if let Some(p) = path.as_deref_mut() {
                    p.written(n);
                }
            }
            last_flush = tokio::time::Instant::now();
        }};
    }

    loop {
        let next = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => {
                flush!();
                return Err(Error::Cancelled);
            }
            n = stream.next() => n,
        };
        match next {
            Some(Ok(chunk)) => {
                if let Err(e) = throttle(ctx, chunk.len()).await {
                    flush!();
                    return Err(e);
                }
                let remaining = end - write_pos;
                let received = (buf.len() as u64).saturating_add(chunk.len() as u64);
                if received > remaining {
                    return Err(Error::InvalidResponse(
                        "range body exceeds requested length".into(),
                    ));
                }
                if chunked && received == remaining {
                    // Don't checkpoint the final bytes until the chunked message
                    // actually ends. A later error must not turn into success.
                    tokio::select! {
                        _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
                        extra = stream.next() => if extra.transpose()?.is_some() {
                            return Err(Error::InvalidResponse("extra range data".into()));
                        }
                    }
                }
                buf.extend_from_slice(&chunk);
                let reached_end = write_pos + buf.len() as u64 >= seg.end().min(end);
                if buf.len() >= WRITE_BUF || reached_end || last_flush.elapsed() >= FLUSH_INTERVAL {
                    flush!();
                }
                if write_pos >= seg.end().min(end) {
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
                return if write_pos >= seg.end().min(end) {
                    ctx.host.success();
                    Ok(())
                } else {
                    Err(Error::InvalidResponse(format!(
                        "connection closed at {write_pos}, expected data up to {}",
                        seg.end().min(end)
                    )))
                };
            }
        }
    }
}

/// Plain single-connection download for servers without range support or
/// without a known size. Cannot resume; a retry starts from byte 0.
async fn single_stream(ctx: &Ctx, file: Arc<PartFile>) -> Result<u64> {
    let mut attempt = 0u32;

    let written = loop {
        if attempt != 0 {
            file.set_len(0)?;
        }
        ctx.progress.set_stream_bytes(0);
        let res = match &ctx.ftp {
            Some(t) => crate::ftp::stream_once(ctx, t, &file).await,
            None => stream_once(ctx, &file).await,
        };
        match res {
            Ok(n) => break n,
            Err(e) if e.is_retryable() && attempt < ctx.retry.max_retries => {
                attempt += 1;
                let delay = ctx.retry.delay(attempt);
                tracing::warn!(error = %e, attempt, ?delay, "retrying from start (no range support)");
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
                }
            }
            Err(e) => return Err(e),
        }
    };
    if let Some(expected) = ctx.remote.size
        && written != expected
    {
        return Err(Error::SizeMismatch {
            expected,
            actual: written,
        });
    }
    tokio::task::spawn_blocking(move || file.sync_all())
        .await
        .map_err(|e| Error::State(e.to_string()))??;
    Ok(written)
}

async fn stream_once(ctx: &Ctx, file: &Arc<PartFile>) -> Result<u64> {
    let _permit = tokio::select! {
        p = ctx.host.acquire() => p,
        _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
    };
    let resp = tokio::select! {
        r = auth::apply(
            ctx.auth.as_deref(),
            ctx.client.get(ctx.remote.final_url.clone()).headers(ctx.headers.clone()),
            "GET",
            &ctx.remote.final_url,
        ).send() => r?,
        _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
    };
    if resp.status().is_redirection() {
        return Err(Error::RemoteChanged);
    }
    if resp.status() != StatusCode::OK {
        let s = resp.status();
        if s == StatusCode::TOO_MANY_REQUESTS || s == StatusCode::SERVICE_UNAVAILABLE {
            ctx.host.throttle(retry_after(&resp));
        }
        return Err(Error::Http {
            status: s.as_u16(),
            url: resp.url().to_string(),
        });
    }
    if resp.headers().contains_key(header::CONTENT_RANGE) {
        return Err(Error::InvalidResponse("unexpected partial response".into()));
    }
    verify_version(&ctx.remote, &resp)?;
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
                throttle(ctx, chunk.len()).await?;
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
            write_at(file, &mut buf, written).await?;
            written += n;
            ctx.progress.set_stream_bytes(written);
        }
        if done {
            break;
        }
    }
    if let Some(exp) = expected
        && written != exp
    {
        return Err(Error::InvalidResponse(format!(
            "body ended after {written} of {exp} bytes"
        )));
    }
    ctx.host.success();
    Ok(written)
}

#[cfg(test)]
mod platform_tests {
    use super::*;

    #[test]
    fn positioned_writes_retry_interrupts_and_short_writes() {
        let mut offsets = Vec::new();
        let start = u64::from(u32::MAX) + 10;
        write_all_positioned(b"abcdef", start, |data, pos| {
            offsets.push(pos);
            assert_eq!(data, &b"abcdef"[(pos - start) as usize..]);
            if offsets.len() == 1 {
                Err(io::ErrorKind::Interrupted.into())
            } else {
                Ok(2)
            }
        })
        .unwrap();
        assert_eq!(offsets, [start, start, start + 2, start + 4]);
        let err = write_all_positioned(b"z", 0, |_, _| Ok(0)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WriteZero);
        let err = write_all_positioned(b"ab", u64::MAX, |_, _| Ok(1)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[tokio::test]
    async fn concurrent_writers_share_offsets_but_exclude_a_second_download() {
        let target = std::env::temp_dir().join(format!("ydm-platform-{}.bin", std::process::id()));
        let (part, file) = open_part(&target, false, true).unwrap();
        assert!(matches!(
            open_part(&target, true, true),
            Err(Error::TargetBusy(_))
        ));
        assert!(matches!(
            discard_part(&part, None),
            Err(Error::TargetBusy(_))
        ));
        file.set_len(8).unwrap();
        let mut first = b"abcd".to_vec();
        let mut second = b"efgh".to_vec();
        let allocation = first.as_ptr() as usize;
        tokio::try_join!(
            write_at(&file, &mut second, 4),
            write_at(&file, &mut first, 0),
        )
        .unwrap();
        assert!(first.is_empty() && second.is_empty());
        assert_eq!(first.as_ptr() as usize, allocation);
        let stamp = check_part(&file, &part).unwrap().stamp();
        // Checksum verification must be able to read while the writer is held.
        assert_eq!(fs::read(&part).unwrap(), b"abcdefgh");
        #[cfg(windows)]
        assert!(fs::remove_file(&part).is_err());
        drop(file);
        discard_part(&part, Some(&stamp)).unwrap();
        assert!(!part.exists());
    }

    #[cfg(unix)]
    #[test]
    fn last_writer_releases_lock_even_with_inherited_descriptor() {
        let target = std::env::temp_dir().join(format!("ydm-inherited-{}.bin", std::process::id()));
        let (part, file) = open_part(&target, false, true).unwrap();
        let stamp = check_part(&file, &part).unwrap().stamp();
        // A concurrent process launch can briefly inherit a duplicate until exec.
        let inherited = file.try_clone().unwrap();
        let worker = file.clone();
        drop(file);
        assert!(matches!(
            discard_part(&part, Some(&stamp)),
            Err(Error::TargetBusy(_))
        ));
        drop(worker);
        let result = discard_part(&part, Some(&stamp));
        drop(inherited);
        if result.is_err() {
            fs::remove_file(&part).unwrap();
        }
        result.unwrap();
        assert!(!part.exists());
    }
}
