//! Where resume state is kept. The standalone engine uses a `.ydm` file next
//! to the download ([`FileStore`]); the task manager keeps it in SQLite.

use crate::{Error, file_identity::Identity, state::sidecar_identity};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

use crate::{Result, filename::state_path, state::SavedState};

/// Persistence for one download's resume state.
pub trait StateStore: Send + Sync {
    /// Saved state for a download to `target`, if any.
    fn load(&self, target: &Path) -> Result<Option<SavedState>>;
    /// Save progress. Called about once a second and when stopping.
    fn save(&self, target: &Path, state: &SavedState) -> Result<()>;
    /// Forget the state (download finished or restarted).
    fn clear(&self, target: &Path) -> Result<()>;
}

/// `<target>.ydm` JSON file next to the download.
/// Keep the observed sidecar identity for each active target. The manager
/// stores progress in SQLite and never claims an adjacent sidecar.
#[derive(Debug, Default)]
pub struct FileStore {
    observed: Mutex<HashMap<PathBuf, Identity>>,
}

impl StateStore for FileStore {
    fn load(&self, target: &Path) -> Result<Option<SavedState>> {
        let path = state_path(target);
        let mut observed = self
            .observed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = sidecar_identity(&path)?;
        let state = SavedState::load(&path)?;
        if before != sidecar_identity(&path)? {
            return Err(Error::State("resume state changed while loading".into()));
        }
        if let Some(id) = before {
            observed.insert(path, id);
        } else {
            observed.remove(&path);
        }
        Ok(state)
    }

    fn save(&self, target: &Path, state: &SavedState) -> Result<()> {
        let mut observed = self
            .observed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = state_path(target);
        let saved = state.save_checked(&path, observed.get(&path).copied())?;
        observed.insert(path, saved);
        Ok(())
    }

    fn clear(&self, target: &Path) -> Result<()> {
        let path = state_path(target);
        let mut observed = self
            .observed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(expected) = observed.remove(&path) else {
            return Ok(());
        };
        if sidecar_identity(&path)? != Some(expected) {
            tracing::warn!(path = %path.display(), "leaving changed resume state untouched");
            return Ok(());
        }
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}
