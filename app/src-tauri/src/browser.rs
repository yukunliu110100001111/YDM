//! Browser integration: the IPC backend for captured downloads and the
//! native-host manifest install/repair (SPEC §5.2).

use std::path::PathBuf;
use std::sync::Arc;

use engine::settings::Settings;
use native_host::install;
use native_host::protocol::DownloadItem;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager as _};

use crate::AppState;
use crate::commands::{AddTask, add_task_to};
use crate::ipc;
pub(crate) mod handoff;
use handoff::Handoffs;

/// A captured download waiting for the user in the "new download" dialog.
#[derive(Debug, Clone, Serialize)]
pub struct Capture {
    pub request_id: Option<String>,
    pub expires_at: Option<u64>,
    pub url: String,
    pub file_name: Option<String>,
    pub file_size: Option<u64>,
    pub headers: Vec<(String, String)>,
    pub page_url: Option<String>,
    /// Set when the URL is an HLS/DASH playlist (sniffed video).
    pub media: Option<engine::media::MediaKind>,
    pub mime: Option<String>,
    pub title: Option<String>,
}

/// Browser-suggested names may be full paths; keep only the last component.
fn base_name(name: Option<&str>) -> Option<String> {
    let n = name?.rsplit(['/', '\\']).next()?.trim();
    (!n.is_empty()).then(|| n.to_string())
}

impl From<DownloadItem> for Capture {
    fn from(item: DownloadItem) -> Self {
        Self {
            request_id: None,
            expires_at: None,
            file_name: base_name(item.filename.as_deref()),
            file_size: item.file_size,
            headers: item.request_headers(),
            page_url: item.page_url.as_deref().and_then(|s| item.source_url(s)),
            media: engine::media::MediaKind::detect(&item.url, item.mime.as_deref()),
            mime: item.mime.clone(),
            title: item.title.clone(),
            url: item.url,
        }
    }
}

struct AppBackend(AppHandle, Arc<Handoffs>);

impl ipc::Backend for AppBackend {
    fn settings(&self) -> Settings {
        let state = self.0.state::<AppState>();
        state.settings.read().map(|s| s.clone()).unwrap_or_default()
    }

    fn add(&self, item: &DownloadItem) -> Result<i64, String> {
        let state = self.0.state::<AppState>();
        let media = engine::media::MediaKind::detect(&item.url, item.mime.as_deref()).map(|kind| {
            engine::MediaSpec {
                kind,
                video: None,
                audio: None,
            }
        });
        let file_name = match &media {
            Some(_) => item
                .title
                .as_deref()
                .map(|t| format!("{}.mp4", t.trim()))
                .filter(|t| t.len() > 4),
            None => base_name(item.filename.as_deref()),
        };
        let task = AddTask {
            url: item.url.clone(),
            file_name,
            media,
            headers: item.request_headers(),
            start: true,
            ..AddTask::default()
        };
        add_task_to(&state, task).map(|id| id.0)
    }

    fn handoffs(&self) -> &Handoffs {
        &self.1
    }

    fn dismiss(&self, id: &str) {
        let state = self.0.state::<AppState>();
        if let Ok(mut queue) = state.captures.lock() {
            queue.retain(|c| c.request_id.as_deref() != Some(id));
        }
        let _ = self.0.emit("capture-ended", id);
    }

    fn show_dialog(&self, item: DownloadItem, request: Option<(&str, u64)>) -> Result<(), String> {
        if self.0.get_webview_window("main").is_none() {
            return Err("YDM window unavailable".into());
        }
        crate::show_main_window(&self.0);
        let state = self.0.state::<AppState>();
        let mut pending = state
            .captures
            .lock()
            .map_err(|_| "YDM capture queue unavailable")?;
        let mut capture = Capture::from(item);
        if let Some((id, expires)) = request {
            capture.request_id = Some(id.to_owned());
            capture.expires_at = Some(expires);
        }
        pending.push(capture);
        if let Err(e) = self.0.emit("capture", ()) {
            pending.pop();
            return Err(e.to_string());
        }
        Ok(())
    }
}

/// Start the socket server the native host talks to.
pub fn start_ipc(app: &AppHandle) {
    let handoffs = Arc::new(Handoffs::default());
    app.manage(handoffs.clone());
    let backend: Arc<dyn ipc::Backend> = Arc::new(AppBackend(app.clone(), handoffs));
    let path = ipc::socket_path();
    tauri::async_runtime::spawn(async move {
        match ipc::bind(&path).await {
            Ok(listener) => {
                tracing::info!(socket = %path.display(), "browser IPC listening");
                ipc::serve(listener, backend).await;
            }
            Err(e) => tracing::error!(error = %e, "browser IPC unavailable"),
        }
    });
}

