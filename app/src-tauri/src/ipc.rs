//! Local IPC server for the native messaging host (SPEC §5.2).
//!
//! Listens on a Unix socket; each line is one versioned JSON request from
//! the browser extension (forwarded unchanged by `ydm-native-host`), each
//! reply is one JSON line.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine::settings::Settings;
use native_host::protocol::{CaptureRules, DownloadItem, Request, Response, parse_request};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

/// What the IPC server needs from the app. Implemented by the Tauri app and
/// by a fake in tests.
pub trait Backend: Send + Sync + 'static {
    fn settings(&self) -> Settings;
    /// Add a download directly; returns the task id.
    fn add(&self, item: &DownloadItem) -> Result<i64, String>;
    /// Show the "new download" dialog prefilled with this item.
    fn show_dialog(&self, item: DownloadItem);
}

/// Rules the extension applies before taking over a download.
pub fn capture_rules(s: &Settings) -> CaptureRules {
    let mut extensions: Vec<String> = if s.capture.extensions.is_empty() {
        s.categories
            .iter()
            .flat_map(|c| c.extensions.iter().cloned())
            .collect()
    } else {
        s.capture.extensions.clone()
    };
    for e in &mut extensions {
        *e = e.trim().trim_start_matches('.').to_ascii_lowercase();
    }
    extensions.retain(|e| !e.is_empty());
    extensions.sort();
    extensions.dedup();
    CaptureRules {
        enabled: s.capture.enabled,
        extensions,
        min_size: s.capture.min_size,
        blocked_domains: s.capture.blocked_domains.clone(),
        allowed_domains: s.capture.allowed_domains.clone(),
    }
}

fn with_versions(mut r: Response) -> Response {
    r.app_version = Some(engine::VERSION.to_string());
    r
}

fn valid_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// Handle one request line.
pub fn handle(backend: &dyn Backend, line: &[u8]) -> Response {
    let req = match parse_request(line) {
        Ok(r) => r,
        Err(resp) => return with_versions(*resp),
    };
    let resp = match req {
        Request::Hello { ext_version } => {
            tracing::info!(?ext_version, "browser extension connected");
            let mut r = Response::ok();
            r.rules = Some(capture_rules(&backend.settings()));
            r
        }
        Request::GetRules => {
            let mut r = Response::ok();
            r.rules = Some(capture_rules(&backend.settings()));
            r
        }
        Request::Download { item, show_dialog } => {
            if !valid_url(&item.url) {
                Response::error("bad_request", format!("unsupported URL: {}", item.url))
            } else if show_dialog.unwrap_or_else(|| backend.settings().capture.show_dialog) {
                backend.show_dialog(item);
                Response::ok()
            } else {
                match backend.add(&item) {
                    Ok(id) => Response {
                        task_ids: vec![id],
                        ..Response::ok()
                    },
                    Err(e) => Response::error("failed", e),
                }
            }
        }
        Request::DownloadMany { items } => {
            // The user already picked these in the extension's link list.
            let mut r = Response::ok();
            let mut errors = Vec::new();
            for item in items.iter().filter(|i| valid_url(&i.url)) {
                match backend.add(item) {
                    Ok(id) => r.task_ids.push(id),
                    Err(e) => errors.push(format!("{}: {e}", item.url)),
                }
            }
            if !errors.is_empty() {
                r.ok = !r.task_ids.is_empty();
                r.code = Some("failed".into());
                r.error = Some(errors.join("; "));
            }
            r
        }
    };
    with_versions(resp)
}

async fn serve_conn(backend: Arc<dyn Backend>, stream: UnixStream) -> std::io::Result<()> {
    let (rd, mut wr) = stream.into_split();
    let mut lines = BufReader::new(rd).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let b = backend.clone();
        let resp = tokio::task::spawn_blocking(move || handle(b.as_ref(), line.as_bytes()))
            .await
            .unwrap_or_else(|e| Response::error("failed", e.to_string()));
        let mut out = serde_json::to_vec(&resp).unwrap_or_else(|_| b"{\"ok\":false}".to_vec());
        out.push(b'\n');
        wr.write_all(&out).await?;
    }
    Ok(())
}

