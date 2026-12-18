//! Where the refresh token is kept between runs.

use std::{collections::HashMap, sync::Mutex};

use crate::{Error, Result};

pub trait TokenStore: Send + Sync {
    fn load(&self, key: &str) -> Result<Option<String>>;
    fn save(&self, key: &str, value: &str) -> Result<()>;
    fn delete(&self, key: &str) -> Result<()>;
}

/// In-memory store, for tests.
#[derive(Default)]
pub struct MemoryStore {
    items: Mutex<HashMap<String, String>>,
}

impl TokenStore for MemoryStore {
    fn load(&self, key: &str) -> Result<Option<String>> {
        Ok(self.items.lock().map_err(|_| poisoned())?.get(key).cloned())
    }

    fn save(&self, key: &str, value: &str) -> Result<()> {
        self.items.lock().map_err(|_| poisoned())?.insert(key.to_string(), value.to_string());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<()> {
        self.items.lock().map_err(|_| poisoned())?.remove(key);
        Ok(())
    }
}

fn poisoned() -> Error {
    Error::Store("token store lock poisoned".into())
}

/// The operating system's credential store: Keychain on macOS, Credential Manager on Windows,
/// Secret Service (GNOME Keyring, KWallet) on Linux.
///
/// Values are split into chunks, because Windows limits the size of a single credential and
/// Microsoft refresh tokens can be larger than that.
#[cfg(all(feature = "os-keyring", any(target_os = "macos", target_os = "windows", target_os = "linux")))]
pub struct KeyringStore {
    service: String,
}

#[cfg(all(feature = "os-keyring", any(target_os = "macos", target_os = "windows", target_os = "linux")))]
mod os {
    use super::*;

    const CHUNK_CHARS: usize = 1000;

    impl KeyringStore {
        pub fn new(service: impl Into<String>) -> Self {
            Self { service: service.into() }
        }

        fn entry(&self, name: &str) -> Result<keyring::Entry> {
            keyring::Entry::new(&self.service, name).map_err(store_error)
        }

        fn get(&self, name: &str) -> Result<Option<String>> {
            match self.entry(name)?.get_password() {
                Ok(value) => Ok(Some(value)),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(store_error(e)),
            }
        }

        fn set(&self, name: &str, value: &str) -> Result<()> {
            self.entry(name)?.set_password(value).map_err(store_error)
        }

        fn remove(&self, name: &str) -> Result<()> {
            match self.entry(name)?.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(e) => Err(store_error(e)),
            }
        }
    }

    fn chunk_count(head: &str) -> Option<usize> {
        head.strip_prefix("chunks:")?.parse().ok()
    }

    fn store_error(e: keyring::Error) -> Error {
        Error::Store(e.to_string())
    }

    impl TokenStore for KeyringStore {
        fn load(&self, key: &str) -> Result<Option<String>> {
            let Some(head) = self.get(key)? else { return Ok(None) };
            let n = chunk_count(&head).ok_or_else(|| Error::Store("unreadable stored credential".into()))?;
            let mut value = String::new();
            for i in 0..n {
                match self.get(&format!("{key}#{i}"))? {
                    Some(part) => value.push_str(&part),
                    None => return Ok(None),
                }
            }
            Ok(Some(value))
        }

        fn save(&self, key: &str, value: &str) -> Result<()> {
            self.delete(key)?;
            let chars: Vec<char> = value.chars().collect();
            let parts: Vec<String> = chars.chunks(CHUNK_CHARS).map(|c| c.iter().collect()).collect();
            for (i, part) in parts.iter().enumerate() {
                self.set(&format!("{key}#{i}"), part)?;
            }
            self.set(key, &format!("chunks:{}", parts.len()))
        }

        fn delete(&self, key: &str) -> Result<()> {
            if let Some(n) = self.get(key)?.as_deref().and_then(chunk_count) {
                for i in 0..n {
                    self.remove(&format!("{key}#{i}"))?;
                }
            }
            self.remove(key)
        }
    }
}
