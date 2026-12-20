//! A private, single-writer media workspace. Neither a directory name nor a
//! numbered part on its own is proof that we can resume (or delete) it.
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::{MediaRequest, work_dir};
use crate::{Error, HashAlgo, Result, TaskId, auth::hex, checksum};

const MARKER: &str = ".ydm-owner";

pub(super) struct Workspace {
    pub dir: PathBuf,
    _lock: File,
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
        Ok(Self { dir, _lock: lock })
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
        Ok(Some(Self {
            dir: dir.to_owned(),
            _lock: lock,
        }))
    }
}

/// Discard only an idle workspace known to belong to this task. Directories
/// created before the ownership marker was introduced are left untouched.
pub fn cleanup_work_dir(output: &Path, id: TaskId) -> Result<()> {
    if let Some(workspace) = Workspace::resume(&work_dir(output), Some(id))? {
        fs::remove_dir_all(&workspace.dir)?;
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
    let Ok(data) = path.symlink_metadata() else {
        return Ok(None);
    };
    let hash_file = receipt(path);
    if !data.is_file()
        || !hash_file
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() == 64)
    {
        return Ok(None);
    }
    let expected = fs::read(hash_file)?;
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
