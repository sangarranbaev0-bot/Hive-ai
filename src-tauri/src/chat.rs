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
    pub persona: Option<i64>,
    pub favorite: bool,
    pub created: i64,
}

#[derive(Serialize)]
pub struct Msg {
    pub id: i64,
    pub role: String,
    pub content: String,
    pub model: Option<String>,
}

type R<T> = rusqlite::Result<T>;

/// New chat with the user's default effort and answer length.
/// The project whose chats are shown now; chats of different projects are never mixed.
pub fn active_project(c: &Connection) -> Option<i64> {
    crate::db::get(c, "active_project").and_then(|v| v.parse().ok())
}

pub fn create(c: &Connection) -> R<i64> {
    let effort = crate::db::get(c, "default_effort").and_then(|v| v.parse::<i64>().ok()).unwrap_or(3).clamp(1, 5);
    let length = crate::db::get(c, "default_length").unwrap_or_else(|| "standard".into());
    c.execute("INSERT INTO chats(title, effort, length, project_id) VALUES ('Новый чат', ?1, ?2, ?3)", params![effort, length, active_project(c)])?;
    Ok(c.last_insert_rowid())
}

fn chat_row(r: &rusqlite::Row) -> R<Chat> {
    Ok(Chat { id: r.get(0)?, title: r.get(1)?, provider_id: r.get(2)?, effort: r.get(3)?, length: r.get(4)?, auto_model: r.get(5)?, persona: r.get(6)?, favorite: r.get(7)?, created: r.get(8)? })
}

const CHAT_COLS: &str = "id, title, provider_id, effort, length, auto_model, persona, favorite, created_at";

/// Chats whose title or any message contains `q` (case-insensitive for ASCII; SQLite LIKE).
pub fn search(c: &Connection, q: &str, archived: bool) -> R<Vec<Chat>> {
    let like = format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
    let mut s = c.prepare(&format!(
        "SELECT {CHAT_COLS} FROM chats WHERE archived = {} AND project_id IS ?2 AND (title LIKE ?1 ESCAPE '\\'
         OR id IN (SELECT chat_id FROM messages WHERE content LIKE ?1 ESCAPE '\\')) ORDER BY favorite DESC, id DESC",
        archived as i32
    ))?;
    let rows = s.query_map(params![like, active_project(c)], chat_row)?;
    rows.collect()
}

pub fn set_persona(c: &Connection, id: i64, persona: Option<i64>) -> R<()> {
    c.execute("UPDATE chats SET persona = ?1 WHERE id = ?2", params![persona, id]).map(|_| ())
}

pub fn project_of(c: &Connection, id: i64) -> R<Option<i64>> {
    c.query_row("SELECT project_id FROM chats WHERE id = ?1", [id], |r| r.get(0))
}

pub fn persona_of(c: &Connection, id: i64) -> R<Option<i64>> {
    c.query_row("SELECT persona FROM chats WHERE id = ?1", [id], |r| r.get(0))
}

pub fn rename(c: &Connection, id: i64, title: &str) -> R<()> {
    let t: String = title.trim().chars().take(80).collect();
    if t.is_empty() {
        return Ok(());
    }
    c.execute("UPDATE chats SET title = ?1 WHERE id = ?2", params![t, id]).map(|_| ())
}

/// (title, Markdown text of the whole chat)
pub fn export_md(c: &Connection, id: i64) -> R<(String, String)> {
    let title: String = c.query_row("SELECT title FROM chats WHERE id = ?1", [id], |r| r.get(0))?;
    let mut out = format!("# {title}\n\n");
    for m in messages(c, id)? {
        let who = if m.role == "user" { "Вы".to_string() } else { m.model.unwrap_or_else(|| "Ассистент".into()) };
        out.push_str(&format!("**{who}**\n\n{}\n\n---\n\n", m.content));
    }
    Ok((title, out))
}

