//! User settings shared by the desktop app and the CLI (SPEC §7 settings).
//! Stored as JSON in the app's data directory.

mod credentials;

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{Error, Result, category::Category};

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
}

fn data_dir_for(os: &str, home: &Path, env: impl Fn(&str) -> Option<PathBuf>) -> PathBuf {
    if let Some(dir) = env("YDM_DATA_DIR") {
        return dir;
    }
    let base = match os {
        "macos" => home.join("Library/Application Support"),
        "windows" => env("LOCALAPPDATA")
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join("AppData/Local")),
        _ => env("XDG_DATA_HOME")
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".local/share")),
    };
    base.join("YDM")
}

/// Default location shared by CLI task management and the desktop app.
pub fn data_dir() -> PathBuf {
    data_dir_for(
        std::env::consts::OS,
        &std::env::home_dir().unwrap_or_default(),
        env_path,
    )
}

#[cfg(any(target_os = "linux", test))]
fn xdg_download_dir(config: &str, home: &Path) -> Option<PathBuf> {
    // user-dirs.dirs is shell syntax. Accept literal absolute and $HOME
    // paths only, without invoking a shell or interpreting commands.
    config.lines().find_map(|line| {
        let value = line.trim().strip_prefix("XDG_DOWNLOAD_DIR=")?.trim();
        let value = value.strip_prefix('"')?.strip_suffix('"')?;
        if let Some(relative) = value.strip_prefix("$HOME/") {
            return Some(home.join(relative.trim_start_matches('/')));
        }
        let path = PathBuf::from(value);
        path.is_absolute().then_some(path)
    })
}

fn default_download_dir() -> PathBuf {
    // Uses USERPROFILE on Windows even when a Unix-like HOME is also set.
    let home = std::env::home_dir().unwrap_or_default();
    #[cfg(target_os = "linux")]
    {
        if let Some(path) = env_path("XDG_DOWNLOAD_DIR").filter(|p| p.is_absolute()) {
            return path;
        }
        let config = env_path("XDG_CONFIG_HOME")
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        if let Ok(content) = fs::read_to_string(config.join("user-dirs.dirs"))
            && let Some(path) = xdg_download_dir(&content, &home)
        {
            return path;
        }
    }
    home.join("Downloads")
}

/// What to do when the file to download already exists (SPEC §3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    /// Save as `name (1).ext`, `name (2).ext`, ...
    #[default]
    Rename,
    /// Replace the existing file.
    Overwrite,
    /// Ask in the "new download" dialog (downloads started without the
    /// dialog fall back to `Rename`).
    Ask,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    System,
    Light,
    Dark,
}

/// Browser capture rules (used from Phase 4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptureRules {
    pub enabled: bool,
    /// Only capture these extensions (empty = use all category extensions).
    pub extensions: Vec<String>,
    /// Do not capture files smaller than this (bytes).
    pub min_size: u64,
    pub blocked_domains: Vec<String>,
    /// If non-empty, only capture from these domains.
    pub allowed_domains: Vec<String>,
    /// Show the "new download" dialog for captured downloads.
    pub show_dialog: bool,
}

impl Default for CaptureRules {
    fn default() -> Self {
        Self {
            enabled: true,
            extensions: Vec::new(),
            min_size: 0,
            blocked_domains: Vec::new(),
            allowed_domains: Vec::new(),
            show_dialog: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub download_dir: PathBuf,
    pub connections: usize,
    pub multipath: bool,
    pub max_connections_per_host: usize,
    /// Global speed limit, bytes/s (0 = unlimited).
    pub global_rate_limit: u64,
    /// Concurrent downloads in the main queue.
    pub max_concurrent_downloads: usize,
    pub max_retries: u32,
    pub categories: Vec<Category>,
    pub capture: CaptureRules,
    pub appearance: Appearance,
    /// UI language: "zh" or "en" ("" = follow system).
    pub language: String,
    pub notify_on_complete: bool,
    pub notify_on_error: bool,
    pub clipboard_monitor: bool,
    /// Path to ffmpeg ("" = find it at runtime).
    pub ffmpeg_path: String,
    /// Use yt-dlp (if installed) for pages YDM can't read itself.
    pub use_ytdlp: bool,
    /// Path to yt-dlp ("" = find it at runtime).
    pub ytdlp_path: String,
    pub proxy: crate::ProxySettings,
    #[serde(skip_serializing_if = "Option::is_none")]
    proxy_secret: Option<String>,
    pub schedules: Vec<crate::schedule::Schedule>,
    pub on_conflict: ConflictPolicy,
    /// Look for a new YDM version at startup.
    pub check_updates: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            download_dir: default_download_dir(),
            connections: 8,
            multipath: false,
            max_connections_per_host: 16,
            global_rate_limit: 0,
            max_concurrent_downloads: 3,
            max_retries: 8,
            categories: crate::category::defaults(),
            capture: CaptureRules::default(),
            appearance: Appearance::System,
            language: String::new(),
            notify_on_complete: true,
            notify_on_error: true,
            clipboard_monitor: false,
            ffmpeg_path: String::new(),
            use_ytdlp: true,
            ytdlp_path: String::new(),
            proxy: crate::ProxySettings::default(),
            proxy_secret: None,
            schedules: Vec::new(),
            on_conflict: ConflictPolicy::Rename,
            check_updates: true,
        }
    }
}

