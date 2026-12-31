//! Probing a URL before downloading (SPEC §3.1 step 1).

use reqwest::{
    Client, Method, Response, StatusCode, Url,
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
    /// Whether HEAD advertises ranges or a range probe succeeded.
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
    pub(crate) fn has_ranges(&self) -> bool {
        self.accepts_ranges && self.size.is_some()
    }

    /// An offset is useful across requests only when we can also check
    /// the HTTP representation. FTP probes SIZE and REST separately.
    pub fn resumable(&self) -> bool {
        self.has_ranges() && (self.final_url.scheme() == "ftp" || self.validator().is_some())
    }

    /// Validator to send as `If-Range` when resuming: a strong ETag if we
    /// have one, otherwise Last-Modified.
    pub fn validator(&self) -> Option<&str> {
        self.etag
            .as_deref()
            .filter(|e| crate::multipath::strong_tag(e))
            .or_else(|| {
                self.last_modified
                    .as_deref()
                    .filter(|date| httpdate::parse_http_date(date).is_ok())
            })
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
    let start = a.trim().parse().ok()?;
    let end = b.trim().parse().ok()?;
    if end < start || total.is_some_and(|size| end >= size) {
        return None;
    }
    Some((start, end, total))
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
    if matches!(status, StatusCode::OK | StatusCode::PARTIAL_CONTENT) {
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
    probe_with_redirects(client, url, headers, auth, true).await
}

/// Engine clients have automatic redirects disabled. Only discovery, playlists
/// and page requests can follow redirects, with headers rescoped on each hop.
pub(crate) async fn send(
    client: &Client,
    url: &Url,
    headers: &HeaderMap,
    mut auth: Option<&Authorizer>,
    method: Method,
    follow: bool,
) -> Result<Response> {
    let mut current = url.clone();
    let mut headers = headers.clone();
    for _ in 0..=10 {
        let rb = client
            .request(method.clone(), current.clone())
            .headers(headers.clone());
        let resp = crate::auth::apply(auth, rb, method.as_str(), &current)
            .send()
            .await?;
        if !follow || !matches!(resp.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            return Ok(resp);
        }
        let next = header_str(resp.headers(), header::LOCATION)
            .and_then(|location| current.join(&location).ok())
            .filter(|u| {
                matches!(u.scheme(), "http" | "https")
                    && u.username().is_empty()
                    && u.password().is_none()
            })
            .ok_or_else(|| Error::InvalidResponse("invalid HTTP redirect".into()))?;
        if next.origin() != current.origin() {
            headers = crate::download::scoped_headers(&headers, &current, &next);
            auth = None;
        }
        current = next;
    }
    Err(Error::InvalidResponse("too many HTTP redirects".into()))
}

pub(crate) async fn probe_with_redirects(
    client: &Client,
    url: &Url,
    headers: &HeaderMap,
    auth: Option<&Authorizer>,
    follow: bool,
) -> Result<RemoteInfo> {
    let head = send(client, url, headers, auth, Method::HEAD, follow).await;

    let mut info = None;
    match head {
        Ok(resp) if resp.status() == StatusCode::OK => {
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
            if advertised.as_deref() == Some("none") || i.has_ranges() {
                return Ok(i);
            }
            info = Some(i);
        }
        Ok(resp) => {
            tracing::debug!(status = %resp.status(), "HEAD failed, falling back to GET");
        }
        Err(e) => {
            tracing::debug!(error = %e, "HEAD errored, falling back to GET");
        }
    }

    let mut ranged = headers.clone();
    ranged.insert(header::RANGE, header::HeaderValue::from_static("bytes=0-0"));
    let resp = send(client, url, &ranged, auth, Method::GET, follow).await?;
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
        if cr.0 != 0
            || cr.1 != 0
            || h.get_all(header::CONTENT_RANGE).iter().count() != 1
            || content_length(h).is_some_and(|n| n != 1)
        {
            return Err(Error::InvalidResponse("invalid probe range".into()));
        }
        got.accepts_ranges = true;
        got.size = cr.2;
    } else {
        got.size = content_length(h);
    }
    // Do not download the body: drop the response (closes the connection
    // for a 200 that would stream the whole file).
    drop(resp);

    // Prefer metadata from HEAD where GET is missing it.
    if let Some(i) = info.filter(|i| i.final_url == got.final_url) {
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
