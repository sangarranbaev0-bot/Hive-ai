mod chat;
mod db;
mod hw;
mod models;
mod runtime;

use futures_util::StreamExt;
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{atomic::Ordering::SeqCst, Mutex},
};
use tauri::{AppHandle, Emitter, Manager, State};

struct Db {
    conn: Mutex<rusqlite::Connection>,
    path: String,
}

type Res<T> = Result<T, String>;

fn err<E: ToString>(e: E) -> String {
    e.to_string()
}

fn data_dir(app: &AppHandle) -> Res<PathBuf> {
    app.path().app_data_dir().map_err(err)
}

fn conn<'a>(db: &'a Db) -> Res<std::sync::MutexGuard<'a, rusqlite::Connection>> {
    db.conn.lock().map_err(err)
}

#[tauri::command]
fn db_info(state: State<Db>) -> Res<db::DbInfo> {
    let schema_version = db::version(&*conn(&state)?).map_err(err)?;
    Ok(db::DbInfo { schema_version, path: state.path.clone() })
}

#[derive(Serialize)]
struct SetupInfo {
    hw: hw::Hardware,
    models: &'static [models::Model],
    recommended: &'static str,
}

#[tauri::command]
async fn setup_info(app: AppHandle) -> Res<SetupInfo> {
    let dir = data_dir(&app)?;
    let hw = tokio::task::spawn_blocking(move || hw::detect(&dir)).await.map_err(err)?;
    let recommended = models::recommend(&hw.class);
    Ok(SetupInfo { hw, models: models::CATALOG, recommended })
}

#[derive(Serialize)]
struct Status {
    installed: Vec<&'static str>,
    active: Option<String>,
    running: bool,
}

#[tauri::command]
fn status(app: AppHandle, db: State<Db>, srv: State<runtime::Server>) -> Res<Status> {
    let dir = data_dir(&app)?;
    let installed = models::CATALOG
        .iter()
        .filter(|m| dir.join("models").join(m.file).exists())
        .map(|m| m.id)
        .collect();
    Ok(Status { installed, active: db::get(&*conn(&db)?, "active_model"), running: srv.alive() })
}

/// Called only after the user pressed "install" (consent to download).
#[tauri::command]
async fn install_model(app: AppHandle, db: State<'_, Db>, id: String) -> Res<()> {
    let m = models::find(&id).ok_or("Неизвестная модель")?;
    let dir = data_dir(&app)?;
    let d = dir.clone();
    let gpu = tokio::task::spawn_blocking(move || hw::detect(&d).gpu.is_some()).await.map_err(err)?;
    runtime::ensure(&app, &dir.join("runtime"), gpu).await?;
    let dest = dir.join("models").join(m.file);
    if !dest.exists() {
        runtime::download(&app, &models::url(m), &dest, m.name).await?;
    }
    db::set(&*conn(&db)?, "active_model", &id).map_err(err)
}

#[tauri::command]
async fn start_model(app: AppHandle, db: State<'_, Db>, srv: State<'_, runtime::Server>) -> Res<()> {
    if srv.alive() {
        return Ok(());
    }
    let id = db::get(&*conn(&db)?, "active_model").ok_or("Модель не выбрана")?;
    let m = models::find(&id).ok_or("Неизвестная модель")?;
    let dir = data_dir(&app)?;
    let d = dir.clone();
    let gpu = tokio::task::spawn_blocking(move || hw::detect(&d).gpu.is_some()).await.map_err(err)?;
    let (exe, path) = (runtime::exe(&dir.join("runtime")), dir.join("models").join(m.file));
    // Try GPU offload first; fall back to CPU if the GPU backend fails to start.
    if gpu && srv.start(&exe, &path, 99).await.is_ok() {
    } else {
        srv.start(&exe, &path, 0).await?;
    }
    *srv.model.lock().map_err(err)? = m.name.to_string();
    Ok(())
}

#[tauri::command]
fn chat_list(db: State<Db>) -> Res<Vec<chat::Chat>> {
    chat::list(&*conn(&db)?).map_err(err)
}

#[tauri::command]
fn chat_create(db: State<Db>) -> Res<i64> {
    chat::create(&*conn(&db)?).map_err(err)
}

#[tauri::command]
fn chat_delete(db: State<Db>, id: i64) -> Res<()> {
    chat::delete(&*conn(&db)?, id).map_err(err)
}

#[tauri::command]
fn chat_messages(db: State<Db>, id: i64) -> Res<Vec<chat::Msg>> {
    chat::messages(&*conn(&db)?, id).map_err(err)
}

#[tauri::command]
fn chat_stop(srv: State<runtime::Server>) {
    srv.stop_flag.store(true, SeqCst);
}

#[tauri::command]
async fn chat_send(app: AppHandle, db: State<'_, Db>, srv: State<'_, runtime::Server>, chat_id: i64, text: String) -> Res<()> {
    let port = srv.port.load(SeqCst);
    if port == 0 {
        return Err("Модель не запущена".into());
    }
    let model = srv.model.lock().map_err(err)?.clone();
    let history: Vec<Value> = {
        let c = conn(&db)?;
        chat::add(&c, chat_id, "user", &text, None).map_err(err)?;
        chat::auto_title(&c, chat_id, &text).map_err(err)?;
        chat::recent(&c, chat_id, 20).map_err(err)?
    }
    .into_iter()
    .map(|(role, content)| json!({ "role": role, "content": content }))
    .collect();

    srv.stop_flag.store(false, SeqCst);
    let resp = runtime::local()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .json(&json!({ "messages": history, "stream": true, "temperature": 0.7 }))
        .send()
        .await
        .map_err(err)?
        .error_for_status()
        .map_err(err)?;

    let (mut out, mut buf, mut failure) = (String::new(), Vec::<u8>::new(), None);
    let mut stream = resp.bytes_stream();
    'read: while let Some(chunk) = stream.next().await {
        if srv.stop_flag.load(SeqCst) {
            break;
        }
        match chunk {
            Ok(c) => buf.extend_from_slice(&c),
            Err(e) => {
                failure = Some(err(e));
                break;
            }
        }
        while let Some(i) = buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buf.drain(..=i).collect();
            let line = String::from_utf8_lossy(&line);
            let Some(data) = line.trim().strip_prefix("data:") else { continue };
            let data = data.trim();
            if data == "[DONE]" {
                break 'read;
            }
            if let Some(t) = serde_json::from_str::<Value>(data).ok().as_ref().and_then(|v| v["choices"][0]["delta"]["content"].as_str()) {
                out.push_str(t);
                let _ = app.emit("chat-token", json!({ "chat_id": chat_id, "token": t }));
            }
        }
    }
    if !out.is_empty() {
        chat::add(&*conn(&db)?, chat_id, "assistant", &out, Some(&model)).map_err(err)?;
    }
    let _ = app.emit("chat-done", json!({ "chat_id": chat_id }));
    failure.map_or(Ok(()), Err)
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            let path = dir.join("nexus.db");
            let conn = db::open(&path)?;
            app.manage(Db { conn: Mutex::new(conn), path: path.display().to_string() });
            app.manage(runtime::Server::default());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            db_info, setup_info, status, install_model, start_model, chat_list, chat_create, chat_delete,
            chat_messages, chat_send, chat_stop
        ])
        .build(tauri::generate_context!())
        .expect("error while building NEXUS AI")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                app.state::<runtime::Server>().stop();
            }
        });
}
