//! Automatic updates (SPEC Phase 7) with tauri-plugin-updater.
//!
//! Releases are published on GitHub (see docs/release.md): the app reads
//! `latest.json` from the latest release and verifies the downloaded update
//! with the public key compiled into this build (`YDM_UPDATER_PUBKEY` at
//! build time). Builds without a key cannot update themselves.

use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};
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

/// Keep the exact artifact offered at check time. A second check may revoke it,
/// but must never silently substitute a different build under the same button.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Offer {
    version: String,
    url: String,
    signature: String,
    sha256: Option<String>,
}

static OFFER: Mutex<Option<Offer>> = Mutex::new(None);
static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

impl Offer {
    fn new(
        version: &str,
        url: &str,
        signature: &str,
        metadata: &serde_json::Value,
    ) -> Result<Self, String> {
        if !url.starts_with("https://") || signature.trim().is_empty() {
            return Err("YDM requires a signed HTTPS update".into());
        }
        let mut digest = None;
        let entries = metadata.get("platforms").and_then(|p| p.as_object());
        for platform in entries.into_iter().flat_map(|p| p.values()) {
            if platform["url"] != url || platform["signature"] != signature {
                continue;
            }
            if let Some(value) = platform.get("sha256") {
                if digest.is_some_and(|earlier| earlier != value) {
                    return Err("conflicting SHA256 metadata".into());
                }
                digest = Some(value);
            }
        }
        let sha256 = match digest.or_else(|| metadata.get("sha256")) {
            None => None,
            Some(value) => {
                let hex = value.as_str().unwrap_or_default();
                if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err("invalid SHA256 metadata".into());
                }
                Some(hex.to_ascii_lowercase())
            }
        };
        Ok(Self {
            version: version.into(),
            url: url.into(),
            signature: signature.into(),
            sha256,
        })
    }

    fn from_update(u: &tauri_plugin_updater::Update) -> Result<Self, String> {
        Self::new(
            &u.version,
            u.download_url.as_str(),
            &u.signature,
            &u.raw_json,
        )
    }
}

fn check_offer(expected: Option<&Offer>, actual: &Offer) -> Result<(), String> {
    if expected == Some(actual) {
        Ok(())
    } else {
        Err("update changed or was not checked; please check again".into())
    }
}

