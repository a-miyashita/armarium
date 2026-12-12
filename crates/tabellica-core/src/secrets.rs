//! Passwords of connections (10. Remote sources and extracts, section 3.1).
//!
//! The password is only in the credential store of the operating system. The key is the ID of the
//! connection. A password is never in `workspace.json` and never in a log.

use crate::error::Result;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// A password. `Debug` does not show the text.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: impl Into<String>) -> Secret {
        Secret(text.into())
    }

    /// The text of the password. Use it only to connect or to store it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// A place that keeps passwords.
pub trait SecretStore: Send + Sync {
    fn set(&self, key: &str, secret: &Secret) -> Result<()>;
    /// `None` if there is no password for the key.
    fn get(&self, key: &str) -> Result<Option<Secret>>;
    /// It is not an error if there is no password for the key.
    fn delete(&self, key: &str) -> Result<()>;
}

/// Keeps passwords in memory until the process ends. For tests, and for systems other than Windows.
#[derive(Default)]
pub struct MemoryStore(Mutex<HashMap<String, Secret>>);

impl MemoryStore {
    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<String, Secret>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl SecretStore for MemoryStore {
    fn set(&self, key: &str, secret: &Secret) -> Result<()> {
        self.map().insert(key.to_string(), secret.clone());
        Ok(())
    }

    fn get(&self, key: &str) -> Result<Option<Secret>> {
        Ok(self.map().get(key).cloned())
    }

    fn delete(&self, key: &str) -> Result<()> {
        self.map().remove(key);
        Ok(())
    }
}

/// The credential store of the operating system.
#[cfg(windows)]
pub fn system_store() -> Result<Arc<dyn SecretStore>> {
    Ok(Arc::new(windows::CredentialManager::new()?))
}

/// Tabellica is a Windows application. On other systems (development), passwords stay in memory.
#[cfg(not(windows))]
pub fn system_store() -> Result<Arc<dyn SecretStore>> {
    Ok(Arc::new(MemoryStore::default()))
}

#[cfg(windows)]
mod windows {
    use super::*;
    use crate::error::CoreError;
    use keyring_core::api::CredentialStore;
    use keyring_core::{Entry, Error};

    /// The service name of the entries in the Windows Credential Manager.
    const SERVICE: &str = "Tabellica";
    /// The service name that Armarium (the old name of Tabellica) used (ADR-0019).
    const OLD_SERVICE: &str = "Armarium";

    pub struct CredentialManager(Arc<CredentialStore>);

    impl CredentialManager {
        pub fn new() -> Result<CredentialManager> {
            let store = windows_native_keyring_store::Store::new().map_err(convert)?;
            Ok(CredentialManager(store))
        }

        fn entry(&self, key: &str) -> Result<Entry> {
            self.entry_in(SERVICE, key)
        }

        fn entry_in(&self, service: &str, key: &str) -> Result<Entry> {
            // "Local": the password does not move to other PCs with a roaming profile.
            let modifiers = HashMap::from([("persistence", "Local")]);
            Entry::new_in_store_with_modifiers(&self.0, service, key, &modifiers).map_err(convert)
        }

        /// Moves a password that Armarium stored to the service name of Tabellica.
        fn take_old(&self, key: &str) -> Result<Option<Secret>> {
            let old = self.entry_in(OLD_SERVICE, key)?;
            let secret = match old.get_password() {
                Ok(p) => Secret::new(p),
                Err(Error::NoEntry) => return Ok(None),
                Err(e) => return Err(convert(e)),
            };
            self.set(key, &secret)?;
            // The password is in the new entry now. If the delete fails, the old entry stays,
            // but Tabellica does not read it again.
            let _ = old.delete_credential();
            Ok(Some(secret))
        }
    }

    /// Does not use the text of the error: some variants contain the stored bytes.
    fn convert(e: Error) -> CoreError {
        CoreError::CredentialStore(match e {
            Error::PlatformFailure(e) | Error::NoStorageAccess(e) => e.to_string(),
            Error::TooLong(what, max) => format!("the {what} is longer than {max}"),
            _ => "the stored credential is not valid".into(),
        })
    }

    impl SecretStore for CredentialManager {
        fn set(&self, key: &str, secret: &Secret) -> Result<()> {
            self.entry(key)?
                .set_password(secret.expose())
                .map_err(convert)
        }

        fn get(&self, key: &str) -> Result<Option<Secret>> {
            match self.entry(key)?.get_password() {
                Ok(p) => Ok(Some(Secret::new(p))),
                Err(Error::NoEntry) => self.take_old(key),
                Err(e) => Err(convert(e)),
            }
        }

        fn delete(&self, key: &str) -> Result<()> {
            for service in [SERVICE, OLD_SERVICE] {
                match self.entry_in(service, key)?.delete_credential() {
                    Ok(()) | Err(Error::NoEntry) => {}
                    Err(e) => return Err(convert(e)),
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On Windows, this test uses the real Credential Manager.
    #[test]
    fn system_store_round_trip() {
        let store = system_store().unwrap();
        let key = format!("test-{}", uuid::Uuid::now_v7());
        assert_eq!(store.get(&key).unwrap(), None);
        store.delete(&key).unwrap();
        store.set(&key, &Secret::new("pä$$ 語")).unwrap();
        assert_eq!(store.get(&key).unwrap(), Some(Secret::new("pä$$ 語")));
        store.set(&key, &Secret::new("second")).unwrap();
        assert_eq!(store.get(&key).unwrap(), Some(Secret::new("second")));
        store.delete(&key).unwrap();
        assert_eq!(store.get(&key).unwrap(), None);
    }

    #[test]
    fn debug_does_not_show_the_password() {
        assert!(!format!("{:?}", Some(Secret::new("hunter2"))).contains("hunter2"));
    }
}
