//! File categories (SPEC §4): classify downloads by extension, each category
//! with its own default save directory. Rules are user-editable.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Built-in category ids. "All", "Unfinished" and "Finished" are views in
/// the UI, not categories.
pub const COMPRESSED: &str = "compressed";
pub const DOCUMENTS: &str = "documents";
pub const MUSIC: &str = "music";
pub const PROGRAMS: &str = "programs";
pub const VIDEO: &str = "video";
pub const OTHER: &str = "other";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Category {
    /// Stable id stored with each task.
    pub id: String,
    /// Display name (the UI translates built-in ids).
    pub name: String,
    /// Lower-case extensions without the dot, e.g. `zip`, `tar.gz`.
    pub extensions: Vec<String>,
    /// Default save directory; `None` = the global default.
    pub dir: Option<PathBuf>,
}

fn cat(id: &str, name: &str, exts: &[&str]) -> Category {
    Category {
        id: id.into(),
        name: name.into(),
        extensions: exts.iter().map(|s| s.to_string()).collect(),
        dir: None,
    }
}

/// The default rules.
pub fn defaults() -> Vec<Category> {
    vec![
        cat(
            COMPRESSED,
            "Compressed",
            &[
                "zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "tbz", "xz", "txz", "zst", "lz",
                "lzma", "z", "cab", "arj", "sit", "sitx", "tar.gz", "tar.bz2", "tar.xz", "tar.zst",
            ],
        ),
        cat(
            DOCUMENTS,
            "Documents",
            &[
                "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "rtf",
                "txt", "md", "csv", "epub", "mobi", "azw3", "pages", "numbers", "key", "tex",
                "djvu",
            ],
        ),
        cat(
            MUSIC,
            "Music",
            &[
                "mp3", "aac", "m4a", "flac", "wav", "ogg", "opus", "wma", "aiff", "aif", "alac",
                "ape", "mid", "midi",
            ],
        ),
        cat(
            PROGRAMS,
            "Programs",
            &[
                "dmg", "pkg", "mpkg", "app", "exe", "msi", "apk", "ipa", "deb", "rpm", "appimage",
                "iso", "img", "bin", "jar", "run", "sh",
            ],
        ),
        cat(
            VIDEO,
            "Video",
            &[
                "mp4", "m4v", "mkv", "mov", "avi", "wmv", "flv", "webm", "mpeg", "mpg", "3gp",
                "ts", "m2ts", "ogv", "rm", "rmvb", "vob",
            ],
        ),
    ]
}

/// Category id for `file_name` (longest matching extension wins, so
/// `a.tar.gz` matches `tar.gz` before `gz`). Unknown → [`OTHER`].
pub fn classify<'a>(rules: &'a [Category], file_name: &str) -> &'a str {
    let lower = file_name.to_ascii_lowercase();
    let mut best: Option<(&Category, usize)> = None;
    for c in rules {
        for ext in &c.extensions {
            let ext = ext.trim_start_matches('.').to_ascii_lowercase();
            if ext.is_empty() {
                continue;
            }
            let suffix = format!(".{ext}");
            if lower.ends_with(&suffix)
                && lower.len() > suffix.len()
                && best.is_none_or(|(_, l)| ext.len() > l)
            {
                best = Some((c, ext.len()));
            }
        }
    }
    best.map(|(c, _)| c.id.as_str()).unwrap_or(OTHER)
}

/// Save directory for a category, falling back to `default_dir`.
pub fn dir_for(rules: &[Category], id: &str, default_dir: &Path) -> PathBuf {
    rules
        .iter()
        .find(|c| c.id == id)
        .and_then(|c| c.dir.clone())
        .unwrap_or_else(|| default_dir.to_path_buf())
}

/// Best-effort file name guess from a URL (before probing), for picking a
/// category and directory in the "new download" dialog.
pub fn guess_name(url: &str) -> Option<String> {
    let u = reqwest::Url::parse(url).ok()?;
    crate::filename::from_url(&u)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_by_extension() {
        let r = defaults();
        assert_eq!(classify(&r, "a.ZIP"), COMPRESSED);
        assert_eq!(classify(&r, "report.pdf"), DOCUMENTS);
        assert_eq!(classify(&r, "song.flac"), MUSIC);
        assert_eq!(classify(&r, "Installer.dmg"), PROGRAMS);
        assert_eq!(classify(&r, "movie.mkv"), VIDEO);
        assert_eq!(classify(&r, "linux.tar.gz"), COMPRESSED);
        assert_eq!(classify(&r, "noext"), OTHER);
        assert_eq!(classify(&r, ".zip"), OTHER);
    }

    #[test]
    fn rules_are_editable_and_longest_match_wins() {
        let mut r = defaults();
        r.push(Category {
            id: "backups".into(),
            name: "Backups".into(),
            extensions: vec!["bak.zip".into()],
            dir: Some("/backups".into()),
        });
        assert_eq!(classify(&r, "db.bak.zip"), "backups");
        assert_eq!(classify(&r, "x.zip"), COMPRESSED);
        assert_eq!(
            dir_for(&r, "backups", Path::new("/dl")),
            PathBuf::from("/backups")
        );
        assert_eq!(dir_for(&r, VIDEO, Path::new("/dl")), PathBuf::from("/dl"));
    }

    #[test]
    fn guesses_names() {
        assert_eq!(
            guess_name("https://x.com/a/b.iso?x=1").as_deref(),
            Some("b.iso")
        );
        assert_eq!(guess_name("not a url"), None);
    }
}
