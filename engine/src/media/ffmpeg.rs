//! Runtime ffmpeg detection and lossless merging (`-c copy`).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::process::Command;

use crate::error::{Error, Result};

/// Where to look when `ffmpeg` is not on `PATH` (apps started from Finder get
/// a minimal `PATH` without Homebrew).
#[cfg(target_os = "macos")]
const EXTRA_DIRS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"];
#[cfg(all(unix, not(target_os = "macos")))]
const EXTRA_DIRS: &[&str] = &["/usr/local/bin", "/usr/bin", "/bin"];
#[cfg(windows)]
const EXTRA_DIRS: &[&str] = &[];

#[cfg(target_os = "macos")]
pub const INSTALL_HINT: &str = "ffmpeg is required to merge videos. Install it with `brew install ffmpeg`, or set its path in Settings.";
#[cfg(not(target_os = "macos"))]
pub const INSTALL_HINT: &str =
    "ffmpeg is required to merge videos. Add ffmpeg to PATH, or set its path in Settings.";

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata()
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(windows)]
fn is_executable(p: &Path) -> bool {
    p.is_file()
        && p.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

fn tool_path(path: &Path, windows: bool) -> PathBuf {
    if windows && path.extension().is_none() {
        path.with_extension("exe")
    } else {
        path.to_owned()
    }
}

/// Find an executable: explicit path, then `$PATH`, then common install dirs.
pub fn find_tool(name: &str, configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = configured.filter(|p| !p.as_os_str().is_empty()) {
        let candidate = tool_path(p, cfg!(windows));
        return is_executable(&candidate).then_some(candidate);
    }
    let name = tool_path(Path::new(name), cfg!(windows));
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .chain(EXTRA_DIRS.iter().map(PathBuf::from))
        .map(|d| d.join(&name))
        .find(|p| is_executable(p))
}

/// `$YDM_FFMPEG`, the configured path, or a search.
pub fn find_ffmpeg(configured: Option<&Path>) -> Option<PathBuf> {
    let env = std::env::var_os("YDM_FFMPEG").map(PathBuf::from);
    find_tool("ffmpeg", env.as_deref().or(configured))
}

/// First line of `ffmpeg -version`.
pub async fn version(ffmpeg: &Path) -> Result<String> {
    let mut cmd = Command::new(ffmpeg);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let out = cmd
        .arg("-version")
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| Error::Tool(format!("cannot run {}: {e}", ffmpeg.display())))?;
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text.lines().next().unwrap_or_default().to_string())
}

/// Reserve a new directory next to the destination. FFmpeg never gets a
/// predictable, possibly user-owned file in the downloads folder.
struct MergeDir(PathBuf);

impl MergeDir {
    fn new(output: &Path) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..10_000 {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = output.with_file_name(format!(".ydm-merge-{}-{id}", std::process::id()));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Err(Error::TargetBusy(output.to_owned()))
    }
}

impl Drop for MergeDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join("merged.mp4"));
        let _ = std::fs::remove_dir(&self.0);
    }
}

/// Copy the inputs to a new MP4. Never replace a file that appeared while
/// downloading, even if the destination was free when we started.
pub async fn merge(ffmpeg: &Path, inputs: &[PathBuf], output: &Path) -> Result<()> {
    if inputs.is_empty() {
        return Err(Error::Tool("nothing to merge".into()));
    }
    let staging = MergeDir::new(output)?;
    let tmp = staging.0.join("merged.mp4");
    let mut cmd = Command::new(ffmpeg);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    cmd.kill_on_drop(true);
    cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-n"]);
    for i in inputs {
        cmd.arg("-i").arg(i);
    }
    for n in 0..inputs.len() {
        cmd.arg("-map").arg(format!("{n}"));
    }
    cmd.args(["-c", "copy"]);
    // AAC in MPEG-TS is ADTS-framed; MP4 needs the ASC form.
    if inputs
        .iter()
        .any(|i| i.extension().is_some_and(|e| e == "ts"))
    {
        cmd.args(["-bsf:a", "aac_adtstoasc"]);
    }
    cmd.args(["-movflags", "+faststart"]);
    cmd.arg(&tmp);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    tracing::info!(?inputs, output = %output.display(), "ffmpeg merge");
    let out = cmd
        .output()
        .await
        .map_err(|e| Error::Tool(format!("cannot run {}: {e}", ffmpeg.display())))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let err = err.lines().rev().take(5).collect::<Vec<_>>();
        let err: Vec<&str> = err.into_iter().rev().collect();
        return Err(Error::Tool(format!("ffmpeg failed: {}", err.join(" | "))));
    }
    crate::download::publish_new(&tmp, output)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_executable_suffix_is_added_once() {
        for name in ["ffmpeg", "ffprobe", "yt-dlp"] {
            assert_eq!(
                tool_path(Path::new(name), true),
                PathBuf::from(format!("{name}.exe"))
            );
            assert_eq!(tool_path(Path::new(name), false), Path::new(name));
        }
        let exe = Path::new("My Tools/ffmpeg.EXE");
        assert_eq!(tool_path(exe, true), exe);
    }

    #[cfg(windows)]
    #[test]
    fn configured_path_accepts_only_windows_executables() {
        let dir = std::env::temp_dir().join(format!("ydm-ff-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let exe = dir.join("ffmpeg.exe");
        let script = dir.join("ffmpeg.cmd");
        std::fs::write(&exe, []).unwrap();
        std::fs::write(&script, []).unwrap();
        assert_eq!(find_tool("ffmpeg", Some(&dir.join("ffmpeg"))), Some(exe));
        assert_eq!(find_tool("ffmpeg", Some(&script)), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn configured_path_must_be_executable() {
        let dir = std::env::temp_dir().join(format!("ydm-ff-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("ffmpeg");
        std::fs::write(&f, b"#!/bin/sh\n").unwrap();
        assert_eq!(find_tool("ffmpeg", Some(&f)), None);
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(find_tool("ffmpeg", Some(&f)), Some(f.clone()));
        assert_eq!(find_tool("ffmpeg", Some(&dir.join("nope"))), None);
        assert_eq!(find_tool("definitely-not-a-tool-ydm", None), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
