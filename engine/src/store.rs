//! Where resume state is kept. The standalone engine uses a `.ydm` file next
//! to the download ([`FileStore`]); the task manager keeps it in SQLite.

use std::path::Path;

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
#[derive(Debug, Default, Clone, Copy)]
pub struct FileStore;

impl StateStore for FileStore {
    fn load(&self, target: &Path) -> Result<Option<SavedState>> {
        SavedState::load(&state_path(target))
    }

    fn save(&self, target: &Path, state: &SavedState) -> Result<()> {
        state.save(&state_path(target))
    }

    fn clear(&self, target: &Path) -> Result<()> {
        match std::fs::remove_file(state_path(target)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}
