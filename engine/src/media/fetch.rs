//! Concurrent download of playlist segments ("parts") into a work directory.
//!
//! Each part is written to `<prefix><index>.tmp` and renamed to
//! `<prefix><index>.part` when complete (decrypted, if it was AES-128
//! encrypted). Only parts with a matching content receipt can be reused.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures_util::StreamExt;
use reqwest::header::{self, HeaderMap};
use reqwest::{StatusCode, Url};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use super::cache;
use super::crypt::Aes128Cbc;
use super::hls::ByteRange;
use crate::cancel::CancelToken;
use crate::download::{Engine, io_context, retry_after, scoped_headers};
use crate::error::{Error, Result};
use crate::limit::RateLimiter;
use crate::progress::Progress;
use crate::retry::RetryPolicy;

/// AES-128 key reference for one part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartKey {
    pub uri: Url,
    pub iv: [u8; 16],
}

/// One segment (or init section) to fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub url: Url,
    pub range: Option<ByteRange>,
    pub key: Option<PartKey>,
}

impl Part {
    pub fn new(url: Url) -> Self {
        Self {
            url,
            range: None,
            key: None,
        }
    }
}

/// Shared settings for a batch of parts.
pub struct FetchCtx<'a> {
    pub engine: &'a Engine,
    pub headers: HeaderMap,
    /// Origin that supplied the request headers, before playlist redirects.
    pub origin: Url,
    pub connections: usize,
    pub retry: RetryPolicy,
    pub cancel: CancelToken,
    pub progress: Arc<Progress>,
    pub rate_limit: Option<Arc<RateLimiter>>,
}

pub fn part_path(dir: &Path, prefix: &str, index: usize) -> PathBuf {
    dir.join(format!("{prefix}{index:06}.part"))
}

/// Download `parts` into `dir` (skipping ones already there). Returns the
/// part files in order. `progress` gets bytes and part counts.
pub async fn fetch_parts(
    ctx: &FetchCtx<'_>,
    parts: &[Part],
    dir: &Path,
    prefix: &str,
) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir).map_err(|e| io_context(e, dir))?;
    let paths: Vec<PathBuf> = (0..parts.len())
        .map(|i| part_path(dir, prefix, i))
        .collect();
    let mut todo = Vec::new();
    for (i, p) in paths.iter().enumerate() {
        if ctx.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        match cache::verified(p).await? {
            Some(size) => {
                ctx.progress.add_stream_bytes(size);
                ctx.progress.part_done();
            }
            None => todo.push(i),
        }
    }
    if todo.is_empty() {
        return Ok(paths);
    }
    let keys: Mutex<HashMap<Url, [u8; 16]>> = Mutex::new(HashMap::new());
    let next = AtomicUsize::new(0);
    let workers = ctx
        .connections
        .clamp(1, crate::MAX_CONNECTIONS)
        .min(todo.len());
    let worker = || async {
        loop {
            let n = next.fetch_add(1, Ordering::AcqRel);
            let Some(&i) = todo.get(n) else {
                return Ok(());
            };
            fetch_with_retry(ctx, &parts[i], &paths[i], &keys).await?;
            ctx.progress.part_done();
        }
    };
    let results = futures_util::future::join_all((0..workers).map(|_| worker())).await;
    // Report a real failure rather than a "cancelled" from a sibling worker.
    let mut first_err = None;
    for r in results {
        if let Err(e) = r {
            match (&first_err, &e) {
                (None, _) | (Some(Error::Cancelled), _) => first_err = Some(e),
                _ => {}
            }
        }
    }
    match first_err {
        Some(e) => Err(e),
        None => Ok(paths),
    }
}

async fn fetch_with_retry(
    ctx: &FetchCtx<'_>,
    part: &Part,
    path: &Path,
    keys: &Mutex<HashMap<Url, [u8; 16]>>,
) -> Result<()> {
    let mut attempt = 0;
    loop {
        match fetch_one(ctx, part, path, keys).await {
            Err(e) if e.is_retryable() && attempt < ctx.retry.max_retries => {
                attempt += 1;
                let delay = ctx.retry.delay(attempt);
                tracing::warn!(url = %crate::error::diagnostic_url(&part.url), error = %e, attempt, "retrying media segment");
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
                }
            }
            other => return other,
        }
    }
}

