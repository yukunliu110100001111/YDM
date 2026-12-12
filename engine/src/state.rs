//! Saved download state (`<target>.ydm`), used to resume after a pause,
//! crash or reboot. Phase 2 moves this into SQLite.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{Error, Result, progress::SegmentState};

pub const STATE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedState {
    pub version: u32,
    /// URL the user asked for.
    pub url: String,
    /// Total size (state is only saved for resumable downloads).
    pub size: u64,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub segments: Vec<SegmentState>,
}

impl SavedState {
    pub fn downloaded(&self) -> u64 {
        self.segments.iter().map(SegmentState::downloaded).sum()
    }

    /// Read state from `path`. `Ok(None)` if the file does not exist.
    pub fn load(path: &Path) -> Result<Option<Self>> {
        let data = match fs::read(path) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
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

    fn validate(&self) -> Result<()> {
        let mut expect = 0;
        for s in &self.segments {
            if s.start != expect || s.pos < s.start || s.pos > s.end {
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
        let data = serde_json::to_vec(self).map_err(|e| Error::State(e.to_string()))?;
        let tmp = tmp_path(path);
        fs::write(&tmp, data)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }
}

fn tmp_path(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_os_string();
    s.push(".tmp");
    PathBuf::from(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> SavedState {
        SavedState {
            version: STATE_VERSION,
            url: "http://x/y".into(),
            size: 100,
            etag: Some("\"e\"".into()),
            last_modified: None,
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
    }
}