/// Bind the socket, replacing a stale one left by a crash. Fails if another
/// YDM instance is already listening.
pub async fn bind(path: &Path) -> std::io::Result<UnixListener> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if path.exists() {
        if UnixStream::connect(path).await.is_ok() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                format!("{} is in use by another YDM", path.display()),
            ));
        }
        std::fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    // Only this user may talk to the app.
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Accept connections forever.
pub async fn serve(listener: UnixListener, backend: Arc<dyn Backend>) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let b = backend.clone();
                tokio::spawn(async move {
                    if let Err(e) = serve_conn(b, stream).await {
                        tracing::debug!(error = %e, "ipc connection ended");
                    }
                });
            }
            Err(e) => {
                tracing::warn!(error = %e, "ipc accept failed");
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }
    }
}

/// Socket path shared with the native host.
pub fn socket_path() -> PathBuf {
    native_host::protocol::socket_path()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        settings: Mutex<Settings>,
        added: Mutex<Vec<DownloadItem>>,
        dialogs: Mutex<Vec<DownloadItem>>,
    }

    impl Backend for Fake {
        fn settings(&self) -> Settings {
            self.settings.lock().unwrap().clone()
        }
        fn add(&self, item: &DownloadItem) -> Result<i64, String> {
            let mut a = self.added.lock().unwrap();
            a.push(item.clone());
            Ok(a.len() as i64)
        }
        fn show_dialog(&self, item: DownloadItem) {
            self.dialogs.lock().unwrap().push(item);
        }
    }

    #[test]
    fn rules_default_to_category_extensions() {
        let s = Settings::default();
        let r = capture_rules(&s);
        assert!(r.enabled);
        for e in ["zip", "pdf", "mp4", "dmg", "mp3"] {
            assert!(r.extensions.iter().any(|x| x == e), "{e} missing");
        }
        let mut s = Settings::default();
        s.capture.extensions = vec![".ZIP".into(), "iso".into(), " ".into()];
        assert_eq!(capture_rules(&s).extensions, vec!["iso", "zip"]);
    }

    #[test]
    fn hello_download_and_errors() {
        let f = Fake::default();
        f.settings.lock().unwrap().capture.show_dialog = false;

        let r = handle(&f, br#"{"v":1,"type":"hello","ext_version":"0.1.0"}"#);
        assert!(r.ok);
        assert_eq!(r.app_version.as_deref(), Some(engine::VERSION));
        assert!(r.rules.is_some());

        let r = handle(
            &f,
            br#"{"v":1,"type":"download","item":{"url":"https://h/a.zip","cookies":"k=v"}}"#,
        );
        assert!(r.ok, "{r:?}");
        assert_eq!(r.task_ids, vec![1]);
        assert_eq!(f.added.lock().unwrap()[0].cookies.as_deref(), Some("k=v"));

        // Dialog requested explicitly.
        let r = handle(
            &f,
            br#"{"v":1,"type":"download","item":{"url":"https://h/b.zip"},"show_dialog":true}"#,
        );
        assert!(r.ok && r.task_ids.is_empty());
        assert_eq!(f.dialogs.lock().unwrap().len(), 1);

        let r = handle(&f, br#"{"v":1,"type":"download","item":{"url":"ftp://x"}}"#);
        assert_eq!(r.code.as_deref(), Some("bad_request"));
        let r = handle(&f, br#"{"v":2,"type":"hello"}"#);
        assert_eq!(r.code.as_deref(), Some("version_mismatch"));
        assert_eq!(r.app_version.as_deref(), Some(engine::VERSION));

        let r = handle(
            &f,
            br#"{"v":1,"type":"download_many","items":[{"url":"https://h/1"},{"url":"javascript:x"},{"url":"https://h/2"}]}"#,
        );
        assert!(r.ok);
        assert_eq!(r.task_ids, vec![2, 3]);
    }

    #[tokio::test]
    async fn socket_roundtrip_and_stale_socket() {
        let dir = std::env::temp_dir().join(format!("ydm-ipc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.sock");
        // A stale socket file from a crashed run is replaced.
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        let listener = bind(&path).await.unwrap();
        // A live one is not.
        assert!(bind(&path).await.is_err());
        let fake = Arc::new(Fake::default());
        tokio::spawn(serve(listener, fake.clone()));

        let s = UnixStream::connect(&path).await.unwrap();
        let (rd, mut wr) = s.into_split();
        let mut lines = BufReader::new(rd).lines();
        for _ in 0..2 {
            wr.write_all(b"{\"v\":1,\"type\":\"get_rules\"}\n")
                .await
                .unwrap();
            let line = lines.next_line().await.unwrap().unwrap();
            let r: Response = serde_json::from_str(&line).unwrap();
            assert!(r.ok && r.rules.is_some());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
