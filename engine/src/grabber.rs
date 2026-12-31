//! Site grabber (SPEC §4, low priority): given a web page, collect links to
//! files of chosen types from it, optionally following links to other
//! pages on the same site one or more levels deep.

use std::collections::{HashSet, VecDeque};

use reqwest::{Url, header};
use serde::{Deserialize, Serialize};

use crate::{Engine, Error, Result, download::header_map};

/// Pages larger than this are not parsed.
const MAX_PAGE: u64 = 8 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GrabRules {
    /// File extensions to collect (lower case, no dot), e.g. `["zip","pdf"]`.
    pub extensions: Vec<String>,
    /// How many levels of linked pages to follow (0 = only the given page).
    pub depth: u32,
    /// Only follow pages on the same host as the start page.
    pub same_host: bool,
    /// Only collect files from the same host as the start page.
    pub same_host_files: bool,
    /// Stop after visiting this many pages.
    pub max_pages: usize,
    /// Request headers (Cookie, Referer...).
    pub headers: Vec<(String, String)>,
}

impl Default for GrabRules {
    fn default() -> Self {
        Self {
            extensions: Vec::new(),
            depth: 0,
            same_host: true,
            same_host_files: false,
            max_pages: 50,
            headers: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrabbedFile {
    pub url: String,
    /// Page the link was found on.
    pub page: String,
    /// Link text, if any (`<a>` only).
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrabResult {
    pub files: Vec<GrabbedFile>,
    pub pages_visited: usize,
}

/// A link found in HTML.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub url: Url,
    pub text: Option<String>,
    /// From `<a href>` (navigable) rather than `src`.
    pub anchor: bool,
}

fn decode_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

/// Value of attribute `name` inside a start tag's text (after the tag name).
fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name) {
        let at = from + i;
        from = at + name.len();
        let before_ok = at == 0
            || lower.as_bytes()[at - 1].is_ascii_whitespace()
            || lower.as_bytes()[at - 1] == b'/';
        let rest = lower[from..].trim_start();
        if !before_ok || !rest.starts_with('=') {
            continue;
        }
        let vstart = tag.len() - rest.len() + 1;
        let v = tag[vstart..].trim_start();
        let off = tag.len() - v.len();
        return match v.chars().next()? {
            q @ ('"' | '\'') => {
                let end = v[1..].find(q)?;
                Some(&tag[off + 1..off + 1 + end])
            }
            _ => {
                let end = v
                    .find(|c: char| c.is_ascii_whitespace() || c == '>')
                    .unwrap_or(v.len());
                Some(&tag[off..off + end])
            }
        };
    }
    None
}

fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    decode_entities(
        out.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .as_str(),
    )
}

/// Extract `<a href>`, `src` and `<link href>` targets, resolved against
/// `base` (or the page's `<base href>`). Skips comments, `javascript:`,
/// `mailto:` and `data:` links. Duplicates are removed, order is kept.
pub fn extract_links(html: &str, base: &Url) -> Vec<Link> {
    let mut base = base.clone();
    let mut out: Vec<Link> = Vec::new();
    let mut seen = HashSet::new();
    let lower = html.to_ascii_lowercase();
    let mut i = 0;
    while let Some(rel) = lower[i..].find('<') {
        let start = i + rel;
        if lower[start..].starts_with("<!--") {
            i = lower[start..]
                .find("-->")
                .map_or(lower.len(), |e| start + e + 3);
            continue;
        }
        let Some(end_rel) = lower[start..].find('>') else {
            break;
        };
        let end = start + end_rel;
        let tag = &html[start + 1..end];
        let name: String = tag
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        i = end + 1;
        if matches!(name.as_str(), "script" | "style") {
            // Skip the element's body (links inside JS are not followed).
            if let Some(close) = lower[i..].find(&format!("</{name}")) {
                // `<script src>` still counts.
                if let Some(v) = attr(tag, "src") {
                    push(&mut out, &mut seen, &base, v, None, false);
                }
                i += close;
            }
            continue;
        }
        let rest = &tag[name.len()..];
        match name.as_str() {
            "base" => {
                if let Some(b) = attr(rest, "href").and_then(|h| base.join(h.trim()).ok()) {
                    base = b;
                }
            }
            "a" | "area" => {
                if let Some(v) = attr(rest, "href") {
                    let text = lower[i..].find("</a").map(|e| strip_tags(&html[i..i + e]));
                    let text = text.filter(|t| !t.is_empty());
                    push(&mut out, &mut seen, &base, v, text, true);
                }
            }
            "link" => {
                if let Some(v) = attr(rest, "href") {
                    push(&mut out, &mut seen, &base, v, None, false);
                }
            }
            "img" | "video" | "audio" | "source" | "embed" | "iframe" | "track" => {
                if let Some(v) = attr(rest, "src") {
                    push(&mut out, &mut seen, &base, v, None, name == "iframe");
                }
            }
            _ => {}
        }
    }
    out
}

