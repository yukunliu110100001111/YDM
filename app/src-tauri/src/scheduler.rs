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

use std::{sync::Mutex, time::Duration};

use engine::{
    CancelToken,
    schedule::{AfterDone, Outcome, Runner},
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager as _};

use crate::AppState;

const TICK: Duration = Duration::from_secs(20);
const COUNTDOWN_SECS: u64 = 60;

/// The pending "when done" action, if any.
#[derive(Default)]
pub struct Pending(Mutex<Option<CancelToken>>);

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
                            if let Outcome::WhenDone(action) = o {
                                start_countdown(&app, action);
                            }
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

fn start_countdown(app: &AppHandle, action: AfterDone) {
    if action == AfterDone::Nothing {
        return;
    }
    let token = CancelToken::new();
    if let Ok(mut p) = app.state::<Pending>().0.lock() {
        if let Some(old) = p.replace(token.clone()) {
            old.cancel();
        }
    }
    crate::show_main_window(app);
    let _ = app.emit(
        "power-countdown",
        Countdown {
            action,
            seconds: COUNTDOWN_SECS,
        },
    );
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(COUNTDOWN_SECS)) => {}
            _ = token.cancelled() => {
                tracing::info!(?action, "when-done action cancelled");
                return;
            }
        }
        if let Ok(mut p) = app.state::<Pending>().0.lock() {
            p.take();
        }
        let _ = app.emit("power-countdown-end", ());
        if let Err(e) = perform(&app, action).await {
            tracing::error!(?action, error = %e, "when-done action failed");
        }
    });
}

async fn perform(app: &AppHandle, action: AfterDone) -> Result<(), String> {
    tracing::info!(?action, "running when-done action");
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
        AfterDone::Sleep => run("pmset", &["sleepnow"]),
        AfterDone::Shutdown => {
            // Save progress first: shutting down kills YDM.
            app.state::<AppState>().manager.shutdown().await;
            run(
                "osascript",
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
    pending
        .0
        .lock()
        .ok()
        .and_then(|mut p| p.take())
        .map(|t| t.cancel())
        .is_some()
}
