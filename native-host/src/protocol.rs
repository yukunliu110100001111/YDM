//! Versioned messages. The same JSON travels from the extension through the
//! host to the app unchanged; the host only adds framing.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Bump when messages change incompatibly. Extension and app compare it and
/// warn on mismatch (SPEC §5.2).
pub const PROTOCOL_VERSION: u32 = 1;

/// Native messaging host name registered with the browsers.
pub const HOST_NAME: &str = "app.ydm.host";

/// One download handed over by the browser.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadItem {
    pub url: String,
    /// File name suggested by the browser.
    pub filename: Option<String>,
    pub referrer: Option<String>,
    pub user_agent: Option<String>,
    /// `Cookie` header value for the URL (from `chrome.cookies`).
    pub cookies: Option<String>,
    /// Any other request headers.
    pub headers: Vec<(String, String)>,
    pub file_size: Option<u64>,
    pub mime: Option<String>,
    /// Page the download started from.
    pub page_url: Option<String>,
    /// Page title (used to name sniffed videos).
    pub title: Option<String>,
}

impl DownloadItem {
    /// Request headers for the engine: Cookie, Referer, User-Agent + extras.
    pub fn request_headers(&self) -> Vec<(String, String)> {
        let mut h = Vec::new();
        if let Some(c) = self.cookies.as_deref().filter(|c| !c.is_empty()) {
            h.push(("Cookie".to_string(), c.to_string()));
        }
        if let Some(r) = self.referrer.as_deref().filter(|r| !r.is_empty()) {
            h.push(("Referer".to_string(), r.to_string()));
        }
        if let Some(ua) = self.user_agent.as_deref().filter(|u| !u.is_empty()) {
            h.push(("User-Agent".to_string(), ua.to_string()));
        }
        for (k, v) in &self.headers {
            let dup = h.iter().any(|(hk, _)| hk.eq_ignore_ascii_case(k));
            if !dup {
                h.push((k.clone(), v.clone()));
            }
        }
        h
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
// One short-lived message at a time: boxing would only complicate matching.
#[allow(clippy::large_enum_variant)]
pub enum Request {
    /// Handshake: returns versions and the capture rules.
    Hello { ext_version: Option<String> },
    /// Download one file (captured download or "download this link").
    Download {
        item: DownloadItem,
        /// Override the app's "show dialog for captured downloads" setting.
        show_dialog: Option<bool>,
    },
    /// "Download all links": the user picked these in the extension.
    DownloadMany { items: Vec<DownloadItem> },
    /// Current capture rules.
    GetRules,
}

/// Request plus protocol version, as sent on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub v: u32,
    #[serde(flatten)]
    pub request: Request,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Response {
    pub ok: bool,
    /// Protocol version of the responder.
    pub v: u32,
    pub app_version: Option<String>,
    pub error: Option<String>,
    /// Machine-readable error: `version_mismatch`, `bad_request`,
    /// `app_unavailable`, `failed`.
    pub code: Option<String>,
    /// Capture rules (for `hello` and `get_rules`).
    pub rules: Option<CaptureRules>,
    /// Tasks created by a download request (empty when a dialog was shown).
    pub task_ids: Vec<i64>,
}

impl Response {
    pub fn ok() -> Self {
        Self {
            ok: true,
            v: PROTOCOL_VERSION,
            ..Self::default()
        }
    }

    pub fn error(code: &str, msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            v: PROTOCOL_VERSION,
            error: Some(msg.into()),
            code: Some(code.to_string()),
            ..Self::default()
        }
    }
}

/// What the extension needs to decide whether to take over a download.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptureRules {
    pub enabled: bool,
    /// Lower-case extensions without dots.
    pub extensions: Vec<String>,
    pub min_size: u64,
    pub blocked_domains: Vec<String>,
    pub allowed_domains: Vec<String>,
}

/// Parse a request line and check its version.
pub fn parse_request(json: &[u8]) -> Result<Request, Box<Response>> {
    let env: Envelope = serde_json::from_slice(json).map_err(|e| {
        Box::new(Response::error(
            "bad_request",
            format!("invalid message: {e}"),
        ))
    })?;
    if env.v != PROTOCOL_VERSION {
        return Err(Box::new(Response::error(
            "version_mismatch",
            format!(
                "extension speaks protocol {}, YDM speaks {PROTOCOL_VERSION}; please update",
                env.v
            ),
        )));
    }
    Ok(env.request)
}

/// Unix socket or Windows per-user named-pipe discovery file.
/// The host and desktop app must always select the same path.
pub fn socket_path() -> PathBuf {
    #[cfg(unix)]
    if let Some(p) = std::env::var_os("YDM_SOCKET").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    let dir = std::env::var_os("YDM_DATA_DIR")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = crate::install::home_dir().unwrap_or_default();
            if cfg!(windows) {
                std::env::var_os("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .unwrap_or_else(|| home.join("AppData/Local"))
                    .join("YDM")
            } else if cfg!(target_os = "macos") {
                home.join("Library/Application Support/YDM")
            } else {
                std::env::var_os("XDG_DATA_HOME")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .unwrap_or_else(|| home.join(".local/share"))
                    .join("YDM")
            }
        });
    dir.join(if cfg!(windows) {
        "browser-session.json"
    } else {
        "ydm.sock"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_roundtrip() {
        let env = Envelope {
            v: PROTOCOL_VERSION,
            request: Request::Download {
                item: DownloadItem {
                    url: "https://x/y.zip".into(),
                    cookies: Some("a=b".into()),
                    ..Default::default()
                },
                show_dialog: None,
            },
        };
        let json = serde_json::to_vec(&env).unwrap();
        let text = String::from_utf8(json.clone()).unwrap();
        assert!(text.contains(r#""type":"download""#), "{text}");
        assert_eq!(parse_request(&json).unwrap(), env.request);
    }

    #[test]
    fn extension_style_json_parses() {
        let json = br#"{"v":1,"type":"hello","ext_version":"0.1.0"}"#;
        assert_eq!(
            parse_request(json).unwrap(),
            Request::Hello {
                ext_version: Some("0.1.0".into())
            }
        );
        let json = br#"{"v":1,"type":"download","item":{"url":"https://a/b"}}"#;
        assert!(matches!(
            parse_request(json).unwrap(),
            Request::Download { .. }
        ));
    }

    #[test]
    fn version_mismatch_and_garbage() {
        let r = parse_request(br#"{"v":99,"type":"get_rules"}"#).unwrap_err();
        assert_eq!(r.code.as_deref(), Some("version_mismatch"));
        let r = parse_request(b"not json").unwrap_err();
        assert_eq!(r.code.as_deref(), Some("bad_request"));
    }

    #[test]
    fn headers_from_item() {
        let item = DownloadItem {
            url: "u".into(),
            cookies: Some("s=1".into()),
            referrer: Some("https://page/".into()),
            user_agent: Some("UA".into()),
            headers: vec![
                ("Accept".into(), "*/*".into()),
                ("cookie".into(), "dup".into()),
            ],
            ..Default::default()
        };
        assert_eq!(
            item.request_headers(),
            vec![
                ("Cookie".to_string(), "s=1".to_string()),
                ("Referer".to_string(), "https://page/".to_string()),
                ("User-Agent".to_string(), "UA".to_string()),
                ("Accept".to_string(), "*/*".to_string()),
            ]
        );
    }
}
