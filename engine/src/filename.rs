//! File name detection and sanitising.

use std::path::{Path, PathBuf};

/// Default name when neither the server nor the URL provide one.
pub const FALLBACK_NAME: &str = "download";

/// Decode `%XX` escapes; invalid escapes are kept literally. Invalid UTF-8 is
/// replaced lossily.
pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| (b as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Extract a file name from a `Content-Disposition` header value.
///
/// Prefers RFC 6266 `filename*=UTF-8''...` over plain `filename=`.
pub fn from_content_disposition(value: &str) -> Option<String> {
    let mut plain = None;
    let mut extended = None;
    for part in split_params(value) {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        let k = k.trim().to_ascii_lowercase();
        let v = v.trim();
        if k == "filename*" {
            // charset'lang'percent-encoded
            let mut it = v.splitn(3, '\'');
            if let (Some(_charset), Some(_lang), Some(enc)) = (it.next(), it.next(), it.next()) {
                extended = Some(percent_decode(unquote(enc)));
            }
        } else if k == "filename" {
            plain = Some(unquote(v).to_string());
        }
    }
    extended.or(plain).filter(|s| !s.trim().is_empty())
}

/// Split on `;` outside double quotes.
fn split_params(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut in_quotes = false;
    let mut start = 0;
    for (i, c) in s.char_indices() {
        match c {
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

fn unquote(s: &str) -> &str {
    s.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(s)
}

/// Last non-empty path segment of a URL, percent-decoded.
pub fn from_url(url: &reqwest::Url) -> Option<String> {
    url.path_segments()?
        .rev()
        .find(|s| !s.is_empty())
        .map(percent_decode)
        .filter(|s| !s.trim().is_empty())
}

/// Windows device names remain reserved before an extension, even with
/// spaces or superscript digits. Keep generated names portable.
fn reserved_device(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

/// Make a name safe to use as a single path component on all desktop targets.
pub fn sanitize(name: &str) -> String {
    // Take only the last component of anything path-like.
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            ':' | '<' | '>' | '"' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if trimmed.is_empty() {
        return FALLBACK_NAME.to_string();
    }
    // Leave room under 255 bytes for numbering, state and temporary suffixes.
    // An extension can itself exceed this limit. Only preserve it if at
    // least one full UTF-8 character of the stem also fits.
    const MAX: usize = 230;
    let (stem, ext) = split_ext(trimmed);
    let end = stem.floor_char_boundary(MAX.saturating_sub(ext.len()));
    let mut out = if end > 0 {
        format!("{}{ext}", &stem[..end])
    } else {
        trimmed[..trimmed.floor_char_boundary(MAX)].to_string()
    };
    if reserved_device(&out) {
        out.insert(0, '_');
        out.truncate(out.floor_char_boundary(MAX));
    }
    out.truncate(
        out.trim_end_matches(|c: char| c == '.' || c.is_whitespace())
            .len(),
    );
    out
}

/// Split `name.ext` into (`name`, `.ext`). Dotfiles and names without a dot
/// have an empty extension.
pub fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// The `n`-th alternative for a conflicting name: `a.zip` → `a (1).zip`.
pub fn numbered(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_string();
    }
    let (stem, ext) = split_ext(name);
    format!("{stem} ({n}){ext}")
}

/// Temporary data file for a download target: `file.zip.part`.
pub fn part_path(target: &Path) -> PathBuf {
    append_suffix(target, ".part")
}

/// Saved state file for a download target: `file.zip.ydm`.
pub fn state_path(target: &Path) -> PathBuf {
    append_suffix(target, ".ydm")
}

fn append_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_names_avoid_devices_and_truncate_at_character_boundaries() {
        assert_eq!(sanitize(r#"a<>:"|?*b. "#), "a_______b");
        for name in [
            "NUL",
            "aUx.txt",
            "con .tar.gz",
            "COM1",
            "lpt².bin",
            "CONOUT$",
        ] {
            assert_eq!(sanitize(name), format!("_{name}"));
        }
        assert_eq!(sanitize("com10.zip"), "com10.zip");
        let long = sanitize(&format!("{}.zip", "🦀".repeat(90)));
        assert!(long.len() <= 230 && long.ends_with(".zip"));
        for len in [225, 228, 229, 230, 231, 1024] {
            let name = sanitize(&format!("汉.{}", "x".repeat(len)));
            assert!(name.starts_with('汉') && name.len() <= 230);
            assert!(numbered(&name, 9999).len() + ".part.ydm".len() <= 255);
        }
        let long_ext = sanitize(&format!("x.{}", "汉".repeat(1000)));
        assert!(long_ext.starts_with("x.汉") && long_ext.len() <= 230);
    }

    #[test]
    fn content_disposition() {
        assert_eq!(
            from_content_disposition("attachment; filename=\"a b.zip\"").as_deref(),
            Some("a b.zip")
        );
        assert_eq!(
            from_content_disposition("attachment; filename=plain.txt").as_deref(),
            Some("plain.txt")
        );
        assert_eq!(
            from_content_disposition(
                "attachment; filename=\"fallback.txt\"; filename*=UTF-8''%E4%B8%AD%E6%96%87.txt"
            )
            .as_deref(),
            Some("中文.txt")
        );
        assert_eq!(
            from_content_disposition("attachment; filename=\"x;y.bin\"").as_deref(),
            Some("x;y.bin")
        );
        assert_eq!(from_content_disposition("inline").as_deref(), None);
    }

    #[test]
    fn url_names() {
        let u = reqwest::Url::parse("https://e.com/dir/My%20File.iso?x=1").unwrap();
        assert_eq!(from_url(&u).as_deref(), Some("My File.iso"));
        let u = reqwest::Url::parse("https://e.com/dir/").unwrap();
        assert_eq!(from_url(&u).as_deref(), Some("dir"));
        let u = reqwest::Url::parse("https://e.com/").unwrap();
        assert_eq!(from_url(&u), None);
    }

    #[test]
    fn percent() {
        assert_eq!(percent_decode("a%20b"), "a b");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
    }

    #[test]
    fn sanitizing() {
        assert_eq!(sanitize("../../etc/passwd"), "passwd");
        assert_eq!(sanitize("a:b"), "a_b");
        assert_eq!(sanitize("..."), FALLBACK_NAME);
        assert_eq!(sanitize(".hidden"), "hidden");
        assert_eq!(sanitize("  "), FALLBACK_NAME);
        let long = format!("{}.zip", "x".repeat(400));
        let s = sanitize(&long);
        assert!(s.len() <= 230);
        assert!(s.ends_with(".zip"));
    }

    #[test]
    fn numbering() {
        assert_eq!(numbered("a.zip", 0), "a.zip");
        assert_eq!(numbered("a.zip", 2), "a (2).zip");
        assert_eq!(numbered("archive.tar.gz", 1), "archive.tar (1).gz");
        assert_eq!(numbered("README", 1), "README (1)");
    }
}
