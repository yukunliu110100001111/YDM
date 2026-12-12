//! YDM download engine.
//!
//! This crate contains the download core and must not depend on any UI code.
//! Phase 0 only provides the crate skeleton and the error type; the download
//! logic arrives in Phase 1 (see `SPEC.md` and `PROGRESS.md`).

// Fallible I/O and network operations in the engine must never panic
// (SPEC §8). Tests may still use unwrap/expect.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod error;

pub use error::{Error, Result};

/// Engine version, taken from the crate manifest.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Human-readable engine identifier, e.g. `ydm-engine 0.1.0`.
pub fn version_string() -> String {
    format!("ydm-engine {VERSION}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_string_contains_version() {
        assert!(version_string().ends_with(VERSION));
        assert!(version_string().starts_with("ydm-engine "));
    }
}
