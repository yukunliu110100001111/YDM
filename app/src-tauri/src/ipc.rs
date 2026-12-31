//! Local IPC server for the native messaging host (SPEC §5.2).
//!
//! Listens on a Unix socket or local Windows named pipe. The native host
//! forwards one versioned JSON request per line and receives one JSON reply.

use crate::browser::handoff::Handoffs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine::settings::Settings;
use native_host::protocol::{CaptureRules, DownloadItem, Request, Response, parse_request};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};

/// What the IPC server needs from the app. Implemented by the Tauri app and
/// by a fake in tests.
pub trait Backend: Send + Sync + 'static {
    fn settings(&self) -> Settings;
    /// Add a download directly; returns the task id.
    fn add(&self, item: &DownloadItem) -> Result<i64, String>;
    /// Show the "new download" dialog prefilled with this item.
    fn show_dialog(&self, item: DownloadItem, request: Option<(&str, u64)>) -> Result<(), String>;
    fn handoffs(&self) -> &Handoffs;
    fn dismiss(&self, _request_id: &str) {}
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
    engine::Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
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
                Response::error("bad_request", "unsupported URL")
            } else if show_dialog.unwrap_or_else(|| backend.settings().capture.show_dialog) {
                // Old automatic capture clients cancel their browser download
                // even when the dialog is abandoned. Fail closed for those.
                if show_dialog.is_none() {
                    return with_versions(Response::error(
                        "version_mismatch",
                        "update the browser extension",
                    ));
                }
                match backend.show_dialog(item, None) {
                    Ok(()) => Response::ok(),
                    Err(e) => Response::error("app_unavailable", e),
                }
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
        Request::TakeOver {
            item,
            request_id,
            expires_at,
        } => {
            let settings = backend.settings().capture;
            let handoffs = backend.handoffs();
            if !settings.enabled || !valid_url(&item.url) {
                Response::error("cancelled", "capture unavailable")
            } else if let Err(reply) = handoffs.begin(&request_id, &item.url, expires_at) {
                *reply
            } else if settings.show_dialog {
                match backend.show_dialog(item, Some((&request_id, expires_at))) {
                    Ok(()) => handoffs.status(&request_id, false, false),
                    Err(e) => {
                        handoffs.cancel(&request_id);
                        Response::error("app_unavailable", e)
                    }
                }
            } else {
                match handoffs.claim(&request_id, &item.url) {
                    Ok(()) => {
                        let result = backend.add(&item);
                        handoffs.finish(&request_id, result.ok());
                        handoffs.status(&request_id, false, false)
                    }
                    Err(e) => Response::error("cancelled", e),
                }
            }
        }
        Request::CaptureStatus { request_id, cancel } => {
            let reply = backend.handoffs().status(&request_id, cancel, true);
            if !reply.ok {
                backend.dismiss(&request_id);
            }
            reply
        }
        Request::DownloadMany { items } => {
            // The user already picked these in the extension's link list.
            let mut r = Response::ok();
            for (index, item) in items.iter().enumerate() {
                if valid_url(&item.url)
                    && let Ok(id) = backend.add(item)
                {
                    r.task_ids.push(id);
                } else {
                    r.failed_indices.push(index);
                }
            }
            if !r.failed_indices.is_empty() {
                r.ok = !r.task_ids.is_empty();
                r.code = Some("failed".into());
                r.error = Some(format!("{} downloads not added", r.failed_indices.len()));
            }
            r
        }
    };
    with_versions(resp)
}

