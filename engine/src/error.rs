//! Engine error type.
//!
//! Variants will grow as features land. Keep them specific: callers (CLI, UI)
//! need to tell retryable errors from permanent ones (SPEC §3.3).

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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_error_converts_and_displays() {
        let err: Error = io::Error::new(io::ErrorKind::PermissionDenied, "nope").into();
        assert!(matches!(err, Error::Io(_)));
        assert_eq!(err.to_string(), "I/O error: nope");
    }
}
