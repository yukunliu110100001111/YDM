//! Proxy settings (SPEC §3.4): follow the system proxy, no proxy, or a
//! manual HTTP / HTTPS / SOCKS5 proxy.

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    /// Use the system proxy settings (macOS System Settings → Network →
    /// Proxies, or `HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY`).
    #[default]
    System,
    /// Connect directly.
    None,
    /// Use [`ProxySettings::url`].
    Manual,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ProxySettings {
    pub mode: ProxyMode,
    /// `http://host:port`, `https://host:port`, `socks5://host:port` or
    /// `socks5h://host:port` (DNS through the proxy). A bare `host:port`
    /// means HTTP.
    pub url: String,
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for ProxySettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxySettings")
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

impl ProxySettings {
    pub fn manual(url: impl Into<String>) -> Self {
        Self {
            mode: ProxyMode::Manual,
            url: url.into(),
            ..Self::default()
        }
    }

    /// The manual proxy URL with a scheme, validated.
    pub fn normalized_url(&self) -> Result<String> {
        let u = self.url.trim();
        if u.is_empty() {
            return Err(Error::State("proxy address is empty".into()));
        }
        let full = if u.contains("://") {
            u.to_string()
        } else {
            format!("http://{u}")
        };
        let parsed = reqwest::Url::parse(&full)
            .map_err(|e| Error::State(format!("invalid proxy address: {e}")))?;
        match parsed.scheme() {
            "http" | "https" | "socks5" | "socks5h" => {}
            _ => return Err(Error::State("unsupported proxy type".into())),
        }
        if parsed.host_str().is_none_or(str::is_empty) {
            return Err(Error::State("invalid proxy address".into()));
        }
        Ok(full)
    }

    /// Apply to a client builder.
    pub(crate) fn apply(&self, b: reqwest::ClientBuilder) -> Result<reqwest::ClientBuilder> {
        Ok(match self.mode {
            ProxyMode::System => b,
            ProxyMode::None => b.no_proxy(),
            ProxyMode::Manual => {
                let mut p = reqwest::Proxy::all(self.normalized_url()?)
                    .map_err(|e| Error::State(format!("invalid proxy: {e}")))?;
                if !self.username.is_empty() {
                    p = p.basic_auth(&self.username, &self.password);
                }
                b.proxy(p)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_urls() {
        assert_eq!(
            ProxySettings::manual("127.0.0.1:8080")
                .normalized_url()
                .unwrap(),
            "http://127.0.0.1:8080"
        );
        assert!(
            ProxySettings::manual("socks5h://p:1080")
                .normalized_url()
                .is_ok()
        );
        assert!(
            ProxySettings::manual("ftp://p:21")
                .normalized_url()
                .is_err()
        );
        assert!(ProxySettings::manual("  ").normalized_url().is_err());
    }
}
