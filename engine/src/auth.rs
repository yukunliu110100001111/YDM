//! HTTP authentication (SPEC §3.4): Basic and Digest (RFC 7616, MD5 and
//! SHA-256, with or without `-sess`, `qop=auth`).
//!
//! When credentials are given, the engine first sends one unauthenticated
//! request to learn the server's challenge (`WWW-Authenticate`), then adds
//! an `Authorization` header to every request of the download. Digest
//! headers are computed per request with an increasing nonce count, so
//! parallel segment connections each send a fresh response.

use std::sync::{
    Mutex,
    atomic::{AtomicU32, AtomicU64, Ordering},
};

use md5::Md5;
use reqwest::{
    RequestBuilder, Url,
    header::{self, HeaderMap},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// A user name and password for HTTP (or FTP) authentication.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Credentials {
    pub user: String,
    pub password: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("user", &self.user)
            .field("password", &"***")
            .finish()
    }
}

impl Credentials {
    pub fn new(user: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            user: user.into(),
            password: password.into(),
        }
    }

    /// Credentials embedded in a URL (`http://user:pass@host/`), decoded.
    pub fn from_url(url: &Url) -> Option<Self> {
        if url.username().is_empty() {
            return None;
        }
        Some(Self {
            user: percent_decode(url.username()),
            password: percent_decode(url.password().unwrap_or_default()),
        })
    }
}

/// Where a password lives: in the database row (`keychain = false`) or in
/// the app's [`SecretStore`] (macOS Keychain), with an empty `password` here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StoredAuth {
    pub user: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub keychain: bool,
}

/// Secure storage for task passwords (the desktop app uses the macOS
/// Keychain). Keys look like `task-42`.
pub trait SecretStore: Send + Sync {
    fn set(&self, key: &str, secret: &str) -> crate::Result<()>;
    fn get(&self, key: &str) -> crate::Result<Option<String>>;
    fn delete(&self, key: &str) -> crate::Result<()>;
}

/// `url` without user name and password.
pub fn strip_credentials(url: &Url) -> Url {
    let mut u = url.clone();
    let _ = u.set_username("");
    let _ = u.set_password(None);
    u
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Algorithm {
    Md5,
    Md5Sess,
    Sha256,
    Sha256Sess,
}

impl Algorithm {
    fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_uppercase().as_str() {
            "MD5" => Some(Self::Md5),
            "MD5-SESS" => Some(Self::Md5Sess),
            "SHA-256" => Some(Self::Sha256),
            "SHA-256-SESS" => Some(Self::Sha256Sess),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Md5 => "MD5",
            Self::Md5Sess => "MD5-sess",
            Self::Sha256 => "SHA-256",
            Self::Sha256Sess => "SHA-256-sess",
        }
    }

    fn sess(self) -> bool {
        matches!(self, Self::Md5Sess | Self::Sha256Sess)
    }

    fn hash(self, data: &str) -> String {
        match self {
            Self::Md5 | Self::Md5Sess => hex(&Md5::digest(data.as_bytes())),
            Self::Sha256 | Self::Sha256Sess => hex(&Sha256::digest(data.as_bytes())),
        }
    }
}

/// Lower-case hex.
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DigestChallenge {
    realm: String,
    nonce: String,
    opaque: Option<String>,
    algorithm: Algorithm,
    /// `Some("auth")` when the server offers qop=auth.
    qop: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Scheme {
    Basic,
    Digest(DigestChallenge),
}

/// Parse `key=value, key="quoted, value"` parameters.
fn parse_params(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut chars = s.chars().peekable();
    loop {
        while matches!(chars.peek(), Some(c) if c.is_whitespace() || *c == ',') {
            chars.next();
        }
        let mut key = String::new();
        while let Some(&c) = chars.peek() {
            if c == '=' || c == ',' {
                break;
            }
            key.push(c);
            chars.next();
        }
        if key.is_empty() && chars.peek().is_none() {
            break;
        }
        let mut value = String::new();
        if chars.peek() == Some(&'=') {
            chars.next();
            while matches!(chars.peek(), Some(c) if c.is_whitespace()) {
                chars.next();
            }
            if chars.peek() == Some(&'"') {
                chars.next();
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => {
                            if let Some(n) = chars.next() {
                                value.push(n);
                            }
                        }
                        '"' => break,
                        c => value.push(c),
                    }
                }
            } else {
                while let Some(&c) = chars.peek() {
                    if c == ',' {
                        break;
                    }
                    value.push(c);
                    chars.next();
                }
            }
        }
        let key = key.trim().to_ascii_lowercase();
        if !key.is_empty() {
            out.push((key, value.trim().to_string()));
        }
        if chars.peek().is_none() {
            break;
        }
    }
    out
}

