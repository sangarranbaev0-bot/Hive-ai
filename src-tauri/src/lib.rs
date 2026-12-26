mod agent;
mod benchmark;
mod blender;
mod chat;
mod cloud;
mod code;
mod computer;
mod db;
mod docs;
mod embed;
mod hw;
mod mcp;
mod memory;
mod models;
mod plugins;
mod projects;
mod resource;
mod stt;
mod web;
mod providers;
mod pty;
mod runtime;
mod secrets;
mod shell;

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

/// Portable mode: a file `portable.txt` next to the program means all data lives in `data` next to it.
fn portable_in(exe_dir: &std::path::Path) -> Option<PathBuf> {
    exe_dir.join("portable.txt").is_file().then(|| exe_dir.join("data"))
}

fn data_dir(app: &AppHandle) -> Res<PathBuf> {
    if let Some(p) = std::env::current_exe().ok().and_then(|e| e.parent().and_then(portable_in)) {
        std::fs::create_dir_all(&p).map_err(err)?;
        return Ok(p);
    }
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
    profile: &'static str,
}

static HW: std::sync::OnceLock<hw::Hardware> = std::sync::OnceLock::new();

/// Hardware is probed once per run (nvidia-smi / PowerShell are slow).
async fn hardware(app: &AppHandle) -> Res<hw::Hardware> {
    if let Some(h) = HW.get() {
        return Ok(h.clone());
    }
    let dir = data_dir(app)?;
    let h = tokio::task::spawn_blocking(move || hw::detect(&dir)).await.map_err(err)?;
    Ok(HW.get_or_init(|| h).clone())
}

#[tauri::command]
async fn setup_info(app: AppHandle) -> Res<SetupInfo> {
    let hw = hardware(&app).await?;
    let recommended = models::recommend(&hw.class);
    let profile = hw::profile(&hw.class);
    Ok(SetupInfo { hw, models: models::CATALOG, recommended, profile })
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
    models::CATALOG.iter().filter(|m| dir.join("models").join(m.file).exists() && (!m.sees() || dir.join("models").join(m.mmproj_name()).exists())).collect()
}

fn speed_of(db: &Db, id: &str) -> Option<f64> {
    db::get(&*conn(db).ok()?, &format!("speed_{id}")).and_then(|v| v.parse().ok())
}

/// Starts llama-server with the given installed model. GPU layers come from the VRAM budget
/// (everything, a hybrid split, or none); if the GPU start fails it falls back to the CPU.
async fn launch(app: &AppHandle, db: &Db, srv: &runtime::Server, id: &str) -> Res<()> {
    let m = models::find(id).ok_or("Неизвестная модель")?;
    let dir = data_dir(app)?;
    let path = dir.join("models").join(m.file);
    if !path.exists() {
        return Err("Модель не установлена".into());
    }
    let h = hardware(app).await?;
    let (cpu_only, ctx, threads) = {
        let c = conn(db)?;
        if hw::changed(&c, &hw::fingerprint(&h)) {
            let rec = models::find(models::recommend(&h.class)).map_or("", |m| m.name);
            let _ = db::set(&c, "hw_notice", &format!("Железо изменилось: профиль {} (класс {}). Рекомендуемая модель: {rec}.", hw::profile(&h.class), h.class));
        }
        let mode = resource::Mode::parse(db::get(&c, "perf_mode").as_deref());
        (db::get(&c, "gpu_mode").as_deref() == Some("cpu"), mode.ctx_cap(ctx_size(&c, false) as u32), mode.threads(sysinfo::System::new_all().cpus().len()))
    };
    resource::touch();
    let ngl = match (&h.gpu, cpu_only) {
        (Some(g), false) => g.vram_mb.map_or(99, |v| models::gpu_layers(m, v as f64 / 1024.0)),
        _ => 0,
    };
    let exe = runtime::exe(&dir.join("runtime"));
    if ngl > 0 && srv.start(&exe, &path, ngl, ctx, threads).await.is_ok() {
    } else if srv.start(&exe, &path, 0, ctx, threads).await.is_err() {
        // out of memory while creating the context: once more with a smaller context
        srv.start(&exe, &path, 0, (ctx / 2).max(2048), threads).await?;
    }
    *srv.model.lock().map_err(err)? = m.name.to_string();
    *srv.model_id.lock().map_err(err)? = id.to_string();
    Ok(())
}

/// Catalog with, for this PC: GPU layers, estimated and measured speed, whether it fits in RAM.
#[tauri::command]
async fn catalog(app: AppHandle, db: State<'_, Db>) -> Res<Vec<Value>> {
    let h = hardware(&app).await?;
    let vram = h.gpu.as_ref().and_then(|g| g.vram_mb).map(|v| v as f64 / 1024.0);
    Ok(models::CATALOG
        .iter()
        .map(|m| {
            let ngl = match (&h.gpu, vram) {
                (Some(_), Some(v)) => models::gpu_layers(m, v),
                (Some(_), None) => 99,
                _ => 0,
            };
            let mut v = serde_json::to_value(m).unwrap_or_default();
            v["ngl"] = json!(ngl);
            v["est_tps"] = json!(models::estimate_tps(m, &h.class, ngl));
            v["speed"] = json!(speed_of(&db, m.id));
            v["fits"] = json!((m.ram_gb as f64) <= h.ram_gb * 0.95);
            v["vision"] = json!(m.sees());
            v
        })
        .collect())
}

#[tauri::command]
fn download_pause() {
    runtime::PAUSE.store(true, SeqCst);
}

/// One-time message after the hardware changed; reading it clears it.
#[tauri::command]
fn hw_notice_take(db: State<Db>) -> Res<Option<String>> {
    let c = conn(&db)?;
    let n = db::get(&c, "hw_notice").filter(|n| !n.is_empty());
    if n.is_some() {
        db::set(&c, "hw_notice", "").map_err(err)?;
    }
    Ok(n)
}

const SETTING_KEYS: &[&str] = &["default_effort", "default_length", "gpu_mode", "auto_cloud", "mcp_in_chat", "ctx_size", "agent_allow", "pc_dirs", "rag_in_chat"];

#[tauri::command]
fn setting_get(db: State<Db>, key: String) -> Res<String> {
    if !SETTING_KEYS.contains(&key.as_str()) {
        return Err("Неизвестная настройка".into());
    }
    Ok(db::get(&*conn(&db)?, &key).unwrap_or_default())
}

#[tauri::command]
fn setting_set(db: State<Db>, key: String, value: String) -> Res<()> {
    let ok = match key.as_str() {
        "default_effort" => matches!(value.as_str(), "1" | "2" | "3" | "4" | "5"),
        "default_length" => ["short", "standard", "detailed", "max"].contains(&value.as_str()),
        "gpu_mode" => ["auto", "cpu"].contains(&value.as_str()),
        "auto_cloud" => value.is_empty() || value.parse::<i64>().is_ok(),
        "mcp_in_chat" => ["0", "1"].contains(&value.as_str()),
        "agent_allow" => value.len() <= 2000,
        "pc_dirs" => value.len() <= 4000,
        "perf_mode" => ["eco", "balanced", "performance"].contains(&value.as_str()),
        "rag_in_chat" => ["0", "1"].contains(&value.as_str()),
        "ctx_size" => ["2048", "4096", "8192", "16384", "32768"].contains(&value.as_str()),
        _ => false,
    };
    if !ok {
        return Err("Недопустимое значение настройки".into());
    }
    db::set(&*conn(&db)?, &key, &value).map_err(err)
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
        if let Some(s) = &sha {
            let _ = db::set(&*conn(&db)?, &format!("sha_{id}"), s);
        }
    }
    if m.sees() {
        let proj = dir.join("models").join(m.mmproj_name());
        if !proj.exists() {
            runtime::download(&app, &m.mmproj_url(), &proj, "Модуль зрения", None).await?;
        }
    }
    let c = conn(&db)?;
    if db::get(&c, "active_model").filter(|a| installed_ids(&dir).iter().any(|m| m.id == a)).is_none() {
        db::set(&c, "active_model", &id).map_err(err)?;
    }
    Ok(())
}

#[derive(serde::Serialize)]
struct SttState { exe: bool, models: Vec<(String, bool, String)> }

#[tauri::command]
fn stt_status(app: AppHandle) -> Res<SttState> {
    let d = data_dir(&app)?.join("whisper");
    Ok(SttState {
        exe: stt::exe(&d).is_some(),
        models: stt::MODELS.iter().map(|m| (m.0.to_string(), d.join(m.1).exists(), m.2.to_string())).collect(),
    })
}

/// Called only after the user pressed "install" (consent to download).
#[tauri::command]
async fn stt_install(app: AppHandle, model: String) -> Res<()> {
    let d = data_dir(&app)?.join("whisper");
    let path = stt::model_path(&d, &model).ok_or("Неизвестная модель")?;
    tokio::fs::create_dir_all(&d).await.map_err(err)?;
    stt::ensure_exe(&app, &d).await?;
    if !path.exists() {
        let url = format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{}", path.file_name().unwrap().to_string_lossy());
        let sha = runtime::remote_sha256(&url).await;
        runtime::download(&app, &url, &path, "Whisper", sha.as_deref()).await?;
    }
    Ok(())
}

/// `wav`: 16 kHz mono 16-bit WAV from the microphone; the audio stays on this PC.
#[tauri::command]
async fn stt_transcribe(app: AppHandle, wav: Vec<u8>, model: String, lang: String) -> Res<String> {
    if wav.len() < 1000 || wav.len() > 60_000_000 {
        return Err("Запись пустая или слишком длинная".into());
    }
    let d = data_dir(&app)?.join("whisper");
    let path = stt::model_path(&d, &model).filter(|p| p.exists()).ok_or("Модель распознавания не установлена")?;
    let tmp = d.join("input.wav");
    tokio::fs::write(&tmp, &wav).await.map_err(err)?;
    let r = tokio::task::spawn_blocking({ let (d, tmp) = (d.clone(), tmp.clone()); move || stt::transcribe(&d, &path, &tmp, &lang) }).await.map_err(err)?;
    let _ = tokio::fs::remove_file(tmp).await;
    r
}

#[tauri::command]
async fn start_model(app: AppHandle, db: State<'_, Db>, srv: State<'_, runtime::Server>) -> Res<()> {
    if srv.alive() {
        return Ok(());
    }
    let id = db::get(&*conn(&db)?, "active_model").ok_or("Модель не выбрана")?;
    launch(&app, &db, &srv, &id).await
}

/// Makes an installed model the default one and restarts the engine with it.
#[tauri::command]
async fn activate_model(app: AppHandle, db: State<'_, Db>, srv: State<'_, runtime::Server>, id: String) -> Res<()> {
    models::find(&id).ok_or("Неизвестная модель")?;
    db::set(&*conn(&db)?, "active_model", &id).map_err(err)?;
    launch(&app, &db, &srv, &id).await
}

#[tauri::command]
async fn delete_model(app: AppHandle, db: State<'_, Db>, srv: State<'_, runtime::Server>, id: String) -> Res<()> {
    let m = models::find(&id).ok_or("Неизвестная модель")?;
    if srv.model_id.lock().map_err(err)?.as_str() == id {
        srv.stop();
    }
    let dir = data_dir(&app)?;
    let _ = tokio::fs::remove_file(dir.join("models").join(m.file)).await;
    if m.sees() {
        let _ = tokio::fs::remove_file(dir.join("models").join(m.mmproj_name())).await;
    }
    let c = conn(&db)?;
    if db::get(&c, "active_model").as_deref() == Some(id.as_str()) {
        let next = installed_ids(&dir).first().map_or("", |m| m.id);
        db::set(&c, "active_model", next).map_err(err)?;
    }
    Ok(())
}

/// Context size in tokens: local models use the `ctx_size` setting (llama-server -c), cloud ones a fixed large window.
fn ctx_size(c: &rusqlite::Connection, cloud: bool) -> i64 {
    if cloud {
        return 32000;
    }
    db::get(c, "ctx_size").and_then(|v| v.parse::<i64>().ok()).map_or(8192, |v| v.clamp(2048, 32768))
}

#[derive(serde::Serialize)]
struct Updates { runtime_installed: Option<String>, runtime_latest: Option<String>, models: Vec<(String, String, String)> }

/// Reads GitHub and Hugging Face; nothing is downloaded. Model state: "актуальна", "есть обновление", "не проверено".
#[tauri::command]
async fn update_check(app: AppHandle, db: State<'_, Db>) -> Res<Updates> {
    let dir = data_dir(&app)?;
    let mut models = vec![];
    for m in installed_ids(&dir) {
        let stored = db::get(&*conn(&db)?, &format!("sha_{}", m.id));
        let remote = runtime::remote_sha256(&models::url(m)).await;
        let st = match (stored, remote) {
            (Some(a), Some(b)) => if a == b { "актуальна" } else { "есть обновление" },
            _ => "не проверено",
        };
        models.push((m.id.to_string(), m.name.to_string(), st.to_string()));
    }
    Ok(Updates { runtime_installed: runtime::installed_tag(&dir.join("runtime")), runtime_latest: runtime::latest_tag().await, models })
}

/// Replaces llama.cpp with the newest build; the old one is kept and restored if the new one fails.
#[tauri::command]
async fn runtime_update(app: AppHandle, db: State<'_, Db>, srv: State<'_, runtime::Server>) -> Res<()> {
    if db::get(&*conn(&db)?, "runtime_pin").as_deref() == Some("1") {
        return Err("Версия движка закреплена. Снимите закрепление в Настройках → Система".into());
    }
    srv.stop();
    let dir = data_dir(&app)?;
    let (rt, old) = (dir.join("runtime"), dir.join("runtime.old"));
    let d = dir.clone();
    let gpu = tokio::task::spawn_blocking(move || hw::detect(&d).gpu.is_some()).await.map_err(err)?;
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(&rt, &old).map_err(err)?;
    let r = runtime::ensure(&app, &rt, gpu).await;
    if r.is_err() {
        let _ = std::fs::remove_dir_all(&rt);
        let _ = std::fs::rename(&old, &rt);
        return r.map_err(|e| format!("{e}. Прежняя версия возвращена"));
    }
    let _ = std::fs::remove_dir_all(&old);
    let _ = db; // models stay as they are; the Update Center never touches them
    Ok(())
}

