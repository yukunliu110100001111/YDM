//! The download itself: target selection, segmented (multi-connection)
//! download with positioned writes, single-stream fallback, retries, saved
//! state for resume (SPEC §3.1, §3.3).

use std::{
    fs::{self, File, OpenOptions},
    io,
    os::unix::fs::FileExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use futures_util::StreamExt;
use reqwest::{
    Client, StatusCode, Url,
    header::{self, HeaderMap, HeaderName, HeaderValue},
};
use tokio::task::JoinSet;

use crate::{
    CancelToken, Error, Result,
    filename::{self, part_path, state_path},
    probe::{self, RemoteInfo, parse_content_range},
    progress::{Progress, Segment, SegmentState, plan_segments},
    retry::RetryPolicy,
    state::{STATE_VERSION, SavedState},
};

/// Data is buffered per connection up to this size before a positioned write.
const WRITE_BUF: usize = 256 * 1024;

/// Flush buffered data at least this often so progress stays live on slow
/// connections.
const FLUSH_INTERVAL: Duration = Duration::from_millis(200);

/// How often progress is persisted (SPEC §3.3: at least once per second).
const SAVE_INTERVAL: Duration = Duration::from_secs(1);

/// Engine-wide settings.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub user_agent: String,
    pub connect_timeout: Duration,
    /// Maximum time without receiving any data on a connection.
    pub read_timeout: Duration,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            user_agent: format!("YDM/{}", crate::VERSION),
            connect_timeout: Duration::from_secs(15),
            read_timeout: Duration::from_secs(30),
        }
    }
}

/// Where to save the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// Save into this directory under the server-provided name; on a name
    /// conflict append ` (1)`, ` (2)`, ...
    Dir(PathBuf),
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
    /// Do not create segments smaller than this. Default 1 MiB.
    pub min_segment: u64,
    /// Extra request headers (Cookie, Referer, User-Agent, ...).
    pub headers: Vec<(String, String)>,
    pub retry: RetryPolicy,
    /// Ignore any saved state and start from scratch.
    pub restart: bool,
}

