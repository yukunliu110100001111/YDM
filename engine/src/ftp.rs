//! FTP downloads (SPEC §3.4, low priority): `ftp://[user[:pass]@]host[:port]/path`.
//!
//! Uses the same segment machinery as HTTP: when the server reports the
//! size (`SIZE`), every segment gets its own control connection and starts
//! with `REST <offset>` + `RETR`; a connection stops reading once its
//! (possibly split) segment is complete. Resume state, dynamic splitting,
//! speed limits and per-host connection limits all work as for HTTP.
//! Without `SIZE`, the file is streamed over one connection.

use std::{fs::File, sync::Arc, time::Duration};

use reqwest::Url;
use suppaftp::{
    FtpError, Status,
    tokio::{AsyncFtpStream, ImplAsyncFtpStream},
    types::FileType,
};
use tokio::io::AsyncReadExt;

use crate::{
    CancelToken, Error, Result,
    auth::{Credentials, strip_credentials},
    download::{
        ActiveGuard, Completed, Ctx, DownloadRequest, Engine, FLUSH_INTERVAL, MAX_CONNECTIONS,
        OnStarted, Started, WRITE_BUF, resolve_target, segmented, single_stream, throttle,
        write_at,
    },
    filename::{self, sanitize},
    probe::RemoteInfo,
    progress::{Progress, Segment},
    store::StateStore,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Where to fetch an FTP file from.
#[derive(Debug, Clone)]
pub struct FtpTarget {
    pub host: String,
    pub port: u16,
    /// Decoded remote path.
    pub path: String,
    pub creds: Credentials,
}

impl FtpTarget {
    pub fn from_url(url: &Url, creds: Option<Credentials>) -> Result<Self> {
        let host = url
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| Error::InvalidUrl(format!("{url}: no host")))?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        let path = decode(url.path());
        if path.is_empty() || path.ends_with('/') {
            return Err(Error::InvalidUrl(format!("{url}: not a file")));
        }
        let creds = creds
            .or_else(|| Credentials::from_url(url))
            .unwrap_or_else(|| Credentials::new("anonymous", "ydm@"));
        Ok(Self {
            host,
            port: url.port().unwrap_or(21),
            path,
            creds,
        })
    }

    fn file_name(&self) -> String {
        let last = self.path.rsplit('/').next().unwrap_or_default();
        let name = sanitize(last);
        if name.is_empty() {
            filename::FALLBACK_NAME.to_string()
        } else {
            name
        }
    }
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn map_err(e: FtpError) -> Error {
    match e {
        FtpError::ConnectionError(io) => Error::Ftp {
            message: io.to_string(),
            retryable: true,
        },
        FtpError::UnexpectedResponse(r) => {
            let code = r.status.code();
            let body = String::from_utf8_lossy(&r.body).trim().to_string();
            Error::Ftp {
                message: if body.is_empty() {
                    format!("server replied {code}")
                } else {
                    body
                },
                // 4xx = transient (e.g. 421 too many users), 5xx = permanent.
                retryable: (400..500).contains(&code),
            }
        }
        other => Error::Ftp {
            message: other.to_string(),
            retryable: true,
        },
    }
}

/// Connect and log in, in binary mode.
async fn connect(t: &FtpTarget) -> Result<AsyncFtpStream> {
    let addr = format!("{}:{}", t.host, t.port);
    let mut ftp = tokio::time::timeout(CONNECT_TIMEOUT, AsyncFtpStream::connect(addr.as_str()))
        .await
        .map_err(|_| Error::Ftp {
            message: format!("timed out connecting to {addr}"),
            retryable: true,
        })?
        .map_err(map_err)?;
    ftp.login(t.creds.user.as_str(), t.creds.password.as_str())
        .await
        .map_err(map_err)?;
    ftp.transfer_type(FileType::Binary).await.map_err(map_err)?;
    Ok(ftp)
}

/// Size and name of an FTP file. `accepts_ranges` is assumed when the
/// server reports a size (servers that support `SIZE` support `REST`).
pub async fn probe(url: &Url, creds: Option<Credentials>) -> Result<RemoteInfo> {
    let t = FtpTarget::from_url(url, creds)?;
    probe_target(url, &t).await
}

async fn probe_target(url: &Url, t: &FtpTarget) -> Result<RemoteInfo> {
    let mut ftp = connect(t).await?;
    let size = match ftp.size(t.path.as_str()).await {
        Ok(n) => Some(n as u64),
        // 550 = no such file. Anything else: SIZE unsupported.
        Err(FtpError::UnexpectedResponse(r)) if r.status == Status::FileUnavailable => {
            let _ = ftp.quit().await;
            return Err(Error::Ftp {
                message: format!("{}: no such file", t.path),
                retryable: false,
            });
        }
        Err(e) => {
            tracing::debug!(error = %e, "SIZE failed");
            None
        }
    };
    let modified = ftp.mdtm(t.path.as_str()).await.ok().map(|d| d.to_string());
    let _ = ftp.quit().await;
    Ok(RemoteInfo {
        final_url: strip_credentials(url),
        size,
        accepts_ranges: size.is_some(),
        etag: None,
        last_modified: modified,
        filename: t.file_name(),
        content_type: None,
    })
}

async fn probe_with_retry(
    url: &Url,
    t: &FtpTarget,
    req: &DownloadRequest,
    cancel: &CancelToken,
) -> Result<RemoteInfo> {
    let mut attempt = 0;
    loop {
        let res = tokio::select! {
            r = probe_target(url, t) => r,
            _ = cancel.cancelled() => return Err(Error::Cancelled),
        };
        match res {
            Err(e) if e.is_retryable() && attempt < req.retry.max_retries => {
                attempt += 1;
                let delay = req.retry.delay(attempt);
                tracing::warn!(error = %e, attempt, ?delay, "retrying FTP probe");
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                }
            }
            other => return other,
        }
    }
}

