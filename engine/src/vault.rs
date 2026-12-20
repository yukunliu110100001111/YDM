//! Desktop and persistent CLI tasks share one OS-backed store. Never select
//! keyring's mock backend on an unsupported platform.
use std::{path::Path, sync::Arc};

use crate::{Error, Result, auth::SecretStore};

pub fn system_store(database: &Path) -> Option<Arc<dyn SecretStore>> {
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    {
        // Old Mac accounts had only a numeric task id. An imported database
        // must never be able to request one by choosing the same id.
        let store = Native {
            legacy: cfg!(target_os = "macos")
                && std::env::var_os("YDM_DATA_DIR").is_none()
                && database == crate::settings::data_dir().join("ydm.db")
                && !database.is_symlink(),
        };
        #[cfg(windows)]
        let store = Chunked(store);
        Some(Arc::new(store))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = database;
        None
    }
}

fn unavailable() -> Error {
    Error::State("Unlock the system credential store and retry (Keychain, Windows Credential Manager, or Linux Secret Service).".into())
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
struct Native {
    legacy: bool,
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
impl Native {
    fn entry(key: &str) -> Result<keyring::Entry> {
        keyring::Entry::new("YDM", key).map_err(|_| unavailable())
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
impl SecretStore for Native {
    fn set(&self, key: &str, secret: &str) -> Result<()> {
        Self::entry(key)?
            .set_password(secret)
            .map_err(|_| unavailable())
    }

    fn get(&self, key: &str) -> Result<Option<String>> {
        if !self.legacy
            && key
                .strip_prefix("task-")
                .is_some_and(|id| id.parse::<i64>().is_ok())
        {
            return Err(Error::State(
                "Re-enter legacy login details for this task database".into(),
            ));
        }
        match Self::entry(key)?.get_password() {
            Ok(p) => Ok(Some(p)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(unavailable()),
        }
    }

    fn delete(&self, key: &str) -> Result<()> {
        match Self::entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(unavailable()),
        }
    }
}

// Windows stores passwords as UTF-16. Keep each entry under 2560 bytes,
// including non-BMP characters. Every write uses a fresh random account.
// Publish the manifest last. Never return partial browser cookies.
#[cfg(any(windows, test))]
struct Chunked<S>(S);

#[cfg(any(windows, test))]
impl<S: SecretStore> Chunked<S> {
    const PREFIX: &str = "YDM-parts-v1/";
    const MAX_PARTS: usize = 256;

    fn parts(value: &str) -> Result<Option<(usize, &str)>> {
        let Some(meta) = value.strip_prefix(Self::PREFIX) else {
            return Ok(None);
        };
        let (count, digest) = meta.split_once('/').ok_or_else(unavailable)?;
        let n = count
            .parse()
            .ok()
            .filter(|n| (1..=Self::MAX_PARTS).contains(n))
            .ok_or_else(unavailable)?;
        Ok(Some((n, digest)))
    }

    fn remove_parts(&self, key: &str, count: usize) -> Result<()> {
        let mut result = Ok(());
        for i in 0..count {
            result = result.and(self.0.delete(&format!("{key}-{i}")));
        }
        result
    }
}

#[cfg(any(windows, test))]
impl<S: SecretStore> SecretStore for Chunked<S> {
    fn set(&self, key: &str, secret: &str) -> Result<()> {
        use sha2::{Digest, Sha256};
        let mut parts = Vec::new();
        let (mut start, mut units) = (0, 0);
        for (i, c) in secret.char_indices() {
            if units + c.len_utf16() > 1200 {
                parts.push(&secret[start..i]);
                start = i;
                units = 0;
            }
            units += c.len_utf16();
        }
        parts.push(&secret[start..]);
        if parts.len() == 1 && !secret.starts_with(Self::PREFIX) {
            return self.0.set(key, secret);
        }
        if parts.len() > Self::MAX_PARTS {
            return Err(Error::State(
                "Credentials too large for Windows Credential Manager".into(),
            ));
        }
        let manifest = format!(
            "{}{}/{}",
            Self::PREFIX,
            parts.len(),
            crate::auth::hex(&Sha256::digest(secret.as_bytes()))
        );
        for (i, part) in parts.iter().enumerate() {
            if let Err(e) = self.0.set(&format!("{key}-{i}"), part) {
                let _ = self.remove_parts(key, i + 1);
                return Err(e);
            }
        }
        self.0.set(key, &manifest).inspect_err(|_| {
            let _ = self.remove_parts(key, parts.len());
        })
    }

    fn get(&self, key: &str) -> Result<Option<String>> {
        use sha2::{Digest, Sha256};
        let Some(value) = self.0.get(key)? else {
            return Ok(None);
        };
        let Some((count, digest)) = Self::parts(&value)? else {
            return Ok(Some(value));
        };
        let mut result = String::new();
        for i in 0..count {
            let part = self.0.get(&format!("{key}-{i}"))?.ok_or_else(unavailable)?;
            result.push_str(&part);
        }
        if crate::auth::hex(&Sha256::digest(result.as_bytes())) != digest {
            return Err(unavailable());
        }
        Ok(Some(result))
    }

    fn delete(&self, key: &str) -> Result<()> {
        if let Some(value) = self.0.get(key)?
            && let Some((count, _)) = Self::parts(&value)?
        {
            self.remove_parts(key, count)?;
        }
        self.0.delete(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashMap, sync::Mutex};

    #[derive(Default)]
    struct Mock(Mutex<HashMap<String, String>>, Option<String>);
    impl SecretStore for Mock {
        fn set(&self, k: &str, s: &str) -> Result<()> {
            assert!(s.encode_utf16().count() * 2 <= 2560);
            if self.1.as_deref() == Some(k) {
                return Err(unavailable());
            }
            self.0.lock().unwrap().insert(k.into(), s.into());
            Ok(())
        }
        fn get(&self, k: &str) -> Result<Option<String>> {
            Ok(self.0.lock().unwrap().get(k).cloned())
        }
        fn delete(&self, k: &str) -> Result<()> {
            self.0.lock().unwrap().remove(k);
            Ok(())
        }
    }

    #[test]
    fn windows_large_credentials_are_all_or_nothing() {
        let store = Chunked(Mock::default());
        let value = "长🔐cookie".repeat(1500);
        store.set("sample", &value).unwrap();
        assert_eq!(store.get("sample").unwrap().unwrap(), value);
        store.0.set("sample-1", "bad").unwrap();
        assert!(store.get("sample").is_err());
        store.0.delete("sample-1").unwrap();
        assert!(store.get("sample").is_err());
        store.delete("sample").unwrap();
        assert!(store.0.0.lock().unwrap().is_empty());
        for fail in ["sample-1", "sample"] {
            let store = Chunked(Mock(Default::default(), Some(fail.into())));
            assert!(store.set("sample", &value).is_err());
            assert!(store.0.0.lock().unwrap().is_empty());
        }
    }
}
