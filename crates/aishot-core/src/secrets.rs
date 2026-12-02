//! API keys in the OS keychain only: Windows Credential Manager, macOS Keychain, Linux Secret
//! Service. There is no file fallback; if the keychain is unavailable, saving a key fails with a
//! clear error instead of writing the key to disk.
//!
//! Tests use an in-memory store (see `test_store`), never the real keychain or a file.

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("the system keychain is not available: {0}")]
    Unavailable(String),
    #[error("couldn't save the key in the system keychain: {0}")]
    Write(String),
}

#[cfg_attr(test, allow(dead_code))]
const SERVICE: &str = "io.github.aishot";

#[cfg(not(test))]
mod store {
    use super::{SecretError, SERVICE};

    pub fn get(id: &str) -> Result<Option<String>, SecretError> {
        let entry = keyring::Entry::new(SERVICE, id)
            .map_err(|e| SecretError::Unavailable(e.to_string()))?;
        match entry.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(SecretError::Unavailable(e.to_string())),
        }
    }

    pub fn set(id: &str, secret: &str) -> Result<(), SecretError> {
        keyring::Entry::new(SERVICE, id)
            .and_then(|e| e.set_password(secret))
            .map_err(|e| SecretError::Write(e.to_string()))
    }

    pub fn delete(id: &str) {
        if let Ok(e) = keyring::Entry::new(SERVICE, id) {
            let _ = e.delete_credential();
        }
    }
}

#[cfg(test)]
mod store {
    use super::SecretError;
    use std::collections::HashMap;
    use std::sync::Mutex;

    static MEM: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

    pub fn get(id: &str) -> Result<Option<String>, SecretError> {
        Ok(MEM
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|m| m.get(id).cloned()))
    }

    pub fn set(id: &str, secret: &str) -> Result<(), SecretError> {
        MEM.lock()
            .unwrap()
            .get_or_insert_with(HashMap::new)
            .insert(id.to_string(), secret.to_string());
        Ok(())
    }

    pub fn delete(id: &str) {
        if let Some(m) = MEM.lock().unwrap().as_mut() {
            m.remove(id);
        }
    }
}

/// The key for `provider_id`, or `None` if none is saved. Keychain errors are logged (without
/// the key) and treated as "no key".
pub fn get(provider_id: &str) -> Option<String> {
    match store::get(provider_id) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(provider = provider_id, "{e}");
            None
        }
    }
}

pub fn set(provider_id: &str, secret: &str) -> Result<(), SecretError> {
    store::set(provider_id, secret)
}

pub fn delete(provider_id: &str) {
    store::delete(provider_id);
}

/// Show a key in the UI or logs without revealing it: `sk-p…2345`.
pub fn mask(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() <= 8 {
        return "••••".into();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_get_delete_round_trip() {
        set("test-provider", "sk-test-1234567890").unwrap();
        assert_eq!(get("test-provider").as_deref(), Some("sk-test-1234567890"));
        delete("test-provider");
        assert_eq!(get("test-provider"), None);
    }

    #[test]
    fn mask_hides_the_middle() {
        assert_eq!(mask("sk-proj-abcdefgh12345"), "sk-p…2345");
        assert_eq!(mask("short"), "••••");
    }

    #[test]
    fn no_env_var_can_switch_to_a_plaintext_file() {
        // The old plaintext file store was removed: no environment variable is read at all.
        let src = include_str!("secrets.rs");
        let needle = ["env", "::var"].concat();
        assert_eq!(src.matches(needle.as_str()).count(), 0);
    }
}
