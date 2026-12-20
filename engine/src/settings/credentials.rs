//! Settings contain a reference, never a proxy password. Publish new entries
//! only after verification, and retire the old reference after atomic rename.
use std::path::Path;

use super::Settings;
use crate::{
    Credentials, Error, ProxyMode, ProxySettings, Result, Url,
    auth::{SecretStore, strip_credentials},
};

pub(super) fn random_id() -> Result<String> {
    let conn = rusqlite::Connection::open_in_memory().map_err(|_| credential_error())?;
    conn.query_row("SELECT lower(hex(randomblob(16)))", [], |row| row.get(0))
        .map_err(|_| credential_error())
}

fn credential_error() -> Error {
    Error::State("credential_store_unavailable".into())
}

// Bind the entry to the settings file, not just the proxy. The file itself
// is replaced on each save and may not exist yet, so resolve its parent.
fn scope(path: &Path) -> Result<std::path::PathBuf> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    Ok(dir
        .canonicalize()?
        .join(path.file_name().ok_or_else(credential_error)?))
}

fn normalize(proxy: &mut ProxySettings) -> Result<()> {
    if proxy.url.contains('@') {
        let url = Url::parse(&proxy.normalized_url()?)
            .map_err(|_| Error::State("Invalid proxy address".into()))?;
        let login = Credentials::from_url(&url)
            .ok_or_else(|| Error::State("Invalid proxy login".into()))?;
        if proxy.username.is_empty() {
            proxy.username = login.user;
        } else if proxy.username != login.user && !login.password.is_empty() {
            return Err(Error::State("Conflicting proxy logins".into()));
        }
        if proxy.password.is_empty() {
            proxy.password = login.password;
        }
        proxy.url = strip_credentials(&url).to_string();
    }
    if !proxy.password.is_empty() && proxy.username.is_empty() {
        return Err(Error::State("Proxy password requires a username".into()));
    }
    if proxy.mode == ProxyMode::Manual {
        proxy.apply(reqwest::Client::builder())?.build()?;
    }
    Ok(())
}

impl Settings {
    /// A sanitised copy for the WebView, with no editable credential id.
    pub fn for_display(&self) -> Self {
        let mut settings = self.clone();
        settings.proxy_secret = None;
        settings.proxy.password.clear();
        settings
    }

    pub fn has_proxy_password(&self) -> bool {
        self.proxy_secret.is_some()
    }

    pub fn load_protected(
        path: &Path,
        store: Option<&dyn SecretStore>,
    ) -> Result<(Self, ProxySettings)> {
        let mut settings = Self::load(path)?;
        if !settings.proxy.password.is_empty() || settings.proxy.url.contains('@') {
            return settings.save_protected(&Self::default(), false, path, store);
        }
        normalize(&mut settings.proxy)?;
        let mut proxy = settings.proxy.clone();
        if proxy.mode == ProxyMode::Manual && settings.proxy_secret.is_some() {
            proxy.password = settings.read_password(path, store)?;
        }
        Ok((settings, proxy))
    }

    fn read_password(&self, path: &Path, store: Option<&dyn SecretStore>) -> Result<String> {
        let key = self.proxy_secret.as_deref().ok_or_else(credential_error)?;
        if !key
            .strip_prefix("proxy-v1-")
            .is_some_and(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            return Err(credential_error());
        }
        let payload = store
            .ok_or_else(credential_error)?
            .get(key)?
            .ok_or_else(credential_error)?;
        let (owner, url, username, password): (std::path::PathBuf, String, String, String) =
            serde_json::from_str(&payload).map_err(|_| credential_error())?;
        // Never send a saved password to an edited or substituted endpoint.
        if scope(path)? != owner
            || self.proxy.url != url
            || self.proxy.username != username
            || password.is_empty()
        {
            return Err(credential_error());
        }
        Ok(password)
    }

    pub fn save_protected(
        mut self,
        previous: &Self,
        clear: bool,
        path: &Path,
        store: Option<&dyn SecretStore>,
    ) -> Result<(Self, ProxySettings)> {
        self.normalize();
        normalize(&mut self.proxy)?;
        let mut proxy = self.proxy.clone();
        self.proxy.password.clear();
        self.proxy_secret = None; // Never trust a WebView-supplied reference.
        let same = proxy.url == previous.proxy.url && proxy.username == previous.proxy.username;
        if clear {
            proxy.password.clear();
        }
        let replace = !proxy.password.is_empty();
        if replace {
            let vault = store.ok_or_else(credential_error)?;
            let key = format!("proxy-v1-{}", random_id()?);
            let payload = serde_json::to_string(&(
                scope(path)?,
                &proxy.url,
                &proxy.username,
                &proxy.password,
            ))
            .map_err(|_| credential_error())?;
            if vault.set(&key, &payload).is_err()
                || vault.get(&key).ok().flatten().as_ref() != Some(&payload)
            {
                let _ = vault.delete(&key);
                return Err(credential_error());
            }
            self.proxy_secret = Some(key);
        } else if same && !clear && previous.has_proxy_password() {
            self.proxy_secret.clone_from(&previous.proxy_secret);
            if proxy.mode == ProxyMode::Manual {
                proxy.password = previous.read_password(path, store)?;
            }
        }

        if let Err(e) = self.save(path) {
            if replace && let (Some(vault), Some(key)) = (store, &self.proxy_secret) {
                let _ = vault.delete(key);
            }
            return Err(e);
        }
        if self.proxy_secret != previous.proxy_secret
            && let (Some(vault), Some(key)) = (store, &previous.proxy_secret)
            && (previous.read_password(path, store).is_err() || vault.delete(key).is_err())
        {
            tracing::warn!("Could not retire a previous proxy credential");
        }
        Ok((self, proxy))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashMap, fs, sync::Mutex};

