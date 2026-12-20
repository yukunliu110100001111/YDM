//! Probing a URL before downloading (SPEC §3.1 step 1).

use reqwest::{
    Client, Response, StatusCode, Url,
    header::{self, HeaderMap},
};

use crate::{
    Error, Result,
    auth::Authorizer,
    filename::{self, FALLBACK_NAME},
};

/// What we learned about a remote file.
#[derive(Clone, PartialEq, Eq, serde::Serialize)]
pub struct RemoteInfo {
    /// URL after following redirects.
    #[serde(serialize_with = "ser_url")]
    pub final_url: Url,
    /// Size in bytes, if the server told us.
    pub size: Option<u64>,
    /// Whether byte ranges are supported (verified, not just advertised).
    pub accepts_ranges: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// Sanitised file name from Content-Disposition or the URL.
    pub filename: String,
    /// `Content-Type`, if sent.
    #[serde(default)]
    pub content_type: Option<String>,
}

impl std::fmt::Debug for RemoteInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteInfo")
            .field("final_url", &crate::error::diagnostic_url(&self.final_url))
            .field("size", &self.size)
            .field("accepts_ranges", &self.accepts_ranges)
            .finish_non_exhaustive()
    }
}

fn ser_url<S: serde::Serializer>(u: &Url, s: S) -> std::result::Result<S::Ok, S::Error> {
    s.serialize_str(u.as_str())
}

impl RemoteInfo {
    /// Multi-connection download and resume are possible.
    pub fn resumable(&self) -> bool {
        self.accepts_ranges && self.size.is_some()
    }

    /// Validator to send as `If-Range` when resuming: a strong ETag if we
    /// have one, otherwise Last-Modified.
    pub fn validator(&self) -> Option<&str> {
        self.etag
            .as_deref()
            .filter(|e| !e.starts_with("W/"))
            .or(self.last_modified.as_deref())
    }
}

fn header_str(h: &HeaderMap, name: header::HeaderName) -> Option<String> {
    h.get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn content_length(h: &HeaderMap) -> Option<u64> {
    header_str(h, header::CONTENT_LENGTH)?.parse().ok()
}

/// Parse `bytes START-END/TOTAL` (TOTAL may be `*`).
pub(crate) fn parse_content_range(v: &str) -> Option<(u64, u64, Option<u64>)> {
    let rest = v.trim().strip_prefix("bytes")?.trim_start();
    let (range, total) = rest.split_once('/')?;
    let (a, b) = range.split_once('-')?;
    let total = match total.trim() {
        "*" => None,
        t => Some(t.parse().ok()?),
    };
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?, total))
}

fn name_for(h: &HeaderMap, url: &Url) -> String {
    let raw = header_str(h, header::CONTENT_DISPOSITION)
        .and_then(|cd| filename::from_content_disposition(&cd))
        .or_else(|| filename::from_url(url))
        .unwrap_or_else(|| FALLBACK_NAME.to_string());
    filename::sanitize(&raw)
}

fn check_status(resp: &Response) -> Result<()> {
    let status = resp.status();
    if status.is_success() {
        Ok(())
    } else {
        Err(Error::Http {
            status: status.as_u16(),
            url: resp.url().to_string(),
        })
    }
}

/// Probe `url`: HEAD first; if HEAD fails or does not clearly advertise
/// ranges, verify with `GET` + `Range: bytes=0-0`.
pub async fn probe(
    client: &Client,
    url: &Url,
    headers: &HeaderMap,
    auth: Option<&Authorizer>,
) -> Result<RemoteInfo> {
    let rb = client.head(url.clone()).headers(headers.clone());
    let head = crate::auth::apply(auth, rb, "HEAD", url).send().await;

    let mut info = None;
    match head {
        Ok(resp) if resp.status().is_success() => {
            let h = resp.headers();
            let advertised = header_str(h, header::ACCEPT_RANGES).map(|v| v.to_ascii_lowercase());
            let i = RemoteInfo {
                final_url: resp.url().clone(),
                size: content_length(h),
                accepts_ranges: advertised.as_deref() == Some("bytes"),
                etag: header_str(h, header::ETAG),
                last_modified: header_str(h, header::LAST_MODIFIED),
                filename: name_for(h, resp.url()),
                content_type: header_str(h, header::CONTENT_TYPE),
            };
            // Explicit "none" is trusted; anything other than a clear
            // "bytes" + size gets verified with a range request.
            if advertised.as_deref() == Some("none") || i.resumable() {
                return Ok(i);
            }
            info = Some(i);
        }
        Ok(resp) => {
            tracing::debug!(status = %resp.status(), "HEAD failed, falling back to GET");
        }
        Err(e) => {
            tracing::debug!(error = %e.without_url(), "HEAD errored, falling back to GET");
        }
    }

    let rb = client.get(url.clone()).headers(headers.clone());
    let resp = crate::auth::apply(auth, rb, "GET", url)
        .header(header::RANGE, "bytes=0-0")
        .send()
        .await?;
    let h = resp.headers();
    // With no usable HEAD, even 0-0 is unsatisfiable for an empty resource.
    let empty = resp.status() == StatusCode::RANGE_NOT_SATISFIABLE
        && header_str(h, header::CONTENT_RANGE).as_deref() == Some("bytes */0");
    if !empty {
        check_status(&resp)?;
    }
    let final_url = resp.url().clone();
    let mut got = RemoteInfo {
        final_url: final_url.clone(),
        size: None,
        accepts_ranges: false,
        etag: header_str(h, header::ETAG),
        last_modified: header_str(h, header::LAST_MODIFIED),
        filename: name_for(h, &final_url),
        content_type: header_str(h, header::CONTENT_TYPE),
    };
    if empty {
        got.size = Some(0);
    } else if resp.status() == StatusCode::PARTIAL_CONTENT {
        let cr = header_str(h, header::CONTENT_RANGE)
            .and_then(|v| parse_content_range(&v))
            .ok_or_else(|| Error::InvalidResponse("206 without valid Content-Range".into()))?;
        got.accepts_ranges = cr.0 == 0;
        got.size = cr.2;
    } else {
        got.size = content_length(h);
    }
    // Do not download the body: drop the response (closes the connection
    // for a 200 that would stream the whole file).
    drop(resp);

    // Prefer metadata from HEAD where GET is missing it.
    if let Some(i) = info {
        got.etag = got.etag.or(i.etag);
        got.last_modified = got.last_modified.or(i.last_modified);
        got.content_type = got.content_type.or(i.content_type);
        if got.size.is_none() && got.accepts_ranges {
            got.size = i.size;
        }
    }
    Ok(got)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_range_parsing() {
        assert_eq!(
            parse_content_range("bytes 0-0/100"),
            Some((0, 0, Some(100)))
        );
        assert_eq!(parse_content_range("bytes 5-9/*"), Some((5, 9, None)));
        assert_eq!(parse_content_range("bytes */100"), None);
        assert_eq!(parse_content_range("items 0-1/2"), None);
    }
}