/// Download an `ftp://` URL (called from [`Engine::download_with`]).
pub(crate) async fn download(
    engine: &Engine,
    req: &DownloadRequest,
    url: Url,
    progress: Arc<Progress>,
    cancel: CancelToken,
    store: Arc<dyn StateStore>,
    on_started: Option<OnStarted>,
) -> Result<Completed> {
    let t = Arc::new(FtpTarget::from_url(&url, req.auth.clone())?);
    let info = probe_with_retry(&url, &t, req, &cancel).await?;
    tracing::info!(url = %info.final_url, size = ?info.size, name = %info.filename, "probed FTP");
    progress.set_total(info.size);
    // Held until the download ends: no other download may use the file.
    let (target, saved, _claim) = resolve_target(req, &info, store.as_ref(), &engine.targets)?;

    let host = engine.hosts.slot(&t.host);
    let mut limiters = vec![engine.global.clone()];
    if let Some(l) = &req.rate_limit {
        limiters.push(l.clone());
    }
    let ctx = Ctx {
        client: engine.client(),
        url: info.final_url.clone(),
        headers: Default::default(),
        auth: None,
        ftp: Some(t),
        retry: req.retry.clone(),
        progress,
        cancel,
        host,
        limiters,
        store,
        slow: engine.slow.clone(),
        min_split: req.min_split.max(64 * 1024),
        targets: engine.targets.clone(),
        target_check: req.target_check.clone(),
    };

    match info.size {
        Some(0) => {
            if let Some(cb) = on_started {
                cb(&Started {
                    info: info.clone(),
                    target: target.clone(),
                    resumed_from: 0,
                });
            }
            File::create(&target)?;
            ctx.store.clear(&target)?;
            Ok(Completed {
                path: target,
                size: 0,
                resumed_from: 0,
                resumable: true,
                connections: 0,
            })
        }
        Some(size) => {
            let connections = req.connections.clamp(1, MAX_CONNECTIONS);
            segmented(
                ctx,
                req,
                &info,
                size,
                connections,
                target,
                saved,
                on_started,
            )
            .await
        }
        None => single_stream(ctx, &info, target, &req.output, on_started).await,
    }
}