#[derive(serde::Serialize)]
struct Resources { load: resource::Load, mode: String, running: bool, model: String, idle_s: i64, idle_limit_s: i64 }

#[tauri::command]
async fn resource_state(db: State<'_, Db>, srv: State<'_, runtime::Server>) -> Res<Resources> {
    let mode = resource::Mode::parse(db::get(&*conn(&db)?, "perf_mode").as_deref());
    let load = tokio::task::spawn_blocking(resource::sample).await.map_err(err)?;
    let running = srv.alive();
    Ok(Resources { load, mode: format!("{mode:?}").to_lowercase(), running, model: srv.model.lock().map_err(err)?.clone(), idle_s: resource::idle_secs(), idle_limit_s: mode.idle_limit() })
}

#[tauri::command]
fn chat_list(db: State<Db>, archived: Option<bool>) -> Res<Vec<chat::Chat>> {
    chat::list(&*conn(&db)?, archived.unwrap_or(false)).map_err(err)
}

#[tauri::command]
fn chat_flag(db: State<Db>, id: i64, flag: String, on: bool) -> Res<()> {
    chat::set_flag(&*conn(&db)?, id, &flag, on).map_err(err)
}

/// Links from answers: only http(s) addresses are opened in the system browser.
#[tauri::command]
fn open_link(url: String) -> Res<()> {
    if !(url.starts_with("https://") || url.starts_with("http://")) || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Открываются только ссылки http и https".into());
    }
    open_url(&url);
    Ok(())
}

#[tauri::command]
fn msg_rate(db: State<Db>, id: i64, rating: i64) -> Res<i64> {
    chat::rate(&*conn(&db)?, id, rating).map_err(err)
}

/// Edit / regenerate: drops this message and everything after it.
#[tauri::command]
fn chat_truncate(db: State<Db>, chat_id: i64, msg_id: i64) -> Res<()> {
    chat::truncate_from(&*conn(&db)?, chat_id, msg_id).map_err(err)
}

/// (tokens the next request would carry, context size, messages that no longer fit) for the context indicator.
#[tauri::command]
fn chat_context(db: State<Db>, chat_id: i64, provider_id: Option<i64>) -> Res<(i64, i64, usize)> {
    let c = conn(&db)?;
    let size = ctx_size(&c, provider_id.is_some());
    let (_, used, out) = chat::window(&c, chat_id, size * 6 / 10).map_err(err)?;
    Ok((used, size, out))
}

#[tauri::command]
fn chat_create(db: State<Db>) -> Res<i64> {
    chat::create(&*conn(&db)?).map_err(err)
}

#[tauri::command]
fn chat_rename(db: State<Db>, id: i64, title: String) -> Res<()> {
    chat::rename(&*conn(&db)?, id, &title).map_err(err)
}

#[tauri::command]
fn chat_search(db: State<Db>, q: String, archived: Option<bool>) -> Res<Vec<chat::Chat>> {
    let a = archived.unwrap_or(false);
    if q.trim().is_empty() {
        return chat::list(&*conn(&db)?, a).map_err(err);
    }
    chat::search(&*conn(&db)?, q.trim(), a).map_err(err)
}

