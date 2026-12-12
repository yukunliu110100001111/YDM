//! Automatic updates (SPEC Phase 7) with tauri-plugin-updater.
//!
//! Releases are published on GitHub (see docs/release.md): the app reads
//! `latest.json` from the latest release and verifies the downloaded update
//! with the public key compiled into this build (`YDM_UPDATER_PUBKEY` at
//! build time). Builds without a key cannot update themselves.

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager as _};
use tauri_plugin_updater::UpdaterExt;

use crate::AppState;

/// Public key (contents of the `.pub` file from `tauri signer generate`).
pub const PUBKEY: Option<&str> = option_env!("YDM_UPDATER_PUBKEY");

pub fn plugin() -> tauri::plugin::TauriPlugin<tauri::Wry, tauri_plugin_updater::Config> {
    let b = tauri_plugin_updater::Builder::new();
    match PUBKEY.filter(|k| !k.trim().is_empty()) {
        Some(k) => b.pubkey(k.trim()).build(),
        None => b.build(),
    }
}

fn configured() -> Result<(), String> {
    if PUBKEY.is_some_and(|k| !k.trim().is_empty()) {
        Ok(())
    } else {
        Err("this build has no update key; download new versions from the releases page".into())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateInfo {
    pub version: String,
    pub current_version: String,
    pub notes: Option<String>,
}

async fn find(app: &AppHandle) -> Result<Option<tauri_plugin_updater::Update>, String> {
    configured()?;
    let updater = app.updater().map_err(|e| e.to_string())?;
    updater.check().await.map_err(|e| e.to_string())
}

/// Check for a newer version.
#[tauri::command]
pub async fn check_update(app: AppHandle) -> Result<Option<UpdateInfo>, String> {
    Ok(find(&app).await?.map(|u| UpdateInfo {
        version: u.version.clone(),
        current_version: u.current_version.clone(),
        notes: u.body.clone(),
    }))
}

/// Download and install the update, save download progress, then restart.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<(), String> {
    let Some(update) = find(&app).await? else {
        return Ok(());
    };
    let mut got = 0u64;
    let progress_app = app.clone();
    update
        .download_and_install(
            move |n, total| {
                got += n as u64;
                let _ = progress_app.emit("update-progress", (got, total));
            },
            || tracing::info!("update downloaded"),
        )
        .await
        .map_err(|e| e.to_string())?;
    tracing::info!(version = %update.version, "update installed, restarting");
    app.state::<AppState>().manager.shutdown().await;
    app.restart();
}

/// Check once at startup (if enabled) and tell the UI.
pub fn check_on_startup(app: AppHandle) {
    let enabled = app
        .state::<AppState>()
        .settings
        .read()
        .map(|s| s.check_updates)
        .unwrap_or(false);
    if !enabled || configured().is_err() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        match check_update(app.clone()).await {
            Ok(Some(info)) => {
                tracing::info!(version = %info.version, "update available");
                let _ = app.emit("update-available", info);
            }
            Ok(None) => {}
            Err(e) => tracing::info!(error = %e, "update check failed"),
        }
    });
}
