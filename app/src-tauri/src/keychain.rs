//! Task passwords in the macOS Keychain (service "YDM", account
//! "task-<id>"). Other platforms keep them in the database.

use std::sync::Arc;

use engine::auth::SecretStore;

#[cfg(target_os = "macos")]
struct Keychain;

#[cfg(target_os = "macos")]
impl Keychain {
    fn entry(key: &str) -> engine::Result<keyring::Entry> {
        keyring::Entry::new("YDM", key).map_err(|e| engine::Error::State(format!("keychain: {e}")))
    }
}

#[cfg(target_os = "macos")]
impl SecretStore for Keychain {
    fn set(&self, key: &str, secret: &str) -> engine::Result<()> {
        Self::entry(key)?
            .set_password(secret)
            .map_err(|e| engine::Error::State(format!("keychain: {e}")))
    }

    fn get(&self, key: &str) -> engine::Result<Option<String>> {
        match Self::entry(key)?.get_password() {
            Ok(p) => Ok(Some(p)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(engine::Error::State(format!("keychain: {e}"))),
        }
    }

    fn delete(&self, key: &str) -> engine::Result<()> {
        match Self::entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(engine::Error::State(format!("keychain: {e}"))),
        }
    }
}

/// The secret store for this platform, if any.
pub fn store() -> Option<Arc<dyn SecretStore>> {
    #[cfg(target_os = "macos")]
    {
        Some(Arc::new(Keychain))
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}
