//! User settings shared by the desktop app and the CLI (SPEC §7 settings).
//! Stored as JSON in the app's data directory.

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{Error, Result, category::Category};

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
    pub schedules: Vec<crate::schedule::Schedule>,
    pub on_conflict: ConflictPolicy,
    /// Look for a new YDM version at startup.
    pub check_updates: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        Self {
            download_dir: home.join("Downloads"),
            connections: 8,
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
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let data = serde_json::to_vec_pretty(self).map_err(|e| Error::State(e.to_string()))?;
        let mut tmp = path.as_os_str().to_os_string();
        tmp.push(".tmp");
        fs::write(&tmp, data)?;
        fs::rename(&tmp, path)?;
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
