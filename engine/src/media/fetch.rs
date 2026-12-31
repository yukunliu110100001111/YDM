//! Concurrent download of playlist segments ("parts") into a work directory.
//!
//! Each part is written to `<prefix><index>.tmp` and renamed to
//! `<prefix><index>.part` when complete (decrypted, if it was AES-128
//! encrypted). Only parts with a matching content receipt can be reused.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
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
use crate::file_identity::Identity;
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

/// Shared by all the tracks and init sections of one presentation. No
/// receipt from an earlier run can establish this run's remote identity.
pub(super) struct RangeVersions {
    repeated: HashSet<Url>,
    current: Mutex<HashMap<Url, RangeIdentity>>,
}

#[derive(Clone, PartialEq, Eq)]
enum RangeIdentity {
    Verified(String),
    // Keep an untagged response scoped to one part, including its retries.
    Single(PathBuf),
}

fn object_url(url: &Url) -> Url {
    let mut key = url.clone();
    key.set_fragment(None);
    key
}

impl RangeVersions {
    pub fn new<'a>(parts: impl Iterator<Item = &'a Part>) -> Self {
        let mut seen = HashSet::new();
        let mut repeated = HashSet::new();
        for part in parts.filter(|part| part.range.is_some()) {
            let key = object_url(&part.url);
            if !seen.insert(key.clone()) {
                repeated.insert(key);
            }
        }
        Self {
            repeated,
            current: Mutex::default(),
        }
    }

    async fn observe(
        &self,
        requested: &Url,
        resp: &reqwest::Response,
        range: ByteRange,
        path: &Path,
    ) -> Result<Option<String>> {
        let headers = resp.headers();
        let Some((start, end, Some(total))) = headers
            .get(header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(crate::probe::parse_content_range)
        else {
            return Err(Error::InvalidResponse(
                "media segment missing complete Content-Range".into(),
            ));
        };
        if headers.get_all(header::CONTENT_RANGE).iter().count() != 1
            || start != range.offset
            || end >= total
            || end.checked_sub(start).and_then(|n| n.checked_add(1)) != Some(range.length)
            || resp
                .content_length()
                .is_some_and(|length| length != range.length)
        {
            return Err(Error::InvalidResponse(
                "media segment Content-Range mismatch".into(),
            ));
        }
        let tag = headers
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .filter(|tag| {
                crate::multipath::strong_tag(tag)
                    && headers.get_all(header::ETAG).iter().count() == 1
            });
        let requested = object_url(requested);
        let resolved = object_url(resp.url());
        let missing_tag =
            || Error::Media("multiple ranges of one media object require a strong ETag".into());
        let identity = if let Some(tag) = tag {
            let mut digest = Sha256::new();
            digest.update(resolved.as_str());
            digest.update([0]);
            digest.update(total.to_be_bytes());
            digest.update(tag.as_bytes());
            RangeIdentity::Verified(crate::auth::hex(&digest.finalize()))
        } else if self.repeated.contains(&requested) {
            return Err(missing_tag());
        } else {
            RangeIdentity::Single(path.to_owned())
        };
        // Distinct playlist entries can redirect to one resource. Record even
        // an untagged first response before another worker checks the same URL.
        let mut current = self.current.lock().await;
        for key in [&requested, &resolved] {
            if let Some(known) = current.get(key)
                && known != &identity
            {
                return Err(match (known, &identity) {
                    (RangeIdentity::Verified(_), RangeIdentity::Verified(_)) => {
                        Error::RemoteChanged
                    }
                    _ => missing_tag(),
                });
            }
        }
        if requested != resolved {
            current.insert(requested, identity.clone());
        }
        current.insert(resolved, identity.clone());
        Ok(match identity {
            RangeIdentity::Verified(version) => Some(version),
            RangeIdentity::Single(_) => None,
        })
    }
}

/// Download `parts` into `dir` (skipping ones already there). Returns the
/// part files in order. `progress` gets bytes and part counts.
pub async fn fetch_parts(
    ctx: &FetchCtx<'_>,
    parts: &[Part],
    dir: &Path,
    prefix: &str,
) -> Result<Vec<PathBuf>> {
    fetch_checked(ctx, parts, dir, prefix, &RangeVersions::new(parts.iter())).await
}