/// Read from an FTP data stream with a timeout and cancellation.
async fn read_some<R: AsyncReadExt + Unpin>(
    ctx: &Ctx,
    r: &mut R,
    chunk: &mut [u8],
) -> Result<Option<usize>> {
    tokio::select! {
        n = tokio::time::timeout(READ_TIMEOUT, r.read(chunk)) => match n {
            Ok(Ok(n)) => Ok(Some(n)),
            Ok(Err(e)) => Err(Error::Ftp { message: e.to_string(), retryable: true }),
            Err(_) => Err(Error::Ftp { message: "read timed out".into(), retryable: true }),
        },
        _ = ctx.cancel.cancelled() => Ok(None),
    }
}

/// Fetch the rest of `seg` over a fresh FTP connection.
// `flush!` resets `last_flush` also right before returning.
#[allow(unused_assignments)]
pub(crate) async fn fetch_range(
    ctx: &Ctx,
    t: &FtpTarget,
    seg: &Segment,
    file: &Arc<File>,
) -> Result<()> {
    let _permit = tokio::select! {
        p = ctx.host.acquire() => p,
        _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
    };
    let pos = seg.pos();
    if pos >= seg.end() {
        return Ok(());
    }
    let mut ftp: ImplAsyncFtpStream<_> = tokio::select! {
        r = connect(t) => r?,
        _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
    };
    let offset = usize::try_from(pos).map_err(|_| Error::State("offset too large".into()))?;
    ftp.resume_transfer(offset).await.map_err(map_err)?;
    let mut stream = tokio::select! {
        r = ftp.retr_as_stream(t.path.as_str()) => r.map_err(map_err)?,
        _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
    };

    let _active = ActiveGuard::new(&ctx.progress);
    let mut chunk = vec![0u8; 64 * 1024];
    let mut buf: Vec<u8> = Vec::with_capacity(WRITE_BUF);
    let mut write_pos = pos;
    let mut last_flush = tokio::time::Instant::now();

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
        let Some(n) = read_some(ctx, &mut stream, &mut chunk).await? else {
            flush!();
            return Err(Error::Cancelled);
        };
        if n == 0 {
            flush!();
            if write_pos >= seg.end() {
                let _ = stream.finish().await;
                return Ok(());
            }
            return Err(Error::Ftp {
                message: format!(
                    "data connection closed at {write_pos}, expected data up to {}",
                    seg.end()
                ),
                retryable: true,
            });
        }
        throttle(ctx, n).await;
        buf.extend_from_slice(&chunk[..n]);
        let reached_end = write_pos + buf.len() as u64 >= seg.end();
        if buf.len() >= WRITE_BUF || reached_end || last_flush.elapsed() >= FLUSH_INTERVAL {
            flush!();
        }
        if write_pos >= seg.end() {
            // Segment complete (or shortened by a split): drop the
            // connection instead of reading the rest of the file.
            ctx.host.success();
            return Ok(());
        }
        if seg.take_restart() {
            flush!();
            return Err(Error::SlowConnection);
        }
    }
}

/// Stream the whole file over one connection (size unknown).
pub(crate) async fn stream_once(ctx: &Ctx, t: &FtpTarget, file: &Arc<File>) -> Result<u64> {
    let _permit = tokio::select! {
        p = ctx.host.acquire() => p,
        _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
    };
    let mut ftp = tokio::select! {
        r = connect(t) => r?,
        _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
    };
    let mut stream = ftp.retr_as_stream(t.path.as_str()).await.map_err(map_err)?;
    let _active = ActiveGuard::new(&ctx.progress);
    let mut chunk = vec![0u8; 64 * 1024];
    let mut written = 0u64;
    loop {
        let Some(n) = read_some(ctx, &mut stream, &mut chunk).await? else {
            return Err(Error::Cancelled);
        };
        if n == 0 {
            break;
        }
        throttle(ctx, n).await;
        write_at(file, chunk[..n].to_vec(), written).await?;
        written += n as u64;
        ctx.progress.set_stream_bytes(written);
    }
    stream.finish().await.map_err(map_err)?;
    let _ = ftp.quit().await;
    Ok(written)
}
