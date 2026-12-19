use rusqlite::{params, Connection};
use serde::Serialize;

#[derive(Serialize)]
pub struct Chat {
    pub id: i64,
    pub title: String,
    pub provider_id: Option<i64>,
    pub effort: i64,
    pub length: String,
    pub auto_model: bool,
}

#[derive(Serialize)]
pub struct Msg {
    pub id: i64,
    pub role: String,
    pub content: String,
    pub model: Option<String>,
}

type R<T> = rusqlite::Result<T>;

pub fn create(c: &Connection) -> R<i64> {
    c.execute("INSERT INTO chats(title) VALUES ('Новый чат')", [])?;
    Ok(c.last_insert_rowid())
}

pub fn list(c: &Connection) -> R<Vec<Chat>> {
    let mut s = c.prepare("SELECT id, title, provider_id, effort, length, auto_model FROM chats WHERE archived = 0 ORDER BY id DESC")?;
    let rows = s.query_map([], |r| {
        Ok(Chat { id: r.get(0)?, title: r.get(1)?, provider_id: r.get(2)?, effort: r.get(3)?, length: r.get(4)?, auto_model: r.get(5)? })
    })?;
    rows.collect()
}

pub struct Options {
    pub provider_id: Option<i64>,
    pub effort: i64,
    pub length: String,
    pub auto_model: bool,
}

pub fn options_of(c: &Connection, id: i64) -> R<Options> {
    c.query_row("SELECT provider_id, effort, length, auto_model FROM chats WHERE id = ?1", [id], |r| {
        Ok(Options { provider_id: r.get(0)?, effort: r.get(1)?, length: r.get(2)?, auto_model: r.get(3)? })
    })
}

/// Model choice (provider or Auto Select), effort 1-5 and answer length for one chat.
pub fn set_options(c: &Connection, id: i64, provider: Option<i64>, auto: bool, effort: i64, length: &str) -> R<()> {
    c.execute(
        "UPDATE chats SET provider_id = ?1, auto_model = ?2, effort = ?3, length = ?4 WHERE id = ?5",
        params![provider, auto && provider.is_none(), effort.clamp(1, 5), length, id],
    )
    .map(|_| ())
}

#[allow(dead_code)]
pub fn provider_of(c: &Connection, id: i64) -> R<Option<i64>> {
    c.query_row("SELECT provider_id FROM chats WHERE id = ?1", [id], |r| r.get(0))
}

pub fn delete(c: &Connection, id: i64) -> R<()> {
    c.execute("DELETE FROM chats WHERE id = ?1", [id]).map(|_| ())
}

pub fn messages(c: &Connection, chat: i64) -> R<Vec<Msg>> {
    let mut s = c.prepare("SELECT id, role, content, model FROM messages WHERE chat_id = ?1 ORDER BY id")?;
    let rows = s.query_map([chat], |r| {
        Ok(Msg { id: r.get(0)?, role: r.get(1)?, content: r.get(2)?, model: r.get(3)? })
    })?;
    rows.collect()
}

pub fn add(c: &Connection, chat: i64, role: &str, content: &str, model: Option<&str>) -> R<()> {
    c.execute(
        "INSERT INTO messages(chat_id, role, content, model) VALUES (?1, ?2, ?3, ?4)",
        params![chat, role, content, model],
    )
    .map(|_| ())
}

/// First message names the chat.
pub fn auto_title(c: &Connection, chat: i64, text: &str) -> R<()> {
    let title: String = text.trim().chars().take(40).collect();
    c.execute("UPDATE chats SET title = ?1 WHERE id = ?2 AND title = 'Новый чат'", params![title, chat]).map(|_| ())
}

/// Last `n` (role, content) pairs in order.
// shortcut: fixed window of recent messages; real context management comes with the Chat polish stage.
pub fn recent(c: &Connection, chat: i64, n: i64) -> R<Vec<(String, String)>> {
    let mut s = c.prepare(
        "SELECT role, content FROM (SELECT id, role, content FROM messages WHERE chat_id = ?1 ORDER BY id DESC LIMIT ?2) ORDER BY id",
    )?;
    let rows = s.query_map(params![chat, n], |r| Ok((r.get(0)?, r.get(1)?)))?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_roundtrip() {
        let dir = std::env::temp_dir().join(format!("nexus-chat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = crate::db::open(&dir.join("t.db")).unwrap();
        let id = create(&c).unwrap();
        add(&c, id, "user", "привет, мир", None).unwrap();
        auto_title(&c, id, "привет, мир").unwrap();
        add(&c, id, "assistant", "здравствуй", Some("m")).unwrap();
        assert_eq!(list(&c).unwrap()[0].title, "привет, мир");
        assert_eq!(recent(&c, id, 1).unwrap()[0].1, "здравствуй");
        assert_eq!(messages(&c, id).unwrap().len(), 2);
        delete(&c, id).unwrap();
        assert!(messages(&c, id).unwrap().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }
}
