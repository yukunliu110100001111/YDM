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
/// user name or password.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn public_url(url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(mut u) if matches!(u.scheme(), "http" | "https" | "ftp") => {
            let _ = u.set_username("");
            let _ = u.set_password(None);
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
        Ok(())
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
    fn urls_lose_credentials_and_odd_schemes() {
        assert_eq!(
            public_url("https://u:p@example.com/a.dmg?x=1"),
            "https://example.com/a.dmg?x=1"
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