impl Settings {
    /// Load from `path`; missing file → defaults. Unknown or missing fields
    /// fall back to defaults so old files keep working.
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(data) => {
                let mut s: Settings = serde_json::from_slice(&data)
                    .map_err(|e| Error::State(format!("{}: {e}", path.display())))?;
                s.normalize();
                Ok(s)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Save atomically.
    pub fn save(&self, path: &Path) -> Result<()> {
        use std::io::Write;
        if !self.proxy.password.is_empty() || self.proxy.url.contains('@') {
            return Err(Error::State(
                "Use the system credential store for proxy authentication".into(),
            ));
        }
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let data = serde_json::to_vec_pretty(self).map_err(|e| Error::State(e.to_string()))?;
        let mut tmp = path.as_os_str().to_os_string();
        tmp.push(format!(".{}.tmp", credentials::random_id()?));
        let mut file = fs::File::create_new(&tmp)?;
        let result = file.write_all(&data).and_then(|_| file.sync_all());
        drop(file);
        if let Err(e) = result.and_then(|_| fs::rename(&tmp, path)) {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
        Ok(())
    }

    /// Clamp values into their valid ranges.
    pub fn normalize(&mut self) {
        self.connections = self.connections.clamp(1, crate::MAX_CONNECTIONS);
        self.max_connections_per_host = self.max_connections_per_host.clamp(1, 64);
        self.max_concurrent_downloads = self.max_concurrent_downloads.clamp(1, 32);
        if self.categories.is_empty() {
            self.categories = crate::category::defaults();
        }
        self.ffmpeg_path = self.ffmpeg_path.trim().to_string();
        self.ytdlp_path = self.ytdlp_path.trim().to_string();
        self.multipath &= self.proxy.mode == crate::ProxyMode::None;
        self.proxy.url = self.proxy.url.trim().to_string();
        for s in &mut self.schedules {
            s.start = s.start.trim().to_string();
            s.stop = s.stop.trim().to_string();
            s.days.retain(|d| *d < 7);
            s.days.sort_unstable();
            s.days.dedup();
        }
    }

    /// Configured ffmpeg, if any.
    pub fn ffmpeg(&self) -> Option<PathBuf> {
        (!self.ffmpeg_path.is_empty()).then(|| PathBuf::from(&self.ffmpeg_path))
    }

    /// Configured yt-dlp, if any.
    pub fn ytdlp(&self) -> Option<PathBuf> {
        (!self.ytdlp_path.is_empty()).then(|| PathBuf::from(&self.ytdlp_path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_directories_honor_overrides_and_native_defaults() {
        let home = std::env::temp_dir().join("mock-user");
        let base = home.join("custom");
        let empty = |_: &str| None;
        assert_eq!(
            data_dir_for("macos", &home, empty),
            home.join("Library/Application Support/YDM")
        );
        assert_eq!(
            data_dir_for("windows", &home, empty),
            home.join("AppData/Local/YDM")
        );
        assert_eq!(
            data_dir_for("linux", &home, |_| Some(PathBuf::from("override"))),
            Path::new("override")
        );
        for (os, key) in [("windows", "LOCALAPPDATA"), ("linux", "XDG_DATA_HOME")] {
            assert_eq!(
                data_dir_for(os, &home, |name| (name == key).then(|| base.clone())),
                base.join("YDM")
            );
        }
        assert_eq!(
            data_dir_for("linux", &home, |name| (name == "XDG_DATA_HOME")
                .then(|| PathBuf::from("relative"))),
            home.join(".local/share/YDM")
        );
        assert_eq!(
            xdg_download_dir("XDG_DOWNLOAD_DIR=\"$HOME/我的 下载\"", &home),
            Some(home.join("我的 下载"))
        );
        assert_eq!(
            xdg_download_dir("XDG_DOWNLOAD_DIR=\"$(ignored)\"", &home),
            None
        );
    }

    #[test]
    fn plain_settings_writer_refuses_secrets_even_when_proxy_is_disabled() {
        let path = std::env::temp_dir().join(format!("ydm-no-secret-{}.json", std::process::id()));
        let mut settings = Settings::default();
        settings.proxy.password = "never-write-this".into();
        assert!(settings.save(&path).is_err());
        settings.proxy.password.clear();
        settings.proxy.url = "me:never-write-this@localhost:3128".into();
        assert!(settings.save(&path).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn roundtrip_and_defaults_for_missing_fields() {
        let dir = std::env::temp_dir().join(format!("ydm-settings-{}", std::process::id()));
        let p = dir.join("settings.json");
        let _ = fs::remove_file(&p);
        assert_eq!(Settings::load(&p).unwrap(), Settings::default());
        let s = Settings {
            connections: 16,
            language: "zh".into(),
            ..Settings::default()
        };
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p).unwrap(), s);
        // A partial file keeps defaults for the rest; out-of-range values clamp.
        fs::write(&p, br#"{"connections": 99}"#).unwrap();
        let s = Settings::load(&p).unwrap();
        assert_eq!(s.connections, 32);
        assert_eq!(s.max_concurrent_downloads, 3);
        let _ = fs::remove_dir_all(&dir);
    }
}
