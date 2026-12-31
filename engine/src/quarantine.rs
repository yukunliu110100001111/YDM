//! Mark finished downloads as coming from the internet (macOS quarantine),
//! the way Safari and Chrome do. Gatekeeper then checks apps, installers and
//! disk images downloaded with YDM before they are first opened, and its
//! dialog names the site they came from.
//!
//! Uses the documented Foundation API (`NSURLQuarantinePropertiesKey`)
//! through `osascript`'s JavaScript bridge, so no native code is needed. On
//! other systems this does nothing.

use std::path::Path;

#[cfg(target_os = "macos")]
use crate::Error;
use crate::Result;

/// Sets the quarantine properties of `argv[0]`; `argv[1]` is the download
/// URL, `argv[2]` the page it was found on (both may be empty).
#[cfg(target_os = "macos")]
const SCRIPT: &str = r#"
ObjC.import('Foundation');
function run(argv) {
  var props = $.NSMutableDictionary.dictionary;
  props.setObjectForKey($('YDM'), $('LSQuarantineAgentName'));
  props.setObjectForKey($('LSQuarantineTypeWebDownload'), $('LSQuarantineType'));
  var keys = ['LSQuarantineDataURL', 'LSQuarantineOriginURL'];
  for (var i = 0; i < keys.length; i++) {
    if (!argv[i + 1]) continue;
    var u = $.NSURL.URLWithString($(argv[i + 1]));
    if (u && !u.isNil()) props.setObjectForKey(u, $(keys[i]));
  }
  var key = $.NSURLQuarantinePropertiesKey;
  if (!key || key.isNil()) key = $('NSURLQuarantinePropertiesKey');
  var file = $.NSURL.fileURLWithPath($(argv[0]));
  if (!file.setResourceValueForKeyError(props, key, null)) {
    throw new Error('could not set the quarantine properties');
  }
}
"#;

/// A URL fit for the quarantine database: http(s)/ftp only, without any
/// user name, password, signed query parameters or fragment.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn public_url(url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(mut u) if matches!(u.scheme(), "http" | "https" | "ftp") => {
            let _ = u.set_username("");
            let _ = u.set_password(None);
            u.set_query(None);
            u.set_fragment(None);
            u.to_string()
        }
        _ => String::new(),
    }
}

/// Mark `path` as downloaded from `url` (found on `page`). Errors are
/// logged, never fatal: the download itself succeeded.
pub async fn mark(path: &Path, url: &str, page: Option<&str>) {
    match try_mark(path, url, page).await {
        Ok(()) => tracing::debug!(path = %path.display(), "quarantine set"),
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "could not set quarantine");
        }
    }
}

// On some macOS versions Foundation records the event but omits the agent
// for an unbundled osascript process. Only fill a missing name in a recognised
// record. Never create a quarantine value from scratch or change its flags.
#[cfg(any(test, target_os = "macos"))]
fn with_agent(raw: &str) -> Option<String> {
    let mut fields = raw.trim_end_matches('\n').split(';');
    let (flags, time, agent, event) = (
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
    );
    if fields.next().is_some()
        || !agent.is_empty()
        || flags.len() != 4
        || !flags.bytes().all(|b| b.is_ascii_hexdigit())
        || time.is_empty()
        || !time.bytes().all(|b| b.is_ascii_hexdigit())
        || event.is_empty()
        || !event.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
    {
        return None;
    }
    Some(format!("{flags};{time};YDM;{event}"))
}

#[cfg(target_os = "macos")]
async fn fill_missing_agent(path: &Path) -> Result<()> {
    use tokio::process::Command;
    const ATTR: &str = "com.apple.quarantine";
    let read = Command::new("/usr/bin/xattr")
        .args(["-p", ATTR])
        .arg(path)
        .kill_on_drop(true)
        .output()
        .await?;
    if !read.status.success() {
        return Err(Error::Tool("could not read quarantine attribute".into()));
    }
    if let Some(value) = with_agent(&String::from_utf8_lossy(&read.stdout)) {
        let written = Command::new("/usr/bin/xattr")
            .args(["-w", ATTR, &value])
            .arg(path)
            .kill_on_drop(true)
            .output()
            .await?;
        if !written.status.success() {
            return Err(Error::Tool("could not record quarantine agent".into()));
        }
    }
    Ok(())
}

/// Like [`mark`], returning the error.
#[cfg(target_os = "macos")]
pub async fn try_mark(path: &Path, url: &str, page: Option<&str>) -> Result<()> {
    use std::{process::Stdio, time::Duration};

    let path = tokio::fs::canonicalize(path).await?;
    let mut cmd = tokio::process::Command::new("/usr/bin/osascript");
    cmd.args(["-l", "JavaScript", "-e", SCRIPT])
        .arg(&path)
        .arg(public_url(url))
        .arg(page.map(public_url).unwrap_or_default())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(15), cmd.output())
        .await
        .map_err(|_| Error::Tool("osascript did not finish".into()))?
        .map_err(|e| Error::Tool(format!("osascript: {e}")))?;
    if out.status.success() {
        tokio::time::timeout(Duration::from_secs(5), fill_missing_agent(&path))
            .await
            .map_err(|_| Error::Tool("quarantine readback timed out".into()))?
    } else {
        Err(Error::Tool(format!(
            "osascript: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

/// Like [`mark`], returning the error.
#[cfg(not(target_os = "macos"))]
pub async fn try_mark(_path: &Path, _url: &str, _page: Option<&str>) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_missing_quarantine_agent_is_filled() {
        assert_eq!(
            with_agent("0281;6b27b578;;ABCD-1234\n").as_deref(),
            Some("0281;6b27b578;YDM;ABCD-1234")
        );
        for other in [
            "0081;ff;Safari;1234",
            "0281;ff;;abcd;new-field",
            "unknown",
            "bad!;ff;;abcd",
        ] {
            assert_eq!(with_agent(other), None);
        }
    }

    #[test]
    fn urls_lose_credentials_and_odd_schemes() {
        assert_eq!(
            public_url("https://u:p@example.com/a.dmg?x=1#private"),
            "https://example.com/a.dmg"
        );
        assert_eq!(
            public_url("ftp://ftp.example.org/f"),
            "ftp://ftp.example.org/f"
        );
        assert_eq!(public_url("javascript:alert(1)"), "");
        assert_eq!(public_url("not a url"), "");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn marks_a_file_as_downloaded() {
        let dir = std::env::temp_dir().join(format!("ydm-qtn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("setup.dmg");
        std::fs::write(&file, b"data").unwrap();
        try_mark(
            &file,
            "https://user:secret@example.com/setup.dmg",
            Some("https://example.com/download"),
        )
        .await
        .unwrap();
        let out = std::process::Command::new("/usr/bin/xattr")
            .args(["-p", "com.apple.quarantine"])
            .arg(&file)
            .output()
            .unwrap();
        let value = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "no quarantine attribute");
        assert!(value.contains("YDM"), "{value}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
