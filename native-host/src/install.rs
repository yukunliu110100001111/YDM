//! Native messaging host manifests (SPEC §5.2 "安装与修复").
//!
//! Each browser looks for `<HOST_NAME>.json` in its own
//! `NativeMessagingHosts` directory. We only write into browsers whose
//! profile directory exists, so we never create directories for browsers the
//! user does not have.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::protocol::HOST_NAME;

/// Extension ID of the unpacked/dev Chrome extension. It is derived from the
/// public `key` in `extension/manifest.json`, so it is stable everywhere.
pub const CHROME_EXTENSION_ID: &str = "lpodeephbkfgjiopgblfpplemlimfoia";

/// Gecko ID of the Firefox add-on (`browser_specific_settings.gecko.id`).
pub const FIREFOX_EXTENSION_ID: &str = "ydm@ydm.app";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Chromium,
    Firefox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Browser {
    pub name: &'static str,
    /// Profile directory relative to `$HOME`.
    pub profile_dir: &'static str,
    pub kind: Kind,
}

impl Browser {
    pub fn manifest_dir(&self, home: &Path) -> PathBuf {
        let sub = match self.kind {
            // Firefox on Linux uses a lower-case directory name.
            Kind::Firefox if !cfg!(target_os = "macos") => "native-messaging-hosts",
            _ => "NativeMessagingHosts",
        };
        home.join(self.profile_dir).join(sub)
    }

    pub fn manifest_path(&self, home: &Path) -> PathBuf {
        self.manifest_dir(home).join(format!("{HOST_NAME}.json"))
    }
}

#[cfg(target_os = "macos")]
pub const BROWSERS: &[Browser] = &[
    Browser {
        name: "Google Chrome",
        profile_dir: "Library/Application Support/Google/Chrome",
        kind: Kind::Chromium,
    },
    Browser {
        name: "Chromium",
        profile_dir: "Library/Application Support/Chromium",
        kind: Kind::Chromium,
    },
    Browser {
        name: "Microsoft Edge",
        profile_dir: "Library/Application Support/Microsoft Edge",
        kind: Kind::Chromium,
    },
    Browser {
        name: "Brave",
        profile_dir: "Library/Application Support/BraveSoftware/Brave-Browser",
        kind: Kind::Chromium,
    },
    Browser {
        name: "Vivaldi",
        profile_dir: "Library/Application Support/Vivaldi",
        kind: Kind::Chromium,
    },
    Browser {
        name: "Firefox",
        profile_dir: "Library/Application Support/Mozilla",
        kind: Kind::Firefox,
    },
];

/// Linux locations, so the code can be developed and tested off-Mac.
#[cfg(not(target_os = "macos"))]
pub const BROWSERS: &[Browser] = &[
    Browser {
        name: "Google Chrome",
        profile_dir: ".config/google-chrome",
        kind: Kind::Chromium,
    },
    Browser {
        name: "Chromium",
        profile_dir: ".config/chromium",
        kind: Kind::Chromium,
    },
    Browser {
        name: "Microsoft Edge",
        profile_dir: ".config/microsoft-edge",
        kind: Kind::Chromium,
    },
    Browser {
        name: "Brave",
        profile_dir: ".config/BraveSoftware/Brave-Browser",
        kind: Kind::Chromium,
    },
    Browser {
        name: "Firefox",
        profile_dir: ".mozilla",
        kind: Kind::Firefox,
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Manifest is present and points at the expected host binary.
    Installed,
    /// Written (or rewritten) by this call.
    Written,
    /// Browser not found; nothing done.
    BrowserMissing,
    /// Manifest missing or stale (only from [`check`]).
    NeedsRepair(String),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub browser: &'static str,
    pub manifest: PathBuf,
    pub status: Status,
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match &self.status {
            Status::Installed => "ok".to_string(),
            Status::Written => "installed".to_string(),
            Status::BrowserMissing => "not found".to_string(),
            Status::NeedsRepair(why) => format!("needs repair: {why}"),
            Status::Failed(why) => format!("failed: {why}"),
        };
        write!(f, "{}: {s} ({})", self.browser, self.manifest.display())
    }
}

/// Manifest JSON for one browser.
pub fn manifest_json(kind: Kind, host_path: &Path) -> serde_json::Value {
    let mut m = json!({
        "name": HOST_NAME,
        "description": "YDM download manager",
        "path": host_path.to_string_lossy(),
        "type": "stdio",
    });
    match kind {
        Kind::Chromium => {
            m["allowed_origins"] = json!([format!("chrome-extension://{CHROME_EXTENSION_ID}/")]);
        }
        Kind::Firefox => {
            m["allowed_extensions"] = json!([FIREFOX_EXTENSION_ID]);
        }
    }
    m
}

