//! A private, single-writer media workspace. Neither a directory name nor a
//! numbered part on its own is proof that we can resume (or delete) it.
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::{MediaRequest, work_dir};
use crate::{Error, HashAlgo, Result, TaskId, auth::hex, checksum, file_identity::Identity};

const MARKER: &str = ".ydm-owner";

pub(super) struct Workspace {
    pub dir: PathBuf,
    directory: DirectoryId,
    _lock: File,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct DirectoryId(u64, u64);

impl DirectoryId {
    pub fn verify(self, path: &Path) -> Result<()> {
        if self != Self::at(path)? {
            return Err(Error::State("media directory was replaced".into()));
        }
        Ok(())
    }

    pub fn at(path: &Path) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "media directory changed");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = path.symlink_metadata()?;
            if !meta.is_dir() {
                return Err(invalid());
            }
            Ok(Self(meta.dev(), meta.ino()))
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
            const DIRECTORY: u64 = 0x10;
            const REPARSE_POINT: u64 = 0x400;
            let handle = File::options()
                .access_mode(0x80) // FILE_READ_ATTRIBUTES
                .custom_flags(
                    FILE_FLAG_BACKUP_SEMANTICS | crate::file_identity::FILE_FLAG_OPEN_REPARSE_POINT,
                )
                .open(path)?;
            let info = winapi_util::file::information(&handle)?;
            if info.file_attributes() & (DIRECTORY | REPARSE_POINT) != DIRECTORY
                || info.file_index() == 0
            {
                return Err(invalid());
            }
            Ok(Self(info.volume_serial_number(), info.file_index()))
        }
    }
}

#[cfg(unix)]
impl Drop for Workspace {
    fn drop(&mut self) {
        // A forked child may still hold a duplicate until exec. Release the
        // lock once the last writer has stopped, even if close alone cannot.
        if let Err(error) = self._lock.unlock() {
            tracing::warn!(%error, "could not explicitly unlock media workspace");
        }
    }
}

fn owner(task: Option<TaskId>) -> String {
    format!(
        "ydm-media-v1:{}",
        task.map_or_else(|| "cli".to_owned(), |id| id.to_string())
    )
}

impl Workspace {
    pub fn open(req: &MediaRequest) -> Result<Self> {
        let dir = work_dir(&req.output);
        if let Some(parent) = dir.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut lock = match fs::create_dir(&dir) {
            Ok(()) => File::create_new(dir.join(MARKER))?,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                return Self::resume(&dir, req.task_id)?.ok_or_else(|| Error::State(format!(
                    "unrecognized media work directory {}; move it aside or choose a new output",
                    dir.display()
                )));
            }
            Err(e) => return Err(e.into()),
        };
        lock.try_lock().map_err(io::Error::from)?;
        lock.write_all(owner(req.task_id).as_bytes())?;
        lock.sync_data()?;
        Self::locked(dir, lock)
    }

    fn resume(dir: &Path, task: Option<TaskId>) -> Result<Option<Self>> {
        let path = dir.join(MARKER);
        if !dir.symlink_metadata().is_ok_and(|m| m.is_dir())
            || !path
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() <= 64)
        {
            return Ok(None);
        }
        let lock = File::options().read(true).write(true).open(&path)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Err(Error::TargetBusy(dir.to_owned())),
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
        let mut contents = Vec::new();
        (&lock).take(65).read_to_end(&mut contents)?;
        if contents != owner(task).as_bytes() {
            return Ok(None);
        }
        Self::locked(dir.to_owned(), lock).map(Some)
    }

    fn locked(dir: PathBuf, lock: File) -> Result<Self> {
        let workspace = Self {
            directory: DirectoryId::at(&dir)?,
            dir,
            _lock: lock,
        };
        workspace.verify()?;
        Ok(workspace)
    }

    /// Locking the marker does not prevent renames of its parent. Compare
    /// both the directory and the marker with the locked handle.
    pub fn verify(&self) -> Result<()> {
        if self.directory != DirectoryId::at(&self.dir)?
            || Identity::opened(&self._lock, false)? != Identity::at(&self.dir.join(MARKER), false)?
        {
            return Err(Error::State("media workspace was replaced".into()));
        }
        Ok(())
    }

    pub fn cleanup(&self) -> Result<()> {
        self.verify()?;
        self.remove_parts(&self.dir)?;
        self.verify()?;
        fs::remove_file(self.dir.join(MARKER))?;
        remove_if_empty(&self.dir)
    }

    // Never recursively erase an arbitrary directory. Keep unrecognized
    // entries, including files a user put beside YDM's segments.
    fn remove_parts(&self, dir: &Path) -> Result<()> {
        let directory = DirectoryId::at(dir)?;
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if dir == self.dir && name == MARKER {
                continue;
            }
            let ty = entry.file_type()?;
            self.verify()?;
            directory.verify(dir)?;
            if ty.is_file() && is_artifact(name) {
                fs::remove_file(entry.path())?;
            } else if ty.is_dir() && dir == self.dir && matches!(name, "audio-hls" | "video-hls") {
                self.remove_parts(&entry.path())?;
                remove_if_empty(&entry.path())?;
            }
        }
        Ok(())
    }
}

// Unrelated files (including Finder metadata) keep the directory alive.
// Once our artifacts and marker are gone, the queue can forget this workspace.
fn remove_if_empty(dir: &Path) -> Result<()> {
    match fs::remove_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(()),
        result => result.map_err(Into::into),
    }
}

