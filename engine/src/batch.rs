//! Batch download templates (SPEC §4): `https://x/img[001-120].jpg`.
//!
//! - `[1-10]` numbers; `[001-120]` zero-padded to the width of the first
//!   bound; `[0-100:5]` with a step; descending ranges work too.
//! - `[a-z]` / `[A-Z]` letters.
//! - Several ranges multiply: `[1-2]-[a-b]` → `1-a 1-b 2-a 2-b`.
//! - Brackets that are not a range (e.g. an IPv6 host) are left alone.

use crate::error::{Error, Result};

/// Refuse to expand into more URLs than this.
pub const MAX_URLS: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Text(String),
    Range(Vec<String>),
}

fn parse_range(inner: &str) -> Option<Vec<String>> {
    let (range, step) = match inner.split_once(':') {
        Some((r, s)) => (r, s.trim().parse::<u64>().ok().filter(|s| *s > 0)?),
        None => (inner, 1),
    };
    let (a, b) = range.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    if !a.is_empty()
        && a.chars().all(|c| c.is_ascii_digit())
        && b.chars().all(|c| c.is_ascii_digit())
        && !b.is_empty()
    {
        let width = if a.len() > 1 && a.starts_with('0') {
            a.len()
        } else {
            0
        };
        let (x, y): (u64, u64) = (a.parse().ok()?, b.parse().ok()?);
        let count = x.abs_diff(y) / step + 1;
        if count as usize > MAX_URLS {
            return Some(vec![String::new(); MAX_URLS + 1]);
        }
        let vals = (0..count).map(|i| if x <= y { x + i * step } else { x - i * step });
        return Some(vals.map(|v| format!("{v:0width$}")).collect());
    }
    let (ca, cb) = (a.chars().collect::<Vec<_>>(), b.chars().collect::<Vec<_>>());
    if let ([ca], [cb]) = (ca.as_slice(), cb.as_slice())
        && ca.is_ascii_alphabetic()
        && cb.is_ascii_alphabetic()
        && ca.is_ascii_lowercase() == cb.is_ascii_lowercase()
    {
        let (x, y) = (*ca as u8, *cb as u8);
        let vals: Vec<u8> = if x <= y {
            (x..=y).step_by(step as usize).collect()
        } else {
            (y..=x).rev().step_by(step as usize).collect()
        };
        return Some(vals.into_iter().map(|c| (c as char).to_string()).collect());
    }
    None
}

fn pieces(template: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find(']').map(|c| open + c) else {
            break;
        };
        match parse_range(&rest[open + 1..close]) {
            Some(vals) => {
                text.push_str(&rest[..open]);
                out.push(Piece::Text(std::mem::take(&mut text)));
                out.push(Piece::Range(vals));
            }
            None => text.push_str(&rest[..=close]),
        }
        rest = &rest[close + 1..];
    }
    text.push_str(rest);
    out.push(Piece::Text(text));
    out
}

/// Does the text contain at least one expandable range?
pub fn is_template(template: &str) -> bool {
    pieces(template)
        .iter()
        .any(|p| matches!(p, Piece::Range(_)))
}

/// Expand a template into URLs (in order). A text without ranges gives itself.
pub fn expand(template: &str) -> Result<Vec<String>> {
    let parts = pieces(template.trim());
    let total = parts.iter().try_fold(1usize, |acc, p| match p {
        Piece::Range(v) => acc.checked_mul(v.len()),
        Piece::Text(_) => Some(acc),
    });
    match total {
        Some(n) if n <= MAX_URLS => {}
        _ => {
            return Err(Error::InvalidUrl(format!(
                "the template expands to more than {MAX_URLS} addresses"
            )));
        }
    }
    let mut out = vec![String::new()];
    for p in &parts {
        out = match p {
            Piece::Text(t) => out.into_iter().map(|s| s + t).collect(),
            Piece::Range(vals) => out
                .iter()
                .flat_map(|s| vals.iter().map(move |v| format!("{s}{v}")))
                .collect(),
        };
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_letters_steps_products() {
        assert_eq!(
            expand("https://x/img[001-003].jpg").unwrap(),
            [
                "https://x/img001.jpg",
                "https://x/img002.jpg",
                "https://x/img003.jpg"
            ]
        );
        assert_eq!(expand("a[8-10]").unwrap(), ["a8", "a9", "a10"]);
        assert_eq!(expand("a[0-10:5]").unwrap(), ["a0", "a5", "a10"]);
        assert_eq!(expand("a[3-1]").unwrap(), ["a3", "a2", "a1"]);
        assert_eq!(expand("[x-z]").unwrap(), ["x", "y", "z"]);
        assert_eq!(expand("[C-A]").unwrap(), ["C", "B", "A"]);
        assert_eq!(expand("[1-2]-[a-b]").unwrap(), ["1-a", "1-b", "2-a", "2-b"]);
        assert_eq!(expand("https://x/a.zip").unwrap(), ["https://x/a.zip"]);
        assert!(is_template("p[1-2]"));
        assert!(!is_template("http://[::1]:8080/a[b].txt"));
        assert_eq!(
            expand("http://[::1]:8080/f[1-2]").unwrap(),
            ["http://[::1]:8080/f1", "http://[::1]:8080/f2"]
        );
        assert_eq!(expand("a[1-").unwrap(), ["a[1-"]);
        assert_eq!(
            expand("a[a-Z]").unwrap(),
            ["a[a-Z]"],
            "mixed case is not a range"
        );
    }

    #[test]
    fn too_many() {
        assert!(expand("[1-100000]").is_err());
        assert!(expand("[1-200][1-200]").is_err());
        assert_eq!(expand("[1-100][1-100]").unwrap().len(), 10_000);
    }
}
