//! Scheduled queues (SPEC §4) and the "when done" actions.
//!
//! Every 20 s the engine's [`Runner`] checks the schedules from the
//! settings. When a scheduled queue has finished and the schedule asks for
//! sleep / shut down / quit, the UI gets a `power-countdown` event and the
//! action runs after 60 s unless cancelled (`cancel_power_action`).
//!
//! macOS permissions:
//! - Sleep: `pmset sleepnow`, no special permission.
//! - Shut down: asks System Events via AppleScript; the first time macOS
//!   asks the user to allow YDM to control "System Events" (Privacy &
//!   Security → Automation). Open apps may still cancel the shutdown.
//! - Quit: closes YDM (downloads are paused and resume on next start).

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use engine::{
    CancelToken,
    schedule::{AfterDone, Completion, Runner},
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager as _};

use crate::AppState;

const TICK: Duration = Duration::from_secs(20);
const COUNTDOWN_SECS: u64 = 60;

/// The pending "when done" action, if any.
#[derive(Default)]
pub struct Pending(Mutex<Option<Arc<CancelToken>>>);

impl Pending {
    fn begin(&self) -> Option<Arc<CancelToken>> {
        let token = Arc::new(CancelToken::new());
        if let Some(old) = self.0.lock().ok()?.replace(token.clone()) {
            old.cancel();
        }
        Some(token)
    }

    fn cancel(&self) -> bool {
        self.0
            .lock()
            .ok()
            .and_then(|mut p| p.take())
            .map(|t| t.cancel())
            .is_some()
    }

    /// Cancellation or replacement may race with the final timer tick. Only
    /// the current countdown can claim the action or dismiss its own banner.
    fn finish(&self, token: &Arc<CancelToken>) -> bool {
        let Ok(mut pending) = self.0.lock() else {
            return false;
        };
        pending
            .take_if(|current| Arc::ptr_eq(current, token))
            .is_some()
    }
}

#[derive(Clone, Serialize)]
struct Countdown {
    action: AfterDone,
    seconds: u64,
}

pub fn spawn(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut runner = Runner::new();
        loop {
            let state = app.state::<AppState>();
            let schedules = state
                .settings
                .read()
                .map(|s| s.schedules.clone())
                .unwrap_or_default();
            let m = state.manager.clone();
            match m.local_time() {
                Ok(now) => match runner.tick(&m, &schedules, now).await {
                    Ok(outcomes) => {
                        for o in outcomes {
                            tracing::info!(?o, "schedule");
                        }
                        for completed in runner.take_completions() {
                            start_countdown(&app, completed);
                        }
                    }
                    Err(e) => tracing::warn!(error = %e, "schedule tick failed"),
                },
                Err(e) => tracing::warn!(error = %e, "no local time"),
            }
            tokio::time::sleep(TICK).await;
        }
    });
}

fn still_valid(app: &AppHandle, completed: &mut Completion) -> bool {
    let state = app.state::<AppState>();
    let Ok(s) = state.settings.read() else {
        return false;
    };
    let m = &state.manager;
    m.local_time()
        .and_then(|now| completed.still_valid(m, &s.schedules, now))
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not recheck scheduled action");
            false
        })
}

fn supports_countdown(action: AfterDone, macos: bool) -> bool {
    match action {
        AfterDone::Quit => true,
        AfterDone::Nothing => false,
        AfterDone::Sleep | AfterDone::Shutdown => macos,
    }
}

fn start_countdown(app: &AppHandle, mut completed: Completion) {
    let action = completed.action();
    if !supports_countdown(action, cfg!(target_os = "macos"))
        || !still_valid(app, &mut completed)
        || app.get_webview_window("main").is_none()
    {
        return;
    }
    let pending = app.state::<Pending>();
    let Some(token) = pending.begin() else {
        return;
    };
    crate::show_main_window(app);
    if let Err(e) = app.emit(
        "power-countdown",
        Countdown {
            action,
            seconds: COUNTDOWN_SECS,
        },
    ) {
        pending.finish(&token);
        tracing::warn!(error = %e, "could not announce scheduled action");
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(COUNTDOWN_SECS);
        let execute = loop {
            tokio::select! {
                _ = token.cancelled() => return,
                _ = tokio::time::sleep_until(deadline) => break still_valid(&app, &mut completed),
                _ = tokio::time::sleep(TICK) => {
                    if !still_valid(&app, &mut completed) {
                        break false;
                    }
                }
            }
        };
        if !app.state::<Pending>().finish(&token) {
            return;
        }
        let _ = app.emit("power-countdown-end", ());
        if !execute {
            tracing::info!(?action, "scheduled action no longer applicable");
            return;
        }
        if let Err(e) = perform(&app, action) {
            tracing::error!(?action, error = %e, "when-done action failed");
        }
    });
}

fn perform(app: &AppHandle, action: AfterDone) -> Result<(), String> {
    tracing::info!(?action, "running when-done action");
    #[cfg(target_os = "macos")]
    let run = |cmd: &str, args: &[&str]| -> Result<(), String> {
        let st = std::process::Command::new(cmd)
            .args(args)
            .status()
            .map_err(|e| format!("{cmd}: {e}"))?;
        st.success()
            .then_some(())
            .ok_or_else(|| format!("{cmd} exited with {st}"))
    };
    match action {
        AfterDone::Nothing => Ok(()),
        #[cfg(not(target_os = "macos"))]
        AfterDone::Sleep | AfterDone::Shutdown => {
            Err("power action unavailable on this platform".into())
        }
        #[cfg(target_os = "macos")]
        AfterDone::Sleep => run("/usr/bin/pmset", &["sleepnow"]),
        #[cfg(target_os = "macos")]
        AfterDone::Shutdown => {
            // We already verified that no work is active. RunEvent::Exit
            // shuts the manager down if macOS actually exits. An Automation
            // denial or a cancelled shutdown must not stop future downloads.
            run(
                "/usr/bin/osascript",
                &["-e", "tell application \"System Events\" to shut down"],
            )
        }
        AfterDone::Quit => {
            app.exit(0);
            Ok(())
        }
    }
}

/// Cancel a pending sleep / shutdown / quit.
#[tauri::command]
pub fn cancel_power_action(pending: tauri::State<'_, Pending>) -> bool {
    pending.cancel()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_macos_advertises_power_commands() {
        for action in [AfterDone::Sleep, AfterDone::Shutdown] {
            assert!(!supports_countdown(action, false));
            assert!(supports_countdown(action, true));
        }
        for macos in [false, true] {
            assert!(supports_countdown(AfterDone::Quit, macos));
            assert!(!supports_countdown(AfterDone::Nothing, macos));
        }
    }

    #[test]
    fn cancellation_and_replacement_win_over_a_stale_timer() {
        let pending = Pending::default();
        let first = pending.begin().unwrap();
        let next = pending.begin().unwrap();
        assert!(first.is_cancelled());
        assert!(!pending.finish(&first));
        assert!(pending.cancel());
        assert!(next.is_cancelled());
        assert!(!pending.finish(&next));
        let last = pending.begin().unwrap();
        assert!(pending.finish(&last));
        assert!(!pending.finish(&last));
        assert!(!pending.cancel());
    }
}
