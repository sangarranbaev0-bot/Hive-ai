//! Memory Engine: facts the user chose to keep (preferences, style, instructions). Nothing is saved automatically;
//! the whole memory can be switched off, edited, exported and cleared.
use rusqlite::{params, Connection};
use serde::Serialize;

pub const KINDS: &[(&str, &str)] = &[("preference", "Предпочтение"), ("style", "Стиль общения"), ("instruction", "Инструкция"), ("project", "Рабочий контекст"), ("other", "Другое")];

#[derive(Serialize)]
pub struct Entry {
    pub id: i64,
    pub kind: String,
    pub text: String,
    pub created: i64,
}

pub fn on(c: &Connection) -> bool {
    crate::db::get(c, "memory_on").as_deref() == Some("1")
}

pub fn list(c: &Connection) -> rusqlite::Result<Vec<Entry>> {
    let mut s = c.prepare("SELECT id, kind, text, created FROM memory ORDER BY id DESC")?;
    let v = s.query_map([], |r| Ok(Entry { id: r.get(0)?, kind: r.get(1)?, text: r.get(2)?, created: r.get(3)? }))?.collect();
    v
}

/// Adds (id None) or edits an entry.
pub fn save(c: &Connection, id: Option<i64>, kind: &str, text: &str) -> Result<(), String> {
    let t = text.trim();
    if t.is_empty() || t.chars().count() > 500 {
        return Err("Запись памяти: от 1 до 500 символов".into());
    }
    if !KINDS.iter().any(|k| k.0 == kind) {
        return Err("Неизвестный тип записи".into());
    }
    match id {
        Some(id) => c.execute("UPDATE memory SET kind = ?1, text = ?2 WHERE id = ?3", params![kind, t, id]),
        None => c.execute("INSERT INTO memory(kind, text, created) VALUES (?1,?2,?3)", params![kind, t, crate::code::now()]),
    }
    .map(|_| ())
    .map_err(|e| e.to_string())
}

pub fn delete(c: &Connection, id: i64) -> rusqlite::Result<()> {
    c.execute("DELETE FROM memory WHERE id = ?1", [id]).map(|_| ())
}

pub fn clear(c: &Connection) -> rusqlite::Result<()> {
    c.execute("DELETE FROM memory", []).map(|_| ())
}

/// Text for the model; empty when memory is off or empty.
pub fn context(c: &Connection) -> String {
    if !on(c) {
        return String::new();
    }
    let items: Vec<String> = list(c).unwrap_or_default().into_iter().rev().map(|e| format!("- {}", e.text)).collect();
    if items.is_empty() {
        return String::new();
    }
    format!("Что пользователь просил помнить о нём и о том, как с ним работать:\n{}", items.join("\n").chars().take(3000).collect::<String>())
}

pub fn export_md(c: &Connection) -> rusqlite::Result<String> {
    let mut s = String::from("# Память NEXUS AI\n\n");
    for e in list(c)?.into_iter().rev() {
        let kind = KINDS.iter().find(|k| k.0 == e.kind).map_or("Другое", |k| k.1);
        s.push_str(&format!("- **{kind}:** {}\n", e.text));
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_opt_in_editable_and_clearable() {
        let dir = std::env::temp_dir().join(format!("nexus-mem-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = crate::db::open(&dir.join("t.db")).unwrap();
        assert!(save(&c, None, "preference", "  ").is_err() && save(&c, None, "wrong", "x").is_err());
        save(&c, None, "style", "Отвечай коротко").unwrap();
        save(&c, None, "preference", "Я работаю в продажах").unwrap();
        assert_eq!(context(&c), "", "off until the user switches it on");
        crate::db::set(&c, "memory_on", "1").unwrap();
        let l = list(&c).unwrap();
        save(&c, Some(l[1].id), "style", "Отвечай очень коротко").unwrap();
        let ctx = context(&c);
        assert!(ctx.contains("- Отвечай очень коротко") && ctx.contains("- Я работаю в продажах") && !ctx.contains("- Отвечай коротко"));
        assert!(export_md(&c).unwrap().contains("**Стиль общения:** Отвечай очень коротко"));
        delete(&c, l[0].id).unwrap();
        assert_eq!(list(&c).unwrap().len(), 1);
        clear(&c).unwrap();
        assert_eq!(context(&c), "");
    }
}