/// Keep prior signed packages for manual recovery. Never overwrite an earlier
/// package or use a server-supplied filename in the local filesystem.
fn cache_verified(cache: &Path, offer: &Offer, bytes: &[u8]) -> Result<PathBuf, String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    std::fs::create_dir_all(cache).map_err(|e| e.to_string())?;
    let dir = cache.join(format!("{}-{now}", std::process::id()));
    std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let name = if cfg!(windows) {
        "installer.exe"
    } else if cfg!(target_os = "macos") {
        "YDM.app.tar.gz"
    } else {
        "installer.deb"
    };
    let path = dir.join(name);
    let result = (|| {
        std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
        let hash = engine::checksum::file_hash(&path, engine::HashAlgo::Sha256)
            .map_err(|e| e.to_string())?;
        if offer.sha256.as_ref().is_some_and(|want| *want != hash) {
            return Err("downloaded update SHA256 mismatch".into());
        }
        std::fs::write(dir.join("installer.sig"), &offer.signature).map_err(|e| e.to_string())?;
        std::fs::write(dir.join("SHA256SUMS.txt"), format!("{hash}  {name}\n"))
            .map_err(|e| e.to_string())?;
        Ok(path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(dir);
    }
    result
}

async fn confirm(app: &AppHandle, offer: &Offer) -> bool {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
    let chinese = app
        .state::<AppState>()
        .settings
        .read()
        .is_ok_and(|settings| crate::i18n::resolve(&settings.language) == crate::i18n::Lang::Zh);
    let text = if chinese {
        format!("安装 YDM {} 并重新启动？\n{}", offer.version, offer.url)
    } else {
        format!("Install YDM {} and restart?\n{}", offer.version, offer.url)
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .message(text)
        .buttons(MessageDialogButtons::OkCancel)
        .show(move |accepted| {
            let _ = tx.send(accepted);
        });
    rx.await.unwrap_or(false)
}

async fn find(app: &AppHandle) -> Result<Option<tauri_plugin_updater::Update>, String> {
    configured()?;
    let updater = app
        .updater_builder()
        .configure_client(|client| client.https_only(true))
        .build()
        .map_err(|e| e.to_string())?;
    let Some(update) = updater.check().await.map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    // Tauri 2.14 requires signed-version validation when restoring metadata.
    // The plugin authenticates the version and the package on download and
    // again immediately before install. SHA256 is supplemental and optional.
    updater
        .restore_update(update.raw_json)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn check_update(app: AppHandle) -> Result<Option<UpdateInfo>, String> {
    let update = find(&app).await?;
    let offer = update.as_ref().map(Offer::from_update).transpose()?;
    *OFFER.lock().map_err(|_| "update state unavailable")? = offer;
    Ok(update.map(|u| UpdateInfo {
        version: u.version,
        current_version: u.current_version,
        notes: u.body,
    }))
}

#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<(), String> {
    configured()?;
    let _guard = INSTALL
        .try_lock()
        .map_err(|_| "an update is already in progress")?;
    let expected = OFFER.lock().map_err(|_| "update state unavailable")?.take();
    if expected.is_none() {
        return Err("check for updates before installing".into());
    }
    let update = find(&app)
        .await?
        .ok_or("the update is no longer available")?;
    let actual = Offer::from_update(&update)?;
    check_offer(expected.as_ref(), &actual)?;
    if !confirm(&app, &actual).await {
        return Err("update cancelled".into());
    }
    let mut got = 0u64;
    let progress_app = app.clone();
    let bytes = update
        .download(
            move |n, total| {
                got += n as u64;
                let _ = progress_app.emit("update-progress", (got, total));
            },
            || tracing::info!("update downloaded"),
        )
        .await
        .map_err(|e| e.to_string())?;
    let cache = app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join("updates");
    let bytes = tokio::task::spawn_blocking(move || {
        let path = cache_verified(&cache, &actual, &bytes)?;
        tracing::info!(path = %path.display(), "verified package retained");
        Ok::<_, String>(bytes)
    })
    .await
    .map_err(|e| e.to_string())??;

    // Windows installers exit the process from inside install(). Drain the
    // manager before that point. On failure restart the old app and scheduler.
    #[cfg(windows)]
    app.state::<AppState>().manager.shutdown().await;
    let result = tokio::task::spawn_blocking(move || update.install(bytes))
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r.map_err(|e| e.to_string()));
    #[cfg(windows)]
    if let Err(error) = &result {
        tracing::error!(%error, "installer failed, restarting current YDM");
        app.restart();
    }
    result?;
    #[cfg(not(windows))]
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const URL: &str = "https://example.test/ydm";
    const SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn preflight_binds_release_url_version_and_signature() {
        let expected = Offer::new("0.2.0", URL, "signature", &json!({})).unwrap();
        assert!(check_offer(None, &expected).is_err());
        assert!(check_offer(Some(&expected), &expected).is_ok());
        for actual in [
            Offer::new("0.3.0", URL, "signature", &json!({})).unwrap(),
            Offer::new(
                "0.2.0",
                "https://example.test/other",
                "signature",
                &json!({}),
            )
            .unwrap(),
            Offer::new("0.2.0", URL, "other", &json!({})).unwrap(),
        ] {
            assert!(check_offer(Some(&expected), &actual).is_err());
        }
        assert!(Offer::new("0.2.0", URL, "", &json!({})).is_err());
        assert!(Offer::new("0.2.0", "http://example.test/ydm", "signed", &json!({})).is_err());
    }

    #[test]
    fn optional_sha256_is_checked_only_for_the_selected_artifact() {
        let metadata = json!({"platforms": {
            "darwin-x86_64": {"url":"https://example.test/other","signature":"other","sha256":"bad"},
            "darwin-aarch64": {"url":URL,"signature":"signed","sha256":SHA256}
        }});
        let offer = Offer::new("1.0", URL, "signed", &metadata).unwrap();
        assert_eq!(offer.sha256.as_deref(), Some(SHA256));
        let malformed = json!({"url": URL, "signature":"signed", "sha256":"bad"});
        assert!(Offer::new("1.0", URL, "signed", &malformed).is_err());
        let cache = std::env::temp_dir().join(format!("ydm-updater-test-{}", std::process::id()));
        std::fs::create_dir(&cache).unwrap();
        assert!(cache_verified(&cache, &offer, b"wrong bytes").is_err());
        let path = cache_verified(&cache, &offer, b"abc").unwrap();
        assert_eq!(std::fs::read(path).unwrap(), b"abc");
        std::fs::remove_dir_all(cache).unwrap();
    }
}