/// Writes the chat as Markdown to <app data>/exports and returns where, plus the text for the clipboard.
#[tauri::command]
fn chat_export(app: AppHandle, db: State<Db>, id: i64) -> Res<Value> {
    let (title, text) = chat::export_md(&*conn(&db)?, id).map_err(err)?;
    let safe: String = title.chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' { c } else { '_' }).take(60).collect();
    let dir = data_dir(&app)?.join("exports");
    std::fs::create_dir_all(&dir).map_err(err)?;
    let path = dir.join(format!("{}-{id}.md", safe.trim()));
    std::fs::write(&path, &text).map_err(err)?;
    Ok(json!({ "path": path.to_string_lossy(), "text": text }))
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

#[derive(Serialize)]
struct QuickAdd {
    id: i64,
    name: String,
    model: String,
    fallbacks: Vec<String>,
}

/// One pasted key is enough: the API is recognised from the key, checked through its model list, and set up with a main model
/// and backups (see `Backend::stream`). Pasting the key counts as consent to send chats to that API.
#[tauri::command]
async fn provider_quick_add(db: State<'_, Db>, api_key: String) -> Res<QuickAdd> {
    let key = api_key.trim().to_string();
    if external_off(&*conn(&db)?) {
        return Err("Внешние API отключены в настройках".into());
    }
    let candidates = providers::detect(&key);
    if candidates.is_empty() {
        return Err("Ключ пустой или в нём есть пробелы".into());
    }
    let mut errors = vec![];
    for preset in candidates {
        let probe = providers::Provider { id: 0, name: preset.name.into(), kind: preset.kind.into(), base_url: preset.url.into(), model: "-".into(), headers: "{}".into(), enabled: true, timeout_s: 60, cloud_consent: true, has_key: false, price_in: 0.0, price_out: 0.0, budget: 0.0, req_template: String::new(), resp_path: String::new(), vision: None, tools: None, spent: 0.0, tokens: 0, fallbacks: String::new() };
        let ids = match cloud::all_models(&probe, Some(key.clone())).await {
            Ok(v) => v,
            Err(e) => {
                errors.push(format!("{}: {e}", preset.name));
                continue;
            }
        };
        if let Err(e) = cloud::verify_key(&probe, &key).await {
            errors.push(format!("{}: {e}", preset.name));
            continue;
        }
        let picked = providers::pick(&ids, preset);
        let Some(main) = picked.first().cloned() else {
            errors.push(format!("{}: ключ работает, но подходящих моделей нет", preset.name));
            continue;
        };
        let c = conn(&db)?;
        // the same API added twice: update it instead of making a duplicate
        let id = providers::list(&c).map_err(err)?.into_iter().find(|p| p.base_url == preset.url).map_or(0, |p| p.id);
        let id = providers::save(&c, &providers::Provider { id, model: main.clone(), fallbacks: picked[1..].join(","), ..probe })?;
        providers::consent(&c, id).map_err(err)?;
        secrets::set(id, &key)?;
        // Auto Select goes to the newest connection unless the chosen one still exists
        if db::get(&c, "auto_cloud").and_then(|v| v.parse::<i64>().ok()).is_none_or(|old| providers::get(&c, old).is_err()) {
            db::set(&c, "auto_cloud", &id.to_string()).map_err(err)?;
        }
        return Ok(QuickAdd { id, name: preset.name.into(), model: main, fallbacks: picked[1..].to_vec() });
    }
    // one line is enough: the first guess is the most likely, the rest repeat "401"
    let n = errors.len();
    Err(format!("Ключ не подошёл ни к одному из {n} известных провайдеров. Проверьте, что ключ скопирован целиком. Первая ошибка: {}", errors.first().cloned().unwrap_or_default()))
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

/// Checks whether the model accepts images and calls tools; the result is stored with the provider.
#[tauri::command]
async fn provider_probe(db: State<'_, Db>, id: i64) -> Res<()> {
    let p = {
        let c = conn(&db)?;
        if external_off(&c) {
            return Err("Внешние API отключены в настройках".into());
        }
        providers::get(&c, id).map_err(err)?
    };
    let (vision, tools) = cloud::probe(&p, secrets::get(id)).await?;
    providers::set_caps(&*conn(&db)?, id, vision, tools).map_err(err)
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
fn mcp_list(db: State<Db>) -> Res<Vec<mcp::Server>> {
    let mut v = mcp::list(&*conn(&db)?).map_err(err)?;
    v.iter_mut().for_each(|s| s.signed_in = s.transport == "http" && mcp::load_tokens(s.id).is_some());
    Ok(v)
}

/// Is the program a preset needs (npx, uvx) installed?
#[tauri::command]
fn mcp_prereq(command: String) -> bool {
    mcp::command_exists(&command)
}

/// Only http(s) links: the address may come from a remote server (OAuth), and FileProtocolHandler would also launch local files.
fn open_url(u: &str) {
    if !(u.starts_with("https://") || u.starts_with("http://")) || u.chars().any(|c| c.is_control() || c == ' ') {
        return;
    }
    #[cfg(windows)]
    let mut c = std::process::Command::new("rundll32");
    #[cfg(windows)]
    c.args(["url.dll,FileProtocolHandler", u]);
    #[cfg(not(windows))]
    let mut c = std::process::Command::new("xdg-open");
    #[cfg(not(windows))]
    c.arg(u);
    let _ = hw::quiet(&mut c).spawn();
}

/// OAuth sign-in to an HTTP MCP server: opens the browser and waits up to five minutes.
#[tauri::command]
async fn mcp_login(db: State<'_, Db>, mcp: State<'_, mcp::Mcp>, id: i64) -> Res<()> {
    let s = mcp::get(&*conn(&db)?, id).map_err(err)?;
    if s.transport != "http" {
        return Err("Вход нужен только для HTTP-серверов".into());
    }
    mcp::login_and_store(&s, open_url).await?;
    mcp.drop_client(id);
    Ok(())
}

#[tauri::command]
fn mcp_logout(mcp: State<mcp::Mcp>, id: i64) {
    mcp::forget_tokens(id);
    mcp.drop_client(id);
}

async fn client_of(db: &Db, mcp: &mcp::Mcp, id: i64) -> Res<std::sync::Arc<mcp::Client>> {
    let s = mcp::get(&*conn(db)?, id).map_err(err)?;
    mcp.client(&s).await
}

#[tauri::command]
async fn mcp_resources(db: State<'_, Db>, mcp: State<'_, mcp::Mcp>, id: i64) -> Res<Vec<Value>> {
    client_of(&db, &mcp, id).await?.resources().await
}

#[tauri::command]
async fn mcp_read(db: State<'_, Db>, mcp: State<'_, mcp::Mcp>, id: i64, uri: String) -> Res<String> {
    client_of(&db, &mcp, id).await?.read_resource(&uri).await
}

#[tauri::command]
async fn mcp_prompts(db: State<'_, Db>, mcp: State<'_, mcp::Mcp>, id: i64) -> Res<Vec<Value>> {
    client_of(&db, &mcp, id).await?.prompts().await
}

#[tauri::command]
async fn mcp_prompt(db: State<'_, Db>, mcp: State<'_, mcp::Mcp>, id: i64, name: String, args: Value) -> Res<String> {
    client_of(&db, &mcp, id).await?.get_prompt(&name, args).await
}

#[tauri::command]
fn mcp_save(db: State<Db>, mcp: State<mcp::Mcp>, server: mcp::Server) -> Res<i64> {
    let id = mcp::save(&*conn(&db)?, &server)?;
    mcp.drop_client(id); // settings may have changed: reconnect on next use
    Ok(id)
}

#[tauri::command]
fn mcp_delete(db: State<Db>, mcp: State<mcp::Mcp>, id: i64) -> Res<()> {
    mcp.drop_client(id);
    mcp::forget_tokens(id);
    mcp::delete(&*conn(&db)?, id).map_err(err)
}

/// Connects (starting the server process if needed) and returns its tools.
#[tauri::command]
async fn mcp_tools(db: State<'_, Db>, mcp: State<'_, mcp::Mcp>, id: i64) -> Res<Vec<Value>> {
    let s = mcp::get(&*conn(&db)?, id).map_err(err)?;
    match mcp.client(&s).await {
        Ok(c) => Ok(c.tools.clone()),
        Err(e) => {
            mcp.drop_client(id);
            Err(e)
        }
    }
}

#[tauri::command]
fn mcp_answer(mcp: State<mcp::Mcp>, id: u64, allow: bool) {
    mcp.answer(id, allow);
}

#[tauri::command]
fn mcp_log(db: State<Db>) -> Res<Vec<mcp::LogRow>> {
    mcp::log_list(&*conn(&db)?).map_err(err)
}

/// Where a tool comes from: an MCP server, the built-in skill loader, or an OpenAPI plugin.
#[derive(Clone)]
enum Src {
    Mcp(mcp::Server),
    Skills,
    Api(plugins::Plugin),
}

#[tauri::command]
fn plugin_list(db: State<Db>) -> Res<Vec<plugins::Plugin>> {
    let mut v = plugins::list(&*conn(&db)?).map_err(err)?;
    for p in &mut v {
        p.has_key = secrets::get_named(&plugins::key_name(p.id)).is_some();
        p.body.clear();
    }
    Ok(v)
}

/// Imports a skill, an OpenAPI description, an old plugin manifest or a GPT config (path, URL or pasted text).
#[tauri::command]
async fn plugin_import(db: State<'_, Db>, source: String) -> Res<Vec<String>> {
    let found = plugins::prepare(&source).await?;
    let c = conn(&db)?;
    found.iter().map(|p| plugins::insert(&c, p).map(|_| p.name.clone())).collect()
}

#[tauri::command]
fn plugin_save(db: State<Db>, plugin: plugins::Plugin, api_key: Option<String>) -> Res<()> {
    plugins::update(&*conn(&db)?, &plugin)?;
    if let Some(k) = api_key.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
        secrets::set_named(&plugins::key_name(plugin.id), k)?;
    }
    Ok(())
}

#[tauri::command]
fn plugin_clear_key(id: i64) {
    secrets::delete_named(&plugins::key_name(id));
}

#[tauri::command]
fn plugin_delete(db: State<Db>, id: i64) -> Res<()> {
    secrets::delete_named(&plugins::key_name(id));
    plugins::delete(&*conn(&db)?, id).map_err(err)
}

#[tauri::command]
fn plugin_tools(db: State<Db>, id: i64) -> Res<Vec<Value>> {
    Ok(plugins::tools(&plugins::get(&*conn(&db)?, id).map_err(err)?))
}

#[tauri::command]
fn chat_set_persona(db: State<Db>, chat_id: i64, persona: Option<i64>) -> Res<()> {
    chat::set_persona(&*conn(&db)?, chat_id, persona).map_err(err)
}

async fn run_src(app: &AppHandle, db: &Db, mcp: &mcp::Mcp, name: &str, src: &Src, tool: &str, args: Value) -> Res<String> {
    match src {
        Src::Mcp(s) => run_tool(app, db, mcp, s, tool, args).await,
        Src::Skills => {
            let want = args["name"].as_str().unwrap_or("");
            let c = conn(db)?;
            plugins::list(&c)
                .map_err(err)?
                .into_iter()
                .find(|p| p.kind == "skill" && p.enabled && p.name == want)
                .map(|p| p.body.chars().take(12000).collect())
                .ok_or_else(|| format!("Навыка «{want}» нет"))
        }
        Src::Api(p) => {
            let (method, url, query, _) = plugins::build_request(p, tool, &args)?;
            let shown = json!({ "запрос": format!("{method} {url}"), "параметры запроса": query, "аргументы": args });
            let allowed = p.approve == "auto" || mcp.ask(app, name, tool, &shown).await;
            let r = if allowed { plugins::call_api(p, secrets::get_named(&plugins::key_name(p.id)), tool, &args).await } else { Err("Вызов отклонён пользователем".to_string()) };
            mcp::log_add(&*conn(db)?, name, tool, &shown, allowed, r.is_ok(), r.as_ref().map_or_else(Clone::clone, Clone::clone).as_str());
            r
        }
    }
}

/// One tool call: permission (asked in the UI unless the server is set to auto), the call itself, a log entry.
async fn run_tool(app: &AppHandle, db: &Db, mcp: &mcp::Mcp, s: &mcp::Server, tool: &str, args: Value) -> Res<String> {
    let allowed = s.approve == "auto" || mcp.ask(app, &s.name, tool, &args).await;
    let r = if !allowed {
        Err("Вызов отклонён пользователем".to_string())
    } else {
        match mcp.client(s).await {
            Ok(c) => c.call(tool, args.clone()).await,
            Err(e) => Err(e),
        }
    };
    if let Err(e) = &r {
        if allowed && e.contains("закрыл соединение") {
            mcp.drop_client(s.id);
        }
    }
    let text = r.as_ref().map_or_else(Clone::clone, Clone::clone);
    mcp::log_add(&*conn(db)?, &s.name, tool, &args, allowed, r.is_ok(), &text);
    r
}

#[tauri::command]
async fn mcp_call(app: AppHandle, db: State<'_, Db>, mcp: State<'_, mcp::Mcp>, id: i64, tool: String, args: Value) -> Res<String> {
    let s = mcp::get(&*conn(&db)?, id).map_err(err)?;
    run_tool(&app, &db, &mcp, &s, &tool, args).await
}

/// May this provider be used right now: external APIs on, enabled, consent given, monthly budget not spent.
fn usable(c: &rusqlite::Connection, p: &providers::Provider) -> Res<()> {
    if external_off(c) {
        return Err("Внешние API отключены в настройках".into());
    }
    if !p.enabled {
        return Err("Провайдер отключён".into());
    }
    if !p.cloud_consent {
        return Err("Нет согласия на отправку данных этому провайдеру".into());
    }
    let (_, spent) = providers::usage_month(c, p.id).map_err(err)?;
    if p.budget > 0.0 && spent >= p.budget {
        return Err(format!("Месячный бюджет провайдера исчерпан ({spent:.2} из {})", p.budget));
    }
    Ok(())
}

// ---- Code Workspace ----

fn code_root(db: &Db) -> Res<PathBuf> {
    db::get(&*conn(db)?, "code_root").filter(|p| !p.is_empty()).map(PathBuf::from).ok_or_else(|| "Сначала откройте папку проекта".to_string())
}

/// Opens (remembers) the project folder; returns its full path.
#[tauri::command]
fn code_open(db: State<Db>, path: String) -> Res<String> {
    let p = PathBuf::from(path.trim()).canonicalize().map_err(|_| "Такой папки нет".to_string())?;
    if !p.is_dir() {
        return Err("Это не папка".into());
    }
    let s = p.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    db::set(&*conn(&db)?, "code_root", &s).map_err(err)?;
    Ok(s)
}

#[tauri::command]
fn code_current(db: State<Db>) -> Option<String> {
    db::get(&*conn(&db).ok()?, "code_root").filter(|p| !p.is_empty() && std::path::Path::new(p).is_dir())
}

#[tauri::command]
fn code_tree(db: State<Db>, rel: String) -> Res<Vec<code::Entry>> {
    code::tree(&code_root(&db)?, &rel)
}

#[tauri::command]
fn code_read(db: State<Db>, rel: String) -> Res<String> {
    code::read(&code_root(&db)?, &rel)
}

#[tauri::command]
fn code_write(db: State<Db>, rel: String, content: String) -> Res<()> {
    code::write(&*conn(&db)?, &code_root(&db)?, &rel, &content, "вы")
}

#[tauri::command]
fn code_search(db: State<Db>, q: String) -> Res<Vec<(String, usize, String)>> {
    if q.trim().is_empty() {
        return Ok(vec![]);
    }
    code::search(&code_root(&db)?, q.trim())
}

#[tauri::command]
fn code_changes(db: State<Db>) -> Res<Vec<code::Change>> {
    code::changes(&*conn(&db)?, &code_root(&db)?).map_err(err)
}

#[tauri::command]
fn code_change_diff(db: State<Db>, id: i64) -> Res<String> {
    code::change_diff(&*conn(&db)?, id).map_err(err)
}

#[tauri::command]
fn code_restore(db: State<Db>, id: i64) -> Res<()> {
    code::restore(&*conn(&db)?, id)
}

#[tauri::command]
async fn code_git(db: State<'_, Db>, op: String, msg: Option<String>) -> Res<String> {
    code::git(&code_root(&db)?, &op, msg.as_deref().unwrap_or("")).await
}

/// The terminal. Runs only what the user typed, in the project folder.
#[tauri::command]
async fn code_shell(db: State<'_, Db>, line: String) -> Res<String> {
    code::shell(&code_root(&db)?, &line).await
}

/// Interactive terminal in the project folder (see pty.rs).
#[tauri::command]
fn pty_open(app: AppHandle, db: State<Db>, ptys: State<pty::Ptys>, cols: u16, rows: u16) -> Res<u32> {
    ptys.open(app, &code_root(&db)?, cols, rows)
}

#[tauri::command]
fn pty_write(ptys: State<pty::Ptys>, id: u32, data: String) -> Res<()> {
    ptys.write(id, &data)
}

#[tauri::command]
fn pty_resize(ptys: State<pty::Ptys>, id: u32, cols: u16, rows: u16) -> Res<()> {
    ptys.resize(id, cols, rows)
}

#[tauri::command]
fn pty_close(ptys: State<pty::Ptys>, id: u32) {
    ptys.close(id)
}

// ---- Documents (File Intelligence, RAG) and Memory ----

fn active(db: &Db) -> Option<i64> {
    chat::active_project(&*conn(db).ok()?)
}

/// Adds a file or a whole folder to the document index of the open project (or of "no project").
#[tauri::command]
async fn doc_add(app: AppHandle, db: State<'_, Db>, path: String) -> Res<(usize, Vec<String>)> {
    let p = active(&db);
    let c = db.path.clone();
    // reading and parsing can take a while: a separate connection, so the app stays responsive
    let r = tokio::task::spawn_blocking(move || {
        let conn = db::open(std::path::Path::new(&c)).map_err(err)?;
        docs::index_path(&conn, std::path::Path::new(path.trim().trim_matches('"')), p)
    })
    .await
    .map_err(err)?;
    if semantic_on(&db) {
        embed_pending(&app);
    }
    r
}

fn semantic_on(db: &Db) -> bool {
    conn(db).ok().and_then(|c| db::get(&c, "semantic_search")).as_deref() == Some("1")
}

#[tauri::command]
fn doc_list(db: State<Db>) -> Res<Vec<docs::Doc>> {
    docs::list(&*conn(&db)?, active(&db)).map_err(err)
}

#[tauri::command]
fn doc_remove(db: State<Db>, id: i64) -> Res<()> {
    docs::remove(&*conn(&db)?, id).map_err(err)
}

#[tauri::command]
async fn doc_refresh(app: AppHandle, db: State<'_, Db>) -> Res<(usize, usize)> {
    let p = active(&db);
    let c = db.path.clone();
    let r = tokio::task::spawn_blocking(move || docs::refresh(&db::open(std::path::Path::new(&c)).map_err(err)?, p)).await.map_err(err)?;
    if semantic_on(&db) {
        embed_pending(&app);
    }
    r
}

#[tauri::command]
async fn doc_search(app: AppHandle, q: String) -> Res<Vec<docs::Hit>> {
    let p = active(&app.state::<Db>());
    search_smart(&app, &q, p, 8).await
}

static EMBEDDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Port of the embedding server (started on first use). Needs the downloaded model and the llama.cpp runtime.
async fn embed_port(app: &AppHandle) -> Res<u16> {
    let e = app.state::<embed::Embedder>();
    if e.srv.alive() {
        return Ok(e.srv.port.load(SeqCst));
    }
    let dir = data_dir(app)?;
    let (exe, model) = (runtime::exe(&dir.join("runtime")), dir.join("models").join(embed::FILE));
    if !exe.exists() || !model.exists() {
        return Err("Модель эмбеддингов или движок не установлены".into());
    }
    e.srv.start_with(&exe, &model, 0, 1024, 2, &["--embedding", "--pooling", "mean", "-b", "1024", "-ub", "1024"]).await
}

/// Word search, plus (when switched on and available) vector search merged by rank. Any failure of the vector part falls back to words.
async fn search_smart(app: &AppHandle, q: &str, project: Option<i64>, limit: i64) -> Res<Vec<docs::Hit>> {
    let db = app.state::<Db>();
    let (words, on) = {
        let c = conn(&db)?;
        (docs::search(&c, q, project, limit * 3)?, db::get(&c, "semantic_search").as_deref() == Some("1"))
    };
    let take = limit as usize;
    if !on {
        return Ok(words.into_iter().take(take).collect());
    }
    let vectors = async {
        let qv = embed::embed(embed_port(app).await?, q, "query: ").await?;
        embed::vector_rank(&*conn(&db)?, &qv, project, take * 3)
    }
    .await;
    Ok(match vectors {
        Ok(v) if !v.is_empty() => embed::fuse(words, v, take),
        _ => words.into_iter().take(take).collect(),
    })
}

/// Gives vectors to every fragment that has none (runs in the background, one run at a time).
fn embed_pending(app: &AppHandle) {
    if EMBEDDING.swap(true, SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let r: Result<(), String> = async {
            let path = app.state::<Db>().path.clone();
            let c = db::open(std::path::Path::new(&path)).map_err(err)?;
            let port = embed_port(&app).await?;
            loop {
                let todo = embed::missing(&c, 16).map_err(err)?;
                if todo.is_empty() {
                    return Ok(());
                }
                for (cid, text) in todo {
                    let v = embed::embed(port, &text, "passage: ").await?;
                    embed::store(&c, cid, &v).map_err(err)?;
                }
                let (all, done) = embed::counts(&c);
                let _ = app.emit("embed-progress", json!({ "done": done, "all": all }));
            }
        }
        .await;
        EMBEDDING.store(false, SeqCst);
        if let Err(e) = r {
            let _ = app.emit("embed-progress", json!({ "error": e }));
        }
    });
}

#[derive(serde::Serialize)]
struct SemanticState { enabled: bool, model: bool, chunks: i64, embedded: i64 }

#[tauri::command]
fn semantic_state(app: AppHandle, db: State<Db>) -> Res<SemanticState> {
    let c = conn(&db)?;
    let (chunks, embedded) = embed::counts(&c);
    Ok(SemanticState { enabled: db::get(&c, "semantic_search").as_deref() == Some("1"), model: data_dir(&app)?.join("models").join(embed::FILE).exists(), chunks, embedded })
}

/// Switching on is the consent to download the 132 MB model; switching off keeps the vectors.
#[tauri::command]
async fn semantic_enable(app: AppHandle, on: bool) -> Res<()> {
    let db = app.state::<Db>();
    if !on {
        db::set(&*conn(&db)?, "semantic_search", "0").map_err(err)?;
        app.state::<embed::Embedder>().srv.stop();
        return Ok(());
    }
    let dir = data_dir(&app)?;
    if !runtime::exe(&dir.join("runtime")).exists() {
        return Err("Сначала установите модель чата: движок llama.cpp ещё не скачан".into());
    }
    let dest = dir.join("models").join(embed::FILE);
    if !dest.exists() {
        runtime::download(&app, embed::URL, &dest, "Модель смыслового поиска", None).await?;
    }
    db::set(&*conn(&db)?, "semantic_search", "1").map_err(err)?;
    embed_pending(&app);
    Ok(())
}

#[tauri::command]
fn doc_text(db: State<Db>, id: i64) -> Res<String> {
    docs::text_of(&*conn(&db)?, id)
}

#[tauri::command]
fn memory_list(db: State<Db>) -> Res<(bool, Vec<memory::Entry>)> {
    let c = conn(&db)?;
    Ok((memory::on(&c), memory::list(&c).map_err(err)?))
}

#[tauri::command]
fn memory_save(db: State<Db>, id: Option<i64>, kind: String, text: String) -> Res<()> {
    memory::save(&*conn(&db)?, id, &kind, &text)
}

#[tauri::command]
fn memory_delete(db: State<Db>, id: i64) -> Res<()> {
    memory::delete(&*conn(&db)?, id).map_err(err)
}

#[tauri::command]
fn memory_clear(db: State<Db>) -> Res<()> {
    memory::clear(&*conn(&db)?).map_err(err)
}

/// Memory off (default) means nothing reaches the model; the entries stay until deleted.
#[tauri::command]
fn memory_enable(db: State<Db>, on: bool) -> Res<()> {
    db::set(&*conn(&db)?, "memory_on", if on { "1" } else { "0" }).map_err(err)
}

#[tauri::command]
fn memory_export(app: AppHandle, db: State<Db>) -> Res<(String, String)> {
    let text = memory::export_md(&*conn(&db)?).map_err(err)?;
    let path = data_dir(&app)?.join("memory-export.md");
    std::fs::write(&path, &text).map_err(err)?;
    Ok((path.display().to_string(), text))
}

/// Import chats from a ChatGPT or Claude export (the text of conversations.json).
#[tauri::command]
fn chats_import(db: State<Db>, json: String) -> Res<usize> {
    if json.len() > 80_000_000 {
        return Err("Файл больше 80 МБ. Разделите экспорт или импортируйте часть чатов.".into());
    }
    chat::import(&*conn(&db)?, &json)
}

/// "Clear history": every chat with its messages goes (projects, memory, documents stay).
#[tauri::command]
fn chats_clear_all(db: State<Db>) -> Res<usize> {
    conn(&db)?.execute("DELETE FROM chats", []).map_err(err)
}

// ---- Projects ----

#[tauri::command]
fn project_list(db: State<Db>) -> Res<Vec<projects::Project>> {
    projects::list(&*conn(&db)?).map_err(err)
}

#[tauri::command]
fn project_active(db: State<Db>) -> Option<i64> {
    chat::active_project(&*conn(&db).ok()?)
}

#[tauri::command]
fn project_save(db: State<Db>, id: Option<i64>, name: String, description: String, root: String, memory: String) -> Res<i64> {
    projects::save(&*conn(&db)?, id, &name, &description, &root, &memory)
}

#[tauri::command]
fn project_delete(db: State<Db>, id: i64) -> Res<()> {
    projects::delete(&*conn(&db)?, id).map_err(err)
}

/// Opens a project (None = leave projects). Only its chats are shown afterwards.
#[tauri::command]
fn project_open(db: State<Db>, id: Option<i64>) -> Res<()> {
    projects::activate(&*conn(&db)?, id)
}

#[tauri::command]
fn project_tasks(db: State<Db>, id: i64) -> Res<Vec<projects::Task>> {
    projects::tasks(&*conn(&db)?, id).map_err(err)
}

#[tauri::command]
fn project_task_add(db: State<Db>, id: i64, text: String) -> Res<()> {
    projects::add_task(&*conn(&db)?, id, &text)
}

#[tauri::command]
fn project_task_set(db: State<Db>, id: i64, done: bool) -> Res<()> {
    projects::set_task(&*conn(&db)?, id, done).map_err(err)
}

#[tauri::command]
fn project_task_delete(db: State<Db>, id: i64) -> Res<()> {
    projects::delete_task(&*conn(&db)?, id).map_err(err)
}

/// Agent runs that worked in this project's folder, with how many file changes each made.
#[tauri::command]
fn project_runs(db: State<Db>, id: i64) -> Res<Vec<(i64, i64, String, String)>> {
    let c = conn(&db)?;
    let p = projects::get(&c, id).map_err(err)?;
    let mut s = c.prepare("SELECT id, ts, task, autonomy FROM agent_runs WHERE root = ?1 ORDER BY id DESC LIMIT 30").map_err(err)?;
    let v = s.query_map([p.root], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(err)?.collect::<Result<_, _>>().map_err(err)?;
    Ok(v)
}

// ---- Autonomous agent ----

struct AgentCtl {
    running: AtomicBool,
    stop: AtomicBool,
    paused: AtomicBool,
    effort: std::sync::atomic::AtomicI64,
    /// extra messages from the user, delivered before the next step
    notes: Mutex<Vec<String>>,
    /// model of the next step: None = local, Some(id) = provider
    provider: Mutex<Option<i64>>,
    plan: Mutex<Vec<(String, bool)>>,
}

static AGENT: AgentCtl = AgentCtl {
    running: AtomicBool::new(false),
    stop: AtomicBool::new(false),
    paused: AtomicBool::new(false),
    effort: std::sync::atomic::AtomicI64::new(3),
    notes: Mutex::new(Vec::new()),
    provider: Mutex::new(None),
    plan: Mutex::new(Vec::new()),
};

#[tauri::command]
fn agent_stop() {
    AGENT.stop.store(true, SeqCst);
    AGENT.paused.store(false, SeqCst);
}

#[tauri::command]
fn agent_pause(on: bool) {
    AGENT.paused.store(on, SeqCst);
}

/// Changes the task on the fly: the text reaches the model before its next step.
#[tauri::command]
fn agent_note(text: String) {
    if let Ok(mut g) = AGENT.notes.lock() {
        g.push(text);
    }
}

/// Model and AI Effort for the following steps.
#[tauri::command]
fn agent_config(provider_id: Option<i64>, effort: i64) {
    if let Ok(mut g) = AGENT.provider.lock() {
        *g = provider_id;
    }
    AGENT.effort.store(effort.clamp(1, 5), SeqCst);
}

#[tauri::command]
fn agent_state() -> (bool, bool, Vec<(String, bool)>) {
    (AGENT.running.load(SeqCst), AGENT.paused.load(SeqCst), AGENT.plan.lock().map(|g| g.clone()).unwrap_or_default())
}

#[tauri::command]
fn agent_runs(db: State<Db>) -> Res<Vec<(i64, i64, String, String)>> {
    let c = conn(&db)?;
    let mut s = c.prepare("SELECT id, ts, task, autonomy FROM agent_runs ORDER BY id DESC LIMIT 30").map_err(err)?;
    let v = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(err)?.collect::<Result<_, _>>().map_err(err)?;
    Ok(v)
}

#[tauri::command]
fn agent_log(db: State<Db>, run_id: i64) -> Res<Vec<(String, String)>> {
    let c = conn(&db)?;
    let mut s = c.prepare("SELECT kind, text FROM agent_log WHERE run_id = ?1 ORDER BY id").map_err(err)?;
    let v = s.query_map([run_id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<Result<_, _>>().map_err(err)?;
    Ok(v)
}

/// Undoes every file change the agent made in this run (newest first). Returns how many.
#[tauri::command]
fn agent_undo(db: State<Db>, run_id: i64) -> Res<usize> {
    let c = conn(&db)?;
    let (root, start): (Option<String>, i64) = c.query_row("SELECT root, start_hist FROM agent_runs WHERE id = ?1", [run_id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
    let root = PathBuf::from(root.ok_or("У этого запуска не было папки проекта")?);
    code::undo_agent_since(&c, &root, start)
}

/// Extra rules when the agent builds a game: one playable result that opens by itself in the preview, no external files.
const GAME_PROMPT: &str = "РЕЖИМ СОЗДАНИЯ ИГРЫ. Пользователь описал игру обычными словами и ничего больше делать не будет: сам додумай недостающее (правила, сложность, внешний вид) и доведи до играбельного результата без уточняющих вопросов. \
Результат: index.html в корне проекта (можно game.js и style.css рядом, подключай их относительными путями). Игра работает без интернета: никаких CDN, внешних картинок, шрифтов и звуков. Графику рисуй кодом (canvas 2D или SVG), звуки делай через WebAudio (короткие тона), эффекты (частицы, тряска экрана, плавные анимации) добавляй. \
Обязательно: экран старта с названием и подсказкой управления, счёт, конец игры с кнопкой «Играть снова», пауза по P или Esc, управление и клавишами, и касанием/мышью, размер подстраивается под окно, цикл на requestAnimationFrame с учётом времени кадра, рекорд в памяти страницы. \
Для 3D вызови инструмент add_library с name=three: в корень проекта запишется three.min.js (глобальный THREE), подключи его тегом <script src=\"three.min.js\"></script> перед своим кодом. Модели строй из примитивов и материалов, ресурсов нет. \
Порядок: set_plan; write_file index.html (файл целиком, без заглушек и TODO); прочитай его и проверь по коду: нет ли опечаток, все ли переменные объявлены, работают ли старт, конец и рестарт; при найденной ошибке исправь. В конце дай итог: как играть, какие клавиши, что можно улучшить. Не используй run_command для запуска игры: пользователь увидит её в окне предпросмотра.";

/// Creates a fresh project folder for a game and makes it the open project; returns its path.
#[tauri::command]
fn game_new(app: AppHandle, db: State<Db>, name: String) -> Res<String> {
    let slug: String = name.chars().filter(|c| c.is_alphanumeric() || *c == ' ').take(30).collect::<String>().trim().replace(' ', "-").to_lowercase();
    let dir = data_dir(&app)?.join("games").join(format!("{}-{}", if slug.is_empty() { "game" } else { &slug }, code::now()));
    std::fs::create_dir_all(&dir).map_err(err)?;
    let s = dir.canonicalize().map_err(err)?.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    db::set(&*conn(&db)?, "code_root", &s).map_err(err)?;
    Ok(s)
}

/// Saves a reference picture (already scaled by the interface) into `refs/` of the project; makes a project folder if none is open.
#[tauri::command]
fn agent_add_reference(app: AppHandle, db: State<Db>, name: String, data_url: String) -> Res<String> {
    use base64::Engine;
    let (head, data) = data_url.split_once(',').ok_or("Некорректное изображение")?;
    let ext = if head.contains("png") { "png" } else if head.contains("webp") { "webp" } else { "jpg" };
    let stem: String = name.chars().filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_')).take(40).collect();
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| "Некорректное изображение")?;
    if bytes.len() > 4_000_000 {
        return Err("Картинка больше 4 МБ".into());
    }
    if code_root(&db).is_err() {
        game_new(app, db.clone(), "refs".into())?;
    }
    let rel = format!("refs/{}.{ext}", if stem.is_empty() { "ref" } else { &stem });
    let path = code::safe(&code_root(&db)?, &rel)?;
    std::fs::create_dir_all(path.parent().ok_or("Нет папки")?).map_err(err)?;
    std::fs::write(&path, bytes).map_err(err)?;
    Ok(rel)
}

fn agent_tools(with_files: bool) -> Vec<(String, Value)> {
    let t = |srv: &str, name: &str, d: &str, params: &[&str]| {
        let props: serde_json::Map<String, Value> = params.iter().map(|p| (p.to_string(), json!({}))).collect();
        (srv.to_string(), json!({ "name": name, "description": d, "inputSchema": { "type": "object", "properties": props } }))
    };
    let mut v = vec![
        t("agent", "set_plan", "Записать или заменить план: steps — список коротких шагов", &["steps"]),
        t("agent", "step_done", "Отметить шаг плана выполненным (index с 1)", &["index"]),
    ];
    v.extend([
        t("web", "fetch_url", "Прочитать страницу в интернете (http/https, текст без разметки); так ищи сведения, документацию и примеры", &["url"]),
        t("agent", "connect_app", "Подключить приложение, если для задачи нужен инструмент, которого нет: blender (3D), files (файлы проекта), git (репозиторий проекта), memory (память), time (время). Пользователь подтвердит запуск", &["name"]),
        t("agent", "blender_setup", "Поставить в Blender аддон blender-mcp (скачает его и включит); нужно один раз, перед connect_app blender. path — путь к blender.exe, только если Blender не нашёлся сам", &["path"]),
        t("agent", "blender_start", "Запустить окно Blender с включённым сервером для подключения; вернёт, ответил ли сервер", &["path"]),
        t("docs", "search_docs", "Найти в проиндексированных документах пользователя (по словам), возвращает фрагменты с источниками", &["query"]),
        t("pc", "ocr_image", "Распознать текст на картинке (png, jpg, bmp, gif) средствами Windows; путь в разрешённой папке", &["path"]),
        t("pc", "window_list", "Список открытых окон (программа и заголовок)", &[]),
        t("pc", "clipboard_get", "Прочитать текст из буфера обмена (всегда с подтверждением пользователя)", &[]),
        t("pc", "clipboard_set", "Записать текст в буфер обмена", &["text"]),
        t("pc", "screenshot", "Сохранить снимок экрана в PNG-файл в разрешённой папке (полный путь к новому файлу .png)", &["path"]),
        t("pc", "type_text", "Набрать текст в активном окне (всегда с подтверждением)", &["text"]),
        t("pc", "key_press", "Нажать клавиши в формате SendKeys, например ^c или {ENTER} (всегда с подтверждением)", &["keys"]),
        t("pc", "mouse_click", "Кликнуть левой кнопкой в точке экрана (x, y в пикселях; всегда с подтверждением)", &["x", "y"]),
        t("pc", "system_info", "Сведения о компьютере: ОС, процессор, ОЗУ, свободное место на дисках", &[]),
        t("pc", "list_dir", "Содержимое папки на компьютере (полный путь, только разрешённые папки)", &["path"]),
        t("pc", "find_files", "Найти файлы и папки по части имени внутри папки", &["path", "name"]),
        t("pc", "make_dir", "Создать папку (полный путь)", &["path"]),
        t("pc", "move_item", "Переместить или переименовать файл или папку; существующее не перезаписывается", &["from", "to"]),
        t("pc", "copy_item", "Скопировать файл или папку", &["from", "to"]),
        t("pc", "trash_item", "Убрать файл или папку в корзину .nexus-trash (удаления насовсем нет)", &["path"]),
        t("pc", "backup", "Сделать резервную копию папки в новый .zip", &["path", "zip"]),
        t("pc", "open_item", "Открыть файл программой по умолчанию или ссылку http(s) в браузере", &["target"]),
    ]);
    if with_files {
        v.extend([
            t("code", "list_files", "Список файлов и папок (path: папка относительно корня, пусто = корень)", &["path"]),
            t("code", "read_file", "Прочитать файл", &["path"]),
            t("code", "write_file", "Создать или полностью заменить файл (пиши файл целиком)", &["path", "content"]),
            t("code", "search", "Найти текст по всем файлам проекта", &["query"]),
            t("code", "run_command", "Выполнить команду в корне проекта, например тесты", &["command"]),
            t("code", "look", "Посмотреть картинку из проекта (png, jpg, webp, gif; например refs/car-1.jpg): она придёт тебе вместе с результатом. Так смотри референсы пользователя", &["path"]),
            t("code", "add_library", "Добавить в проект готовую библиотеку без интернета: name=three (3D, файл three.min.js, глобальный THREE)", &["name"]),
        ]);
    }
    v
}

/// Built-in tools of the agent (plan and project files). Approval depends on the autonomy level.
async fn agent_own_tool(app: &AppHandle, db: &Db, mcp: &mcp::Mcp, root: Option<&std::path::Path>, level: agent::Level, tool: &str, args: &Value) -> Result<String, String> {
    use agent::Kind;
    let s = |k: &str| args[k].as_str().unwrap_or("").to_string();
    let ask = |kind: Kind, allowed: bool| agent::needs_ask(level, kind, allowed);
    if tool == "fetch_url" {
        if ask(Kind::Read, true) && !mcp.ask(app, "Агент", tool, args).await {
            return Err("Отклонено пользователем".into());
        }
        return web::fetch(&s("url")).await.map(|t| t.chars().take(12_000).collect());
    }
    if tool == "connect_app" {
        let name = s("name");
        let (cmd, a): (&str, Vec<String>) = match (name.as_str(), root) {
            ("blender", _) => ("uvx", vec!["blender-mcp".into()]),
            ("memory", _) => ("npx", vec!["-y".into(), "@modelcontextprotocol/server-memory".into()]),
            ("time", _) => ("uvx", vec!["mcp-server-time".into()]),
            ("files", Some(r)) => ("npx", vec!["-y".into(), "@modelcontextprotocol/server-filesystem".into(), r.to_string_lossy().into()]),
            ("git", Some(r)) => ("uvx", vec!["mcp-server-git".into(), "--repository".into(), r.to_string_lossy().into()]),
            ("files" | "git", None) => return Err("Сначала нужна папка проекта".into()),
            _ => return Err("Можно подключить: blender, files, git, memory, time".into()),
        };
        if !mcp::command_exists(cmd) {
            return Err(format!("Нужна программа «{cmd}»: {}", if cmd == "npx" { "установите Node.js с nodejs.org" } else { "установите uv с docs.astral.sh/uv" }));
        }
        // starting a program is asked about on every level
        if !mcp.ask(app, "Агент", "Подключить приложение (запустит программу на компьютере)", &json!({ "name": name, "command": format!("{cmd} {}", a.join(" ")) })).await {
            return Err("Подключение отклонено пользователем".into());
        }
        let server = {
            let c = conn(db)?;
            if let Some(old) = mcp::list(&c).map_err(err)?.into_iter().find(|x| x.name == name) {
                mcp::save(&c, &mcp::Server { enabled: true, ..old })?;
            } else {
                mcp::save(&c, &mcp::Server { id: 0, name: name.clone(), transport: "stdio".into(), command: cmd.into(), args: a, env: Default::default(), url: String::new(), enabled: true, approve: "ask".into(), signed_in: false })?;
            }
            mcp::list(&c).map_err(err)?.into_iter().find(|x| x.name == name).ok_or("Сервер не сохранился")?
        };
        // start it now: "connected" without tools makes a small model guess names and invent results
        return match mcp.client(&server).await {
            Ok(cl) => {
                let names: Vec<&str> = cl.tools.iter().filter_map(|t| t["name"].as_str()).collect();
                Ok(format!("Приложение {name} подключено. Его инструменты (server \"{name}\"): {}", names.join(", ")))
            }
            Err(e) => {
                mcp.drop_client(server.id);
                Err(format!("Приложение {name} не запустилось: {e}. Его инструментов нет: не выдумывай результаты, повтори connect_app или закончи и объясни причину"))
            }
        };
    }
    if tool == "blender_setup" || tool == "blender_start" {
        let exe = blender::find(&s("path")).ok_or("Blender не найден. Укажи путь к blender.exe в параметре path (например C:/Program Files/Blender Foundation/Blender 5.3/blender.exe)")?;
        let what = if tool == "blender_setup" { "Поставить аддон blender-mcp в Blender (скачает файл с github.com и включит его)" } else { "Запустить Blender с сервером для подключения" };
        if !mcp.ask(app, "Агент", what, &json!({ "blender": exe.to_string_lossy() })).await {
            return Err("Отклонено пользователем".into());
        }
        let store = if blender::is_store(&exe) { Some(blender::store().ok_or("Blender из Microsoft Store найден, но Windows не отдала данные пакета")?) } else { None };
        if tool == "blender_start" {
            if blender::server_up(9876) {
                return Ok("Сервер Blender уже работает (порт 9876). Подключай: connect_app blender".into());
            }
            if let Some(st) = &store {
                blender::store_launch(st).map_err(|e| format!("Не удалось запустить Blender: {e}. Сначала вызови blender_setup"))?;
            } else {
                let mut cmd = std::process::Command::new(&exe);
                cmd.args(["--python-expr", &blender::start_script(9876, true)]);
                cmd.spawn().map_err(|e| format!("Не удалось запустить Blender: {e}"))?;
            }
            for _ in 0..60 {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                if blender::server_up(9876) {
                    return Ok("Blender запущен, сервер отвечает на порту 9876. Теперь connect_app blender (если ещё не подключён) и работай через его инструменты".into());
                }
            }
            return Err("Blender запущен, но сервер не ответил за 60 секунд: аддон, возможно, не включён. Вызови blender_setup или нажми в Blender N → BlenderMCP → Connect".into());
        }
        let dir = data_dir(app)?.join("blender");
        std::fs::create_dir_all(&dir).map_err(err)?;
        let addon = dir.join("addon.py");
        let code = web::fetch_raw(blender::ADDON_URL).await?;
        if !code.contains("bpy") || code.len() < 2000 {
            return Err("Скачанный файл не похож на аддон Blender".into());
        }
        std::fs::write(&addon, code).map_err(err)?;
        if let Some(st) = &store {
            let code = std::fs::read_to_string(&addon).map_err(err)?;
            blender::store_install(st, &code).map_err(|e| format!("Не удалось записать аддон: {e}"))?;
            return Ok("Аддон blender-mcp записан в Blender из Microsoft Store (включится при запуске). Дальше: blender_start, потом connect_app blender".into());
        }
        let mut cmd = tokio::process::Command::new(&exe);
        cmd.args(["-b", "--python-expr", &blender::install_script(&addon)]).kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let out = tokio::time::timeout(std::time::Duration::from_secs(120), cmd.output()).await.map_err(|_| "Blender не ответил за 120 секунд".to_string())?.map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
        return if text.contains("HIVE_BLENDER_OK") {
            Ok("Аддон blender-mcp установлен и включён. Дальше: blender_start, потом connect_app blender".into())
        } else {
            Err(format!("Аддон не встал: {}", text.chars().rev().take(600).collect::<String>().chars().rev().collect::<String>()))
        };
    }
    if tool == "search_docs" {
        if ask(Kind::Read, true) && !mcp.ask(app, "Агент", tool, args).await {
            return Err("Отклонено пользователем".into());
        }
        let project = chat::active_project(&*conn(db)?);
        let hits = search_smart(app, &s("query"), project, 5).await?;
        return Ok(if hits.is_empty() { "Ничего не найдено".to_string() } else { hits.iter().map(|h| format!("{} (фрагмент {}):\n{}", h.name, h.n, h.text.chars().take(700).collect::<String>())).collect::<Vec<_>>().join("\n---\n") });
    }
    if matches!(tool, "system_info" | "list_dir" | "find_files" | "make_dir" | "move_item" | "copy_item" | "trash_item" | "backup" | "open_item" | "ocr_image" | "window_list" | "clipboard_get" | "clipboard_set" | "screenshot" | "type_text" | "key_press" | "mouse_click") {
        return agent_pc_tool(app, db, mcp, level, tool, args).await;
    }
    match tool {
        "set_plan" => {
            let steps: Vec<String> = args["steps"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
            if steps.is_empty() {
                return Err("steps должен быть списком строк".into());
            }
            *AGENT.plan.lock().map_err(|e| e.to_string())? = steps.iter().map(|x| (x.clone(), false)).collect();
            return Ok("План записан".into());
        }
        "step_done" => {
            let i = args["index"].as_u64().or_else(|| args["index"].as_str().and_then(|x| x.parse().ok())).unwrap_or(0) as usize;
            let mut g = AGENT.plan.lock().map_err(|e| e.to_string())?;
            return match g.get_mut(i.wrapping_sub(1)) {
                Some(st) => {
                    st.1 = true;
                    Ok("Отмечено".into())
                }
                None => Err("Нет такого шага".into()),
            };
        }
        _ => {}
    }
    let root = root.ok_or("Папка проекта не выбрана (откройте её в окне «Программирование»)")?;
    match tool {
        "list_files" | "read_file" | "search" => {
            if ask(Kind::Read, true) && !mcp.ask(app, "Агент", tool, args).await {
                return Err("Отклонено пользователем".into());
            }
            match tool {
                "list_files" => Ok(code::tree(root, &s("path"))?.iter().map(|e| format!("{}{}", e.name, if e.dir { "/" } else { "" })).collect::<Vec<_>>().join("\n")),
                "read_file" => code::read(root, &s("path")).map(|t| t.chars().take(12_000).collect()),
                _ => Ok(code::search(root, &s("query"))?.iter().take(40).map(|(f, n, t)| format!("{f}:{n}: {t}")).collect::<Vec<_>>().join("\n")),
            }
        }
        "write_file" => {
            let (path, content) = (s("path"), s("content"));
            code::safe(root, &path)?;
            let d = code::diff(&code::read(root, &path).unwrap_or_default(), &content);
            if d.is_empty() {
                return Ok("Файл уже содержит этот текст".into());
            }
            if ask(Kind::Write, true) && !mcp.ask(app, "Агент", "Изменить файл", &json!({ "path": path, "diff": d })).await {
                return Err("Изменение отклонено пользователем".into());
            }
            code::write(&*conn(db)?, root, &path, &content, "агент")?;
            Ok(format!("Файл {path} записан"))
        }
        "look" => {
            if ask(Kind::Read, true) && !mcp.ask(app, "Агент", tool, args).await {
                return Err("Отклонено пользователем".into());
            }
            let p = code::safe(root, &s("path"))?;
            let mime = match p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
                "png" => "image/png",
                "jpg" | "jpeg" => "image/jpeg",
                "webp" => "image/webp",
                "gif" => "image/gif",
                _ => return Err("Умею смотреть только png, jpg, webp и gif (видео — кнопкой «Референсы», она режет его на кадры)".into()),
            };
            let bytes = std::fs::read(&p).map_err(|e| format!("Не прочитать файл: {e}"))?;
            if bytes.len() > 4_000_000 {
                return Err("Картинка больше 4 МБ: уменьши её".into());
            }
            use base64::Engine;
            mcp::push_image(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes)));
            Ok("Картинка передана тебе, смотри её в следующем сообщении".into())
        }
        "add_library" => {
            if s("name") != "three" {
                return Err("Доступна только библиотека three".into());
            }
            code::write(&*conn(db)?, root, "three.min.js", include_str!("../assets/three.min.js"), "агент")?;
            Ok("Файл three.min.js добавлен в корень проекта, подключи его тегом script".into())
        }
        "run_command" => {
            let cmd = s("command");
            let allow = db::get(&*conn(db)?, "agent_allow").filter(|a| !a.trim().is_empty()).unwrap_or_else(|| agent::DEFAULT_ALLOW.to_string());
            if ask(Kind::Command, agent::command_allowed(&cmd, &allow)) && !mcp.ask(app, "Агент", "Выполнить команду", &json!({ "command": cmd })).await {
                return Err("Команда отклонена пользователем".into());
            }
            code::agent_shell(root, &cmd, 60).await
        }
        _ => Err(format!("Нет инструмента {tool}")),
    }
}

/// Computer Control tools of the agent: only the folders allowed in Settings, always logged.
/// Deleting (to the trash) and starting programs or links are asked about on every level, even AUTONOMOUS.
async fn agent_pc_tool(app: &AppHandle, db: &Db, mcp: &mcp::Mcp, level: agent::Level, tool: &str, args: &Value) -> Result<String, String> {
    use agent::Kind;
    let s = |k: &str| args[k].as_str().unwrap_or("").to_string();
    let allowed = computer::dirs(&db::get(&*conn(db)?, "pc_dirs").unwrap_or_default());
    // input control and clipboard reading ask at every level, even "autonomous"
    let always = matches!(tool, "trash_item" | "clipboard_get" | "type_text" | "key_press" | "mouse_click") || (tool == "open_item" && (computer::is_executable(&s("target")) || s("target").starts_with("http")));
    let kind = match tool {
        "system_info" | "list_dir" | "find_files" | "window_list" | "ocr_image" => Kind::Read,
        "trash_item" | "clipboard_get" | "type_text" | "key_press" | "mouse_click" => Kind::Command,
        "open_item" if always => Kind::Command,
        _ => Kind::Write,
    };
    // the action is shown first: what exactly will happen
    let (approved, r) = if agent::needs_ask(level, kind, false) || (always && kind == Kind::Command) {
        if mcp.ask(app, "Управление компьютером", tool, args).await { (true, None) } else { (false, Some(Err("Отклонено пользователем".to_string()))) }
    } else {
        (true, None)
    };
    let r = match r {
        Some(r) => r,
        None => match tool {
            "system_info" => Ok(computer::system_info()),
            "list_dir" => computer::list(&allowed, &s("path")).map(|v| v.iter().map(|i| format!("{}{}", i.name, if i.dir { "/" } else { "" })).collect::<Vec<_>>().join("\n")),
            "find_files" => computer::find(&allowed, &s("path"), &s("name")).map(|v| v.join("\n")),
            "make_dir" => computer::mkdir(&allowed, &s("path")),
            "move_item" => computer::mv(&allowed, &s("from"), &s("to")),
            "copy_item" => computer::copy(&allowed, &s("from"), &s("to")),
            "trash_item" => computer::trash(&allowed, &s("path"), code::now()),
            "backup" => computer::backup(&allowed, &s("path"), &s("zip")),
            "window_list" => computer::windows(),
            "ocr_image" => computer::ocr(&allowed, &s("path")),
            "clipboard_get" => computer::clipboard_get(),
            "clipboard_set" => computer::clipboard_set(&s("text")),
            "screenshot" => computer::screenshot(&allowed, &s("path")),
            "type_text" => computer::type_text(&s("text")),
            "key_press" => computer::key_press(&s("keys")),
            "mouse_click" => computer::mouse_click(args["x"].as_i64().or_else(|| args["x"].as_str().and_then(|v| v.parse().ok())).unwrap_or(-1), args["y"].as_i64().or_else(|| args["y"].as_str().and_then(|v| v.parse().ok())).unwrap_or(-1)),
            _ => computer::open_target(&allowed, &s("target")).map(|t| {
                open_url(&t);
                format!("Открыто: {t}")
            }),
        },
    };
    let text = r.as_ref().map_or_else(Clone::clone, Clone::clone);
    let _ = conn(db)?.execute("INSERT INTO pc_log(ts, op, args, approved, ok, result) VALUES (?1,?2,?3,?4,?5,?6)", rusqlite::params![code::now(), tool, args.to_string(), approved, r.is_ok(), text.chars().take(2000).collect::<String>()]);
    r
}

#[tauri::command]
fn pc_log(db: State<Db>) -> Res<Vec<(i64, String, String, bool, bool, String)>> {
    let c = conn(&db)?;
    let mut s = c.prepare("SELECT ts, op, args, approved, ok, result FROM pc_log ORDER BY id DESC LIMIT 100").map_err(err)?;
    let v = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).map_err(err)?.collect::<Result<_, _>>().map_err(err)?;
    Ok(v)
}

/// Is a folder usable for computer control (exists)? For the settings screen.
#[tauri::command]
fn pc_dirs_check(text: String) -> Vec<(String, bool)> {
    text.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| (l.to_string(), std::path::Path::new(l).is_dir())).collect()
}

/// The model of the next step: the local one that is running, or a provider that may be used right now.
fn agent_backend(db: &Db, srv: &runtime::Server, provider: Option<i64>) -> Res<(cloud::Backend, Option<providers::Provider>)> {
    match provider {
        Some(id) => {
            let c = conn(db)?;
            let p = providers::get(&c, id).map_err(err)?;
            usable(&c, &p)?;
            Ok((cloud::Backend::Cloud(p.clone(), secrets::get(p.id)), Some(p)))
        }
        None if srv.alive() => Ok((cloud::Backend::Local(srv.port.load(SeqCst)), None)),
        None => Err("Модель не запущена".into()),
    }
}

/// The autonomous agent: plans, picks tools (project files, commands, MCP, skills, OpenAPI plugins), acts, checks and reports.
/// The autonomy level decides what needs a confirmation; every step goes to the persistent log; STOP works at any moment.
#[tauri::command]
async fn agent_run(app: AppHandle, db: State<'_, Db>, srv: State<'_, runtime::Server>, mcp: State<'_, mcp::Mcp>, task: String, autonomy: String, provider_id: Option<i64>, effort: i64, mode: Option<String>) -> Res<()> {
    if AGENT.running.swap(true, SeqCst) {
        return Err("Агент уже работает".into());
    }
    AGENT.stop.store(false, SeqCst);
    AGENT.paused.store(false, SeqCst);
    AGENT.plan.lock().map_err(err)?.clear();
    agent_config(provider_id, effort);
    let r = agent_loop(&app, &db, &srv, &mcp, &task, agent::level(&autonomy), &autonomy, mode.as_deref() == Some("game")).await;
    AGENT.running.store(false, SeqCst);
    r
}

async fn agent_loop(app: &AppHandle, db: &Db, srv: &runtime::Server, mcp: &mcp::Mcp, task: &str, level: agent::Level, autonomy: &str, game: bool) -> Res<()> {
    let root = db::get(&*conn(db)?, "code_root").filter(|p| !p.is_empty() && std::path::Path::new(p).is_dir()).map(PathBuf::from);
    let run_id = {
        let c = conn(db)?;
        let start = root.as_deref().map_or(0, |r| code::last_id(&c, r));
        c.execute("INSERT INTO agent_runs(id, ts, task, autonomy, root, start_hist) VALUES (?1,?1,?2,?3,?4,?5)", rusqlite::params![code::now(), task, autonomy, root.as_ref().map(|r| r.to_string_lossy().to_string()), start]).map_err(err)?;
        c.last_insert_rowid()
    };
    let lg = |kind: &str, text: &str| {
        if let Ok(c) = conn(db) {
            let _ = c.execute("INSERT INTO agent_log(run_id, ts, kind, text) VALUES (?1,?2,?3,?4)", rusqlite::params![run_id, code::now(), kind, text]);
        }
        let _ = app.emit("agent", json!({ "run_id": run_id, "kind": kind, "text": text }));
    };
    lg("start", &format!("Задача: {task}\nУровень: {autonomy}"));
    let (mut ext, mut skills) = collect_tools(db, mcp, &|t| lg("status", t)).await?;
    let own = agent_tools(root.is_some());
    // rebuilt after connect_app, when new tools appear
    let mk_system = |ext: &[(String, Src, Value)], skills: &[plugins::Plugin]| -> Res<String> {
        let mut list: Vec<(String, Value)> = own.clone();
        list.extend(ext.iter().map(|(n, _, t)| (n.clone(), t.clone())));
        let mut system = format!(
            "Ты автономный агент и работаешь сам, как опытный помощник-разработчик: пользователь описал цель и больше ничего делать не будет. Порядок: пойми цель, изучи контекст, составь план (set_plan), выполняй шаги нужными инструментами, после каждого важного шага проверяй результат, отмечай выполненное (step_done), при ошибке найди причину и исправь. Не выдумывай содержимое файлов и результаты: сначала читай и проверяй. Не отказывайся из-за нехватки инструмента: если нужного нет, подключи приложение (connect_app), найди сведения в интернете (fetch_url) или сделай задачу кодом. Не задавай вопросов пользователю, если можно разумно решить самому. Референсы и 3D: если в папке refs проекта лежат картинки (или названы файлы), сначала посмотри их инструментом look по одной и запиши в план 3–5 главных признаков формы и пропорций. Для Blender: нет его инструментов — blender_setup (один раз), blender_start, затем connect_app blender. Модель строй по шагам (основная форма, детали, материалы), после каждого крупного шага возьми снимок вида (get_viewport_screenshot), сравни с референсом и исправь расхождения в пропорциях; в конце скажи, где лежит результат. Если действие можно выполнить подключённым инструментом (MCP, плагин), используй его. За раз один вызов инструмента. Когда цель достигнута или дальше идти нельзя, дай короткий итог без вызова инструментов.\n\n{}",
            mcp::tool_prompt(&list)
        );
        if game {
            system.push_str("\n\n");
            system.push_str(GAME_PROMPT);
        }
        if !skills.is_empty() {
            system.push_str("\n\n");
            system.push_str(&plugins::skill_prompt(skills));
        }
        if let Some(ctx) = {
            let c = conn(db)?;
            chat::active_project(&c).map(|p| projects::context(&c, p)).filter(|t| !t.is_empty())
        } {
            system.push_str("\n\n");
            system.push_str(&ctx);
        }
        Ok(system)
    };
    let mut system = mk_system(&ext, &skills)?;
    let mut history = vec![json!({ "role": "user", "content": task })];
    let mut step = 0;
    loop {
        let effort = AGENT.effort.load(SeqCst);
        let (max_steps, temp) = agent::limits(effort);
        if step >= max_steps {
            lg("done", &format!("Достигнут предел шагов ({max_steps}) для AI Effort {effort}"));
            return Ok(());
        }
        while AGENT.paused.load(SeqCst) && !AGENT.stop.load(SeqCst) {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
        if AGENT.stop.load(SeqCst) {
            lg("done", "Остановлено");
            return Ok(());
        }
        let notes: Vec<String> = AGENT.notes.lock().map(|mut g| std::mem::take(&mut *g)).unwrap_or_default();
        for n in notes {
            lg("note", &n);
            history.push(json!({ "role": "user", "content": format!("Уточнение от пользователя: {n}") }));
        }
        step += 1;
        let provider = AGENT.provider.lock().map(|g| *g).unwrap_or(None);
        let (backend, cloud_p) = match agent_backend(db, srv, provider) {
            Ok(b) => b,
            Err(e) => {
                lg("error", &e);
                return Err(e);
            }
        };
        // pictures (references, Blender screenshots) need a model that sees: another provider with checked vision takes the step
        let local_sees = cloud_p.is_none() && models::find(srv.model_id.lock().map_err(err)?.as_str()).is_some_and(|m| m.sees());
        let (backend, cloud_p) = if history.iter().any(|m| m["content"].is_array()) && !local_sees && !cloud_p.as_ref().is_some_and(|p| p.vision != Some(false)) {
            // a local run keeps its pictures on the PC; the cloud is only for runs without a local model that sees
            let vm = if cloud_p.is_none() { installed_ids(&data_dir(app)?).into_iter().find(|m| m.sees()) } else { None };
            let alt = if vm.is_some() {
                None
            } else {
                let c = conn(db)?;
                providers::list(&c).map_err(err)?.into_iter().find(|p| p.vision == Some(true) && usable(&c, p).is_ok())
            };
            match (vm, alt) {
                (Some(m), _) => {
                    lg("status", &format!("Для картинок запускаю локальную модель с поддержкой изображений: {}", m.name));
                    launch(app, db, srv, m.id).await?;
                    (cloud::Backend::Local(srv.port.load(SeqCst)), None)
                }
                (None, Some(p)) => {
                    lg("status", &format!("Для картинок взята модель с поддержкой изображений: {} · {}", p.name, p.model));
                    (cloud::Backend::Cloud(p.clone(), secrets::get(p.id)), Some(p))
                }
                (None, None) => {
                    cloud::trim_images(&mut history, 0);
                    lg("status", "Модель не видит картинки, а провайдера с проверенной поддержкой изображений нет: шаг без них");
                    (backend, cloud_p)
                }
            }
        } else {
            (backend, cloud_p)
        };
        let budget = ctx_size(&*conn(db)?, cloud_p.is_some()) * 6 / 10;
        // the oldest steps drop out when the context is full (the task itself stays)
        while history.len() > 2 && history.iter().map(|m| providers::est_tokens(m["content"].as_str().unwrap_or(""))).sum::<i64>() > budget {
            history.remove(1);
        }
        lg("status", &format!("Шаг {step} из {max_steps} · {}", cloud_p.as_ref().map_or("локальная модель".to_string(), |p| p.name.clone())));
        // a whole game file does not fit into 3000 tokens
        let o = cloud::Opts { system: Some(system.clone()), max_tokens: Some(if game { 8000 } else { 3000 }), temperature: temp };
        // the text appears live: a slow local model otherwise leaves the panel empty for minutes
        let live = Mutex::new((String::new(), std::time::Instant::now()));
        let mut send = history.clone();
        cloud::convert_images(&mut send, cloud_p.as_ref().is_some_and(|p| p.kind == "anthropic"));
        let (out, fail) = backend
            .stream(&send, &o, &AGENT.stop, |t| {
                if let Ok(mut g) = live.lock() {
                    g.0.push_str(t);
                    if g.1.elapsed().as_millis() > 400 {
                        g.1 = std::time::Instant::now();
                        let _ = app.emit("agent", json!({ "run_id": run_id, "kind": "partial", "text": g.0 }));
                    }
                }
            })
            .await;
        if let (Some(p), false) = (&cloud_p, out.is_empty()) {
            let tin: i64 = history.iter().map(|m| providers::est_tokens(m["content"].as_str().unwrap_or(""))).sum();
            let _ = providers::add_usage(&*conn(db)?, p, tin, providers::est_tokens(&out));
        }
        if AGENT.stop.load(SeqCst) {
            lg("done", "Остановлено");
            return Ok(());
        }
        if let Some(e) = fail {
            lg("error", &e);
            return Err(e);
        }
        let out = mcp::cut_after_call(&out).to_string();
        lg("say", &out);
        let Some((sname, tname, args)) = mcp::parse_tool_call(&out) else {
            lg("done", "Готово");
            return Ok(());
        };
        // small models invent the server name ("my-server"): a tool name that exists only once is enough
        let sname = {
            let known = |n: &str| own.iter().any(|(s, t)| s == n && t["name"] == tname.as_str()) || ext.iter().any(|(s, _, t)| s == n && t["name"] == tname.as_str());
            let same: Vec<String> = own.iter().map(|(s, t)| (s, t)).chain(ext.iter().map(|(s, _, t)| (s, t))).filter(|(_, t)| t["name"] == tname.as_str()).map(|(s, _)| s.clone()).collect();
            if !known(&sname) && same.len() == 1 { same[0].clone() } else { sname }
        };
        lg("tool", &format!("{sname}/{tname} {}", args.to_string().chars().take(300).collect::<String>()));
        let result = if own.iter().any(|(n, t)| *n == sname && t["name"] == tname) {
            agent_own_tool(app, db, mcp, root.as_deref(), level, &tname, &args).await
        } else {
            match ext.iter().find(|(n, _, t)| *n == sname && t["name"] == tname) {
                Some((n, src, t)) => {
                    let miss = plugins::missing_required(&t["inputSchema"], &args);
                    if !miss.is_empty() {
                        Err(format!("Не хватает параметров: {}. Повтори вызов с ними", miss.join(", ")))
                    } else if level == agent::Level::Assisted && !mcp.ask(app, n, &tname, &args).await {
                        Err("Вызов отклонён пользователем".to_string())
                    } else {
                        // in ASSISTED the question was already asked above, the tool's own "ask" setting must not repeat it
                        let mut src = src.clone();
                        if level == agent::Level::Assisted {
                            match &mut src {
                                Src::Mcp(s) => s.approve = "auto".into(),
                                Src::Api(p) => p.approve = "auto".into(),
                                Src::Skills => {}
                            }
                        }
                        run_src(app, db, mcp, n, &src, &tname, args.clone()).await
                    }
                }
                None => Err("Такого инструмента нет".to_string()),
            }
        };
        if tname == "connect_app" && result.is_ok() {
            (ext, skills) = collect_tools(db, mcp, &|t| lg("status", t)).await?;
            system = mk_system(&ext, &skills)?;
        }
        let body: String = result.unwrap_or_else(|e| format!("Ошибка: {e}")).chars().take(6000).collect();
        lg("result", &body.chars().take(1500).collect::<String>());
        if let Ok(g) = AGENT.plan.lock() {
            let _ = app.emit("agent", json!({ "run_id": run_id, "kind": "plan", "text": serde_json::to_string(&*g).unwrap_or_default() }));
        }
        history.push(json!({ "role": "assistant", "content": out }));
        history.push(json!({ "role": "user", "content": format!("[Результат {sname}/{tname}]\n{body}") }));
        let imgs = mcp::take_images();
        if !imgs.is_empty() {
            lg("status", &format!("Модели передано изображений: {}", imgs.len()));
            if cloud::with_images(&mut history, &imgs, false).is_ok() {
                cloud::trim_images(&mut history, 4);
            }
        }
    }
}

static BENCH_STOP: AtomicBool = AtomicBool::new(false);

#[derive(serde::Serialize)]
struct BenchTarget {
    id: String,
    label: String,
    kind: &'static str,
    note: String,
}

/// What can be tested right now: installed local models and enabled providers with data-sending consent.
#[tauri::command]
fn bench_targets(app: AppHandle, db: State<Db>) -> Res<Vec<BenchTarget>> {
    let mut v: Vec<BenchTarget> = installed_ids(&data_dir(&app)?)
        .into_iter()
        .map(|m| BenchTarget { id: format!("local:{}", m.id), label: m.name.to_string(), kind: "local", note: "на этом ПК, бесплатно".into() })
        .collect();
    let c = conn(&db)?;
    for p in providers::list(&c).map_err(err)? {
        let note = match usable(&c, &p) {
            Ok(()) => format!("облако, {}: тест отправит провайдеру ~{} фиксированных коротких заданий (за ваш счёт)", p.name, benchmark::tasks().len()),
            Err(e) => format!("недоступно: {e}"),
        };
        v.push(BenchTarget { id: format!("cloud:{}", p.id), label: format!("{} · {}", p.name, p.model), kind: "cloud", note });
    }
    Ok(v)
}

#[tauri::command]
fn bench_history(db: State<Db>) -> Res<(Vec<benchmark::Summary>, Vec<benchmark::Rec>)> {
    let h = benchmark::history(&*conn(&db)?).map_err(err)?;
    let r = benchmark::recommend(&h);
    Ok((h, r))
}

#[tauri::command]
fn bench_clear(db: State<Db>) -> Res<()> {
    benchmark::clear(&*conn(&db)?).map_err(err)
}

#[tauri::command]
fn bench_stop() {
    BENCH_STOP.store(true, SeqCst);
}

/// Runs the fixed task set on each chosen model, one after another, under the same conditions
/// (temperature 0, 300 tokens at most). Started only by the user. The model that was running is restored at the end.
#[tauri::command]
async fn bench_run(app: AppHandle, db: State<'_, Db>, srv: State<'_, runtime::Server>, targets: Vec<String>) -> Res<()> {
    BENCH_STOP.store(false, SeqCst);
    let say = |t: &str| {
        let _ = app.emit("bench-progress", json!({ "text": t }));
    };
    let tasks = benchmark::tasks();
    let run_id = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(err)?.as_secs() as i64;
    let before = srv.model_id.lock().map_err(err)?.clone();
    let was_alive = srv.alive();
    for (ti, t) in targets.iter().enumerate() {
        if BENCH_STOP.load(SeqCst) {
            break;
        }
        let (kind, id) = t.split_once(':').ok_or("Неверная цель теста")?;
        let (backend, label, need_gb, provider) = if kind == "local" {
            let m = models::find(id).ok_or("Модель не найдена")?;
            if srv.model_id.lock().map_err(err)?.as_str() != id || !srv.alive() {
                say(&format!("[{}/{}] Запускаю {}…", ti + 1, targets.len(), m.name));
                launch(&app, &db, &srv, id).await?;
            }
            (cloud::Backend::Local(srv.port.load(SeqCst)), m.name.to_string(), Some(m.ram_gb as f64), None)
        } else {
            let p = {
                let c = conn(&db)?;
                let p = providers::get(&c, id.parse().map_err(err)?).map_err(err)?;
                usable(&c, &p)?;
                p
            };
            (cloud::Backend::Cloud(p.clone(), secrets::get(p.id)), format!("{} · {}", p.name, p.model), None, Some(p))
        };
        for (i, task) in tasks.iter().enumerate() {
            if BENCH_STOP.load(SeqCst) {
                break;
            }
            say(&format!("[{}/{}] {label}: задание {} из {}", ti + 1, targets.len(), i + 1, tasks.len()));
            let o = cloud::Opts { system: None, max_tokens: Some(300), temperature: 0.0 };
            let history = vec![json!({ "role": "user", "content": task.prompt })];
            let timing = Mutex::new((0i64, None::<std::time::Instant>, None::<std::time::Instant>));
            let start = std::time::Instant::now();
            let (out, fail) = backend
                .stream(&history, &o, &BENCH_STOP, |_| {
                    if let Ok(mut g) = timing.lock() {
                        let now = std::time::Instant::now();
                        g.0 += 1;
                        g.1.get_or_insert(now);
                        g.2 = Some(now);
                    }
                })
                .await;
            let total_ms = start.elapsed().as_millis() as i64;
            let (n, first, last) = timing.lock().map(|g| *g).unwrap_or_default();
            // Short answers say nothing about speed: tokens per second only from streams of 8+ tokens.
            let tps = match (first, last) {
                (Some(a), Some(b)) if n >= 8 && b.duration_since(a).as_secs_f64() > 0.2 => Some((n - 1) as f64 / b.duration_since(a).as_secs_f64()),
                _ => None,
            };
            let tin = providers::est_tokens(task.prompt);
            let tout = providers::est_tokens(&out);
            let cost = provider.as_ref().map_or(0.0, |p| (tin as f64 * p.price_in + tout as f64 * p.price_out) / 1e6);
            let row = benchmark::Row {
                run_id,
                ts: run_id,
                kind: kind.to_string(),
                target: t.clone(),
                label: label.clone(),
                need_gb,
                category: task.category.to_string(),
                task: task.id.to_string(),
                passed: fail.is_none() && benchmark::grade(task, &out),
                ttft_ms: first.map(|f| f.duration_since(start).as_millis() as i64),
                total_ms,
                tokens: n,
                tps,
                cost,
                ram_mb: (kind == "local").then(hw::used_ram_mb),
                error: fail.clone(),
            };
            {
                let c = conn(&db)?;
                benchmark::add(&c, &row).map_err(err)?;
                if let Some(p) = &provider {
                    let _ = providers::add_usage(&c, p, tin, tout);
                }
            }
            if fail.is_some() {
                break; // a broken key or a dead server will not fix itself on the next task
            }
        }
    }
    if !before.is_empty() && was_alive && srv.model_id.lock().map_err(err)?.as_str() != before {
        say("Возвращаю прежнюю модель…");
        launch(&app, &db, &srv, &before).await?;
    }
    say(if BENCH_STOP.load(SeqCst) { "Остановлено" } else { "Готово" });
    Ok(())
}

/// Tools of enabled MCP servers, skills and OpenAPI plugins, as (source name, source, tool description); and the enabled skills.
async fn collect_tools(db: &Db, mcp: &mcp::Mcp, status: &impl Fn(&str)) -> Res<(Vec<(String, Src, Value)>, Vec<plugins::Plugin>)> {
    let mut tools: Vec<(String, Src, Value)> = vec![];
    let (servers, pls): (Vec<mcp::Server>, Vec<plugins::Plugin>) = {
        let c = conn(db)?;
        let servers = if db::get(&c, "mcp_in_chat").as_deref() == Some("0") { vec![] } else { mcp::list(&c).map_err(err)?.into_iter().filter(|s| s.enabled).collect() };
        (servers, plugins::list(&c).map_err(err)?.into_iter().filter(|p| p.enabled).collect())
    };
    for s in servers {
        match mcp.client(&s).await {
            Ok(c) => tools.extend(c.tools.iter().map(|t| (s.name.clone(), Src::Mcp(s.clone()), t.clone()))),
            Err(e) => {
                mcp.drop_client(s.id);
                status(&format!("Сервер MCP «{}» недоступен: {e}", s.name));
            }
        }
    }
    let skills: Vec<plugins::Plugin> = pls.iter().filter(|p| p.kind == "skill").cloned().collect();
    if !skills.is_empty() {
        tools.push(("skills".into(), Src::Skills, json!({ "name": "load_skill", "description": "Загружает инструкции навыка по имени", "inputSchema": { "type": "object", "properties": { "name": {} }, "required": ["name"] } })));
    }
    for p in pls.iter().filter(|p| p.kind == "openapi") {
        tools.extend(plugins::tools(p).into_iter().map(|t| (p.name.clone(), Src::Api(p.clone()), t)));
    }
    Ok((tools, skills))
}

#[tauri::command]
async fn chat_send(app: AppHandle, db: State<'_, Db>, srv: State<'_, runtime::Server>, mcp: State<'_, mcp::Mcp>, chat_id: i64, text: String, image: Option<String>) -> Res<()> {
    if image.as_ref().is_some_and(|i| i.len() > 8_000_000) {
        return Err("Изображение слишком большое (максимум около 5 МБ)".into());
    }
    resource::touch();
    let status = |s: &str| {
        let _ = app.emit("chat-status", json!({ "chat_id": chat_id, "text": s }));
    };
    // Checks first, so a refused send leaves no stray message behind.
    let (opts, cloud_p) = {
        let c = conn(&db)?;
        let o = chat::options_of(&c, chat_id).map_err(err)?;
        let p = match o.provider_id {
            Some(pid) => {
                let p = providers::get(&c, pid).map_err(err)?;
                usable(&c, &p)?;
                Some(p)
            }
            // Auto Select may hand a hard request to the cloud provider chosen in Settings.
            None if o.auto_model && models::is_hard(&text) => db::get(&c, "auto_cloud")
                .and_then(|v| v.parse::<i64>().ok())
                .and_then(|pid| providers::get(&c, pid).ok())
                .filter(|p| usable(&c, p).is_ok()),
            None => None,
        };
        (o, p)
    };
    // a picture goes to a cloud model with checked vision, otherwise to an installed local picture model
    let cloud_sees = cloud_p.as_ref().is_some_and(|p| matches!(p.kind.as_str(), "openai" | "anthropic") && p.vision == Some(true));
    let local_vision = if image.is_some() && !cloud_sees {
        if cloud_p.is_some() {
            return Err("У выбранного облачного провайдера нет проверенной поддержки изображений (Провайдеры API → «Проверить vision и tools»). Выберите другую модель или установите локальную Qwen2.5-VL.".into());
        }
        Some(installed_ids(&data_dir(&app)?).into_iter().find(|m| m.sees()).ok_or("Для картинок нужна модель, которая их видит: установите «Qwen2.5-VL 3B» в разделе «Модели» или выберите облачную модель с проверенным vision.")?)
    } else {
        None
    };
    let (backend, label) = match &cloud_p {
        Some(p) => {
            if opts.provider_id.is_none() {
                status(&format!("Auto Select: сложный запрос уходит в облако ({})", p.name));
            }
            (cloud::Backend::Cloud(p.clone(), secrets::get(p.id)), format!("{} · {}", p.name, p.model))
        }
        None => {
            if let Some(vm) = local_vision {
                if !(srv.alive() && srv.model_id.lock().map_err(err)?.as_str() == vm.id) {
                    status(&format!("Для картинки запускаю {}, это может занять несколько минут…", vm.name));
                    launch(&app, &db, &srv, vm.id).await?;
                }
            } else if opts.auto_model {
                // Local routing: nothing leaves the PC.
                let installed = installed_ids(&data_dir(&app)?);
                let ram = tokio::task::spawn_blocking(hw::total_ram_gb).await.map_err(err)?;
                let (m, why) = models::route(&installed, &text, ram, |id| speed_of(&db, id)).ok_or("Нет установленных моделей")?;
                let same = srv.alive() && srv.model_id.lock().map_err(err)?.as_str() == m.id;
                if same {
                    status(&format!("Auto Select: {} ({why})", m.name));
                } else {
                    status(&format!("Auto Select: {} ({why}). Переключаю модель, это займёт до минуты…", m.name));
                    launch(&app, &db, &srv, m.id).await?;
                }
            }
            if srv.port.load(SeqCst) == 0 {
                // unloaded after idle time: start the active model again
                let id = db::get(&*conn(&db)?, "active_model").ok_or("Модель не запущена")?;
                status("Загружаю модель после простоя…");
                launch(&app, &db, &srv, &id).await?;
            }
            let port = srv.port.load(SeqCst);
            (cloud::Backend::Local(port), srv.model.lock().map_err(err)?.clone())
        }
    };
    let history: Vec<Value> = {
        let c = conn(&db)?;
        let shown = if image.is_some() { format!("🖼 [изображение приложено] {text}") } else { text.clone() };
        chat::add(&c, chat_id, "user", &shown, None).map_err(err)?;
        chat::auto_title(&c, chat_id, &text).map_err(err)?;
        // 60% of the context for the dialog, the rest for system text, tools and the answer
        chat::window(&c, chat_id, ctx_size(&c, cloud_p.is_some()) * 6 / 10).map_err(err)?.0
    }
    .into_iter()
    .map(|(role, content)| json!({ "role": role, "content": content }))
    .collect();
    let mut history = history;
    if let Some(img) = &image {
        cloud::with_image(&mut history, img, cloud_p.as_ref().is_some_and(|p| p.kind == "anthropic"))?;
    }

    let (len_sys, max_tokens) = match opts.length.as_str() {
        "short" => (Some("Отвечай кратко: 1-3 предложения."), Some(300)),
        "detailed" => (Some("Отвечай подробно, с пояснениями и примерами."), Some(2048)),
        "max" => (Some("Дай максимально подробный структурированный ответ с примерами и выводами."), Some(3000)),
        _ => (None, None),
    };
    srv.stop_flag.store(false, SeqCst);

    // Tools of enabled MCP servers, skills and OpenAPI plugins are offered to any model as a text protocol
    // (a ```tool block); the user approves each call.
    let persona = {
        let c = conn(&db)?;
        chat::persona_of(&c, chat_id).map_err(err)?.and_then(|id| plugins::get(&c, id).ok()).filter(|p| p.kind == "gpt" && p.enabled).map(|p| p.body)
    };
    let (tools, skills) = collect_tools(&db, &mcp, &status).await?;
    let project_ctx = {
        let c = conn(&db)?;
        chat::project_of(&c, chat_id).map_err(err)?.map(|p| projects::context(&c, p)).filter(|t| !t.is_empty())
    };
    // long-term memory (only if switched on) and fragments of the project's documents (only if switched on)
    let (mem_ctx, rag_project) = {
        let c = conn(&db)?;
        let rag = if db::get(&c, "rag_in_chat").as_deref() == Some("1") { Some(chat::project_of(&c, chat_id).map_err(err)?) } else { None };
        (memory::context(&c), rag)
    };
    let hits = match rag_project {
        Some(p) => search_smart(&app, &text, p, 4).await.unwrap_or_default(),
        None => vec![],
    };
    let rag_ctx = (!hits.is_empty()).then(|| {
        let mut t = String::from("Фрагменты из документов пользователя. Отвечай по ним и указывай номер источника в квадратных скобках, например [1]. Если в них нет ответа, так и скажи.\n");
        for (i, h) in hits.iter().enumerate() {
            t.push_str(&format!("[{}] {} (фрагмент {}):\n{}\n", i + 1, h.name, h.n, h.text.chars().take(900).collect::<String>()));
        }
        t
    });
    let mut parts: Vec<String> = persona.into_iter().chain(project_ctx).chain((!mem_ctx.is_empty()).then_some(mem_ctx)).chain(rag_ctx).collect();
    parts.extend(len_sys.map(str::to_string));
    if !skills.is_empty() {
        parts.push(plugins::skill_prompt(&skills));
    }
    if !tools.is_empty() {
        let list: Vec<(String, Value)> = tools.iter().map(|(n, _, t)| (n.clone(), t.clone())).collect();
        parts.push(mcp::tool_prompt(&list));
    }
    let sys_text: Option<String> = (!parts.is_empty()).then(|| parts.join("\n\n"));

    let mut history = history;
    let mut failure = None;
    for round in 0..4 {
        // (token count, first token time, last token time)
        let timing = Mutex::new((0u32, None::<std::time::Instant>, None::<std::time::Instant>));
        let (mut out, fail) = orchestrate(&backend, &history, opts.effort, sys_text.as_deref(), max_tokens, &srv.stop_flag, &status, |t| {
            if let Ok(mut g) = timing.lock() {
                let now = std::time::Instant::now();
                g.0 += 1;
                g.1.get_or_insert(now);
                g.2 = Some(now);
            }
            let _ = app.emit("chat-token", json!({ "chat_id": chat_id, "token": t }));
        })
        .await;
        out.truncate(mcp::cut_after_call(&out).len());
        let call = if failure.is_none() && round < 3 && !srv.stop_flag.load(SeqCst) { mcp::parse_tool_call(&out) } else { None };
        // the sources go under the final answer
        if call.is_none() && !hits.is_empty() && !out.is_empty() && failure.is_none() {
            let src: String = hits.iter().enumerate().map(|(i, h)| format!("\n[{}] {}, фрагмент {}", i + 1, h.name, h.n)).collect();
            let tail = format!("\n\nИсточники:{src}");
            let _ = app.emit("chat-token", json!({ "chat_id": chat_id, "token": tail }));
            out.push_str(&tail);
        }
        {
            let c = conn(&db)?;
            if !out.is_empty() {
                chat::add(&c, chat_id, "assistant", &out, Some(&label)).map_err(err)?;
            }
            match &cloud_p {
                Some(p) => {
                    let tin: i64 = history.iter().map(|m| providers::est_tokens(m["content"].as_str().unwrap_or(""))).sum();
                    let _ = providers::add_usage(&c, p, tin, providers::est_tokens(&out));
                }
                // Measured speed feeds Auto Select and the Models window. Streams of a few tokens are too noisy.
                None => {
                    let (n, first, last) = timing.lock().map(|g| *g).unwrap_or_default();
                    if let (Some(a), Some(b), 8..) = (first, last, n) {
                        let dt = b.duration_since(a).as_secs_f64();
                        let id = srv.model_id.lock().map(|g| g.clone()).unwrap_or_default();
                        if dt > 0.3 && !id.is_empty() {
                            let tps = (n - 1) as f64 / dt;
                            let key = format!("speed_{id}");
                            let avg = db::get(&c, &key).and_then(|v| v.parse::<f64>().ok()).map_or(tps, |o| (o + tps) / 2.0);
                            let _ = db::set(&c, &key, &format!("{avg:.1}"));
                        }
                    }
                }
            }
        }
        failure = fail;
        let Some((sname, tname, args)) = call else { break };
        let result = match tools.iter().find(|(n, _, t)| *n == sname && t["name"] == tname) {
            Some((n, src, t)) => {
                // The adapter for small models: arguments are checked before the user is asked anything.
                let miss = plugins::missing_required(&t["inputSchema"], &args);
                if miss.is_empty() {
                    status(&format!("Инструмент {sname}/{tname}…"));
                    run_src(&app, &db, &mcp, n, src, &tname, args).await
                } else {
                    Err(format!("Не хватает параметров: {}. Повтори вызов с ними", miss.join(", ")))
                }
            }
            None => Err("Такого инструмента нет".to_string()),
        };
        let body: String = result.unwrap_or_else(|e| format!("Ошибка: {e}")).chars().take(4000).collect();
        let msg = format!("[Результат инструмента {sname}/{tname}]\n{body}");
        chat::add(&*conn(&db)?, chat_id, "user", &msg, None).map_err(err)?;
        history.push(json!({ "role": "assistant", "content": out }));
        history.push(json!({ "role": "user", "content": msg }));
        let _ = app.emit("chat-token", json!({ "chat_id": chat_id, "token": "\n\n" }));
    }
    let _ = app.emit("chat-done", json!({ "chat_id": chat_id }));
    if failure.is_none() {
        if let cloud::Backend::Local(port) = backend {
            ai_title(&app, chat_id, text, port);
        }
    }
    failure.map_or(Ok(()), Err)
}

/// Optional (setting `ai_titles`): the loaded local model names a new chat after its first answer.
/// It runs in the background and gives up silently; the short automatic title stays.
fn ai_title(app: &AppHandle, chat_id: i64, first: String, port: u16) {
    let db = app.state::<Db>();
    let sample = {
        let Ok(c) = conn(&db) else { return };
        if db::get(&c, "ai_titles").as_deref() != Some("1") {
            return;
        }
        let m = chat::messages(&c, chat_id).unwrap_or_default();
        let answer = m.iter().rev().find(|x| x.role == "assistant").map(|x| x.content.clone()).unwrap_or_default();
        if m.iter().filter(|x| x.role == "user").count() != 1 || answer.is_empty() {
            return;
        }
        format!("Вопрос: {}\nОтвет: {}", first.chars().take(400).collect::<String>(), answer.chars().take(400).collect::<String>())
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let body = json!({ "messages": [
            { "role": "system", "content": "Придумай название чата из 2-5 слов на языке вопроса. Ответь только названием, без кавычек и точки." },
            { "role": "user", "content": sample } ], "max_tokens": 20, "temperature": 0.3, "stream": false });
        let Ok(r) = runtime::local().post(format!("http://127.0.0.1:{port}/v1/chat/completions")).timeout(std::time::Duration::from_secs(90)).json(&body).send().await else { return };
        let Ok(v) = r.json::<Value>().await else { return };
        let title = chat::clean_title(v["choices"][0]["message"]["content"].as_str().unwrap_or(""));
        let db = app.state::<Db>();
        if conn(&db).ok().and_then(|c| chat::set_ai_title(&c, chat_id, &first, &title).ok()).unwrap_or(0) > 0 {
            let _ = app.emit("chat-title", json!({ "chat_id": chat_id }));
        }
    });
}

#[tauri::command]
fn ui_ready(app: tauri::AppHandle) {
    if !shell::hidden_start() {
        shell::show(&app);
    }
}

#[tauri::command]
fn autostart_get() -> bool {
    shell::autostart_get()
}

#[tauri::command]
fn autostart_set(on: bool) -> Result<(), String> {
    shell::autostart_set(on)
}

/// The `game://` page for the preview: files of the project folder, served as their own origin so that the game's inline scripts
/// are not blocked by the app's strict CSP (a srcdoc frame would inherit it).
const GAME_SHIM: &str = r#"<script>addEventListener("error",e=>parent.postMessage({pe:e.message+" (строка "+e.lineno+")"},"*"));try{localStorage.getItem("x")}catch(e){for(const k of["localStorage","sessionStorage"]){const m={};Object.defineProperty(window,k,{value:{getItem:x=>x in m?m[x]:null,setItem:(x,v)=>{m[x]=String(v)},removeItem:x=>{delete m[x]},clear:()=>{for(const x in m)delete m[x]},key:i=>Object.keys(m)[i]??null,get length(){return Object.keys(m).length}}})}}</script>"#;

fn game_file(root: &std::path::Path, uri_path: &str) -> Result<(Vec<u8>, &'static str), String> {
    let rel = uri_path.trim_start_matches('/').replace("%20", " ");
    let rel = if rel.is_empty() { "index.html" } else { rel.as_str() };
    let path = code::safe(root, rel)?;
    let mut data = std::fs::read(&path).map_err(|e| e.to_string())?;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let mime = match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "svg" => "image/svg+xml",
        "gif" => "image/gif",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    };
    if mime.starts_with("text/html") {
        let html = String::from_utf8_lossy(&data).to_string();
        let at = html.to_ascii_lowercase().find("<head").and_then(|i| html[i..].find('>').map(|j| i + j + 1)).unwrap_or(0);
        data = format!("{}{GAME_SHIM}{}", &html[..at], &html[at..]).into_bytes();
    }
    Ok((data, mime))
}

