//! Projects: a name, a folder, notes (project memory) and tasks. Chats and agent runs belong to the active project;
//! only the active project's notes reach the model, so the context of different projects never mixes.
use rusqlite::{params, Connection};
use serde::Serialize;

type R<T> = rusqlite::Result<T>;

#[derive(Serialize)]
pub struct Project {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub root: String,
    pub memory: String,
    pub chats: i64,
    pub open_tasks: i64,
}

pub fn list(c: &Connection) -> R<Vec<Project>> {
    let mut s = c.prepare(
        "SELECT id, name, description, root, memory,
                (SELECT COUNT(*) FROM chats WHERE project_id = projects.id),
                (SELECT COUNT(*) FROM project_tasks WHERE project_id = projects.id AND done = 0)
         FROM projects ORDER BY id DESC",
    )?;
    let v = s.query_map([], |r| Ok(Project { id: r.get(0)?, name: r.get(1)?, description: r.get(2)?, root: r.get(3)?, memory: r.get(4)?, chats: r.get(5)?, open_tasks: r.get(6)? }))?.collect();
    v
}

/// Creates (id None) or updates; returns the id.
pub fn save(c: &Connection, id: Option<i64>, name: &str, description: &str, root: &str, memory: &str) -> Result<i64, String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err("Название проекта: от 1 до 80 символов".into());
    }
    let root = root.trim();
    if !root.is_empty() && !std::path::Path::new(root).is_dir() {
        return Err("Папки проекта нет на диске".into());
    }
    if memory.len() > 20_000 || description.len() > 2_000 {
        return Err("Слишком длинное описание или заметки".into());
    }
    match id {
        Some(id) => {
            c.execute("UPDATE projects SET name=?1, description=?2, root=?3, memory=?4 WHERE id=?5", params![name, description, root, memory, id]).map_err(|e| e.to_string())?;
            Ok(id)
        }
        None => {
            c.execute("INSERT INTO projects(name, description, root, memory, created) VALUES (?1,?2,?3,?4,?5)", params![name, description, root, memory, crate::code::now()]).map_err(|e| e.to_string())?;
            Ok(c.last_insert_rowid())
        }
    }
}

pub fn get(c: &Connection, id: i64) -> R<Project> {
    list(c)?.into_iter().find(|p| p.id == id).ok_or(rusqlite::Error::QueryReturnedNoRows)
}

/// Chats stay (they become chats outside any project); notes and tasks go.
pub fn delete(c: &Connection, id: i64) -> R<()> {
    if crate::chat::active_project(c) == Some(id) {
        crate::db::set(c, "active_project", "")?;
    }
    c.execute("DELETE FROM projects WHERE id = ?1", [id]).map(|_| ())
}

/// Opens a project (or none). The project's folder becomes the code folder of the editor and the agent.
pub fn activate(c: &Connection, id: Option<i64>) -> Result<(), String> {
    let root = match id {
        Some(id) => Some(get(c, id).map_err(|e| e.to_string())?.root),
        None => None,
    };
    crate::db::set(c, "active_project", &id.map_or(String::new(), |i| i.to_string())).map_err(|e| e.to_string())?;
    if let Some(r) = root.filter(|r| !r.is_empty()) {
        crate::db::set(c, "code_root", &r).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[derive(Serialize)]
pub struct Task {
    pub id: i64,
    pub text: String,
    pub done: bool,
}

pub fn tasks(c: &Connection, project: i64) -> R<Vec<Task>> {
    let mut s = c.prepare("SELECT id, text, done FROM project_tasks WHERE project_id = ?1 ORDER BY done, id")?;
    let v = s.query_map([project], |r| Ok(Task { id: r.get(0)?, text: r.get(1)?, done: r.get(2)? }))?.collect();
    v
}

pub fn add_task(c: &Connection, project: i64, text: &str) -> Result<(), String> {
    let t = text.trim();
    if t.is_empty() || t.chars().count() > 300 {
        return Err("Задача: от 1 до 300 символов".into());
    }
    c.execute("INSERT INTO project_tasks(project_id, text) VALUES (?1, ?2)", params![project, t]).map(|_| ()).map_err(|e| e.to_string())
}

pub fn set_task(c: &Connection, id: i64, done: bool) -> R<()> {
    c.execute("UPDATE project_tasks SET done = ?1 WHERE id = ?2", params![done, id]).map(|_| ())
}

pub fn delete_task(c: &Connection, id: i64) -> R<()> {
    c.execute("DELETE FROM project_tasks WHERE id = ?1", [id]).map(|_| ())
}

/// Text for the model's system prompt: only this project's description, notes and open tasks.
pub fn context(c: &Connection, id: i64) -> String {
    let Ok(p) = get(c, id) else { return String::new() };
    let mut s = format!("Ты работаешь в проекте «{}».", p.name);
    if !p.description.trim().is_empty() {
        s.push_str(&format!("\nОписание: {}", p.description.trim()));
    }
    if !p.memory.trim().is_empty() {
        s.push_str(&format!("\nЗаметки проекта (память):\n{}", p.memory.trim().chars().take(4000).collect::<String>()));
    }
    let open: Vec<String> = tasks(c, id).unwrap_or_default().into_iter().filter(|t| !t.done).map(|t| format!("- {}", t.text)).take(20).collect();
    if !open.is_empty() {
        s.push_str(&format!("\nОткрытые задачи:\n{}", open.join("\n")));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_tasks_context_and_activation() {
        let dir = std::env::temp_dir().join(format!("nexus-proj-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = crate::db::open(&dir.join("t.db")).unwrap();
        assert!(save(&c, None, "  ", "", "", "").is_err());
        assert!(save(&c, None, "X", "", "/нет/такой/папки", "").is_err());
        let a = save(&c, None, "Сайт", "Лендинг для кофейни", dir.to_str().unwrap(), "Цвета: коричневый").unwrap();
        let b = save(&c, None, "Бот", "", "", "Секрет другого проекта").unwrap();
        add_task(&c, a, "Сверстать шапку").unwrap();
        add_task(&c, a, "Готовая задача").unwrap();
        let t = tasks(&c, a).unwrap();
        set_task(&c, t[1].id, true).unwrap();
        let ctx = context(&c, a);
        assert!(ctx.contains("Сайт") && ctx.contains("коричневый") && ctx.contains("Сверстать шапку"));
        assert!(!ctx.contains("Готовая задача") && !ctx.contains("Секрет другого проекта"), "no mixing of projects: {ctx}");
        activate(&c, Some(a)).unwrap();
        assert_eq!(crate::db::get(&c, "code_root").as_deref(), dir.to_str());
        assert_eq!(crate::chat::active_project(&c), Some(a));
        let l = list(&c).unwrap();
        assert_eq!((l.len(), l.iter().find(|p| p.id == a).unwrap().open_tasks), (2, 1));
        delete(&c, a).unwrap();
        assert_eq!(crate::chat::active_project(&c), None);
        assert!(get(&c, a).is_err() && get(&c, b).is_ok());
    }
}
