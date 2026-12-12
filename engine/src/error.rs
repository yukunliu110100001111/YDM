//! Engine error type.
//!
//! Callers (CLI, UI) need to tell retryable errors from permanent ones
//! (SPEC §3.3); see [`Error::is_retryable`].

use std::io;

/// Result alias used throughout the engine.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Errors produced by the engine.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Local filesystem error (disk full, permission denied, ...).
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    /// The given URL could not be parsed or uses an unsupported scheme.
    #[error("invalid URL: {0}")]
    InvalidUrl(String),

    /// Transport-level failure: DNS, connect, TLS, timeout, reset, truncated body.
    #[error("network error: {0}")]
    Network(#[source] reqwest::Error),

    /// The server answered with an unexpected HTTP status.
    #[error("HTTP {status} from {url}")]
    Http { status: u16, url: String },

    /// The server sent something we cannot use (bad Content-Range, short body, ...).
    #[error("invalid response: {0}")]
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
    #[error("download state error: {0}")]
    State(String),

    /// A request header supplied by the caller is malformed.
    #[error("invalid header: {0}")]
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
    #[error("this video is DRM-protected ({0}) and cannot be downloaded")]
    Drm(String),

    /// A playlist / manifest could not be understood.
    #[error("invalid media playlist: {0}")]
    Media(String),

    /// ffmpeg / yt-dlp missing or failed.
    #[error("{0}")]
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
    #[error("FTP error: {message}")]
    Ftp { message: String, retryable: bool },
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        if let Some(status) = e.status() {
            return Error::Http {
                status: status.as_u16(),
                url: e.url().map(|u| u.to_string()).unwrap_or_default(),
            };
        }
        Error::Network(e)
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
}