pub fn list(c: &Connection, archived: bool) -> R<Vec<Chat>> {
    let mut s = c.prepare(&format!("SELECT {CHAT_COLS} FROM chats WHERE archived = {} AND project_id IS ?1 ORDER BY favorite DESC, id DESC", archived as i32))?;
    let rows = s.query_map([active_project(c)], chat_row)?;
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

/// First line of the message, cut at a word boundary (max 40 chars), without trailing punctuation.
fn short_title(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let line = line.trim_start_matches(|ch: char| "#>*-_ `".contains(ch));
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= 40 { return line.trim_end_matches(|ch: char| ".,;:!?".contains(ch)).to_string(); }
    let cut: String = line.chars().take(40).collect();
    let cut = match cut.rfind(' ') { Some(i) if i > 15 => &cut[..i], _ => &cut[..] };
    format!("{}…", cut.trim_end_matches(|ch: char| ".,;:!?".contains(ch)))
}

/// First message names the chat.
pub fn auto_title(c: &Connection, chat: i64, text: &str) -> R<()> {
    let title = short_title(text);
    c.execute("UPDATE chats SET title = ?1 WHERE id = ?2 AND title = 'Новый чат'", params![title, chat]).map(|_| ())
}

pub fn est_tokens(s: &str) -> i64 {
    crate::providers::est_tokens(s) + 4
}

/// The part of the dialog that goes to the model: newest messages first until `budget` tokens are used, older ones
/// are left out. The last message is always kept, cut if it alone is too big.
/// Returns ((role, content) pairs in order, tokens used, number of messages left out).
pub fn window(c: &Connection, chat: i64, budget: i64) -> R<(Vec<(String, String)>, i64, usize)> {
    let mut s = c.prepare("SELECT role, content FROM messages WHERE chat_id = ?1 ORDER BY id DESC")?;
    let all: Vec<(String, String)> = s.query_map(params![chat], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<R<_>>()?;
    let main = budget * 85 / 100; // the rest is for the digest of what no longer fits
    let (mut used, mut out) = (0i64, Vec::new());
    for (i, (role, content)) in all.iter().enumerate() {
        let t = est_tokens(content);
        if i > 0 && used + t > main {
            break;
        }
        let content = if i == 0 && t > main {
            let keep = (main.max(1) * 4) as usize;
            format!("{}\n[...сообщение обрезано под размер контекста]", content.chars().take(keep).collect::<String>())
        } else {
            content.clone()
        };
        used += est_tokens(&content);
        out.push((role.clone(), content));
    }
    let left_out = all.len() - out.len();
    out.reverse();
    if left_out > 0 {
        let note = digest(&all[out.len()..], budget * 15 / 100);
        if !note.is_empty() {
            used += est_tokens(&note);
            match out.first_mut() {
                Some((role, text)) if role == "user" => *text = format!("{note}\n\n{text}"),
                _ => out.insert(0, ("user".into(), note)),
            }
        }
    }
    Ok((out, used, left_out))
}

/// Short reference for the oldest messages that do not fit: one line each (newest of them first until `budget`
/// tokens are used). shortcut: a plain cut of each message, not a model-written summary (a model call would slow
/// weak PCs); upgrade to a real summary when a fast small model is always available.
fn digest(old_newest_first: &[(String, String)], budget: i64) -> String {
    let (mut lines, mut used) = (Vec::new(), 0i64);
    for (role, content) in old_newest_first {
        let first = content.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
        let cut: String = first.chars().take(120).collect();
        let line = format!("- {}: {}{}", if role == "user" { "Пользователь" } else { "Ассистент" }, cut, if first.chars().count() > 120 { "…" } else { "" });
        let t = est_tokens(&line);
        if used + t > budget {
            break;
        }
        used += t;
        lines.push(line);
    }
    if lines.is_empty() {
        return String::new();
    }
    lines.reverse();
    format!("[Краткая справка о начале разговора, сжата автоматически; полные сообщения больше не видны]\n{}", lines.join("\n"))
}

/// Deletes this message and every later one (edit or regenerate).
pub fn truncate_from(c: &Connection, chat: i64, msg: i64) -> R<()> {
    c.execute("DELETE FROM messages WHERE chat_id = ?1 AND id >= ?2", params![chat, msg]).map(|_| ())
}

/// "favorite" or "archived".
pub fn set_flag(c: &Connection, id: i64, flag: &str, on: bool) -> R<()> {
    let col = if flag == "favorite" { "favorite" } else { "archived" };
    c.execute(&format!("UPDATE chats SET {col} = ?1 WHERE id = ?2"), params![on, id]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_messages_become_a_digest() {
        let dir = std::env::temp_dir().join(format!("nexus-digest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = crate::db::open(&dir.join("t.db")).unwrap();
        let id = create(&c).unwrap();
        for k in 0..30 {
            add(&c, id, if k % 2 == 0 { "user" } else { "assistant" }, &format!("сообщение номер {k} {}", "слово ".repeat(40)), None).unwrap();
        }
        let (out, used, left) = window(&c, id, 600).unwrap();
        assert!(left > 0 && used <= 600, "left={left} used={used}");
        assert!(out[0].1.contains("Краткая справка") && out[0].1.contains("Пользователь"), "{}", out[0].1);
        assert!(out.last().unwrap().1.contains("номер 29"));
        let (small, _, none) = window(&c, id, 100_000).unwrap();
        assert!(none == 0 && small.len() == 30 && !small[0].1.contains("Краткая справка"));
    }

    #[test]
    fn titles_are_short_and_clean() {
        assert_eq!(short_title("\n\n## Привет!  Как дела?\nвторая строка"), "Привет! Как дела");
        let t = short_title("Объясни, пожалуйста, подробно как работает поиск по документам в приложении");
        assert!(t.ends_with('…') && t.chars().count() <= 41 && !t.contains("приложен"), "{t}");
        assert_eq!(short_title("   "), "");
    }

    #[test]
    fn chat_roundtrip() {
        let dir = std::env::temp_dir().join(format!("nexus-chat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = crate::db::open(&dir.join("t.db")).unwrap();
        let id = create(&c).unwrap();
        add(&c, id, "user", "привет, мир", None).unwrap();
        auto_title(&c, id, "привет, мир").unwrap();
        add(&c, id, "assistant", "здравствуй", Some("m")).unwrap();
        assert_eq!(list(&c, false).unwrap()[0].title, "привет, мир");
        assert_eq!(window(&c, id, 100).unwrap().0.last().unwrap().1, "здравствуй");
        assert_eq!(messages(&c, id).unwrap().len(), 2);
        assert_eq!(search(&c, "здравств", false).unwrap().len(), 1);
        assert!(search(&c, "100%", false).unwrap().is_empty());
        rename(&c, id, "  Новое имя ").unwrap();
        let (t, md) = export_md(&c, id).unwrap();
        assert_eq!(t, "Новое имя");
        assert!(md.starts_with("# Новое имя") && md.contains("здравствуй"));
        crate::db::set(&c, "default_effort", "5").unwrap();
        let id2 = create(&c).unwrap();
        assert_eq!(options_of(&c, id2).unwrap().effort, 5);
        delete(&c, id).unwrap();
        assert!(messages(&c, id).unwrap().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn context_window_truncate_flags() {
        let dir = std::env::temp_dir().join(format!("nexus-win-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = crate::db::open(&dir.join("t.db")).unwrap();
        let id = create(&c).unwrap();
        for i in 0..10 {
            add(&c, id, if i % 2 == 0 { "user" } else { "assistant" }, &format!("сообщение номер {i} {}", "ы".repeat(36)), None).unwrap();
        }
        // each message is 54 chars = 14 + 4 = 18 tokens
        let (w, used, out) = window(&c, id, 80).unwrap();
        assert_eq!((w.len(), out), (3, 7));
        assert!(used <= 80 && w[2].1.contains("номер 9"));
        // one huge last message is kept, but cut
        add(&c, id, "user", &"я".repeat(4000), None).unwrap();
        let (w, _, _) = window(&c, id, 80).unwrap();
        assert!(w.last().unwrap().1.contains("обрезано") && w.len() == 1);
        // editing: this message and all later ones go
        let all = messages(&c, id).unwrap();
        truncate_from(&c, id, all[3].id).unwrap();
        assert_eq!(messages(&c, id).unwrap().len(), 3);
        // flags
        set_flag(&c, id, "favorite", true).unwrap();
        let other = create(&c).unwrap();
        assert_eq!(list(&c, false).unwrap()[0].id, id, "favorites first");
        set_flag(&c, other, "archived", true).unwrap();
        assert_eq!((list(&c, false).unwrap().len(), list(&c, true).unwrap().len()), (1, 1));
    }

    #[test]
    fn chats_are_separated_by_project() {
        let dir = std::env::temp_dir().join(format!("nexus-chatproj-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = crate::db::open(&dir.join("t.db")).unwrap();
        c.execute("INSERT INTO projects(id, name, created) VALUES (1, 'A', 0)", []).unwrap();
        let free = create(&c).unwrap();
        crate::db::set(&c, "active_project", "1").unwrap();
        let in_a = create(&c).unwrap();
        assert_eq!(project_of(&c, in_a).unwrap(), Some(1));
        assert_eq!(list(&c, false).unwrap().iter().map(|x| x.id).collect::<Vec<_>>(), vec![in_a]);
        assert!(search(&c, "Новый", false).unwrap().iter().all(|x| x.id == in_a));
        crate::db::set(&c, "active_project", "").unwrap();
        assert_eq!(list(&c, false).unwrap().iter().map(|x| x.id).collect::<Vec<_>>(), vec![free]);
    }
}
