//! Saved download state (`<target>.ydm`), used to resume after a pause,
//! crash or reboot. Phase 2 moves this into SQLite.

use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Error, Result, file_identity::Identity, progress::SegmentState};

pub const STATE_VERSION: u32 = 1;

/// Bind progress to the final resource without storing a redirect's credentials,
/// signed URL or path. A refreshed query is allowed only with a strong ETag.
pub(crate) fn resource_id(url: &crate::Url, etag: Option<&str>) -> String {
    let mut digest = Sha256::new();
    digest.update(url.origin().ascii_serialization());
    digest.update(url.path());
    if !etag.is_some_and(crate::multipath::strong_tag)
        && let Some(query) = url.query()
    {
        digest.update(b"?");
        digest.update(query);
    }
    crate::auth::hex(&digest.finalize())
}

/// A symlink, hard link or reparse point cannot grant access to a partial.
pub(crate) fn sidecar_identity(path: &Path) -> io::Result<Option<Identity>> {
    match Identity::at(path, true) {
        Ok(id) => Ok(Some(id)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedState {
    pub version: u32,
    /// URL the user asked for.
    pub url: String,
    /// Fingerprint of the resource reached after following redirects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    /// Total size (state is only saved for resumable downloads).
    pub size: u64,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// Identity of the open writer. Old version-1 sidecars did not carry it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_stamp: Option<String>,
    pub segments: Vec<SegmentState>,
}

impl SavedState {
    pub fn downloaded(&self) -> u64 {
        self.segments.iter().map(SegmentState::downloaded).sum()
    }

    /// Read state from `path`. `Ok(None)` if the file does not exist.
    pub fn load(path: &Path) -> Result<Option<Self>> {
        let Some(id) = sidecar_identity(path)? else {
            return Ok(None);
        };
        let mut file = fs::File::open(path)?;
        if Identity::opened(&file, true)? != id {
            return Err(Error::State(
                "resume state replaced while opening it".into(),
            ));
        }
        const LIMIT: u64 = 64 << 20;
        if id.size > LIMIT {
            return Err(Error::State("resume state too large".into()));
        }
        let mut data = Vec::new();
        (&mut file).take(LIMIT + 1).read_to_end(&mut data)?;
        if data.len() as u64 != id.size || sidecar_identity(path)? != Some(id) {
            return Err(Error::State("resume state changed while reading".into()));
        }
        let s: SavedState = serde_json::from_slice(&data)
            .map_err(|e| Error::State(format!("{}: {e}", path.display())))?;
        if s.version != STATE_VERSION {
            return Err(Error::State(format!(
                "{}: unsupported state version {}",
                path.display(),
                s.version
            )));
        }
        s.validate()?;
        Ok(Some(s))
    }

    pub(crate) fn validate(&self) -> Result<()> {
        let mut expect = 0;
        for s in &self.segments {
            if s.start != expect || s.start >= s.end || s.pos < s.start || s.pos > s.end {
                return Err(Error::State("corrupt segment table".into()));
            }
            expect = s.end;
        }
        if expect != self.size {
            return Err(Error::State("segments do not cover the file".into()));
        }
        Ok(())
    }

    /// Write atomically (temp file + rename) so a crash never leaves a
    /// half-written state file.
    pub fn save(&self, path: &Path) -> Result<()> {
        self.save_checked(path, sidecar_identity(path)?).map(|_| ())
    }

    pub(crate) fn save_checked(&self, path: &Path, previous: Option<Identity>) -> Result<Identity> {
        self.validate()?;
        let data = serde_json::to_vec(self).map_err(|e| Error::State(e.to_string()))?;
        // Never open a pre-existing temporary path for writing. It may be
        // an unrelated file, a symlink, or a hard link to someone else's data.
        for n in 0..10_000 {
            let tmp = path.with_added_extension(format!("tmp{n}"));
            let mut opts = fs::File::options();
            opts.read(true).write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut file = match opts.open(&tmp) {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            };
            let written = file.write_all(&data).and_then(|_| file.sync_data());
            let id = Identity::opened(&file, false)?;
            drop(file);
            if Identity::at(&tmp, false)? != id {
                return Err(Error::State("temporary resume state was replaced".into()));
            }
            let stamp = Identity::at(&tmp, true)?;
            let result = written.and_then(|_| {
                if sidecar_identity(path)? != previous {
                    return Err(io::Error::other("resume state replaced while saving"));
                }
                fs::rename(&tmp, path)
            });
            if result.is_err() && Identity::at(&tmp, true).ok() == Some(stamp) {
                let _ = fs::remove_file(&tmp);
            }
            result?;
            return Ok(stamp);
        }
        Err(Error::TargetBusy(path.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> SavedState {
        SavedState {
            version: STATE_VERSION,
            url: "http://x/y".into(),
            resource_id: None,
            size: 100,
            etag: Some("\"e\"".into()),
            last_modified: None,
            file_stamp: None,
            segments: vec![
                SegmentState {
                    start: 0,
                    pos: 20,
                    end: 50,
                },
                SegmentState {
                    start: 50,
                    pos: 50,
                    end: 100,
                },
            ],
        }
    }

    #[test]
    fn roundtrip_and_missing() {
        let dir = std::env::temp_dir().join(format!("ydm-state-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.ydm");
        assert_eq!(SavedState::load(&p).unwrap(), None);
        sample().save(&p).unwrap();
        let back = SavedState::load(&p).unwrap().unwrap();
        assert_eq!(back, sample());
        assert_eq!(back.downloaded(), 20);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rejects_corrupt_tables() {
        let mut s = sample();
        s.segments[1].start = 60;
        assert!(s.validate().is_err());
        let mut s = sample();
        s.size = 200;
        assert!(s.validate().is_err());
        let mut s = sample();
        s.segments.insert(
            0,
            SegmentState {
                start: 0,
                pos: 0,
                end: 0,
            },
        );
        assert!(s.validate().is_err());
    }
}
