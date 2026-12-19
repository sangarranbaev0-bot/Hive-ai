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
    sync::{
        atomic::{AtomicBool, Ordering::SeqCst},
        Mutex,
    },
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

fn installed_ids(dir: &std::path::Path) -> Vec<&'static models::Model> {
    models::CATALOG.iter().filter(|m| dir.join("models").join(m.file).exists()).collect()
}

/// Starts llama-server with the given installed model (GPU offload first, CPU as fallback).
async fn launch(app: &AppHandle, srv: &runtime::Server, id: &str) -> Res<()> {
    let m = models::find(id).ok_or("Неизвестная модель")?;
    let dir = data_dir(app)?;
    let path = dir.join("models").join(m.file);
    if !path.exists() {
        return Err("Модель не установлена".into());
    }
    let d = dir.clone();
    let gpu = tokio::task::spawn_blocking(move || hw::detect(&d).gpu.is_some()).await.map_err(err)?;
    let exe = runtime::exe(&dir.join("runtime"));
    if gpu && srv.start(&exe, &path, 99).await.is_ok() {
    } else {
        srv.start(&exe, &path, 0).await?;
    }
    *srv.model.lock().map_err(err)? = m.name.to_string();
    *srv.model_id.lock().map_err(err)? = id.to_string();
    Ok(())
}

#[tauri::command]
fn catalog() -> &'static [models::Model] {
    models::CATALOG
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
        let url = models::url(m);
        let sha = runtime::remote_sha256(&url).await;
        runtime::download(&app, &url, &dest, m.name, sha.as_deref()).await?;
    }
    let c = conn(&db)?;
    if db::get(&c, "active_model").filter(|a| installed_ids(&dir).iter().any(|m| m.id == a)).is_none() {
        db::set(&c, "active_model", &id).map_err(err)?;
    }
    Ok(())
}

#[tauri::command]
async fn start_model(app: AppHandle, db: State<'_, Db>, srv: State<'_, runtime::Server>) -> Res<()> {
    if srv.alive() {
        return Ok(());
    }
    let id = db::get(&*conn(&db)?, "active_model").ok_or("Модель не выбрана")?;
    launch(&app, &srv, &id).await
}

/// Makes an installed model the default one and restarts the engine with it.
#[tauri::command]
async fn activate_model(app: AppHandle, db: State<'_, Db>, srv: State<'_, runtime::Server>, id: String) -> Res<()> {
    models::find(&id).ok_or("Неизвестная модель")?;
    db::set(&*conn(&db)?, "active_model", &id).map_err(err)?;
    launch(&app, &srv, &id).await
}