#[tauri::command]
pub fn cancel_capture(handoffs: tauri::State<'_, Arc<Handoffs>>, request_id: String) {
    handoffs.cancel(&request_id);
}

#[tauri::command]
pub fn submit_capture(
    state: tauri::State<'_, AppState>,
    handoffs: tauri::State<'_, Arc<Handoffs>>,
    request_id: String,
    task: AddTask,
) -> Result<engine::TaskId, String> {
    handoffs.claim(&request_id, &task.url)?;
    let added = add_task_to(&state, task);
    handoffs.finish(&request_id, added.as_ref().ok().map(|id| id.0));
    added
}

#[tauri::command]
pub async fn refresh_capture(
    state: tauri::State<'_, AppState>,
    handoffs: tauri::State<'_, Arc<Handoffs>>,
    request_id: String,
    id: engine::TaskId,
    url: String,
    headers: Option<Vec<(String, String)>>,
) -> Result<(), String> {
    handoffs.claim(&request_id, &url)?;
    let saved = crate::commands::refresh_task_url(state, id, url, headers).await;
    handoffs.finish(&request_id, saved.as_ref().ok().map(|_| id.0));
    saved
}

/// The `ydm-native-host` executable: `$YDM_NATIVE_HOST`, else next to the
/// app executable (`YDM.app/Contents/MacOS/` when bundled).
pub fn host_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("YDM_NATIVE_HOST") {
        return Some(PathBuf::from(p));
    }
    let exe = std::env::current_exe().ok()?;
    Some(
        exe.parent()?
            .join(format!("ydm-native-host{}", std::env::consts::EXE_SUFFIX)),
    )
}

#[derive(Debug, Clone, Serialize)]
pub struct BrowserStatus {
    pub browser: String,
    pub manifest: PathBuf,
    /// `ok`, `installed`, `missing_browser`, `needs_repair`, `failed`.
    pub status: &'static str,
    pub detail: Option<String>,
}

fn to_status(r: install::Report) -> BrowserStatus {
    let (status, detail) = match r.status {
        install::Status::Installed => ("ok", None),
        install::Status::Written => ("installed", None),
        install::Status::BrowserMissing => ("missing_browser", None),
        install::Status::NeedsRepair(d) => ("needs_repair", Some(d)),
        install::Status::Failed(d) => ("failed", Some(d)),
    };
    BrowserStatus {
        browser: r.browser.to_string(),
        manifest: r.manifest,
        status,
        detail,
    }
}

fn paths() -> Result<(PathBuf, PathBuf), String> {
    let home = install::home_dir().ok_or("user profile directory is not set")?;
    let host = host_path().ok_or("cannot locate ydm-native-host")?;
    Ok((home, host))
}

/// Install/repair manifests (on every start, and from the Settings button).
pub fn repair() -> Result<Vec<BrowserStatus>, String> {
    let (home, host) = paths()?;
    let reports = install::install(&home, &host);
    for r in &reports {
        tracing::info!("browser integration: {r}");
    }
    Ok(reports.into_iter().map(to_status).collect())
}

pub fn status() -> Result<Vec<BrowserStatus>, String> {
    let (home, host) = paths()?;
    Ok(install::check(&home, &host)
        .into_iter()
        .map(to_status)
        .collect())
}

#[tauri::command]
pub fn browser_integration_status() -> Result<Vec<BrowserStatus>, String> {
    status()
}

#[tauri::command]
pub fn repair_browser_integration() -> Result<Vec<BrowserStatus>, String> {
    repair()
}

/// Captured downloads not yet shown (the window may not have been loaded
/// when they arrived).
#[tauri::command]
pub fn take_captures(state: tauri::State<'_, AppState>) -> Vec<Capture> {
    state
        .captures
        .lock()
        .map(|mut p| std::mem::take(&mut *p))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_from_item() {
        let c = Capture::from(DownloadItem {
            url: "https://h/f.zip".into(),
            filename: Some("/Users/me/Downloads/f.zip".into()),
            cookies: Some("a=1".into()),
            ..Default::default()
        });
        assert_eq!(c.file_name.as_deref(), Some("f.zip"));
        assert_eq!(c.headers, vec![("Cookie".to_string(), "a=1".to_string())]);
        assert_eq!(base_name(Some("  ")), None);
        assert_eq!(base_name(Some("a\\b.txt")).as_deref(), Some("b.txt"));
    }
}