async fn serve_conn(
    backend: Arc<dyn Backend>,
    stream: impl AsyncRead + AsyncWrite + Unpin,
) -> std::io::Result<()> {
    let (rd, mut wr) = tokio::io::split(stream);
    let mut reader = BufReader::new(rd);
    loop {
        let mut line = Vec::new();
        let limit = native_host::framing::MAX_MESSAGE + 1;
        if (&mut reader)
            .take(limit as u64)
            .read_until(b'\n', &mut line)
            .await?
            == 0
        {
            break;
        }
        if line.pop() != Some(b'\n') {
            return Err(std::io::Error::other(
                "incomplete or oversized browser message",
            ));
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let b = backend.clone();
        let resp = tokio::task::spawn_blocking(move || handle(b.as_ref(), &line))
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
#[cfg(unix)]
pub async fn bind(path: &Path) -> std::io::Result<UnixListener> {
    use std::{
        io::ErrorKind,
        os::unix::fs::{FileTypeExt, MetadataExt},
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match path.symlink_metadata() {
        Ok(meta) if !meta.file_type().is_socket() => {
            return Err(std::io::Error::new(
                ErrorKind::AlreadyExists,
                "IPC path is not a socket",
            ));
        }
        Ok(meta) => {
            match UnixStream::connect(path).await {
                Ok(_) => {
                    return Err(std::io::Error::new(
                        ErrorKind::AddrInUse,
                        "YDM is already listening",
                    ));
                }
                Err(e) if e.kind() == ErrorKind::ConnectionRefused => {}
                Err(e) => return Err(e),
            }
            // Only remove the same stale socket we probed, never a regular
            // file, a symlink, or a new listener that appeared in the meantime.
            let current = path.symlink_metadata()?;
            if !current.file_type().is_socket()
                || meta.dev() != current.dev()
                || meta.ino() != current.ino()
            {
                return Err(std::io::Error::new(
                    ErrorKind::AlreadyExists,
                    "IPC path changed",
                ));
            }
            std::fs::remove_file(path)?;
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = UnixListener::bind(path)?;
    // Only this user may talk to the app.
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Accept connections forever.
#[cfg(unix)]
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

#[cfg(windows)]
use native_host::windows::Session;
#[cfg(windows)]
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

#[cfg(any(windows, test))]
async fn serve_pipe(
    backend: Arc<dyn Backend>,
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    client_proof: &[u8],
    server_proof: &[u8],
) -> std::io::Result<()> {
    let mut proof = [0; 32];
    stream.read_exact(&mut proof).await?;
    if proof != client_proof {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "incorrect browser session",
        ));
    }
    stream.write_all(server_proof).await?;
    serve_conn(backend, stream).await
}

#[cfg(windows)]
pub async fn bind(path: &Path) -> std::io::Result<(NamedPipeServer, Session)> {
    let session = tokio::task::spawn_blocking(Session::generate).await??;
    let server = ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .create(session.pipe_name())?;
    // Only publish after successfully claiming the local pipe name.
    let path = path.to_owned();
    let copy = session.clone();
    tokio::task::spawn_blocking(move || copy.publish(&path)).await??;
    Ok((server, session))
}

#[cfg(windows)]
pub async fn serve((mut server, session): (NamedPipeServer, Session), backend: Arc<dyn Backend>) {
    loop {
        if let Err(e) = server.connect().await {
            tracing::warn!(error = %e, "IPC pipe connection failed");
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            continue;
        }
        // Keep ownership of the pipe name while handling each connection.
        let stream = server;
        server = match ServerOptions::new()
            .reject_remote_clients(true)
            .create(session.pipe_name())
        {
            Ok(next) => next,
            Err(e) => {
                tracing::error!(error = %e, "could not renew browser IPC listener");
                return;
            }
        };
        let session = session.clone();
        let backend = backend.clone();
        tokio::spawn(async move {
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(30),
                serve_pipe(
                    backend,
                    stream,
                    session.client_proof(),
                    session.server_proof(),
                ),
            )
            .await;
            if let Ok(Err(e)) = result {
                tracing::debug!(error = %e, "IPC pipe connection ended");
            }
        });
    }
}

/// Socket path or Windows discovery file shared with the native host.
pub fn socket_path() -> PathBuf {
    native_host::protocol::socket_path()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        handoffs: Handoffs,
        settings: Mutex<Settings>,
        added: Mutex<Vec<DownloadItem>>,
        dialogs: Mutex<Vec<DownloadItem>>,
        unavailable: bool,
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
        fn handoffs(&self) -> &Handoffs {
            &self.handoffs
        }
        fn show_dialog(
            &self,
            item: DownloadItem,
            _request: Option<(&str, u64)>,
        ) -> Result<(), String> {
            if self.unavailable {
                return Err("window unavailable".into());
            }
            self.dialogs.lock().unwrap().push(item);
            Ok(())
        }
    }

    #[test]
    fn automatic_capture_needs_a_committed_task_and_rejects_replays() {
        let fake = Fake::default();
        let id = "12345678-1234-4000-8000-123456789abc";
        let url = "https://site.test/file.zip";
        let expiry = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
            + 60_000;
        let msg = serde_json::to_vec(&serde_json::json!({
            "v":1,"type":"take_over","request_id":id,"expires_at":expiry,"item":{"url":url}
        }))
        .unwrap();
        let reply = handle(&fake, &msg);
        assert_eq!(reply.code.as_deref(), Some("pending"));
        assert!(reply.task_ids.is_empty());
        assert_eq!(fake.dialogs.lock().unwrap().len(), 1);
        assert!(!handle(&fake, &msg).ok);
        assert_eq!(fake.dialogs.lock().unwrap().len(), 1);
        let status = |cancel| {
            handle(
                &fake,
                &serde_json::to_vec(&serde_json::json!({
                    "v":1,"type":"capture_status","request_id":id,"cancel":cancel,
                }))
                .unwrap(),
            )
        };
        fake.handoffs.claim(id, url).unwrap();
        fake.handoffs.finish(id, Some(42));
        assert_eq!(status(false).task_ids, vec![42]);
        assert_eq!(status(true).task_ids, vec![42]);

        let direct = Fake::default();
        direct.settings.lock().unwrap().capture.show_dialog = false;
        let r = handle(&direct, &msg);
        assert_eq!(r.task_ids, vec![1]);
        assert_eq!(r.request_id.as_deref(), Some(id));
        assert!(!handle(&direct, &msg).ok);
        assert_eq!(direct.added.lock().unwrap().len(), 1);
    }

    #[test]
    fn legacy_automatic_capture_cannot_mistake_a_dialog_for_a_commit() {
        let fake = Fake::default();
        let reply = handle(
            &fake,
            br#"{"v":1,"type":"download","item":{"url":"https://example.invalid/a.zip"}}"#,
        );
        assert!(!reply.ok);
        assert!(fake.dialogs.lock().unwrap().is_empty());
    }

    #[test]
    fn unavailable_dialog_does_not_acknowledge_a_capture() {
        let fake = Fake {
            unavailable: true,
            ..Default::default()
        };
        let result = handle(&fake, br#"{"v":1,"type":"download","item":{"url":"https://example.invalid/a.zip"},"show_dialog":true}"#);
        assert!(!result.ok);
        assert_eq!(result.code.as_deref(), Some("app_unavailable"));
        assert!(fake.dialogs.lock().unwrap().is_empty());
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
        assert_eq!(r.failed_indices, vec![1]);
        assert!(!r.error.unwrap().contains("javascript"));
    }

    #[tokio::test]
    async fn pipe_requires_matching_session_before_handling_a_download() {
        for accepted in [false, true] {
            let fake = Arc::new(Fake::default());
            let (mut client, server) = tokio::io::duplex(1024);
            let mut data = vec![if accepted { b'a' } else { b'x' }; 32];
            data.extend_from_slice(br#"{"v":1,"type":"download","item":{"url":"https://example.invalid/test.zip"},"show_dialog":true}"#);
            data.push(b'\n');
            client.write_all(&data).await.unwrap();
            client.shutdown().await.unwrap();
            let result = serve_pipe(fake.clone(), server, &[b'a'; 32], &[b'b'; 32]).await;
            let mut reply = Vec::new();
            client.read_to_end(&mut reply).await.unwrap();
            if accepted {
                result.unwrap();
                assert_eq!(&reply[..32], &[b'b'; 32]);
                assert!(serde_json::from_slice::<Response>(&reply[32..]).unwrap().ok);
                assert_eq!(fake.dialogs.lock().unwrap().len(), 1);
            } else {
                assert_eq!(
                    result.unwrap_err().kind(),
                    std::io::ErrorKind::PermissionDenied
                );
                assert!(reply.is_empty());
                assert!(fake.dialogs.lock().unwrap().is_empty());
            }
        }
    }

    #[tokio::test]
    async fn a_truncated_request_never_creates_a_task() {
        let fake = Arc::new(Fake::default());
        let (mut client, server) = tokio::io::duplex(1024);
        client.write_all(br#"{"v":1,"type":"download","item":{"url":"https://example.invalid/x.zip"},"show_dialog":false}"#).await.unwrap();
        client.shutdown().await.unwrap();
        assert!(serve_conn(fake.clone(), server).await.is_err());
        assert!(fake.added.lock().unwrap().is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn binding_preserves_unrelated_files_and_symlinks() {
        let dir = std::env::temp_dir().join(format!("ydm-bind-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let regular = dir.join("existing.txt");
        let link = dir.join("link");
        std::fs::write(&regular, b"preserve me").unwrap();
        std::os::unix::fs::symlink(&regular, &link).unwrap();
        assert!(bind(&regular).await.is_err());
        assert!(bind(&link).await.is_err());
        assert!(link.is_symlink());
        assert_eq!(std::fs::read(&regular).unwrap(), b"preserve me");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_pipe_roundtrip_in_a_temporary_profile() {
        use tokio::net::windows::named_pipe::ClientOptions;
        let dir = std::env::temp_dir().join(format!("ydm-pipe-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("session.json");
        let listener = bind(&path).await.unwrap();
        let session = Session::read(&path).unwrap();
        let server = tokio::spawn(serve(listener, Arc::new(Fake::default())));
        let mut client = ClientOptions::new().open(session.pipe_name()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            client.write_all(session.client_proof()).await.unwrap();
            let mut proof = [0; 32];
            client.read_exact(&mut proof).await.unwrap();
            assert_eq!(proof, session.server_proof());
            client
                .write_all(b"{\"v\":1,\"type\":\"get_rules\"}\n")
                .await
                .unwrap();
            let line = BufReader::new(client)
                .lines()
                .next_line()
                .await
                .unwrap()
                .unwrap();
            let reply: Response = serde_json::from_str(&line).unwrap();
            assert!(reply.ok && reply.rules.is_some());
        })
        .await
        .unwrap();
        server.abort();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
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
