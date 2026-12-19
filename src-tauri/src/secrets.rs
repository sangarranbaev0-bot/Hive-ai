//! API keys live in the OS credential store (Windows Credential Manager), never in SQLite or logs.

#[cfg(windows)]
mod imp {
    fn entry(id: i64) -> Result<keyring::Entry, String> {
        keyring::Entry::new("nexus-ai", &format!("provider-{id}")).map_err(|e| e.to_string())
    }
    pub fn set(id: i64, key: &str) -> Result<(), String> {
        entry(id)?.set_password(key).map_err(|e| e.to_string())
    }
    pub fn get(id: i64) -> Option<String> {
        entry(id).ok()?.get_password().ok()
    }
    pub fn delete(id: i64) {
        if let Ok(e) = entry(id) {
            let _ = e.delete_credential();
        }
    }
}

#[cfg(not(windows))]
mod imp {
    // shortcut: no key storage off Windows (the app targets Windows first); port with the Linux/macOS builds.
    pub fn set(_: i64, _: &str) -> Result<(), String> {
        Err("Хранилище ключей доступно только в Windows".into())
    }
    pub fn get(_: i64) -> Option<String> {
        None
    }
    pub fn delete(_: i64) {}
}

pub use imp::{delete, get, set};
