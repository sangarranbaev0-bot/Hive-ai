use rusqlite::Connection;
use serde::Serialize;
use std::path::Path;

/// Bump when MIGRATIONS grows; user_version tracks what is applied.
const MIGRATIONS: &[&str] = &[
    "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
     CREATE TABLE chats (
        id INTEGER PRIMARY KEY,
        title TEXT NOT NULL,
        created_at INTEGER NOT NULL DEFAULT (unixepoch()),
        archived INTEGER NOT NULL DEFAULT 0,
        favorite INTEGER NOT NULL DEFAULT 0
     );
     CREATE TABLE messages (
        id INTEGER PRIMARY KEY,
        chat_id INTEGER NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
        role TEXT NOT NULL,
        content TEXT NOT NULL,
        model TEXT,
        created_at INTEGER NOT NULL DEFAULT (unixepoch())
     );
     CREATE INDEX messages_chat ON messages(chat_id);",
    "CREATE TABLE providers (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL,
        kind TEXT NOT NULL,
        base_url TEXT NOT NULL,
        model TEXT NOT NULL,
        headers TEXT NOT NULL DEFAULT '{}',
        enabled INTEGER NOT NULL DEFAULT 1,
        timeout_s INTEGER NOT NULL DEFAULT 120,
        cloud_consent INTEGER NOT NULL DEFAULT 0
     );
     ALTER TABLE chats ADD COLUMN provider_id INTEGER REFERENCES providers(id) ON DELETE SET NULL;",
    "ALTER TABLE chats ADD COLUMN effort INTEGER NOT NULL DEFAULT 3;
     ALTER TABLE chats ADD COLUMN length TEXT NOT NULL DEFAULT 'standard';
     ALTER TABLE chats ADD COLUMN auto_model INTEGER NOT NULL DEFAULT 0;",
    "ALTER TABLE providers ADD COLUMN price_in REAL NOT NULL DEFAULT 0;
     ALTER TABLE providers ADD COLUMN price_out REAL NOT NULL DEFAULT 0;
     ALTER TABLE providers ADD COLUMN budget REAL NOT NULL DEFAULT 0;
     ALTER TABLE providers ADD COLUMN req_template TEXT NOT NULL DEFAULT '';
     ALTER TABLE providers ADD COLUMN resp_path TEXT NOT NULL DEFAULT '';
     ALTER TABLE providers ADD COLUMN vision INTEGER;
     ALTER TABLE providers ADD COLUMN tools INTEGER;
     CREATE TABLE usage (
        id INTEGER PRIMARY KEY,
        provider_id INTEGER NOT NULL REFERENCES providers(id) ON DELETE CASCADE,
        ts INTEGER NOT NULL DEFAULT (unixepoch()),
        tin INTEGER NOT NULL,
        tout INTEGER NOT NULL,
        cost REAL NOT NULL
     );",
    "CREATE TABLE mcp_servers (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL UNIQUE,
        transport TEXT NOT NULL,
        command TEXT NOT NULL DEFAULT '',
        args TEXT NOT NULL DEFAULT '[]',
        env TEXT NOT NULL DEFAULT '{}',
        url TEXT NOT NULL DEFAULT '',
        enabled INTEGER NOT NULL DEFAULT 1,
        approve TEXT NOT NULL DEFAULT 'ask'
     );
     CREATE TABLE mcp_log (
        id INTEGER PRIMARY KEY,
        ts INTEGER NOT NULL DEFAULT (unixepoch()),
        server TEXT NOT NULL,
        tool TEXT NOT NULL,
        args TEXT NOT NULL,
        approved INTEGER NOT NULL,
        ok INTEGER NOT NULL,
        result TEXT NOT NULL
     );",
    "CREATE TABLE plugins (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL UNIQUE,
        kind TEXT NOT NULL,
        description TEXT NOT NULL DEFAULT '',
        body TEXT NOT NULL DEFAULT '',
        enabled INTEGER NOT NULL DEFAULT 1,
        approve TEXT NOT NULL DEFAULT 'ask',
        base_url TEXT NOT NULL DEFAULT '',
        auth_header TEXT NOT NULL DEFAULT '',
        auth_prefix TEXT NOT NULL DEFAULT ''
     );
     ALTER TABLE chats ADD COLUMN persona INTEGER REFERENCES plugins(id) ON DELETE SET NULL;",
    "CREATE TABLE bench (
        id INTEGER PRIMARY KEY,
        run_id INTEGER NOT NULL,
        ts INTEGER NOT NULL,
        kind TEXT NOT NULL,
        target TEXT NOT NULL,
        label TEXT NOT NULL,
        need_gb REAL,
        category TEXT NOT NULL,
        task TEXT NOT NULL,
        passed INTEGER NOT NULL,
        ttft_ms INTEGER,
        total_ms INTEGER NOT NULL,
        tokens INTEGER NOT NULL,
        tps REAL,
        cost REAL NOT NULL DEFAULT 0,
        ram_mb INTEGER,
        error TEXT
     );",
    "CREATE TABLE code_history (
        id INTEGER PRIMARY KEY,
        ts INTEGER NOT NULL,
        root TEXT NOT NULL,
        path TEXT NOT NULL,
        old TEXT,
        new TEXT,
        author TEXT NOT NULL
     );",
    "CREATE TABLE agent_runs (
        id INTEGER PRIMARY KEY,
        ts INTEGER NOT NULL,
        task TEXT NOT NULL,
        autonomy TEXT NOT NULL,
        root TEXT,
        start_hist INTEGER NOT NULL DEFAULT 0
     );
     CREATE TABLE agent_log (
        id INTEGER PRIMARY KEY,
        run_id INTEGER NOT NULL REFERENCES agent_runs(id) ON DELETE CASCADE,
        ts INTEGER NOT NULL,
        kind TEXT NOT NULL,
        text TEXT NOT NULL
     );",
    "CREATE TABLE projects (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL,
        description TEXT NOT NULL DEFAULT '',
        root TEXT NOT NULL DEFAULT '',
        memory TEXT NOT NULL DEFAULT '',
        created INTEGER NOT NULL
     );
     CREATE TABLE project_tasks (
        id INTEGER PRIMARY KEY,
        project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        text TEXT NOT NULL,
        done INTEGER NOT NULL DEFAULT 0
     );
     ALTER TABLE chats ADD COLUMN project_id INTEGER REFERENCES projects(id) ON DELETE SET NULL;",
    "CREATE TABLE pc_log (
        id INTEGER PRIMARY KEY,
        ts INTEGER NOT NULL,
        op TEXT NOT NULL,
        args TEXT NOT NULL,
        approved INTEGER NOT NULL,
        ok INTEGER NOT NULL,
        result TEXT NOT NULL
     );",
    "CREATE TABLE docs (
        id INTEGER PRIMARY KEY,
        project_id INTEGER,
        path TEXT NOT NULL,
        name TEXT NOT NULL,
        mtime INTEGER NOT NULL,
        size INTEGER NOT NULL,
        n_chunks INTEGER NOT NULL DEFAULT 0,
        indexed INTEGER NOT NULL,
        error TEXT
     );
     CREATE VIRTUAL TABLE chunks USING fts5(text, doc_id UNINDEXED, n UNINDEXED, tokenize = 'unicode61 remove_diacritics 2');
     CREATE TABLE memory (
        id INTEGER PRIMARY KEY,
        kind TEXT NOT NULL,
        text TEXT NOT NULL,
        created INTEGER NOT NULL
     );",
    "CREATE TABLE chunk_vec (cid INTEGER PRIMARY KEY, v BLOB NOT NULL);",
    "ALTER TABLE messages ADD COLUMN rating INTEGER NOT NULL DEFAULT 0;",
    "ALTER TABLE providers ADD COLUMN fallbacks TEXT NOT NULL DEFAULT '';",
];

#[derive(Serialize)]
pub struct DbInfo {
    pub schema_version: u32,
    pub path: String,
}

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let mut conn = Connection::open(path)?;
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")?;
    migrate(&mut conn)?;
    Ok(conn)
}

fn migrate(conn: &mut Connection) -> rusqlite::Result<()> {
    let current = conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize;
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.execute_batch(&format!("PRAGMA user_version = {}", i + 1))?;
        tx.commit()?;
    }
    Ok(())
}

pub fn version(conn: &Connection) -> rusqlite::Result<u32> {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
}

pub fn get(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0)).ok()
}

pub fn set(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO settings(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [key, value],
    )
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_fresh_db_and_is_idempotent() {
        let dir = std::env::temp_dir().join(format!("nexus-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.db");
        let c = open(&p).unwrap();
        assert_eq!(version(&c).unwrap(), MIGRATIONS.len() as u32);
        drop(c);
        let c = open(&p).unwrap();
        assert_eq!(version(&c).unwrap(), MIGRATIONS.len() as u32);
        c.execute("INSERT INTO chats(title) VALUES ('x')", []).unwrap();
        std::fs::remove_dir_all(dir).ok();
    }
}