pub(super) async fn fetch_checked(
    ctx: &FetchCtx<'_>,
    parts: &[Part],
    dir: &Path,
    prefix: &str,
    versions: &RangeVersions,
) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir).map_err(|e| io_context(e, dir))?;
    let directory = cache::DirectoryId::at(dir)?;
    let paths: Vec<PathBuf> = (0..parts.len())
        .map(|i| part_path(dir, prefix, i))
        .collect();
    let mut todo = Vec::new();
    for (i, p) in paths.iter().enumerate() {
        if ctx.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if parts[i].range.is_some() {
            todo.push(i);
            continue;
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
            fetch_with_retry(ctx, &parts[i], &paths[i], &keys, versions, directory).await?;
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
    versions: &RangeVersions,
    directory: cache::DirectoryId,
) -> Result<()> {
    if part.range.is_some() {
        let version = versions
            .current
            .lock()
            .await
            .get(&object_url(&part.url))
            .cloned();
        if let Some(RangeIdentity::Verified(version)) = version
            && let Some(size) = cache::verified_version(path, &version).await?
        {
            ctx.progress.add_stream_bytes(size);
            return Ok(());
        }
    }
    let mut attempt = 0;
    loop {
        match fetch_one(ctx, part, path, keys, versions, directory).await {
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
    let mut headers = scoped_headers(&ctx.headers, &ctx.origin, url);
    headers.remove(header::RANGE);
    headers.remove(header::IF_RANGE);
    headers.insert(
        header::ACCEPT_ENCODING,
        header::HeaderValue::from_static("identity"),
    );
    if let Some(r) = range {
        if r.length == 0 || r.offset.checked_add(r.length).is_none() {
            return Err(Error::Media("invalid segment range".into()));
        }
        headers.insert(
            header::RANGE,
            r.header()
                .parse()
                .map_err(|_| Error::InvalidHeader("media range".into()))?,
        );
    }
    let resp = tokio::select! {
        r = ctx.engine.send_scoped(url, &headers) => r.inspect_err(|e| if matches!(e, Error::Network(err) if err.is_connect()) { host.throttle(None) })?,
        _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
    };
    let status = resp.status();
    let ok = match range {
        Some(_) => status == StatusCode::PARTIAL_CONTENT,
        None => status == StatusCode::OK,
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
    if (range.is_none() && resp.headers().contains_key(header::CONTENT_RANGE))
        || resp
            .headers()
            .get_all(header::CONTENT_ENCODING)
            .iter()
            .any(|v| !v.as_bytes().eq_ignore_ascii_case(b"identity"))
    {
        return Err(Error::InvalidResponse(
            "unexpected media response encoding or range".into(),
        ));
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
    let (mut resp, _permit) = get(ctx, uri, None).await?;
    let bad_key = || {
        Error::Media(format!(
            "expected 16-byte AES-128 key at {}",
            crate::error::diagnostic_url(uri)
        ))
    };
    if resp.content_length().is_some_and(|n| n != 16) {
        return Err(bad_key());
    }
    let mut key = [0; 16];
    let mut filled = 0;
    loop {
        let chunk = tokio::select! {
            chunk = resp.chunk() => chunk?,
            _ = ctx.cancel.cancelled() => return Err(Error::Cancelled),
        };
        let Some(chunk) = chunk else { break };
        if chunk.len() > key.len() - filled {
            return Err(bad_key());
        }
        key[filled..filled + chunk.len()].copy_from_slice(&chunk);
        filled += chunk.len();
    }
    if filled != key.len() {
        return Err(bad_key());
    }
    cache.insert(uri.clone(), key);
    Ok(key)
}

async fn fetch_one(
    ctx: &FetchCtx<'_>,
    part: &Part,
    path: &Path,
    keys: &Mutex<HashMap<Url, [u8; 16]>>,
    versions: &RangeVersions,
    directory: cache::DirectoryId,
) -> Result<()> {
    let mut cipher = match &part.key {
        Some(k) => Some(Aes128Cbc::new(&key_for(ctx, &k.uri, keys).await?, &k.iv)),
        None => None,
    };
    let (resp, _permit) = get(ctx, &part.url, part.range).await?;
    let version = match part.range {
        Some(range) => versions.observe(&part.url, &resp, range, path).await?,
        None => None,
    };
    let expected = part
        .range
        .map(|r| r.length)
        .or_else(|| resp.content_length());
    let tmp = path.with_extension("tmp");
    let parent = path
        .parent()
        .ok_or_else(|| Error::State("media segment has no directory".into()))?;
    directory.verify(parent)?;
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
            if expected.is_some_and(|size| chunk.len() as u64 > size.saturating_sub(written)) {
                return Err(Error::InvalidResponse(
                    "media segment exceeds requested length".into(),
                ));
            }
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
        if written == 0 || expected.is_some_and(|n| written != n) {
            return Err(Error::InvalidResponse(format!(
                "segment {} returned {written} bytes, expected a complete, nonempty segment",
                crate::error::diagnostic_url(&part.url),
            )));
        }
        if let Some(c) = cipher.take() {
            plain.clear();
            c.finish(&mut plain)?;
            out.write_all(&plain).map_err(|e| io_context(e, &tmp))?;
            digest.update(&plain);
        }
        out.flush().map_err(|e| io_context(e, &tmp))?;
        if out.get_ref().metadata()?.len() == 0 {
            return Err(Error::InvalidResponse("empty decrypted segment".into()));
        }
        Ok(())
    }
    .await;
    ctx.progress.connection_finished();
    directory.verify(parent)?;
    if Identity::opened(out.get_ref(), false)? != Identity::at(&tmp, false)? {
        return Err(Error::State("media segment was replaced".into()));
    }
    match res {
        Ok(()) => {
            drop(out);
            std::fs::rename(&tmp, path).map_err(|e| io_context(e, path))?;
            let receipt = version.unwrap_or_default() + &crate::auth::hex(&digest.finalize());
            cache::record(path, &receipt)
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
    concat_cancellable(files, out, &CancelToken::new())
}

pub(super) fn concat_cancellable(
    files: &[PathBuf],
    out: &Path,
    cancel: &CancelToken,
) -> Result<()> {
    let tmp = out.with_extension("concat.tmp");
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let directory = cache::DirectoryId::at(parent)?;
    crate::download::remove_if_exists(&tmp)?;
    let mut w =
        std::io::BufWriter::new(std::fs::File::create_new(&tmp).map_err(|e| io_context(e, &tmp))?);
    let mut buf = vec![0; 256 * 1024];
    for f in files {
        let mut r = std::fs::File::open(f)?;
        loop {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let n = r.read(&mut buf)?;
            if n == 0 {
                break;
            }
            w.write_all(&buf[..n]).map_err(|e| io_context(e, &tmp))?;
        }
    }
    w.flush().map_err(|e| io_context(e, &tmp))?;
    directory.verify(parent)?;
    if Identity::opened(w.get_ref(), false)? != Identity::at(&tmp, false)? {
        return Err(Error::State("media concat file was replaced".into()));
    }
    drop(w);
    std::fs::rename(&tmp, out).map_err(|e| io_context(e, out))?;
    Ok(())
}