async fn get(
    ctx: &FetchCtx<'_>,
    url: &Url,
    range: Option<ByteRange>,
) -> Result<(reqwest::Response, tokio::sync::OwnedSemaphorePermit)> {
    let host = ctx.engine.hosts.slot(url.host_str().unwrap_or_default());
    let permit = tokio::select! {
        p = host.acquire() => p,
        _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
    }
    .ok_or(Error::Cancelled)?;
    let mut rb = ctx.engine.client().get(url.clone()).headers(scoped_headers(
        &ctx.headers,
        &ctx.origin,
        url,
    ));
    if let Some(r) = range {
        rb = rb.header(header::RANGE, r.header());
    }
    let resp = tokio::select! {
        r = rb.send() => r.inspect_err(|e| if e.is_connect() { host.throttle(None) })?,
        _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
    };
    let status = resp.status();
    let ok = match range {
        Some(_) => status == StatusCode::PARTIAL_CONTENT,
        None => status.is_success(),
    };
    if !ok {
        if status == StatusCode::TOO_MANY_REQUESTS || status == StatusCode::SERVICE_UNAVAILABLE {
            host.throttle(retry_after(&resp));
        }
        if range.is_some() && status == StatusCode::OK {
            return Err(Error::RangeIgnored);
        }
        return Err(Error::Http {
            status: status.as_u16(),
            url: resp.url().to_string(),
        });
    }
    if let Some(r) = range {
        let actual = resp
            .headers()
            .get(header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(crate::probe::parse_content_range);
        if !actual.is_some_and(|(start, end, _)| {
            start == r.offset
                && end.checked_sub(start).and_then(|n| n.checked_add(1)) == Some(r.length)
        }) {
            return Err(Error::InvalidResponse(
                "media segment Content-Range mismatch".into(),
            ));
        }
    }
    host.success();
    Ok((resp, permit))
}

async fn key_for(
    ctx: &FetchCtx<'_>,
    uri: &Url,
    keys: &Mutex<HashMap<Url, [u8; 16]>>,
) -> Result<[u8; 16]> {
    let mut cache = keys.lock().await;
    if let Some(k) = cache.get(uri) {
        return Ok(*k);
    }
    let (resp, _permit) = get(ctx, uri, None).await?;
    let body = resp.bytes().await?;
    let key: [u8; 16] = body.as_ref().try_into().map_err(|_| {
        Error::Media(format!(
            "AES-128 key at {} is {} bytes, expected 16",
            crate::error::diagnostic_url(uri),
            body.len()
        ))
    })?;
    cache.insert(uri.clone(), key);
    Ok(key)
}

async fn fetch_one(
    ctx: &FetchCtx<'_>,
    part: &Part,
    path: &Path,
    keys: &Mutex<HashMap<Url, [u8; 16]>>,
) -> Result<()> {
    let mut cipher = match &part.key {
        Some(k) => Some(Aes128Cbc::new(&key_for(ctx, &k.uri, keys).await?, &k.iv)),
        None => None,
    };
    let (resp, _permit) = get(ctx, &part.url, part.range).await?;
    let tmp = path.with_extension("tmp");
    crate::download::remove_if_exists(&tmp)?;
    let file = std::fs::File::create_new(&tmp).map_err(|e| io_context(e, &tmp))?;
    let mut out = std::io::BufWriter::with_capacity(256 * 1024, file);
    let mut stream = resp.bytes_stream();
    let mut written = 0u64;
    let mut digest = Sha256::new();
    let mut plain = Vec::new();
    ctx.progress.connection_started();
    let res: Result<()> = async {
        loop {
            let chunk = tokio::select! {
                c = stream.next() => c,
                _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
            };
            let Some(chunk) = chunk else { break };
            let chunk = chunk?;
            ctx.engine
                .global
                .acquire_or_cancel(chunk.len(), &ctx.cancel)
                .await?;
            if let Some(l) = &ctx.rate_limit {
                l.acquire_or_cancel(chunk.len(), &ctx.cancel).await?;
            }
            let data: &[u8] = match cipher.as_mut() {
                Some(c) => {
                    plain.clear();
                    c.update(&chunk, &mut plain);
                    &plain
                }
                None => &chunk,
            };
            out.write_all(data).map_err(|e| io_context(e, &tmp))?;
            digest.update(data);
            written += chunk.len() as u64;
            ctx.progress.add_stream_bytes(chunk.len() as u64);
        }
        if let Some(r) = part.range
            && written != r.length
        {
            return Err(Error::InvalidResponse(format!(
                "segment {} returned {written} of {} bytes",
                crate::error::diagnostic_url(&part.url),
                r.length
            )));
        }
        if let Some(c) = cipher.take() {
            plain.clear();
            c.finish(&mut plain)?;
            out.write_all(&plain).map_err(|e| io_context(e, &tmp))?;
            digest.update(&plain);
        }
        out.flush().map_err(|e| io_context(e, &tmp))?;
        Ok(())
    }
    .await;
    ctx.progress.connection_finished();
    match res {
        Ok(()) => {
            drop(out);
            std::fs::rename(&tmp, path).map_err(|e| io_context(e, path))?;
            cache::record(path, &crate::auth::hex(&digest.finalize()))
        }
        Err(e) => {
            // Partial bytes are discarded; undo their progress.
            drop(out);
            let _ = std::fs::remove_file(&tmp);
            ctx.progress.sub_stream_bytes(written);
            Err(e)
        }
    }
}

/// Concatenate files into `out` (streaming).
pub fn concat(files: &[PathBuf], out: &Path) -> Result<()> {
    let tmp = out.with_extension("concat.tmp");
    crate::download::remove_if_exists(&tmp)?;
    let mut w =
        std::io::BufWriter::new(std::fs::File::create_new(&tmp).map_err(|e| io_context(e, &tmp))?);
    for f in files {
        let mut r = std::fs::File::open(f)?;
        std::io::copy(&mut r, &mut w).map_err(|e| io_context(e, &tmp))?;
    }
    w.flush().map_err(|e| io_context(e, &tmp))?;
    drop(w);
    std::fs::rename(&tmp, out).map_err(|e| io_context(e, out))?;
    Ok(())
}