pub fn run() {
    tauri::Builder::default()
        .register_uri_scheme_protocol("game", |ctx, req| {
            let reply = |code: u16, mime: &str, body: Vec<u8>| tauri::http::Response::builder().status(code).header("Content-Type", mime).header("Cache-Control", "no-store").body(body).unwrap_or_default();
            let db = ctx.app_handle().state::<Db>();
            match code_root(&db).and_then(|r| game_file(&r, req.uri().path())) {
                Ok((body, mime)) => reply(200, mime, body),
                Err(e) => reply(404, "text/plain; charset=utf-8", e.into_bytes()),
            }
        })
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _, e| {
                    if e.state() == tauri_plugin_global_shortcut::ShortcutState::Pressed {
                        shell::show(app);
                    }
                })
                .build(),
        )
        .setup(|app| {
            {
                use tauri_plugin_global_shortcut::GlobalShortcutExt;
                // Ctrl+Alt+H brings the window back; a busy shortcut is not fatal.
                let _ = app.global_shortcut().register("ctrl+alt+h");
                let _ = shell::tray(app.handle());
                // If the interface never reports ready, show the window anyway.
                let h = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(8)).await;
                    if !shell::hidden_start() {
                        shell::show(&h);
                    }
                });
            }
            let dir = data_dir(app.handle())?;
            std::fs::create_dir_all(&dir)?;
            let path = dir.join("nexus.db");
            let connection = db::open(&path)?;
            app.manage(Db { conn: Mutex::new(connection), path: path.display().to_string() });
            app.manage(runtime::Server::default());
            app.manage(mcp::Mcp::default());
            app.manage(pty::Ptys::default());
            app.manage(embed::Embedder::default());
            // Unloads an idle model to free memory; the next message starts it again from the UI.
            let h = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    let (db, srv) = (h.state::<Db>(), h.state::<runtime::Server>());
                    let limit = resource::Mode::parse(conn(&db).ok().and_then(|c| db::get(&c, "perf_mode")).as_deref()).idle_limit();
                    if limit > 0 && srv.alive() && resource::idle_secs() > limit && !AGENT.running.load(SeqCst) {
                        srv.stop();
                        let _ = h.emit("chat-status", json!({ "chat_id": 0, "text": "Модель выгружена из памяти из-за простоя" }));
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            db_info, setup_info, status, install_model, start_model, chat_list, chat_create, chat_delete,
            chat_messages, chat_send, chat_stop, chat_set_options, catalog, activate_model, delete_model, download_pause, hw_notice_take, setting_get, setting_set, chat_rename, chat_search, chat_flag, msg_rate, open_link, chat_truncate, chat_context, code_open, code_current, code_tree, code_read, code_write, code_search, code_changes, code_change_diff, code_restore, code_git, code_shell, pty_open, pty_write, pty_resize, pty_close, ui_ready, autostart_get, autostart_set, doc_add, semantic_state, semantic_enable, resource_state, update_check, runtime_update, stt_status, stt_install, stt_transcribe, doc_list, doc_remove, doc_refresh, doc_search, doc_text, memory_list, memory_save, memory_delete, memory_clear, memory_enable, memory_export, chats_clear_all, chats_import, pc_log, pc_dirs_check, project_list, project_active, project_save, project_delete, project_open, project_tasks, project_task_add, project_task_set, project_task_delete, project_runs, agent_run, agent_stop, agent_pause, agent_note, agent_config, agent_state, agent_runs, agent_log, agent_undo, bench_targets, bench_history, bench_clear, bench_stop, bench_run, chat_export, provider_probe, mcp_list, mcp_save, mcp_delete, mcp_tools, mcp_answer, mcp_log, mcp_call, plugin_list, plugin_import, plugin_save, plugin_clear_key, plugin_delete, plugin_tools, chat_set_persona, mcp_prereq, mcp_login, mcp_logout, mcp_resources, mcp_read, mcp_prompts, mcp_prompt, external_get, external_set, provider_list,
            provider_save, provider_clear_key,
            provider_quick_add, game_new, agent_add_reference, provider_delete, provider_consent, provider_test
        ])
        .build(tauri::generate_context!())
        .expect("error while building Hive-ai")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                app.state::<runtime::Server>().stop();
            }
        });
}

#[cfg(test)]
mod portable_tests {
    #[test]
    fn portable_mode_needs_the_marker_file() {
        let d = std::env::temp_dir().join(format!("nexus-portable-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        assert!(super::portable_in(&d).is_none());
        std::fs::write(d.join("portable.txt"), "").unwrap();
        assert_eq!(super::portable_in(&d), Some(d.join("data")));
    }
}

#[cfg(test)]
mod game_tests {
    use super::*;

    #[test]
    fn game_page_is_served_with_shim_and_stays_inside_the_folder() {
        let d = std::env::temp_dir().join(format!("hive-game-{}", code::now()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("index.html"), "<!DOCTYPE html><html><head><title>x</title></head><body></body></html>").unwrap();
        std::fs::write(d.join("game.js"), "1").unwrap();
        let (body, mime) = game_file(&d, "/").unwrap();
        let t = String::from_utf8(body).unwrap();
        assert!(mime.starts_with("text/html") && t.starts_with("<!DOCTYPE html><html><head>") && t.contains("sessionStorage"));
        assert_eq!(game_file(&d, "/game.js").unwrap().1, "text/javascript; charset=utf-8");
        assert!(game_file(&d, "/../secret").is_err());
        assert!(game_file(&d, "/nope.js").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
