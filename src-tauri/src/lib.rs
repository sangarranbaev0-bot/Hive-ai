mod chat;
mod cloud;
mod db;
mod hw;
mod models;
mod providers;
mod runtime;
mod secrets;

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

fn external_off(c: &rusqlite::Connection) -> bool {
    db::get(c, "external_off").as_deref() == Some("1")
}

#[tauri::command]
fn external_get(db: State<Db>) -> Res<bool> {
    Ok(external_off(&*conn(&db)?))
}

#[tauri::command]
fn external_set(db: State<Db>, off: bool) -> Res<()> {
    db::set(&*conn(&db)?, "external_off", if off { "1" } else { "0" }).map_err(err)
}

#[tauri::command]
fn provider_list(db: State<Db>) -> Res<Vec<providers::Provider>> {
    let mut v = providers::list(&*conn(&db)?).map_err(err)?;
    v.iter_mut().for_each(|p| p.has_key = secrets::get(p.id).is_some());
    Ok(v)
}

/// `api_key`: None or empty keeps the stored key.
#[tauri::command]
fn provider_save(db: State<Db>, provider: providers::Provider, api_key: Option<String>) -> Res<i64> {
    let id = providers::save(&*conn(&db)?, &provider)?;
    if let Some(k) = api_key.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
        secrets::set(id, k)?;
    }
    Ok(id)
}

#[tauri::command]
fn provider_clear_key(id: i64) {
    secrets::delete(id);
}

#[tauri::command]
fn provider_delete(db: State<Db>, id: i64) -> Res<()> {
    providers::delete(&*conn(&db)?, id).map_err(err)?;
    secrets::delete(id);
    Ok(())
}

#[tauri::command]
fn provider_consent(db: State<Db>, id: i64) -> Res<()> {
    providers::consent(&*conn(&db)?, id).map_err(err)
}

#[tauri::command]
async fn provider_test(db: State<'_, Db>, id: i64) -> Res<Vec<String>> {
    let p = {
        let c = conn(&db)?;
        if external_off(&c) {
            return Err("Внешние API отключены в настройках".into());
        }
        providers::get(&c, id).map_err(err)?
    };
    cloud::list_models(&p, secrets::get(id)).await
}

#[tauri::command]
fn chat_set_provider(db: State<Db>, chat_id: i64, provider_id: Option<i64>) -> Res<()> {
    chat::set_provider(&*conn(&db)?, chat_id, provider_id).map_err(err)
}

#[tauri::command]
async fn chat_send(app: AppHandle, db: State<'_, Db>, srv: State<'_, runtime::Server>, chat_id: i64, text: String) -> Res<()> {
    // Checks first, so a refused send leaves no stray message behind.
    let provider = {
        let c = conn(&db)?;
        match chat::provider_of(&c, chat_id).map_err(err)? {
            Some(pid) => {
                let p = providers::get(&c, pid).map_err(err)?;
                if external_off(&c) {
                    return Err("Внешние API отключены в настройках".into());
                }
                if !p.enabled {
                    return Err("Провайдер отключён".into());
                }
                if !p.cloud_consent {
                    return Err("Нет согласия на отправку данных этому провайдеру".into());
                }
                Some(p)
            }
            None => None,
        }
    };
    let port = srv.port.load(SeqCst);
    if provider.is_none() && port == 0 {
        return Err("Модель не запущена".into());
    }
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
    let emit = |t: &str| {
        let _ = app.emit("chat-token", json!({ "chat_id": chat_id, "token": t }));
    };
    let (out, failure, label) = match provider {
        Some(p) => {
            let (o, f) = cloud::stream_cloud(&p, secrets::get(p.id), history, &srv.stop_flag, emit).await;
            (o, f, format!("{} · {}", p.name, p.model))
        }
        None => {
            let (o, f) = cloud::stream_local(port, history, &srv.stop_flag, emit).await;
            (o, f, srv.model.lock().map_err(err)?.clone())
        }
    };
    if !out.is_empty() {
        chat::add(&*conn(&db)?, chat_id, "assistant", &out, Some(&label)).map_err(err)?;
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
            chat_messages, chat_send, chat_stop, chat_set_provider, external_get, external_set, provider_list,
            provider_save, provider_clear_key, provider_delete, provider_consent, provider_test
        ])
        .build(tauri::generate_context!())
        .expect("error while building NEXUS AI")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                app.state::<runtime::Server>().stop();
            }
        });
}