fn push(
    out: &mut Vec<Link>,
    seen: &mut HashSet<String>,
    base: &Url,
    raw: &str,
    text: Option<String>,
    anchor: bool,
) {
    let v = decode_entities(raw.trim());
    let low = v.to_ascii_lowercase();
    if v.is_empty()
        || v.starts_with('#')
        || ["javascript:", "mailto:", "data:", "tel:", "blob:"]
            .iter()
            .any(|p| low.starts_with(p))
    {
        return;
    }
    let Ok(mut url) = base.join(&v) else { return };
    if !matches!(url.scheme(), "http" | "https" | "ftp") {
        return;
    }
    url.set_fragment(None);
    if seen.insert(url.to_string()) {
        out.push(Link { url, text, anchor });
    }
}

fn has_ext(url: &Url, exts: &[String]) -> bool {
    let Some(name) = crate::filename::from_url(url) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    exts.iter().any(|e| {
        let e = e.trim().trim_start_matches('.').to_ascii_lowercase();
        !e.is_empty() && lower.len() > e.len() + 1 && lower.ends_with(&format!(".{e}"))
    })
}

/// Fetch `url` as text if it is an HTML page.
async fn fetch_page(
    engine: &Engine,
    url: &Url,
    origin: &Url,
    rules: &GrabRules,
) -> Result<Option<(Url, String)>> {
    let headers = crate::download::scoped_headers(&header_map(&rules.headers)?, origin, url);
    let mut resp = engine.send_scoped(url, &headers).await?;
    if !resp.status().is_success() {
        return Err(Error::Http {
            status: resp.status().as_u16(),
            url: resp.url().to_string(),
        });
    }
    let html = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_none_or(|ct| ct.contains("html"));
    if !html || resp.content_length().is_some_and(|n| n > MAX_PAGE) {
        return Ok(None);
    }
    let final_url = resp.url().clone();
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if chunk.len() > MAX_PAGE as usize - bytes.len() {
            return Ok(None);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Some((
        final_url,
        String::from_utf8_lossy(&bytes).into_owned(),
    )))
}

/// Crawl from `start` and return matching file links.
pub async fn grab(engine: &Engine, start: &str, rules: &GrabRules) -> Result<GrabResult> {
    let start = crate::download::parse_url(start)?;
    let host = start.host_str().unwrap_or_default().to_string();
    let mut queue = VecDeque::from([(start.clone(), 0u32)]);
    let mut visited = HashSet::new();
    let mut found = HashSet::new();
    let mut files = Vec::new();
    let mut pages = 0;
    while let Some((page, depth)) = queue.pop_front() {
        if pages >= rules.max_pages.max(1) || !visited.insert(page.to_string()) {
            continue;
        }
        let res = fetch_page(engine, &page, &start, rules).await;
        let (page_url, html) = match res {
            Ok(Some(p)) => p,
            Ok(None) => continue,
            // The start page must load; broken sub-pages are skipped.
            Err(e) if pages == 0 => return Err(e),
            Err(e) => {
                tracing::debug!(page = %crate::error::diagnostic_url(&page), error = %e, "grabber: skipping page");
                continue;
            }
        };
        pages += 1;
        for link in extract_links(&html, &page_url) {
            let same = link.url.host_str() == Some(host.as_str());
            if has_ext(&link.url, &rules.extensions) {
                if (!rules.same_host_files || same) && found.insert(link.url.to_string()) {
                    files.push(GrabbedFile {
                        url: link.url.to_string(),
                        page: page_url.to_string(),
                        text: link.text,
                    });
                }
            } else if link.anchor
                && depth < rules.depth
                && (!rules.same_host || same)
                && link.url.scheme() != "ftp"
            {
                queue.push_back((link.url, depth + 1));
            }
        }
    }
    Ok(GrabResult {
        files,
        pages_visited: pages,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_links() {
        let base = Url::parse("https://ex.com/dir/page.html").unwrap();
        let html = r#"<html><head><link rel=stylesheet href="/s.css"></head>
            <body><!-- <a href="hidden.zip">no</a> -->
            <A HREF='a.zip'>Get <b>A</b></A>
            <a class=x href=../b.pdf#frag>B</a>
            <a href="a.zip">dup</a>
            <a href="javascript:void(0)">js</a><a href="mailto:x@y">m</a>
            <img src="//cdn.ex.com/i.png"><video src="v.mp4"></video>
            <a href="https://other.org/c.zip?x=1&amp;y=2">C</a>
            <script src="app.js">var u = "<a href='nope.zip'>";</script>
            <a data-href="no.zip" href="sub/">Sub</a>
            </body></html>"#;
        let links: Vec<String> = extract_links(html, &base)
            .into_iter()
            .map(|l| l.url.to_string())
            .collect();
        assert_eq!(
            links,
            vec![
                "https://ex.com/s.css",
                "https://ex.com/dir/a.zip",
                "https://ex.com/b.pdf",
                "https://cdn.ex.com/i.png",
                "https://ex.com/dir/v.mp4",
                "https://other.org/c.zip?x=1&y=2",
                "https://ex.com/dir/app.js",
                "https://ex.com/dir/sub/",
            ]
        );
        let first = &extract_links(html, &base)[1];
        assert_eq!(first.text.as_deref(), Some("Get A"));
        assert!(first.anchor);
    }

    #[test]
    fn base_href_is_respected() {
        let base = Url::parse("https://ex.com/a/").unwrap();
        let links = extract_links(
            r#"<base href="https://cdn.ex.com/x/"><a href="f.zip">f</a>"#,
            &base,
        );
        assert_eq!(links[0].url.as_str(), "https://cdn.ex.com/x/f.zip");
    }
}
