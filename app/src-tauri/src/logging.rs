//! tracing → daily rolling files in `~/Library/Logs/YDM/` (SPEC §2).

use tracing_appender::{non_blocking::WorkerGuard, rolling};
use tracing_subscriber::{EnvFilter, fmt, prelude::*};

/// Install the global subscriber. Keep the guard alive for the whole run so
/// buffered log lines are flushed on exit.
pub fn init() -> Option<WorkerGuard> {
    let dir = crate::paths::log_dir();
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    if std::fs::create_dir_all(&dir).is_err() {
        let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
        return None;
    }
    let appender = rolling::daily(&dir, "ydm.log");
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer().with_writer(writer).with_ansi(false))
        .with(fmt::layer().with_writer(std::io::stderr))
        .try_init();
    Some(guard)
}
