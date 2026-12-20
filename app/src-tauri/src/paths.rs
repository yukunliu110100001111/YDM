//! Where the app keeps its files. Shared with the CLI defaults.

use std::path::PathBuf;

pub use engine::settings::data_dir;

#[cfg(windows)]
pub fn powershell() -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
}

/// `~/Library/Logs/YDM` on macOS (SPEC §2).
pub fn log_dir() -> PathBuf {
    if cfg!(target_os = "macos") && std::env::var_os("YDM_DATA_DIR").is_none() {
        std::env::home_dir()
            .unwrap_or_default()
            .join("Library/Logs/YDM")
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
