//! Where the app keeps its files. Shared with the CLI defaults.

use std::path::PathBuf;

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// `~/Library/Application Support/YDM` on macOS.
pub fn data_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("YDM_DATA_DIR") {
        return PathBuf::from(p);
    }
    if cfg!(target_os = "macos") {
        home().join("Library/Application Support/YDM")
    } else {
        home().join(".local/share/YDM")
    }
}

/// `~/Library/Logs/YDM` on macOS (SPEC §2).
pub fn log_dir() -> PathBuf {
    if cfg!(target_os = "macos") {
        home().join("Library/Logs/YDM")
    } else {
        data_dir().join("logs")
    }
}

pub fn db_path() -> PathBuf {
    data_dir().join("ydm.db")
}

pub fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}