fn parse_challenge(value: &str) -> Option<Scheme> {
    let value = value.trim();
    let (scheme, rest) = value.split_once(' ').unwrap_or((value, ""));
    match scheme.to_ascii_lowercase().as_str() {
        "basic" => Some(Scheme::Basic),
        "digest" => {
            let params = parse_params(rest);
            let get = |k: &str| {
                params
                    .iter()
                    .find(|(key, _)| key == k)
                    .map(|(_, v)| v.clone())
            };
            let algorithm = match get("algorithm") {
                Some(a) => Algorithm::parse(&a)?,
                None => Algorithm::Md5,
            };
            let qop = get("qop").and_then(|q| {
                q.split(',')
                    .map(str::trim)
                    .any(|q| q.eq_ignore_ascii_case("auth"))
                    .then(|| "auth".to_string())
            });
            Some(Scheme::Digest(DigestChallenge {
                realm: get("realm").unwrap_or_default(),
                nonce: get("nonce")?,
                opaque: get("opaque"),
                algorithm,
                qop,
            }))
        }
        _ => None,
    }
}

/// Adds `Authorization` headers to requests once the server's challenge
/// is known. Shared by all connections of a download.
#[derive(Debug)]
pub struct Authorizer {
    creds: Credentials,
    scheme: Mutex<Option<Scheme>>,
    nc: AtomicU32,
}

static CNONCE: AtomicU64 = AtomicU64::new(0);

fn cnonce() -> String {
    let n = CNONCE.fetch_add(1, Ordering::Relaxed);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let h = Sha256::digest(format!("{t}:{n}:{}", std::process::id()).as_bytes());
    hex(&h[..8])
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

impl Authorizer {
    pub fn new(creds: Credentials) -> Self {
        Self {
            creds,
            scheme: Mutex::new(None),
            nc: AtomicU32::new(0),
        }
    }

    /// Learn the scheme from a 401 response's `WWW-Authenticate` headers.
    /// Digest is preferred over Basic. Returns whether a usable challenge
    /// was found.
    pub fn challenge(&self, headers: &HeaderMap) -> bool {
        let mut found = None;
        for v in headers.get_all(header::WWW_AUTHENTICATE) {
            let Ok(v) = v.to_str() else { continue };
            match parse_challenge(v) {
                Some(s @ Scheme::Digest(_)) => {
                    found = Some(s);
                    break;
                }
                Some(Scheme::Basic) if found.is_none() => found = Some(Scheme::Basic),
                _ => {}
            }
        }
        let ok = found.is_some();
        if let Some(s) = found {
            if let Ok(mut g) = self.scheme.lock() {
                *g = Some(s);
            }
            self.nc.store(0, Ordering::Relaxed);
        }
        ok
    }

    /// Use Basic without waiting for a challenge (used for retries and by
    /// callers that know the server wants Basic).
    pub fn assume_basic(&self) {
        if let Ok(mut g) = self.scheme.lock() {
            if g.is_none() {
                *g = Some(Scheme::Basic);
            }
        }
    }

    /// The `Authorization` header value for a request, if a scheme is known.
    pub fn header_value(&self, method: &str, url: &Url) -> Option<String> {
        let scheme = self.scheme.lock().ok()?.clone()?;
        match scheme {
            Scheme::Basic => None, // added with `basic_auth` in `apply`
            Scheme::Digest(c) => Some(self.digest(&c, method, url)),
        }
    }

    fn digest(&self, c: &DigestChallenge, method: &str, url: &Url) -> String {
        let uri = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_string(),
        };
        let alg = c.algorithm;
        let cnonce = cnonce();
        let nc = format!("{:08x}", self.nc.fetch_add(1, Ordering::Relaxed) + 1);
        let mut ha1 = alg.hash(&format!(
            "{}:{}:{}",
            self.creds.user, c.realm, self.creds.password
        ));
        if alg.sess() {
            ha1 = alg.hash(&format!("{ha1}:{}:{cnonce}", c.nonce));
        }
        let ha2 = alg.hash(&format!("{method}:{uri}"));
        let response = match &c.qop {
            Some(qop) => alg.hash(&format!("{ha1}:{}:{nc}:{cnonce}:{qop}:{ha2}", c.nonce)),
            None => alg.hash(&format!("{ha1}:{}:{ha2}", c.nonce)),
        };
        let mut h = format!(
            "Digest username={}, realm={}, nonce={}, uri={}, algorithm={}, response={}",
            quote(&self.creds.user),
            quote(&c.realm),
            quote(&c.nonce),
            quote(&uri),
            alg.name(),
            quote(&response),
        );
        if let Some(qop) = &c.qop {
            h.push_str(&format!(", qop={qop}, nc={nc}, cnonce={}", quote(&cnonce)));
        }
        if let Some(o) = &c.opaque {
            h.push_str(&format!(", opaque={}", quote(o)));
        }
        h
    }

    /// Add authentication to a request for `url`.
    pub fn apply(&self, rb: RequestBuilder, method: &str, url: &Url) -> RequestBuilder {
        let scheme = self.scheme.lock().ok().and_then(|g| g.clone());
        match scheme {
            Some(Scheme::Basic) => rb.basic_auth(&self.creds.user, Some(&self.creds.password)),
            Some(Scheme::Digest(c)) => {
                rb.header(header::AUTHORIZATION, self.digest(&c, method, url))
            }
            None => rb,
        }
    }
}

