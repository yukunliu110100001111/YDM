//! Clipboard monitor (SPEC §4, can be turned off): when a downloadable
//! link is copied, offer it in the "new download" dialog.
//!
//! Polls the native clipboard helper once a second while enabled. The text present
//! when monitoring starts is ignored so turning it on doesn't pop up old
//! links.

use std::{io, process::Stdio, time::Duration};

use tauri::{AppHandle, Emitter, Manager as _};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};

use crate::{AppState, browser::Capture, ipc::capture_rules};

const TICK: Duration = Duration::from_secs(1);

const MAX_BYTES: u64 = 4096;

#[derive(Clone, Copy)]
struct Reader(&'static str, &'static [&'static str]);

fn readers(os: &str, wayland: bool, x11: bool) -> &'static [Reader] {
    const WL: Reader = Reader("wl-paste", &["--no-newline", "--type", "text"]);
    const XCLIP: Reader = Reader("xclip", &["-selection", "clipboard", "-out"]);
    const XSEL: Reader = Reader("xsel", &["--clipboard", "--output"]);
    match os {
        "macos" => &[Reader("/usr/bin/pbpaste", &[])],
        "windows" => &[Reader(
            "powershell.exe",
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Sta",
                "-Command",
                "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; [Console]::Write((Get-Clipboard -Raw -Format Text))",
            ],
        )],
        "linux" if wayland && x11 => &[WL, XCLIP, XSEL],
        "linux" if wayland => &[WL],
        "linux" if x11 => &[XCLIP, XSEL],
        _ => &[],
    }
}

async fn bounded_text(source: impl AsyncRead + Unpin) -> io::Result<String> {
    // Never truncate a long clipboard into what looks like a valid URL.
    let mut bytes = Vec::new();
    source.take(MAX_BYTES + 1).read_to_end(&mut bytes).await?;
    if bytes.len() as u64 > MAX_BYTES {
        return Ok(String::new());
    }
    Ok(String::from_utf8(bytes).unwrap_or_default())
}

async fn read_clipboard(reader: Reader) -> io::Result<String> {
    #[cfg(windows)]
    let mut cmd = Command::new(crate::paths::powershell());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    #[cfg(not(windows))]
    let mut cmd = Command::new(reader.0);
    let mut child = cmd
        .args(reader.1)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("clipboard pipe"))?;
    let text = bounded_text(stdout).await?;
    if !child.wait().await?.success() {
        return Ok(String::new()); // Clipboard is empty or contains non-text data.
    }
    Ok(text)
}

pub fn spawn(app: AppHandle) {
    let readers = readers(
        std::env::consts::OS,
        std::env::var_os("WAYLAND_DISPLAY").is_some(),
        std::env::var_os("DISPLAY").is_some(),
    );
    if readers.is_empty() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let mut last: Option<String> = None;
        let mut was_on = false;
        let mut warned = false;
        loop {
            tokio::time::sleep(TICK).await;
            let state = app.state::<AppState>();
            if !state.settings.read().is_ok_and(|s| s.clipboard_monitor) {
                was_on = false;
                warned = false;
                last = None;
                continue;
            }
            let mut found = None;
            for &reader in readers {
                if let Ok(Ok(text)) =
                    tokio::time::timeout(Duration::from_secs(2), read_clipboard(reader)).await
                {
                    found = Some(text);
                    break;
                }
            }
            let Some(text) = found else {
                if !warned {
                    tracing::warn!(helper = readers[0].0, "clipboard helper unavailable");
                    warned = true;
                }
                continue;
            };
            warned = false;
            // A helper can take a moment to return. Honor a settings change
            // made while it was running before offering any captured URL.
            let rules = match state.settings.read() {
                Ok(s) if s.clipboard_monitor => capture_rules(&s),
                _ => {
                    was_on = false;
                    last = None;
                    continue;
                }
            };
            let first = !was_on;
            was_on = true;
            let Some(url) = engine::clipboard::downloadable_url(&text, &rules.extensions) else {
                last = None;
                continue;
            };
            if first || last.as_ref() == Some(&url) {
                last = Some(url);
                continue;
            };
            last = Some(url.clone());
            tracing::info!("download link copied");
            let capture = Capture {
                request_id: None,
                expires_at: None,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_helpers_match_session_without_accessing_the_clipboard() {
        let names = |os, wayland, x11| {
            readers(os, wayland, x11)
                .iter()
                .map(|r| r.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(names("macos", false, false), ["/usr/bin/pbpaste"]);
        assert_eq!(names("windows", false, false), ["powershell.exe"]);
        assert_eq!(names("linux", true, true), ["wl-paste", "xclip", "xsel"]);
        assert_eq!(names("linux", false, true), ["xclip", "xsel"]);
        assert_eq!(names("linux", true, false), ["wl-paste"]);
        assert!(names("linux", false, false).is_empty());
    }

    #[tokio::test]
    async fn rejects_oversized_and_invalid_text_without_truncating_links() {
        let url = "https://example.test/文件.zip";
        assert_eq!(bounded_text(url.as_bytes()).await.unwrap(), url);
        assert_eq!(bounded_text(&[0xff][..]).await.unwrap(), "");
        assert_eq!(
            bounded_text(&vec![b'a'; MAX_BYTES as usize + 1][..])
                .await
                .unwrap(),
            ""
        );
    }
}
