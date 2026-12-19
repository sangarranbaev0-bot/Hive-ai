mod db;

use std::sync::Mutex;
use tauri::{Manager, State};

struct Db {
    conn: Mutex<rusqlite::Connection>,
    path: String,
}

#[tauri::command]
fn db_info(state: State<Db>) -> Result<db::DbInfo, String> {
    let conn = state.conn.lock().map_err(|e| e.to_string())?;
    let schema_version = db::version(&conn).map_err(|e| e.to_string())?;
    Ok(db::DbInfo { schema_version, path: state.path.clone() })
}

pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            let path = dir.join("nexus.db");
            let conn = db::open(&path)?;
            app.manage(Db { conn: Mutex::new(conn), path: path.display().to_string() });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![db_info])
        .run(tauri::generate_context!())
        .expect("error while running NEXUS AI");
}
