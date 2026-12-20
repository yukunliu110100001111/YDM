//! Engine error type.
//!
//! Callers (CLI, UI) need to tell retryable errors from permanent ones
//! (SPEC §3.3); see [`Error::is_retryable`].

use std::{borrow::Cow, fmt, io};

/// Safe for diagnostic logs only. Do not change the actual request URL.
pub fn diagnostic_url(url: &reqwest::Url) -> String {
    let mut clean = url.clone();
    clean.set_query(None);
    clean.set_fragment(None);
    if clean.set_username("").is_err() || clean.set_password(None).is_err() {
        return "[URL]".into();
    }
    clean.to_string()
}

fn display_url(raw: &str) -> String {
    reqwest::Url::parse(raw).map_or_else(|_| "[URL]".into(), |url| diagnostic_url(&url))
}

/// External tools and playlist parsers can embed links in other messages.
fn diagnostic_text(text: &str) -> Cow<'_, str> {
    let lower = text.to_ascii_lowercase();
    if ["cookie:", "authorization:", "x-api-key:"]
        .iter()
        .any(|name| lower.contains(name))
    {
        return Cow::Borrowed("[sensitive header omitted]");
    }
    if !text.contains("://") {
        return Cow::Borrowed(text);
    }
    let mut clean = String::new();
    for token in text.split_inclusive(char::is_whitespace) {
        if let Some(end) = token.find("://") {
            let prefix = token[..end].trim_end_matches(|c: char| {
                c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')
            });
            clean.push_str(prefix);
            clean.push_str(&display_url(token[prefix.len()..].trim_end()));
            clean.push_str(&token[token.trim_end().len()..]);
        } else {
            clean.push_str(token);
        }
    }
    Cow::Owned(clean)
}

/// Result alias used throughout the engine.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Errors produced by the engine.
#[derive(thiserror::Error)]
pub enum Error {
    /// Local filesystem error (disk full, permission denied, ...).
    #[error("I/O error: {}", diagnostic_text(&.0.to_string()))]
    Io(#[from] io::Error),

    /// The given URL could not be parsed or uses an unsupported scheme.
    #[error("invalid URL: {}", diagnostic_text(.0))]
    InvalidUrl(String),

    /// Transport-level failure: DNS, connect, TLS, timeout, reset, truncated body.
    #[error("network error: {}", diagnostic_text(&.0.to_string()))]
    Network(#[source] reqwest::Error),

    /// The server answered with an unexpected HTTP status.
    #[error("HTTP {status} from {}", display_url(.url))]
    Http { status: u16, url: String },

    /// The server sent something we cannot use (bad Content-Range, short body, ...).
    #[error("invalid response: {}", diagnostic_text(.0))]
    InvalidResponse(String),

    /// The remote file changed since the download started (ETag/Last-Modified
    /// or size differ). The download has to be restarted.
    #[error("the remote file has changed since the download started; download it again")]
    RemoteChanged,

    /// Another download is already writing to this destination.
    #[error("another download is already saving to {}", .0.display())]
    TargetBusy(std::path::PathBuf),

    /// The finished file does not have the expected size.
    #[error("size mismatch: expected {expected} bytes, got {actual}")]
    SizeMismatch { expected: u64, actual: u64 },

    /// The saved download state could not be read or written.
    #[error("download state error: {}", diagnostic_text(.0))]
    State(String),

    /// A request header supplied by the caller is malformed.
    #[error("invalid request header")]
    InvalidHeader(String),

    /// The server ignored our Range request (answered 200 with the whole
    /// file) although it previously advertised range support.
    #[error("the server ignored the Range request")]
    RangeIgnored,

    /// Internal: a slow connection is being dropped and reopened.
    #[error("slow connection, reconnecting")]
    SlowConnection,

    /// The download was cancelled (paused) by the caller.
    #[error("download cancelled")]
    Cancelled,

    /// DRM-protected media (Widevine, FairPlay, PlayReady, SAMPLE-AES...).
    /// YDM never tries to get around DRM (SPEC §6).
    #[error("this video is DRM-protected ({}) and cannot be downloaded", diagnostic_text(.0))]
    Drm(String),

    /// A playlist / manifest could not be understood.
    #[error("invalid media playlist: {}", diagnostic_text(.0))]
    Media(String),

    /// ffmpeg / yt-dlp missing or failed.
    #[error("{}", diagnostic_text(.0))]
    Tool(String),

    /// The finished file does not match the expected MD5 / SHA-256.
    #[error("{algo} checksum mismatch: expected {expected}, got {actual}")]
    Checksum {
        algo: String,
        expected: String,
        actual: String,
    },

    /// FTP failure. `retryable` is false for permanent (5xx) replies such
    /// as "file not found" or "login incorrect".
    #[error("FTP error: {}", diagnostic_text(.message))]
    Ftp { message: String, retryable: bool },
}

// Derived Debug would reveal private fields even when Display is safe.
impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        if let Some(status) = e.status() {
            return Error::Http {
                status: status.as_u16(),
                url: e.url().map(|u| u.to_string()).unwrap_or_default(),
            };
        }
        Error::Network(e.without_url())
    }
}

