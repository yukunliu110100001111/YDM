//! Clipboard monitor (SPEC §4, can be turned off): when a downloadable
//! link is copied, offer it in the "new download" dialog.
//!
//! Polls `pbpaste` (macOS) once a second while enabled; the text present
//! when monitoring starts is ignored so turning it on doesn't pop up old
//! links.

use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager as _};

use crate::{AppState, browser::Capture, ipc::capture_rules};

const TICK: Duration = Duration::from_secs(1);

fn read_clipboard() -> Option<String> {
    let out = std::process::Command::new("pbpaste").output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn spawn(app: AppHandle) {
    if !cfg!(target_os = "macos") {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let mut last: Option<String> = None;
        let mut was_on = false;
        loop {
            tokio::time::sleep(TICK).await;
            let state = app.state::<AppState>();
            let settings = match state.settings.read() {
                Ok(s) => s.clone(),
                Err(_) => continue,
            };
            if !settings.clipboard_monitor {
                was_on = false;
                continue;
            }
            let Some(text) = tokio::task::spawn_blocking(read_clipboard)
                .await
                .ok()
                .flatten()
            else {
                continue;
            };
            let first = !was_on;
            was_on = true;
            if last.as_deref() == Some(text.as_str()) {
                continue;
            }
            last = Some(text.clone());
            if first {
                continue;
            }
            let rules = capture_rules(&settings);
            let Some(url) = engine::clipboard::downloadable_url(&text, &rules.extensions) else {
                continue;
            };
            tracing::info!(%url, "download link copied");
            let capture = Capture {
                file_name: engine::category::guess_name(&url),
                media: engine::media::MediaKind::detect(&url, None),
                url,
                file_size: None,
                headers: Vec::new(),
                page_url: None,
                mime: None,
                title: None,
            };
            if let Ok(mut p) = state.captures.lock() {
                p.push(capture);
            }
            crate::show_main_window(&app);
            let _ = app.emit("capture", ());
        }
    });
}
