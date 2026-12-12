//! Clipboard monitoring helper (SPEC §4): decide whether copied text is a
//! link worth offering to download. Reading the clipboard is up to the app.

/// If `text` is a single http(s)/ftp URL whose file extension is in
/// `extensions` (lower case, no dot) or is an HLS/DASH playlist, return it.
pub fn downloadable_url(text: &str, extensions: &[String]) -> Option<String> {
    let t = text.trim();
    if t.is_empty() || t.len() > 4096 || t.chars().any(char::is_whitespace) {
        return None;
    }
    let url = reqwest::Url::parse(t).ok()?;
    if !matches!(url.scheme(), "http" | "https" | "ftp") || url.host_str().is_none() {
        return None;
    }
    let name = crate::filename::from_url(&url)?;
    let lower = name.to_ascii_lowercase();
    let wanted = |ext: &str| {
        let ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        !ext.is_empty() && lower.len() > ext.len() + 1 && lower.ends_with(&format!(".{ext}"))
    };
    let media = ["m3u8", "mpd"].iter().any(|e| wanted(e));
    (media || extensions.iter().any(|e| wanted(e))).then(|| url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_download_links() {
        let ext = vec!["zip".to_string(), ".DMG".to_string(), "tar.gz".to_string()];
        assert_eq!(
            downloadable_url("  https://x.com/a/b.zip?x=1 \n", &ext).as_deref(),
            Some("https://x.com/a/b.zip?x=1")
        );
        assert!(downloadable_url("https://x.com/App.dmg", &ext).is_some());
        assert!(downloadable_url("ftp://x.com/pub/src.tar.gz", &ext).is_some());
        assert!(downloadable_url("https://x.com/live/index.m3u8", &ext).is_some());
        assert!(downloadable_url("https://x.com/page.html", &ext).is_none());
        assert!(downloadable_url("https://x.com/", &ext).is_none());
        assert!(downloadable_url("see https://x.com/a.zip", &ext).is_none());
        assert!(downloadable_url("file:///tmp/a.zip", &ext).is_none());
        assert!(downloadable_url("https://x.com/.zip", &ext).is_none());
    }
}