impl Error {
    /// Whether retrying the same request later may succeed.
    ///
    /// Retryable: timeouts, connection resets, truncated bodies, 408/429/5xx.
    /// Not retryable: 4xx (404, 403, ...), local I/O errors (disk full,
    /// permission denied), remote file changed, cancellation.
    pub fn is_retryable(&self) -> bool {
        match self {
            Error::Network(e) => !(e.is_builder() || e.is_redirect()),
            Error::Http { status, .. } => is_retryable_status(*status),
            Error::InvalidResponse(_) | Error::SlowConnection => true,
            Error::Ftp { retryable, .. } => *retryable,
            Error::Io(_)
            | Error::InvalidUrl(_)
            | Error::InvalidHeader(_)
            | Error::RangeIgnored
            | Error::RemoteChanged
            | Error::TargetBusy(_)
            | Error::SizeMismatch { .. }
            | Error::State(_)
            | Error::Cancelled
            | Error::Drm(_)
            | Error::Media(_)
            | Error::Tool(_)
            | Error::Checksum { .. } => false,
        }
    }

    /// HTTP status of an [`Error::Http`], if any.
    pub fn http_status(&self) -> Option<u16> {
        match self {
            Error::Http { status, .. } => Some(*status),
            _ => None,
        }
    }
}

/// 408 Request Timeout, 429 Too Many Requests and all 5xx are retryable.
pub fn is_retryable_status(status: u16) -> bool {
    status == 408 || status == 429 || (500..600).contains(&status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_error_converts_and_displays() {
        let err: Error = io::Error::new(io::ErrorKind::PermissionDenied, "nope").into();
        assert!(matches!(err, Error::Io(_)));
        assert_eq!(err.to_string(), "I/O error: nope");
        assert!(!err.is_retryable());
    }

    #[test]
    fn status_classification() {
        let http = |status| Error::Http {
            status,
            url: String::new(),
        };
        assert!(http(503).is_retryable());
        assert!(http(500).is_retryable());
        assert!(http(429).is_retryable());
        assert!(http(408).is_retryable());
        assert!(!http(404).is_retryable());
        assert!(!http(403).is_retryable());
        assert!(!http(410).is_retryable());
        assert!(!Error::RemoteChanged.is_retryable());
        assert!(!Error::TargetBusy("/tmp/a".into()).is_retryable());
        assert!(Error::InvalidResponse("short".into()).is_retryable());
    }

    #[test]
    fn diagnostics_hide_credentials_queries_fragments_and_headers() {
        let url = "https://private:private@example.test:8443/path?token=private#private";
        let http = Error::Http {
            status: 503,
            url: url.into(),
        };
        assert!(http.is_retryable());
        assert_eq!(
            http.to_string(),
            "HTTP 503 from https://example.test:8443/path"
        );
        for error in [
            http,
            Error::InvalidHeader("Authorization: Bearer private".into()),
            Error::InvalidUrl("://private?token=private".into()),
            Error::Media(format!("missing quality {url} in manifest")),
            Error::Tool(format!("could not read {url}")),
            Error::Tool("error: Authorization: Bearer private".into()),
        ] {
            assert!(!format!("{error} {error:?}").contains("private"));
        }
    }
}
