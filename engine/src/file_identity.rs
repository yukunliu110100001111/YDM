//! A single regular file, identified by the filesystem rather than its name.
//! While workers are writing, only its preallocated length and ID are stable.

use std::{fs::File, io, path::Path};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Identity {
    volume: u64,
    index: u64,
    pub size: u64,
    modified: u128,
}

impl Identity {
    pub fn stamp(self) -> String {
        let Self {
            volume,
            index,
            size,
            modified,
        } = self;
        // Keep the existing Unix database representation. Never mistake a
        // Windows creation-time-only stamp from a previous build for an ID.
        #[cfg(unix)]
        {
            format!("{volume}:{index}:{size}:{modified}")
        }
        #[cfg(windows)]
        {
            format!("win1:{volume:08x}:{index:016x}:{size}:{modified}")
        }
    }

    #[cfg(unix)]
    fn from_metadata(m: std::fs::Metadata, finished: bool) -> io::Result<Self> {
        use std::{os::unix::fs::MetadataExt, time::UNIX_EPOCH};
        if !m.is_file() || m.nlink() != 1 {
            return Err(not_unique());
        }
        let modified = if finished {
            m.modified()?
                .duration_since(UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_nanos()
        } else {
            0
        };
        Ok(Self {
            volume: m.dev(),
            index: m.ino(),
            size: m.len(),
            modified,
        })
    }

    #[cfg(unix)]
    pub fn opened(file: &File, finished: bool) -> io::Result<Self> {
        Self::from_metadata(file.metadata()?, finished)
    }

    #[cfg(windows)]
    pub fn opened(file: &File, finished: bool) -> io::Result<Self> {
        use winapi_util::file::{information, typ};
        const FILE_ATTRIBUTE_DIRECTORY: u64 = 0x10;
        const FILE_ATTRIBUTE_REPARSE_POINT: u64 = 0x400;
        if !typ(file)?.is_disk() {
            return Err(not_unique());
        }
        let info = information(file)?;
        if info.file_attributes() & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0
            || info.number_of_links() != 1
            || info.file_index() == 0
        {
            return Err(not_unique());
        }
        Ok(Self {
            volume: info.volume_serial_number(),
            index: info.file_index(),
            size: info.file_size(),
            modified: if finished {
                u128::from(info.last_write_time().ok_or_else(not_unique)?)
            } else {
                0
            },
        })
    }

    #[cfg(unix)]
    pub fn at(path: &Path, finished: bool) -> io::Result<Self> {
        Self::from_metadata(path.symlink_metadata()?, finished)
    }

    #[cfg(windows)]
    pub fn at(path: &Path, finished: bool) -> io::Result<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        // Open the entry itself. Inspecting the resolved target would let a
        // symlink back to the original file impersonate a regular partial.
        const FILE_READ_ATTRIBUTES: u32 = 0x80;
        let file = File::options()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        Self::opened(&file, finished)
    }
}

#[cfg(windows)]
pub(crate) const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

fn not_unique() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "expected a regular file with one link",
    )
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{
        fs,
        os::windows::fs::{FileTimesExt, symlink_file},
    };

    #[test]
    fn ntfs_file_id_distinguishes_identical_sizes_and_times() {
        let dir = std::env::temp_dir().join(format!("ydm-ntfs-id-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let name = dir.join("part");
        let moved = dir.join("moved");
        fs::write(&name, b"AAAA").unwrap();
        let original = File::open(&name).unwrap();
        let meta = original.metadata().unwrap();
        let id = Identity::opened(&original, false).unwrap();
        let info = winapi_util::file::information(&original).unwrap();
        assert_eq!(id.volume, info.volume_serial_number());
        assert_eq!(id.index, info.file_index());
        assert_eq!(id, Identity::at(&name, false).unwrap());
        fs::rename(&name, &moved).unwrap();
        fs::write(&name, b"BBBB").unwrap();
        let times = fs::FileTimes::new()
            .set_created(meta.created().unwrap())
            .set_modified(meta.modified().unwrap());
        File::options()
            .write(true)
            .open(&name)
            .unwrap()
            .set_times(times)
            .unwrap();
        assert_ne!(id, Identity::at(&name, false).unwrap());
        assert_eq!(id, Identity::at(&moved, false).unwrap());
        let other = dir.join("hardlink");
        fs::hard_link(&moved, &other).unwrap();
        assert!(Identity::opened(&original, false).is_err());
        assert!(Identity::at(&other, false).is_err());
        fs::remove_file(&other).unwrap();
        // Creating a symlink can require Developer Mode on Windows.
        match symlink_file(&moved, &other) {
            Ok(()) => assert!(Identity::at(&other, false).is_err()),
            Err(e) if e.raw_os_error() == Some(1314) => eprintln!("no symlink privilege"),
            Err(e) => panic!("symlink: {e}"),
        }
        drop(original);
        fs::remove_dir_all(dir).unwrap();
    }
}
