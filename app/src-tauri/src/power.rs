//! Resume downloads after the system wakes from sleep (SPEC §3.3).
//!
//! Detecting sleep without native notifications: a timer ticks every few
//! seconds; if the wall clock jumped much further than the timer, the
//! machine was asleep. Only pending retries run right away instead of
//! waiting for the automatic retry delay. Network changes are covered by
//! the engine's automatic retry of temporary errors.

use std::time::{Duration, SystemTime};

use engine::Manager;

const TICK: Duration = Duration::from_secs(5);
const JUMP: Duration = Duration::from_secs(30);

pub fn spawn(manager: Manager) {
    tauri::async_runtime::spawn(async move {
        let mut last = SystemTime::now();
        loop {
            tokio::time::sleep(TICK).await;
            let now = SystemTime::now();
            let gap = now.duration_since(last).unwrap_or_default();
            last = now;
            if gap > JUMP {
                tracing::info!(?gap, "woke from sleep, retrying transient failures");
                if let Err(e) = manager.retry_pending_after_wake() {
                    tracing::warn!(error = %e, "retry after wake failed");
                }
            }
        }
    });
}