    #[derive(Default)]
    struct Mock {
        entries: Mutex<HashMap<String, String>>,
        unreadable: bool,
    }

    impl SecretStore for Mock {
        fn set(&self, key: &str, value: &str) -> Result<()> {
            self.entries
                .lock()
                .unwrap()
                .insert(key.into(), value.into());
            Ok(())
        }
        fn get(&self, key: &str) -> Result<Option<String>> {
            if self.unreadable {
                return Err(credential_error());
            }
            Ok(self.entries.lock().unwrap().get(key).cloned())
        }
        fn delete(&self, key: &str) -> Result<()> {
            self.entries.lock().unwrap().remove(key);
            Ok(())
        }
    }

    #[test]
    fn legacy_proxy_verified_before_publish_and_bound_to_destination() {
        let dir = std::env::temp_dir().join(random_id().unwrap());
        fs::create_dir(&dir).unwrap();
        let path = dir.join("settings.json");
        let raw = r#"{"proxy":{"mode":"manual","username":"demo","url":"http://demo:s%40ved@127.0.0.1:8000"}}"#;
        fs::write(&path, raw).unwrap();
        let bad = Mock {
            unreadable: true,
            ..Mock::default()
        };
        assert!(Settings::load_protected(&path, None).is_err());
        assert!(Settings::load_protected(&path, Some(&bad)).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), raw);
        assert!(bad.entries.lock().unwrap().is_empty());
        let vault = Mock::default();
        let (old, client) = Settings::load_protected(&path, Some(&vault)).unwrap();
        assert_eq!(client.password, "s@ved");
        assert_eq!(client.username, "demo");
        assert!(old.has_proxy_password());
        assert!(!format!("{client:?}").contains("s@ved"));
        let saved = fs::read_to_string(&path).unwrap();
        let view = serde_json::to_string(&old.for_display()).unwrap();
        for text in [&saved, &view] {
            assert!(!text.contains("s@ved") && !text.contains("s%40ved"));
        }
        assert!(!view.contains("proxy-v1-"));
        assert!(Settings::load_protected(&path, None).is_err());
        let copy = dir.join("copy.json");
        fs::copy(&path, &copy).unwrap();
        assert!(Settings::load_protected(&copy, Some(&vault)).is_err());
        let (current, proxy) = old
            .for_display()
            .save_protected(&old, false, &path, Some(&vault))
            .unwrap();
        assert_eq!(proxy, client);
        let mut next = current.for_display();
        next.proxy.password = "replacement".into();
        assert!(
            next.save_protected(&current, false, &dir, Some(&vault))
                .is_err()
        );
        assert_eq!(vault.entries.lock().unwrap().len(), 1);
        assert_eq!(
            Settings::load_protected(&path, Some(&vault)).unwrap().1,
            client
        );
        fs::write(&path, saved.replace("127.0.0.1", "elsewhere.invalid")).unwrap();
        assert!(Settings::load_protected(&path, Some(&vault)).is_err());
        let mut changed = current.for_display();
        changed.proxy.url = "http://localhost:9000".into();
        let (new, proxy) = changed
            .save_protected(&current, false, &path, Some(&vault))
            .unwrap();
        assert!(proxy.password.is_empty() && !new.has_proxy_password());
        assert!(vault.entries.lock().unwrap().is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn separate_password_migrates_rotates_and_clears_explicitly() {
        let path = std::env::temp_dir().join(random_id().unwrap());
        let vault = Mock::default();
        fs::write(&path,r#"{"proxy":{"mode":"manual","url":"localhost:1080","username":"u","password":"old-password"}}"#).unwrap();
        let (saved, proxy) = Settings::load_protected(&path, Some(&vault)).unwrap();
        assert_eq!(proxy.password, "old-password");
        let mut changed = saved.for_display();
        changed.proxy.password = "new-password".into();
        let (next, _) = changed
            .save_protected(&saved, false, &path, Some(&vault))
            .unwrap();
        assert_eq!(vault.entries.lock().unwrap().len(), 1);
        assert_eq!(
            Settings::load_protected(&path, Some(&vault))
                .unwrap()
                .1
                .password,
            "new-password"
        );
        assert!(!fs::read_to_string(&path).unwrap().contains("-password"));
        let (cleared, proxy) = next
            .for_display()
            .save_protected(&next, true, &path, Some(&vault))
            .unwrap();
        assert!(proxy.password.is_empty() && !cleared.has_proxy_password());
        assert!(vault.entries.lock().unwrap().is_empty());
        fs::remove_file(path).unwrap();
    }
}
