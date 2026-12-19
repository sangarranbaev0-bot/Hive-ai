use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

type R<T> = rusqlite::Result<T>;

#[derive(Serialize, Deserialize, Clone)]
pub struct Provider {
    pub id: i64,
    pub name: String,
    /// "openai" (any OpenAI-compatible API) or "anthropic"
    pub kind: String,
    pub base_url: String,
    pub model: String,
    /// extra HTTP headers as a JSON object
    pub headers: String,
    pub enabled: bool,
    pub timeout_s: i64,
    pub cloud_consent: bool,
    #[serde(default)]
    pub has_key: bool,
}

const COLS: &str = "id, name, kind, base_url, model, headers, enabled, timeout_s, cloud_consent";

fn row(r: &rusqlite::Row) -> R<Provider> {
    Ok(Provider {
        id: r.get(0)?,
        name: r.get(1)?,
        kind: r.get(2)?,
        base_url: r.get(3)?,
        model: r.get(4)?,
        headers: r.get(5)?,
        enabled: r.get(6)?,
        timeout_s: r.get(7)?,
        cloud_consent: r.get(8)?,
        has_key: false,
    })
}

pub fn list(c: &Connection) -> R<Vec<Provider>> {
    let mut s = c.prepare(&format!("SELECT {COLS} FROM providers ORDER BY id"))?;
    let rows = s.query_map([], row)?;
    rows.collect()
}

pub fn get(c: &Connection, id: i64) -> R<Provider> {
    c.query_row(&format!("SELECT {COLS} FROM providers WHERE id = ?1"), [id], row)
}

/// Validates input and inserts or updates; returns the id. Changing the URL resets the data-sending consent.
pub fn save(c: &Connection, p: &Provider) -> Result<i64, String> {
    if !["openai", "anthropic"].contains(&p.kind.as_str()) {
        return Err("Неизвестный тип API".into());
    }
    let url = p.base_url.trim().trim_end_matches('/');
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Base URL должен начинаться с https:// или http://".into());
    }
    if p.name.trim().is_empty() || p.model.trim().is_empty() {
        return Err("Укажите название и модель".into());
    }
    if serde_json::from_str::<std::collections::HashMap<String, String>>(&p.headers).is_err() {
        return Err("Дополнительные заголовки: нужен JSON-объект вида {\"Имя\": \"значение\"}".into());
    }
    let timeout = p.timeout_s.clamp(10, 600);
    if p.id > 0 {
        let old = get(c, p.id).map_err(|e| e.to_string())?;
        let consent = old.cloud_consent && old.base_url == url;
        c.execute(
            "UPDATE providers SET name=?1, kind=?2, base_url=?3, model=?4, headers=?5, enabled=?6, timeout_s=?7, cloud_consent=?8 WHERE id=?9",
            params![p.name.trim(), p.kind, url, p.model.trim(), p.headers, p.enabled, timeout, consent, p.id],
        )
        .map_err(|e| e.to_string())?;
        Ok(p.id)
    } else {
        c.execute(
            "INSERT INTO providers(name, kind, base_url, model, headers, enabled, timeout_s) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![p.name.trim(), p.kind, url, p.model.trim(), p.headers, p.enabled, timeout],
        )
        .map_err(|e| e.to_string())?;
        Ok(c.last_insert_rowid())
    }
}

pub fn delete(c: &Connection, id: i64) -> R<()> {
    c.execute("DELETE FROM providers WHERE id = ?1", [id]).map(|_| ())
}

pub fn consent(c: &Connection, id: i64) -> R<()> {
    c.execute("UPDATE providers SET cloud_consent = 1 WHERE id = ?1", [id]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Provider {
        Provider { id: 0, name: "T".into(), kind: "openai".into(), base_url: "https://api.example.com/v1/".into(), model: "m".into(), headers: "{}".into(), enabled: true, timeout_s: 120, cloud_consent: false, has_key: false }
    }

    #[test]
    fn save_validates_and_consent_resets_on_url_change() {
        let dir = std::env::temp_dir().join(format!("nexus-prov-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = crate::db::open(&dir.join("t.db")).unwrap();
        let mut p = sample();
        p.kind = "x".into();
        assert!(save(&c, &p).is_err());
        p = sample();
        p.base_url = "ftp://x".into();
        assert!(save(&c, &p).is_err());
        p = sample();
        p.headers = "[1]".into();
        assert!(save(&c, &p).is_err());
        let id = save(&c, &sample()).unwrap();
        assert_eq!(get(&c, id).unwrap().base_url, "https://api.example.com/v1");
        consent(&c, id).unwrap();
        let mut q = get(&c, id).unwrap();
        q.name = "Renamed".into();
        save(&c, &q).unwrap();
        assert!(get(&c, id).unwrap().cloud_consent);
        q.base_url = "https://evil.example.com".into();
        save(&c, &q).unwrap();
        assert!(!get(&c, id).unwrap().cloud_consent);
        std::fs::remove_dir_all(dir).ok();
    }
}
