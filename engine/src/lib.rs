//! YDM download engine.
//!
//! This crate contains the download core and must not depend on any UI code.
//!
//! ```no_run
//! # async fn demo() -> engine::Result<()> {
//! use engine::{CancelToken, DownloadRequest, Engine, EngineConfig, Output, Progress};
//! let engine = Engine::new(EngineConfig::default())?;
//! let req = DownloadRequest::new("https://example.com/file.zip", Output::Dir("/tmp".into()));
//! let done = engine.download(req, Progress::new(), CancelToken::new()).await?;
//! println!("saved to {}", done.path.display());
//! # Ok(()) }
//! ```

// Fallible I/O and network operations in the engine must never panic
// (SPEC §8). Tests may still use unwrap/expect.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod auth;
pub mod batch;
pub mod cancel;
pub mod category;
pub mod checksum;
pub mod clipboard;
pub mod download;
pub mod error;
pub(crate) mod file_identity;
pub mod filename;
pub mod ftp;
pub mod grabber;
pub mod limit;
pub mod manager;
pub mod media;
mod multipath;
pub mod network;
pub use multipath::LinkSnapshot;
pub mod probe;
pub mod progress;
pub mod proxy;
pub mod quarantine;
pub mod retry;
pub mod schedule;
pub mod settings;
pub mod state;
pub mod store;
pub mod targets;
pub mod vault;

pub use auth::Credentials;
pub use cancel::CancelToken;
pub use checksum::{Checksum, HashAlgo};
pub use download::{
    Completed, DownloadRequest, Engine, EngineConfig, MAX_CONNECTIONS, OnStarted, Output,
    SlowPolicy, Started,
};
pub use error::{Error, Result};
pub use limit::RateLimiter;
pub use manager::{
    DEFAULT_QUEUE, Event, Manager, ManagerConfig, MediaSpec, NewTask, QueueId, QueueInfo, TaskId,
    TaskInfo, TaskStatus,
};
pub use probe::RemoteInfo;
pub use progress::{Progress, ProgressSnapshot, SegmentState};
pub use proxy::{ProxyMode, ProxySettings};
pub use reqwest::Url;
pub use retry::RetryPolicy;
pub use store::{FileStore, StateStore};
pub use targets::TargetCheck;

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
