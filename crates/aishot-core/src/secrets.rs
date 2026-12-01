//! API keys in the OS keychain: Windows Credential Manager, macOS Keychain, Linux Secret Service.
//! `AISHOT_SECRETS_FILE` (tests/CI only) switches to a plain JSON file.

const SERVICE: &str = "io.github.aishot";

fn file_store() -> Option<std::path::PathBuf> {
    std::env::var_os("AISHOT_SECRETS_FILE").map(std::path::PathBuf::from)
}

pub fn get(provider_id: &str) -> Option<String> {
    if let Some(f) = file_store() {
        let raw = std::fs::read_to_string(f).ok()?;
        let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
        return v
            .get(provider_id)
            .and_then(|x| x.as_str())
            .map(str::to_string);
    }
    keyring::Entry::new(SERVICE, provider_id)
        .ok()?
        .get_password()
        .ok()
}

pub fn set(provider_id: &str, secret: &str) -> Result<(), String> {
    if let Some(f) = file_store() {
        let mut v: serde_json::Value = std::fs::read_to_string(&f)
            .ok()
            .and_then(|r| serde_json::from_str(&r).ok())
            .unwrap_or_else(|| serde_json::json!({}));
        v[provider_id] = serde_json::Value::String(secret.to_string());
        return std::fs::write(f, v.to_string()).map_err(|e| e.to_string());
    }
    keyring::Entry::new(SERVICE, provider_id)
        .and_then(|e| e.set_password(secret))
        .map_err(|e| e.to_string())
}

pub fn delete(provider_id: &str) {
    if file_store().is_none() {
        if let Ok(e) = keyring::Entry::new(SERVICE, provider_id) {
            let _ = e.delete_credential();
        }
    }
}
