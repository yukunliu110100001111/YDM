//! Native messaging host manifests (SPEC §5.2 "安装与修复").
//!
//! Unix browsers discover manifests in their profile directories. Windows
//! browsers use per-user registry entries pointing to a manifest file.
//! Write entries only for browsers whose profiles are present.

use std::fmt;
use std::io::{self, Write};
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
    fn profile_path(&self, home: &Path) -> PathBuf {
        #[cfg(target_os = "linux")]
        if home_dir().as_deref() == Some(home)
            && let Some(sub) = self.profile_dir.strip_prefix(".config/")
            && let Some(base) = absolute_env("XDG_CONFIG_HOME")
        {
            return base.join(sub);
        }
        #[cfg(windows)]
        if home_dir().as_deref() == Some(home) {
            for (prefix, env) in [
                ("AppData/Local/", "LOCALAPPDATA"),
                ("AppData/Roaming/", "APPDATA"),
            ] {
                if let Some(sub) = self.profile_dir.strip_prefix(prefix)
                    && let Some(base) = absolute_env(env)
                {
                    return base.join(sub);
                }
            }
        }
        home.join(self.profile_dir)
    }

    #[cfg(windows)]
    pub fn manifest_dir(&self, home: &Path) -> PathBuf {
        let base = absolute_env("LOCALAPPDATA")
            .filter(|_| home_dir().as_deref() == Some(home))
            .unwrap_or_else(|| home.join("AppData/Local"));
        base.join("YDM/NativeMessagingHosts").join(self.name)
    }

    #[cfg(unix)]
    pub fn manifest_dir(&self, home: &Path) -> PathBuf {
        let sub = match self.kind {
            // Firefox on Linux uses a lower-case directory name.
            Kind::Firefox if !cfg!(target_os = "macos") => "native-messaging-hosts",
            _ => "NativeMessagingHosts",
        };
        self.profile_path(home).join(sub)
    }

    pub fn manifest_path(&self, home: &Path) -> PathBuf {
        self.manifest_dir(home).join(format!("{HOST_NAME}.json"))
    }

    #[cfg(any(windows, test))]
    fn registry_key(&self) -> String {
        let vendor = match self.name {
            "Google Chrome" => r"Google\Chrome",
            "Chromium" => "Chromium",
            "Microsoft Edge" => r"Microsoft\Edge",
            "Firefox" => "Mozilla",
            _ => unreachable!("not a Windows browser"),
        };
        format!(r"HKCU\Software\{vendor}\NativeMessagingHosts\{HOST_NAME}")
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn absolute_env(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

#[cfg(any(windows, test))]
const WINDOWS_BROWSERS: &[Browser] = &[
    Browser {
        name: "Google Chrome",
        profile_dir: "AppData/Local/Google/Chrome/User Data",
        kind: Kind::Chromium,
    },
    Browser {
        name: "Chromium",
        profile_dir: "AppData/Local/Chromium/User Data",
        kind: Kind::Chromium,
    },
    Browser {
        name: "Microsoft Edge",
        profile_dir: "AppData/Local/Microsoft/Edge/User Data",
        kind: Kind::Chromium,
    },
    Browser {
        name: "Firefox",
        profile_dir: "AppData/Roaming/Mozilla/Firefox",
        kind: Kind::Firefox,
    },
];

#[cfg(windows)]
pub const BROWSERS: &[Browser] = WINDOWS_BROWSERS;

/// Use reg.exe's exact data comparison so non-ASCII paths never need
/// decoding from the user's console code page.
#[cfg(windows)]
fn registered(b: &Browser, path: &Path) -> io::Result<bool> {
    let output = crate::windows::system_tool("reg.exe")?
        .args(["query", &b.registry_key(), "/ve", "/f"])
        .arg(path)
        .args(["/d", "/e", "/t", "REG_SZ"])
        .output()?;
    Ok(output.status.success())
}

#[cfg(windows)]
fn register(b: &Browser, path: &Path) -> io::Result<()> {
    let existing = crate::windows::system_tool("reg.exe")?
        .args(["query", &b.registry_key(), "/ve"])
        .output()?;
    if existing.status.success() && !registered(b, path)? {
        return Err(io::Error::other(
            "another registration already owns this key",
        ));
    }
    let output = crate::windows::system_tool("reg.exe")?
        .args(["add", &b.registry_key(), "/ve", "/t", "REG_SZ", "/d"])
        .arg(path)
        .arg("/f")
        .output()?;
    if !output.status.success() || !registered(b, path)? {
        return Err(io::Error::other(format!(
            "cannot register {}",
            b.registry_key()
        )));
    }
    Ok(())
}

#[cfg(windows)]
fn unregister(b: &Browser, path: &Path) -> io::Result<()> {
    if registered(b, path)? {
        let output = crate::windows::system_tool("reg.exe")?
            .args(["delete", &b.registry_key(), "/ve", "/f"])
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "cannot unregister {}",
                b.registry_key()
            )));
        }
    }
    Ok(())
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