fn check_one(b: &Browser, home: &Path, host_path: &Path) -> Status {
    if !home.join(b.profile_dir).is_dir() {
        return Status::BrowserMissing;
    }
    let path = b.manifest_path(home);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Status::NeedsRepair("manifest missing".into());
        }
        Err(e) => return Status::NeedsRepair(e.to_string()),
    };
    let found: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => return Status::NeedsRepair(format!("invalid manifest: {e}")),
    };
    if found != manifest_json(b.kind, host_path) {
        return Status::NeedsRepair("manifest is out of date".into());
    }
    if !host_path.is_file() {
        return Status::NeedsRepair(format!("host binary missing: {}", host_path.display()));
    }
    Status::Installed
}

/// Check every known browser without changing anything.
pub fn check(home: &Path, host_path: &Path) -> Vec<Report> {
    BROWSERS
        .iter()
        .map(|b| Report {
            browser: b.name,
            manifest: b.manifest_path(home),
            status: check_one(b, home, host_path),
        })
        .collect()
}

fn write_one(b: &Browser, home: &Path, host_path: &Path) -> io::Result<()> {
    let dir = b.manifest_dir(home);
    std::fs::create_dir_all(&dir)?;
    let path = b.manifest_path(home);
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_vec_pretty(&manifest_json(b.kind, host_path))?;
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, &path)
}

/// Install or repair the manifests for every browser that is present.
/// Up-to-date manifests are left alone.
pub fn install(home: &Path, host_path: &Path) -> Vec<Report> {
    BROWSERS
        .iter()
        .map(|b| {
            let status = match check_one(b, home, host_path) {
                Status::NeedsRepair(_) => match write_one(b, home, host_path) {
                    Ok(()) => Status::Written,
                    Err(e) => Status::Failed(e.to_string()),
                },
                other => other,
            };
            Report {
                browser: b.name,
                manifest: b.manifest_path(home),
                status,
            }
        })
        .collect()
}

/// Remove our manifests from every browser.
pub fn uninstall(home: &Path) -> io::Result<usize> {
    let mut removed = 0;
    for b in BROWSERS {
        match std::fs::remove_file(b.manifest_path(home)) {
            Ok(()) => removed += 1,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(removed)
}

/// `$HOME`.
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ydm-install-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn installs_only_for_present_browsers_and_repairs() {
        let home = tmp("a");
        let host = home.join("ydm-native-host");
        std::fs::write(&host, b"#!/bin/sh\n").unwrap();
        let chrome = BROWSERS[0];
        let firefox = *BROWSERS.iter().find(|b| b.kind == Kind::Firefox).unwrap();
        std::fs::create_dir_all(home.join(chrome.profile_dir)).unwrap();
        std::fs::create_dir_all(home.join(firefox.profile_dir)).unwrap();

        let r = install(&home, &host);
        assert_eq!(r[0].status, Status::Written);
        let ff = r.iter().find(|x| x.browser == firefox.name).unwrap();
        assert_eq!(ff.status, Status::Written);
        let missing = r.iter().filter(|x| x.status == Status::BrowserMissing);
        assert_eq!(missing.count(), BROWSERS.len() - 2);
        // Directories are not created for absent browsers.
        assert!(!home.join(BROWSERS[1].profile_dir).exists());

        let m: serde_json::Value =
            serde_json::from_slice(&std::fs::read(chrome.manifest_path(&home)).unwrap()).unwrap();
        assert_eq!(m["name"], HOST_NAME);
        assert_eq!(m["path"], host.to_string_lossy().as_ref());
        assert_eq!(
            m["allowed_origins"][0],
            format!("chrome-extension://{CHROME_EXTENSION_ID}/")
        );
        let m: serde_json::Value =
            serde_json::from_slice(&std::fs::read(firefox.manifest_path(&home)).unwrap()).unwrap();
        assert_eq!(m["allowed_extensions"][0], FIREFOX_EXTENSION_ID);

        // Second run: nothing to do.
        assert!(check(&home, &host)[0].status == Status::Installed);
        assert_eq!(install(&home, &host)[0].status, Status::Installed);

        // Host moved (e.g. app moved to /Applications): detected and repaired.
        let moved = home.join("moved-host");
        std::fs::write(&moved, b"x").unwrap();
        assert!(matches!(
            check(&home, &moved)[0].status,
            Status::NeedsRepair(_)
        ));
        assert_eq!(install(&home, &moved)[0].status, Status::Written);
        assert_eq!(check(&home, &moved)[0].status, Status::Installed);

        // Corrupt manifest: repaired.
        std::fs::write(chrome.manifest_path(&home), b"{").unwrap();
        assert_eq!(install(&home, &moved)[0].status, Status::Written);

        assert_eq!(uninstall(&home).unwrap(), 2);
        assert!(matches!(
            check(&home, &moved)[0].status,
            Status::NeedsRepair(_)
        ));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn missing_host_binary_needs_repair() {
        let home = tmp("b");
        std::fs::create_dir_all(home.join(BROWSERS[0].profile_dir)).unwrap();
        let host = home.join("nope");
        install(&home, &host);
        assert!(matches!(
            check(&home, &host)[0].status,
            Status::NeedsRepair(ref w) if w.contains("host binary missing")
        ));
        let _ = std::fs::remove_dir_all(&home);
    }
}
