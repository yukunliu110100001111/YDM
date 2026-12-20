//! Destination bookkeeping: two downloads must never write to the same file
//! (or the same `.part` file), and a download must not silently replace a
//! file another download is about to finish.
//!
//! The [`Engine`](crate::Engine) keeps the destinations of all running
//! downloads; a [`TargetCheck`] supplied with the request covers downloads
//! that are not running right now (e.g. a paused task of the task manager).

use std::{
    collections::HashSet,
    fmt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use crate::{Error, Result, filename::part_path};

/// Tells whether a destination already belongs to another download that the
/// engine cannot see because it is not running (paused, failed, queued...).
pub trait TargetCheck: Send + Sync + fmt::Debug {
    fn is_taken(&self, path: &Path) -> bool;
}

/// Destinations claimed by running downloads.
#[derive(Debug, Default)]
pub(crate) struct Targets {
    paths: Mutex<HashSet<PathBuf>>,
}

/// A claimed destination; released when dropped.
#[derive(Debug)]
pub(crate) struct TargetGuard {
    targets: Arc<Targets>,
    path: PathBuf,
}

impl Drop for TargetGuard {
    fn drop(&mut self) {
        let mut set = self.targets.lock();
        set.remove(&self.path);
        set.remove(&part_path(&self.path));
    }
}

impl Targets {
    /// The claimed paths (hold the guard only briefly).
    pub(crate) fn lock(&self) -> MutexGuard<'_, HashSet<PathBuf>> {
        self.paths.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Claim exactly `path`. Fails with [`Error::TargetBusy`] if another
    /// download uses it.
    pub(crate) fn claim(
        self: &Arc<Self>,
        path: &Path,
        check: Option<&dyn TargetCheck>,
    ) -> Result<TargetGuard> {
        let mut set = self.lock();
        if set.contains(path)
            || set.contains(&part_path(path))
            || check.is_some_and(|c| c.is_taken(path))
        {
            return Err(Error::TargetBusy(path.to_path_buf()));
        }
        set.insert(part_path(path));
        set.insert(path.to_path_buf());
        Ok(TargetGuard {
            targets: self.clone(),
            path: path.to_path_buf(),
        })
    }

    /// Claim the first of `candidates` that no other download uses and that
    /// `pick` accepts (`Ok(Some(_))`). The check and the claim happen under
    /// one lock, so two downloads starting at the same moment never get the
    /// same path.
    pub(crate) fn claim_first<T>(
        self: &Arc<Self>,
        candidates: impl IntoIterator<Item = PathBuf>,
        check: Option<&dyn TargetCheck>,
        mut pick: impl FnMut(&Path) -> Result<Option<T>>,
    ) -> Result<(PathBuf, T, TargetGuard)> {
        let mut set = self.lock();
        for cand in candidates {
            if set.contains(&cand)
                || set.contains(&part_path(&cand))
                || check.is_some_and(|c| c.is_taken(&cand))
            {
                continue;
            }
            if let Some(v) = pick(&cand)? {
                set.insert(part_path(&cand));
                set.insert(cand.clone());
                let guard = TargetGuard {
                    targets: self.clone(),
                    path: cand.clone(),
                };
                return Ok((cand, v, guard));
            }
        }
        Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "no free file name",
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Taken(PathBuf);
    impl TargetCheck for Taken {
        fn is_taken(&self, path: &Path) -> bool {
            path == self.0
        }
    }

    #[test]
    fn claims_are_exclusive_until_dropped() {
        let t = Arc::new(Targets::default());
        let a = t.claim(Path::new("/d/a"), None).unwrap();
        assert!(matches!(
            t.claim(Path::new("/d/a"), None),
            Err(Error::TargetBusy(_))
        ));
        drop(a);
        assert!(t.claim(Path::new("/d/a"), None).is_ok());
    }

    #[test]
    fn claim_first_skips_running_and_checked_paths() {
        let t = Arc::new(Targets::default());
        let _a = t.claim(Path::new("/d/a"), None).unwrap();
        let check = Taken("/d/b".into());
        let cands = ["/d/a", "/d/b", "/d/c"].map(PathBuf::from);
        let (p, v, _g) = t
            .claim_first(cands.clone(), Some(&check), |_| Ok(Some(7)))
            .unwrap();
        assert_eq!((p.as_path(), v), (Path::new("/d/c"), 7));
        // Everything is taken now.
        assert!(
            t.claim_first(cands, Some(&check), |_| Ok(Some(())))
                .is_err()
        );
    }
}