/// Standard Linux browser profiles. Chromium browsers also honor XDG_CONFIG_HOME.
#[cfg(all(unix, not(target_os = "macos")))]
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
        name: "Vivaldi",
        profile_dir: ".config/vivaldi",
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

fn validate_host(host: &Path) -> io::Result<()> {
    if !host.is_absolute() || host.to_str().is_none() {
        return Err(io::Error::other("host must have an absolute Unicode path"));
    }
    if !host.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("host binary missing: {}", host.display()),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if host.metadata()?.permissions().mode() & 0o111 == 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "host binary is not executable",
            ));
        }
    }
    #[cfg(windows)]
    if !host
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err(io::Error::other("host must be a Windows executable"));
    }
    Ok(())
}

fn read_manifest(path: &Path) -> io::Result<Option<serde_json::Value>> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
        Ok(meta) if !meta.is_file() || meta.len() > 64 * 1024 => {
            return Err(io::Error::other("unexpected manifest path or size"));
        }
        Ok(_) => {}
    }
    let file = std::fs::File::open(path)?;
    Ok(Some(serde_json::from_reader(file)?))
}

fn check_one(b: &Browser, home: &Path, host_path: &Path) -> Status {
    let firefox_on_mac = cfg!(target_os = "macos")
        && b.kind == Kind::Firefox
        && home.join("Library/Application Support/Firefox").is_dir();
    if !b.profile_path(home).is_dir() && !firefox_on_mac {
        return Status::BrowserMissing;
    }
    if let Err(e) = validate_host(host_path) {
        return Status::NeedsRepair(e.to_string());
    }
    let path = b.manifest_path(home);
    let found = match read_manifest(&path) {
        Ok(Some(v)) => v,
        Ok(None) => return Status::NeedsRepair("manifest missing".into()),
        Err(e) => return Status::Failed(format!("manifest left unchanged: {e}")),
    };
    if found != manifest_json(b.kind, host_path) {
        let Some(old) = found["path"].as_str().map(Path::new) else {
            return Status::Failed("unrecognized manifest left unchanged".into());
        };
        // Automatically repair a moved copy only if this is our exact
        // manifest format and the old executable really is gone.
        if !old.is_absolute()
            || found != manifest_json(b.kind, old)
            || old.try_exists().unwrap_or(true)
        {
            return Status::Failed("another installation owns this manifest".into());
        }
        return Status::NeedsRepair("manifest is out of date".into());
    }
    #[cfg(windows)]
    match registered(b, &path) {
        Ok(true) => {}
        Ok(false) => return Status::NeedsRepair("host registry entry missing or stale".into()),
        Err(e) => return Status::Failed(e.to_string()),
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
    // Never redirect a working browser installation to a missing developer build.
    validate_host(host_path)?;
    let dir = b.manifest_dir(home);
    std::fs::create_dir_all(&dir)?;
    let path = b.manifest_path(home);
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let body = serde_json::to_vec_pretty(&manifest_json(b.kind, host_path))?;
    let mut file = std::fs::File::create_new(&tmp)?;
    let result = (|| {
        file.write_all(&body)?;
        drop(file);
        std::fs::rename(&tmp, &path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result?;
    #[cfg(windows)]
    register(b, &path)?;
    Ok(())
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

/// An old uninstaller must not remove a side-by-side installation's registration.
pub fn uninstall(home: &Path) -> io::Result<usize> {
    uninstall_owned(home, &std::env::current_exe()?)
}

fn uninstall_owned(home: &Path, host: &Path) -> io::Result<usize> {
    let mut removed = 0;
    for b in BROWSERS {
        let path = b.manifest_path(home);
        if !matches!(read_manifest(&path), Ok(Some(m)) if m == manifest_json(b.kind, host)) {
            continue;
        }
        #[cfg(windows)]
        unregister(b, &path)?;
        match std::fs::remove_file(path) {
            Ok(()) => removed += 1,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(removed)
}

/// `$HOME`.
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
#[test]
fn windows_keys_are_scoped_to_the_current_user_and_ydm() {
    let expected = [r"Google\Chrome", "Chromium", r"Microsoft\Edge", "Mozilla"];
    for (browser, vendor) in WINDOWS_BROWSERS.iter().zip(expected) {
        assert_eq!(
            browser.registry_key(),
            format!(r"HKCU\Software\{vendor}\NativeMessagingHosts\app.ydm.host")
        );
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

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
        std::fs::set_permissions(&host, std::fs::Permissions::from_mode(0o700)).unwrap();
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
        std::fs::rename(&host, &moved).unwrap();
        assert!(matches!(
            check(&home, &moved)[0].status,
            Status::NeedsRepair(_)
        ));
        assert_eq!(install(&home, &moved)[0].status, Status::Written);
        assert_eq!(check(&home, &moved)[0].status, Status::Installed);

        assert_eq!(uninstall_owned(&home, &moved).unwrap(), 2);
        assert!(matches!(
            check(&home, &moved)[0].status,
            Status::NeedsRepair(_)
        ));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn missing_host_never_replaces_a_working_manifest() {
        let home = tmp("preserve");
        let b = BROWSERS[0];
        std::fs::create_dir_all(home.join(b.profile_dir)).unwrap();
        let current = std::env::current_exe().unwrap();
        assert_eq!(install(&home, &current)[0].status, Status::Written);
        let before = std::fs::read(b.manifest_path(&home)).unwrap();
        let missing = home.join("missing");
        let reports = install(&home, &missing);
        assert!(matches!(reports[0].status, Status::Failed(_)));
        std::fs::write(&missing, b"not executable").unwrap();
        std::fs::set_permissions(&missing, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(
            install(&home, &missing)[0].status,
            Status::Failed(_)
        ));
        assert_eq!(std::fs::read(b.manifest_path(&home)).unwrap(), before);
        assert_eq!(check(&home, &current)[0].status, Status::Installed);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn foreign_files_are_not_replaced_or_uninstalled() {
        let home = tmp("foreign");
        let browser = BROWSERS[0];
        let path = browser.manifest_path(&home);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let host = std::env::current_exe().unwrap();
        for data in [r#"{"name":"unrelated.host"}"#, "not a manifest"] {
            std::fs::write(&path, data).unwrap();
            assert!(matches!(install(&home, &host)[0].status, Status::Failed(_)));
            assert_eq!(uninstall(&home).unwrap(), 0);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), data);
        }
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&host, &path).unwrap();
        assert!(matches!(install(&home, &host)[0].status, Status::Failed(_)));
        assert_eq!(uninstall(&home).unwrap(), 0);
        assert!(path.is_symlink());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn older_installation_cannot_remove_the_new_hosts_registration() {
        let home = tmp("other-install");
        let browser = BROWSERS[0];
        std::fs::create_dir_all(home.join(browser.profile_dir)).unwrap();
        let other = home.join("ydm-native-host");
        std::fs::write(&other, "newer host").unwrap();
        std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(install(&home, &other)[0].status, Status::Written);
        let current = std::env::current_exe().unwrap();
        assert!(matches!(
            install(&home, &current)[0].status,
            Status::Failed(_)
        ));
        assert_eq!(uninstall(&home).unwrap(), 0);
        assert_eq!(check(&home, &other)[0].status, Status::Installed);
        std::fs::remove_dir_all(home).unwrap();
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