fn is_artifact(name: &str) -> bool {
    let Some(rest) = name
        .strip_prefix("video")
        .or_else(|| name.strip_prefix("audio"))
    else {
        return false;
    };
    if matches!(
        rest,
        ".mp4" | ".m4a" | ".webm" | ".ts" | ".mp3" | ".aac" | ".ac3" | ".ec3" | ".concat.tmp"
    ) {
        return true;
    }
    let Some((digest, suffix)) = rest.strip_prefix('-').and_then(|s| s.split_at_checked(64)) else {
        return false;
    };
    if !digest.bytes().all(|v| v.is_ascii_hexdigit()) {
        return false;
    }
    if let Some(index) = suffix.strip_prefix('-') {
        let index = index.strip_prefix("init-").unwrap_or(index);
        return index.split_once('.').is_some_and(|(n, ext)| {
            n.len() >= 6
                && n.bytes().all(|v| v.is_ascii_digit())
                && matches!(ext, "part" | "part.sha256" | "tmp")
        });
    }
    // yt-dlp direct tracks use a bounded, alphanumeric extension.
    suffix.strip_prefix('.').is_some_and(|file| {
        let (ext, tail) = file.split_once('.').unwrap_or((file, ""));
        (1..=12).contains(&ext.len())
            && ext.bytes().all(|v| v.is_ascii_alphanumeric())
            && matches!(tail, "" | "sha256" | "part" | "ydm" | "ydm.json")
    })
}

/// Discard only an idle workspace known to belong to this task. Directories
/// created before the ownership marker was introduced are left untouched.
pub fn cleanup_work_dir(output: &Path, id: TaskId) -> Result<()> {
    if let Some(workspace) = Workspace::resume(&work_dir(output), Some(id))? {
        workspace.cleanup()?;
    }
    Ok(())
}

/// Store only a digest on disk. URLs and headers may contain credentials.
pub(super) fn identity(req: &MediaRequest, source: impl Serialize) -> Result<String> {
    let bytes = serde_json::to_vec(&(
        req.kind,
        &req.url,
        &req.video,
        &req.audio,
        &req.headers,
        source,
    ))
    .map_err(|e| Error::State(e.to_string()))?;
    Ok(hex(&Sha256::digest(bytes)))
}

fn receipt(path: &Path) -> PathBuf {
    path.with_added_extension("sha256")
}

pub(super) async fn digest(path: &Path) -> Result<String> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || checksum::file_hash(&path, HashAlgo::Sha256))
        .await
        .map_err(|e| Error::State(e.to_string()))?
}

/// Rehash on resume so a damaged or incomplete part is fetched again.
pub(super) async fn verified(path: &Path) -> Result<Option<u64>> {
    verified_version(path, "").await
}

/// Range receipts bind the local content hash to a digest of the remote
/// representation. Old, unversioned receipts are unsuitable for ranges.
pub(super) async fn verified_version(path: &Path, version: &str) -> Result<Option<u64>> {
    let Ok(data) = path.symlink_metadata() else {
        return Ok(None);
    };
    let hash_file = receipt(path);
    if !data.is_file()
        || data.len() == 0
        || !hash_file
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() == 64 + version.len() as u64)
    {
        return Ok(None);
    }
    let mut expected = Vec::new();
    File::open(hash_file)?
        .take(129)
        .read_to_end(&mut expected)?;
    let Some(expected) = expected.strip_prefix(version.as_bytes()) else {
        return Ok(None);
    };
    let actual = digest(path).await?;
    Ok((expected == actual.as_bytes()).then_some(data.len()))
}

pub(super) fn record(path: &Path, digest: &str) -> Result<()> {
    let p = receipt(path);
    crate::download::remove_if_exists(&p)?;
    File::create_new(p)?.write_all(digest.as_bytes())?;
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn replacement_marker_and_unrelated_files_survive_cleanup() {
    let output = std::env::temp_dir().join(format!("ydm-owned-media-{}", std::process::id()));
    let dir = work_dir(&output);
    let id = TaskId(2);
    fs::create_dir(&dir).unwrap();
    let marker = dir.join(MARKER);
    fs::write(&marker, owner(Some(id))).unwrap();
    let workspace = Workspace::resume(&dir, Some(id)).unwrap().unwrap();
    let input = dir.join("video.ts");
    let other = dir.join("personal.txt");
    let nested = dir.join("video-hls");
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join(".DS_Store"), "metadata").unwrap();
    fs::write(nested.join("video.mp4"), "track").unwrap();
    fs::write(&input, "track").unwrap();
    fs::write(&other, "keep").unwrap();
    fs::rename(&marker, dir.join("saved")).unwrap();
    fs::write(&marker, owner(Some(id))).unwrap();
    assert!(workspace.cleanup().is_err());
    assert!(input.exists());
    fs::rename(dir.join("saved"), &marker).unwrap();
    workspace.cleanup().unwrap();
    assert!(!marker.exists());
    assert!(!input.exists());
    assert!(!nested.join("video.mp4").exists());
    assert_eq!(fs::read(nested.join(".DS_Store")).unwrap(), b"metadata");
    assert_eq!(fs::read(other).unwrap(), b"keep");
    drop(workspace);
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(all(test, unix))]
#[test]
fn inherited_descriptor_does_not_keep_idle_workspace_locked() {
    let output = std::env::temp_dir().join(format!("ydm-inherited-media-{}", std::process::id()));
    let dir = work_dir(&output);
    let id = TaskId(1);
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join(MARKER), owner(Some(id))).unwrap();
    let workspace = Workspace::resume(&dir, Some(id)).unwrap().unwrap();
    // Simulate a concurrent child process between fork and exec.
    let inherited = workspace._lock.try_clone().unwrap();
    assert!(matches!(
        cleanup_work_dir(&output, id),
        Err(Error::TargetBusy(_))
    ));
    drop(workspace);
    let result = cleanup_work_dir(&output, id);
    drop(inherited);
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    result.unwrap();
}