#[tauri::command]
async fn delete_model(app: AppHandle, db: State<'_, Db>, srv: State<'_, runtime::Server>, id: String) -> Res<()> {
    let m = models::find(&id).ok_or("Неизвестная модель")?;
    if srv.model_id.lock().map_err(err)?.as_str() == id {
        srv.stop();
    }
    let dir = data_dir(&app)?;
    let _ = tokio::fs::remove_file(dir.join("models").join(m.file)).await;
    let c = conn(&db)?;
    if db::get(&c, "active_model").as_deref() == Some(id.as_str()) {
        let next = installed_ids(&dir).first().map_or("", |m| m.id);
        db::set(&c, "active_model", next).map_err(err)?;
    }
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
fn chat_set_options(db: State<Db>, chat_id: i64, provider_id: Option<i64>, auto: bool, effort: i64, length: String) -> Res<()> {
    if !["short", "standard", "detailed", "max"].contains(&length.as_str()) {
        return Err("Неизвестная длина ответа".into());
    }
    chat::set_options(&*conn(&db)?, chat_id, provider_id, auto, effort, &length).map_err(err)
}

/// AI Effort as orchestration, not as longer text: levels 1-3 are one pass with different sampling,
/// 4 adds a hidden plan, 5 adds a plan, a draft and a review pass. Hidden steps are never shown, only their status.
async fn orchestrate(
    b: &cloud::Backend,
    history: &[Value],
    effort: i64,
    len_sys: Option<&str>,
    max_tokens: Option<u32>,
    stop: &AtomicBool,
    status: impl Fn(&str),
    token: impl FnMut(&str),
) -> (String, Option<String>) {
    use cloud::Opts;
    let temp = match effort {
        1 => 0.3,
        2 => 0.5,
        _ => 0.7,
    };
    let sys = |extra: Option<String>| match (len_sys, extra) {
        (None, None) => None,
        (Some(a), None) => Some(a.to_string()),
        (None, Some(e)) => Some(e),
        (Some(a), Some(e)) => Some(format!("{a}\n\n{e}")),
    };
    let mut plan = None;
    if effort >= 4 {
        status("Составляю план ответа…");
        let o = Opts {
            system: Some("Составь краткий нумерованный план (до 6 пунктов), как лучше всего ответить на последнее сообщение пользователя. Выведи только план, без самого ответа.".into()),
            max_tokens: Some(400),
            temperature: 0.3,
        };
        let (p, e) = b.stream(history, &o, stop, |_| {}).await;
        if e.is_some() {
            return (p, e);
        }
        if stop.load(SeqCst) {
            return (String::new(), None);
        }
        plan = Some(p);
    }
    let guide = plan.map(|p| format!("Ответь пользователю, следуя этому плану. План пользователю не показывай.\n{p}"));
    if effort == 5 {
        status("Пишу черновик…");
        let o = Opts { system: sys(guide), max_tokens, temperature: temp };
        let (d, e) = b.stream(history, &o, stop, |_| {}).await;
        if e.is_some() {
            return (String::new(), e);
        }
        if stop.load(SeqCst) {
            return (String::new(), None);
        }
        status("Проверяю и исправляю ответ…");
        let mut h = history.to_vec();
        h.push(json!({ "role": "user", "content": format!("Проверь черновик ответа на ошибки и неточности и выдай исправленную финальную версию. Выведи только финальный ответ.\n\nЧерновик:\n{d}") }));
        let o = Opts { system: sys(None), max_tokens, temperature: 0.3 };
        status("");
        return b.stream(&h, &o, stop, token).await;
    }
    status("");
    b.stream(history, &Opts { system: sys(guide), max_tokens, temperature: temp }, stop, token).await
}

#[tauri::command]
async fn chat_send(app: AppHandle, db: State<'_, Db>, srv: State<'_, runtime::Server>, chat_id: i64, text: String) -> Res<()> {
    let status = |s: &str| {
        let _ = app.emit("chat-status", json!({ "chat_id": chat_id, "text": s }));
    };
    // Checks first, so a refused send leaves no stray message behind.
    let (opts, provider) = {
        let c = conn(&db)?;
        let o = chat::options_of(&c, chat_id).map_err(err)?;
        let provider = match o.provider_id {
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
        };
        (o, provider)
    };
    let (backend, label) = match provider {
        Some(p) => {
            let label = format!("{} · {}", p.name, p.model);
            (cloud::Backend::Cloud(p.clone(), secrets::get(p.id)), label)
        }
        None => {
            if opts.auto_model {
                // Local only: Auto Select never sends data to an external API.
                let dir = data_dir(&app)?;
                let installed = installed_ids(&dir);
                let ram = tokio::task::spawn_blocking(hw::total_ram_gb).await.map_err(err)?;
                let (m, why) = models::route(&installed, &text, ram).ok_or("Нет установленных моделей")?;
                let same = srv.alive() && srv.model_id.lock().map_err(err)?.as_str() == m.id;
                if same {
                    status(&format!("Auto Select: {} ({why})", m.name));
                } else {
                    status(&format!("Auto Select: {} ({why}). Переключаю модель, это займёт до минуты…", m.name));
                    launch(&app, &srv, m.id).await?;
                }
            }
            let port = srv.port.load(SeqCst);
            if port == 0 {
                return Err("Модель не запущена".into());
            }
            (cloud::Backend::Local(port), srv.model.lock().map_err(err)?.clone())
        }
    };
    let history: Vec<Value> = {
        let c = conn(&db)?;
        chat::add(&c, chat_id, "user", &text, None).map_err(err)?;
        chat::auto_title(&c, chat_id, &text).map_err(err)?;
        chat::recent(&c, chat_id, 20).map_err(err)?
    }
    .into_iter()
    .map(|(role, content)| json!({ "role": role, "content": content }))
    .collect();

    let (len_sys, max_tokens) = match opts.length.as_str() {
        "short" => (Some("Отвечай кратко: 1-3 предложения."), Some(300)),
        "detailed" => (Some("Отвечай подробно, с пояснениями и примерами."), Some(2048)),
        "max" => (Some("Дай максимально подробный структурированный ответ с примерами и выводами."), Some(3000)),
        _ => (None, None),
    };
    srv.stop_flag.store(false, SeqCst);
    let (out, failure) = orchestrate(&backend, &history, opts.effort, len_sys, max_tokens, &srv.stop_flag, status, |t| {
        let _ = app.emit("chat-token", json!({ "chat_id": chat_id, "token": t }));
    })
    .await;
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
            chat_messages, chat_send, chat_stop, chat_set_options, catalog, activate_model, delete_model, external_get, external_set, provider_list,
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