impl DownloadRequest {
    pub fn new(url: impl Into<String>, output: Output) -> Self {
        Self {
            url: url.into(),
            output,
            connections: 8,
            min_segment: 1 << 20,
            headers: Vec::new(),
            retry: RetryPolicy::default(),
            restart: false,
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

/// The download engine. Cheap to clone; share one per application.
#[derive(Debug, Clone)]
pub struct Engine {
    client: Client,
}

pub const MAX_CONNECTIONS: usize = 32;

impl Engine {
    pub fn new(config: EngineConfig) -> Result<Self> {
        let client = Client::builder()
            // One TCP connection per segment: HTTP/2 would multiplex all
            // segments over one connection and defeat per-connection limits.
            .http1_only()
            .user_agent(config.user_agent)
            .connect_timeout(config.connect_timeout)
            .read_timeout(config.read_timeout)
            .build()
            .map_err(Error::Network)?;
        Ok(Self { client })
    }

    /// Probe a URL without downloading it.
    pub async fn probe(&self, url: &str, headers: &[(String, String)]) -> Result<RemoteInfo> {
        let url = parse_url(url)?;
        probe::probe(&self.client, &url, &header_map(headers)?).await
    }

    async fn probe_with_retry(
        &self,
        url: &Url,
        headers: &HeaderMap,
        retry: &RetryPolicy,
        cancel: &CancelToken,
    ) -> Result<RemoteInfo> {
        let mut attempt = 0;
        loop {
            let res = tokio::select! {
                r = probe::probe(&self.client, url, headers) => r,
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

    /// Download (or resume) `req`, reporting into `progress`. Returns
    /// [`Error::Cancelled`] after `cancel` fires; the state is saved and the
    /// same request resumes later.
    pub async fn download(
        &self,
        req: DownloadRequest,
        progress: Arc<Progress>,
        cancel: CancelToken,
    ) -> Result<Completed> {
        let url = parse_url(&req.url)?;
        let headers = header_map(&req.headers)?;
        let connections = req.connections.clamp(1, MAX_CONNECTIONS);

        let info = self
            .probe_with_retry(&url, &headers, &req.retry, &cancel)
            .await?;
        tracing::info!(
            url = %info.final_url, size = ?info.size, ranges = info.accepts_ranges,
            name = %info.filename, "probed"
        );
        progress.set_total(info.size);

        let (target, saved) = resolve_target(&req, &info)?;
        tracing::info!(target = %target.display(), resume = saved.is_some(), "target");

        if info.size == Some(0) {
            File::create(&target)?;
            remove_if_exists(&state_path(&target))?;
            return Ok(Completed {
                path: target,
                size: 0,
                resumed_from: 0,
                resumable: info.accepts_ranges,
                connections: 0,
            });
        }

        let ctx = Ctx {
            client: self.client.clone(),
            url: info.final_url.clone(),
            headers,
            retry: req.retry.clone(),
            progress,
            cancel,
        };

        match info.size {
            Some(size) if info.accepts_ranges => {
                segmented(ctx, &req, &info, size, connections, target, saved).await
            }
            _ => single_stream(ctx, &info, target, &req.output).await,
        }
    }
}

fn parse_url(s: &str) -> Result<Url> {
    let url = Url::parse(s).map_err(|e| Error::InvalidUrl(format!("{s}: {e}")))?;
    match url.scheme() {
        "http" | "https" => Ok(url),
        other => Err(Error::InvalidUrl(format!("unsupported scheme {other}"))),
    }
}

fn header_map(headers: &[(String, String)]) -> Result<HeaderMap> {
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

fn remove_if_exists(p: &Path) -> Result<()> {
    match fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn load_state_lenient(p: &Path) -> Option<SavedState> {
    match SavedState::load(p) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "ignoring unreadable state file");
            None
        }
    }
}

/// Pick the final path and any saved state to resume from.
fn resolve_target(
    req: &DownloadRequest,
    info: &RemoteInfo,
) -> Result<(PathBuf, Option<SavedState>)> {
    match &req.output {
        Output::File(path) => {
            if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                fs::create_dir_all(dir)?;
            }
            let state = state_path(path);
            if req.restart {
                remove_if_exists(&state)?;
                remove_if_exists(&part_path(path))?;
                return Ok((path.clone(), None));
            }
            Ok((path.clone(), load_state_lenient(&state)))
        }
        Output::Dir(dir) => {
            fs::create_dir_all(dir)?;
            for n in 0..10_000 {
                let cand = dir.join(filename::numbered(&info.filename, n));
                let state = state_path(&cand);
                if let Ok(Some(s)) = SavedState::load(&state) {
                    if s.url == req.url {
                        if req.restart {
                            remove_if_exists(&state)?;
                            remove_if_exists(&part_path(&cand))?;
                            return Ok((cand, None));
                        }
                        return Ok((cand, Some(s)));
                    }
                }
                if !cand.exists() && !part_path(&cand).exists() && !state.exists() {
                    return Ok((cand, None));
                }
            }
            Err(Error::Io(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "no free file name",
            )))
        }
    }
}

/// Shared per-download context for the connection workers.
struct Ctx {
    client: Client,
    url: Url,
    headers: HeaderMap,
    retry: RetryPolicy,
    progress: Arc<Progress>,
    cancel: CancelToken,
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

async fn segmented(
    ctx: Ctx,
    req: &DownloadRequest,
    info: &RemoteInfo,
    size: u64,
    connections: usize,
    target: PathBuf,
    saved: Option<SavedState>,
) -> Result<Completed> {
    let part = part_path(&target);
    let state_file = state_path(&target);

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

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(!resume)
        .open(&part)?;
    if !resume {
        // Preallocate: every connection writes at its own offset.
        file.set_len(size)?;
    }
    let file = Arc::new(file);

    let segments: Vec<Arc<Segment>> = seg_states
        .iter()
        .map(|s| Arc::new(Segment::new(s.start, s.pos, s.end)))
        .collect();
    ctx.progress.set_segments(segments.clone());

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
        let segments = segments.clone();
        let base = base_state.clone();
        move || SavedState {
            segments: segments.iter().map(|s| s.snapshot()).collect(),
            ..base.clone()
        }
    };
    snapshot_state().save(&state_file)?;

    let ctx = Arc::new(ctx);
    let mut set = JoinSet::new();
    let used = segments.iter().filter(|s| !s.is_done()).count();
    for seg in segments.iter().filter(|s| !s.is_done()) {
        let (ctx, seg, file, validator) =
            (ctx.clone(), seg.clone(), file.clone(), validator.clone());
        set.spawn(async move { run_segment(&ctx, &seg, &file, validator.as_deref()).await });
    }

    // Persist progress periodically.
    let saver = {
        let file = file.clone();
        let state_file = state_file.clone();
        let snapshot_state = snapshot_state.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(SAVE_INTERVAL);
            tick.tick().await;
            loop {
                tick.tick().await;
                let (file, state_file, st) = (file.clone(), state_file.clone(), snapshot_state());
                let res = tokio::task::spawn_blocking(move || -> Result<()> {
                    // Data first, then the state that refers to it.
                    file.sync_data()?;
                    st.save(&state_file)
                })
                .await;
                if let Ok(Err(e)) = res {
                    tracing::warn!(error = %e, "failed to save progress");
                }
            }
        })
    };

    let mut first_err: Option<Error> = None;
    while let Some(res) = set.join_next().await {
        let err = match res {
            Ok(Ok(())) => continue,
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
    saver.abort();

    let finish_state = snapshot_state();
    if let Some(e) = first_err {
        let f = file.clone();
        let sf = state_file.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            f.sync_data()?;
            finish_state.save(&sf)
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
    let path = finalize(&part, &target, &req.output, &info.filename)?;
    remove_if_exists(&state_file)?;
    Ok(Completed {
        path,
        size,
        resumed_from,
        resumable: true,
        connections: used,
    })
}

/// Rename `.part` to the final name. In directory mode, if the name was taken
/// meanwhile, pick the next free numbered name.
fn finalize(part: &Path, target: &Path, output: &Output, name: &str) -> Result<PathBuf> {
    let mut dest = target.to_path_buf();
    if let Output::Dir(dir) = output {
        let mut n = 1;
        while dest.exists() {
            dest = dir.join(filename::numbered(name, n));
            n += 1;
        }
    }
    fs::rename(part, &dest)?;
    Ok(dest)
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
        let res = fetch_range(ctx, seg, file, validator).await;
        let err = match res {
            Ok(()) => continue,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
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
struct ActiveGuard<'a>(&'a Progress);

impl<'a> ActiveGuard<'a> {
    fn new(p: &'a Progress) -> Self {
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
async fn write_at(file: &Arc<File>, buf: Vec<u8>, offset: u64) -> Result<()> {
    let file = file.clone();
    tokio::task::spawn_blocking(move || file.write_all_at(&buf, offset))
        .await
        .map_err(|e| Error::State(format!("write task failed: {e}")))??;
    Ok(())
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
    let pos = seg.pos();
    let end = seg.end();
    if pos >= end {
        return Ok(());
    }
    let mut rb = ctx
        .client
        .get(ctx.url.clone())
        .headers(ctx.headers.clone())
        .header(header::RANGE, format!("bytes={pos}-{}", end - 1));
    if let Some(v) = validator {
        rb = rb.header(header::IF_RANGE, v);
    }
    let resp = tokio::select! {
        r = rb.send() => r?,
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
                buf.extend_from_slice(&chunk);
                let reached_end = write_pos + buf.len() as u64 >= seg.end();
                if buf.len() >= WRITE_BUF || reached_end || last_flush.elapsed() >= FLUSH_INTERVAL {
                    flush!();
                }
                if write_pos >= seg.end() {
                    // Done (or the range was shortened); drop the rest.
                    return Ok(());
                }
            }
            Some(Err(e)) => {
                flush!();
                return Err(e.into());
            }
            None => {
                flush!();
                return if write_pos >= seg.end() {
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
async fn single_stream(
    ctx: Ctx,
    info: &RemoteInfo,
    target: PathBuf,
    output: &Output,
) -> Result<Completed> {
    let part = part_path(&target);
    remove_if_exists(&state_path(&target))?;
    let mut attempt = 0u32;
    let written = loop {
        let file = Arc::new(File::create(&part)?);
        ctx.progress.set_stream_bytes(0);
        match stream_once(&ctx, &file).await {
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
    let path = finalize(&part, &target, output, &info.filename)?;
    Ok(Completed {
        path,
        size: written,
        resumed_from: 0,
        resumable: false,
        connections: 1,
    })
}

async fn stream_once(ctx: &Ctx, file: &Arc<File>) -> Result<u64> {
    let resp = tokio::select! {
        r = ctx.client.get(ctx.url.clone()).headers(ctx.headers.clone()).send() => r?,
        _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
    };
    if !resp.status().is_success() {
        return Err(Error::Http {
            status: resp.status().as_u16(),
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
    Ok(written)
}