/// Add authentication from an optional authorizer.
pub(crate) fn apply(
    auth: Option<&Authorizer>,
    rb: RequestBuilder,
    method: &str,
    url: &Url,
) -> RequestBuilder {
    match auth {
        Some(a) => a.apply(rb, method, url),
        None => rb,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_digest_challenge() {
        let s = parse_challenge(
            r#"Digest realm="test@ydm", qop="auth,auth-int", nonce="abc", opaque="x\"y", algorithm=SHA-256"#,
        );
        assert_eq!(
            s,
            Some(Scheme::Digest(DigestChallenge {
                realm: "test@ydm".into(),
                nonce: "abc".into(),
                opaque: Some("x\"y".into()),
                algorithm: Algorithm::Sha256,
                qop: Some("auth".into()),
            }))
        );
        assert_eq!(parse_challenge(r#"Basic realm="r""#), Some(Scheme::Basic));
        assert_eq!(parse_challenge("Bearer"), None);
        assert_eq!(parse_challenge(r#"Digest realm="r""#), None); // no nonce
    }

    #[test]
    fn rfc2617_example_response() {
        // RFC 2617 §3.5 example.
        let a = Authorizer::new(Credentials::new("Mufasa", "Circle Of Life"));
        let c = DigestChallenge {
            realm: "testrealm@host.com".into(),
            nonce: "dcd98b7102dd2f0e8b11d0f600bfb0c093".into(),
            opaque: None,
            algorithm: Algorithm::Md5,
            qop: None,
        };
        let url = Url::parse("http://www.nowhere.org/dir/index.html").unwrap();
        let h = a.digest(&c, "GET", &url);
        // Without qop: H(HA1:nonce:HA2)
        let ha1 = Algorithm::Md5.hash("Mufasa:testrealm@host.com:Circle Of Life");
        let ha2 = Algorithm::Md5.hash("GET:/dir/index.html");
        let want = Algorithm::Md5.hash(&format!("{ha1}:dcd98b7102dd2f0e8b11d0f600bfb0c093:{ha2}"));
        assert!(h.contains(&format!("response=\"{want}\"")), "{h}");
        assert!(h.contains("uri=\"/dir/index.html\""));
    }

    #[test]
    fn credentials_from_url() {
        let u = Url::parse("http://us%40er:p%3Ass@host/x").unwrap();
        assert_eq!(
            Credentials::from_url(&u),
            Some(Credentials::new("us@er", "p:ss"))
        );
        assert_eq!(strip_credentials(&u).as_str(), "http://host/x");
        assert_eq!(
            Credentials::from_url(&Url::parse("http://host/").unwrap()),
            None
        );
    }
}
