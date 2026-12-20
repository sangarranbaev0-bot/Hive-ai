//! Secrets (API keys, OAuth tokens) live in the OS credential store (Windows Credential Manager), never in SQLite or logs.

#[cfg(windows)]
mod imp {
    fn entry(name: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new("nexus-ai", name).map_err(|e| e.to_string())
    }
    pub fn set_named(name: &str, value: &str) -> Result<(), String> {
        entry(name)?.set_password(value).map_err(|e| e.to_string())
    }
    pub fn get_named(name: &str) -> Option<String> {
        entry(name).ok()?.get_password().ok()
    }
    pub fn delete_named(name: &str) {
        if let Ok(e) = entry(name) {
            let _ = e.delete_credential();
        }
    }
}

#[cfg(not(windows))]
mod imp {
    // shortcut: no secret storage off Windows (the app targets Windows first); port with the Linux/macOS builds.
    pub fn set_named(_: &str, _: &str) -> Result<(), String> {
        Err("Хранилище ключей доступно только в Windows".into())
    }
    pub fn get_named(_: &str) -> Option<String> {
        None
    }
    pub fn delete_named(_: &str) {}
}

pub use imp::{delete_named, get_named, set_named};

pub fn set(id: i64, key: &str) -> Result<(), String> {
    set_named(&format!("provider-{id}"), key)
}
pub fn get(id: i64) -> Option<String> {
    get_named(&format!("provider-{id}"))
}
pub fn delete(id: i64) {
    delete_named(&format!("provider-{id}"));
}
