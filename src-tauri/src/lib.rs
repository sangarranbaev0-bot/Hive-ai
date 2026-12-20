mod benchmark;
mod chat;
mod cloud;
mod code;
mod db;
mod hw;
mod mcp;
mod models;
mod plugins;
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
    models::CATALOG.iter().filter(|m| dir.join("models").join(m.file).exists()).collect()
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
    let (cpu_only, ctx) = {
        let c = conn(db)?;
        if hw::changed(&c, &hw::fingerprint(&h)) {
            let rec = models::find(models::recommend(&h.class)).map_or("", |m| m.name);
            let _ = db::set(&c, "hw_notice", &format!("Железо изменилось: профиль {} (класс {}). Рекомендуемая модель: {rec}.", hw::profile(&h.class), h.class));
        }
        (db::get(&c, "gpu_mode").as_deref() == Some("cpu"), ctx_size(&c, false) as u32)
    };
    let ngl = match (&h.gpu, cpu_only) {
        (Some(g), false) => g.vram_mb.map_or(99, |v| models::gpu_layers(m, v as f64 / 1024.0)),
        _ => 0,
    };
    let exe = runtime::exe(&dir.join("runtime"));
    if ngl > 0 && srv.start(&exe, &path, ngl, ctx).await.is_ok() {
    } else {
        srv.start(&exe, &path, 0, ctx).await?;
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

const SETTING_KEYS: &[&str] = &["default_effort", "default_length", "gpu_mode", "auto_cloud", "mcp_in_chat", "ctx_size"];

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

#[tauri::command]
fn chat_list(db: State<Db>, archived: Option<bool>) -> Res<Vec<chat::Chat>> {
    chat::list(&*conn(&db)?, archived.unwrap_or(false)).map_err(err)
}

#[tauri::command]
fn chat_flag(db: State<Db>, id: i64, flag: String, on: bool) -> Res<()> {
    chat::set_flag(&*conn(&db)?, id, &flag, on).map_err(err)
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

fn open_url(u: &str) {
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

static CODE_STOP: AtomicBool = AtomicBool::new(false);

#[tauri::command]
fn code_agent_stop() {
    CODE_STOP.store(true, SeqCst);
}

fn code_tools() -> Vec<(String, Value)> {
    let t = |name: &str, d: &str, params: &[&str]| {
        let props: serde_json::Map<String, Value> = params.iter().map(|p| (p.to_string(), json!({}))).collect();
        ("code".to_string(), json!({ "name": name, "description": d, "inputSchema": { "type": "object", "properties": props } }))
    };
    vec![
        t("list_files", "Список файлов и папок (path: папка относительно корня, пусто = корень)", &["path"]),
        t("read_file", "Прочитать файл", &["path"]),
        t("write_file", "Создать или полностью заменить файл (пользователь увидит diff и подтвердит)", &["path", "content"]),
        t("search", "Найти текст по всем файлам проекта", &["query"]),
        t("run_command", "Выполнить команду в корне проекта, например тесты (пользователь подтвердит)", &["command"]),
    ]
}

/// One tool call of the Coding Agent. Writes and commands need the user's approval; the diff is shown first.
async fn code_tool(app: &AppHandle, db: &Db, mcp: &mcp::Mcp, root: &std::path::Path, tool: &str, args: &Value) -> Result<String, String> {
    let s = |k: &str| args[k].as_str().unwrap_or("").to_string();
    match tool {
        "list_files" => Ok(code::tree(root, &s("path"))?.iter().map(|e| format!("{}{}", e.name, if e.dir { "/" } else { "" })).collect::<Vec<_>>().join("\n")),
        "read_file" => code::read(root, &s("path")).map(|t| t.chars().take(12_000).collect()),
        "search" => Ok(code::search(root, &s("query"))?.iter().take(40).map(|(f, n, t)| format!("{f}:{n}: {t}")).collect::<Vec<_>>().join("\n")),
        "write_file" => {
            let (path, content) = (s("path"), s("content"));
            let old = code::read(root, &path).unwrap_or_default();
            let d = code::diff(&old, &content);
            if d.is_empty() {
                return Ok("Файл уже содержит этот текст".into());
            }
            if !mcp.ask(app, "Coding Agent", "Изменить файл", &json!({ "path": path, "diff": d })).await {
                return Err("Изменение отклонено пользователем".into());
            }
            code::write(&*conn(db)?, root, &path, &content, "агент")?;
            Ok(format!("Файл {path} записан"))
        }
        "run_command" => {
            let cmd = s("command");
            if !mcp.ask(app, "Coding Agent", "Выполнить команду", &json!({ "command": cmd })).await {
                return Err("Команда отклонена пользователем".into());
            }
            code::shell(root, &cmd).await
        }
        _ => Err(format!("Нет инструмента {tool}")),
    }
}

/// The Coding Agent: studies the project, plans, edits files, runs tests and reports, with the model's text tool protocol.
/// At most 15 steps. Progress goes to the UI as `code-agent` events.
#[tauri::command]
async fn code_agent(app: AppHandle, db: State<'_, Db>, srv: State<'_, runtime::Server>, mcp: State<'_, mcp::Mcp>, task: String, provider_id: Option<i64>) -> Res<()> {
    CODE_STOP.store(false, SeqCst);
    let root = code_root(&db)?;
    let say = |kind: &str, text: &str| {
        let _ = app.emit("code-agent", json!({ "kind": kind, "text": text }));
    };
    let (backend, cloud_p) = match provider_id {
        Some(id) => {
            let c = conn(&db)?;
            let p = providers::get(&c, id).map_err(err)?;
            usable(&c, &p)?;
            (cloud::Backend::Cloud(p.clone(), secrets::get(p.id)), Some(p))
        }
        None => {
            if !srv.alive() {
                return Err("Модель не запущена".into());
            }
            (cloud::Backend::Local(srv.port.load(SeqCst)), None)
        }
    };
    let budget = ctx_size(&*conn(&db)?, cloud_p.is_some()) * 6 / 10;
    let tools = code_tools();
    let system = format!(
        "Ты Coding Agent. Работаешь в папке проекта пользователя, пути указывай относительно её корня. Порядок: изучи проект (list_files, read_file), коротко напиши план, вноси изменения через write_file (пиши файл целиком), запусти тесты через run_command, при ошибках исправь и повтори. Не выдумывай содержимое файлов: сначала прочитай. Когда закончишь, дай короткий отчёт без вызова инструментов.\n\n{}",
        mcp::tool_prompt(&tools)
    );
    let o = cloud::Opts { system: Some(system), max_tokens: Some(3000), temperature: 0.2 };
    let mut history = vec![json!({ "role": "user", "content": task })];
    for step in 0..15 {
        if CODE_STOP.load(SeqCst) {
            say("done", "Остановлено");
            return Ok(());
        }
        // the oldest steps drop out when the context is full (the task itself stays)
        while history.len() > 2 && history.iter().map(|m| providers::est_tokens(m["content"].as_str().unwrap_or(""))).sum::<i64>() > budget {
            history.remove(1);
        }
        say("status", &format!("Шаг {} из 15…", step + 1));
        let (out, fail) = backend.stream(&history, &o, &CODE_STOP, |_| {}).await;
        if let (Some(p), true) = (&cloud_p, !out.is_empty()) {
            let tin: i64 = history.iter().map(|m| providers::est_tokens(m["content"].as_str().unwrap_or(""))).sum();
            let _ = providers::add_usage(&*conn(&db)?, p, tin, providers::est_tokens(&out));
        }
        if let Some(e) = fail {
            say("error", &e);
            return Err(e);
        }
        say("say", &out);
        let Some((_, tool, args)) = mcp::parse_tool_call(&out) else {
            say("done", "Готово");
            return Ok(());
        };
        say("tool", &format!("{tool} {}", args.to_string().chars().take(200).collect::<String>()));
        let result = match code_tool(&app, &db, &mcp, &root, &tool, &args).await {
            Ok(r) => r,
            Err(e) => format!("Ошибка: {e}"),
        };
        say("result", &result.chars().take(1500).collect::<String>());
        history.push(json!({ "role": "assistant", "content": out }));
        history.push(json!({ "role": "user", "content": format!("Результат {tool}:\n{}", result.chars().take(6000).collect::<String>()) }));
    }
    say("done", "Достигнут предел в 15 шагов");
    Ok(())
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

#[tauri::command]
async fn chat_send(app: AppHandle, db: State<'_, Db>, srv: State<'_, runtime::Server>, mcp: State<'_, mcp::Mcp>, chat_id: i64, text: String) -> Res<()> {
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
    let (backend, label) = match &cloud_p {
        Some(p) => {
            if opts.provider_id.is_none() {
                status(&format!("Auto Select: сложный запрос уходит в облако ({})", p.name));
            }
            (cloud::Backend::Cloud(p.clone(), secrets::get(p.id)), format!("{} · {}", p.name, p.model))
        }
        None => {
            if opts.auto_model {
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
        // 60% of the context for the dialog, the rest for system text, tools and the answer
        chat::window(&c, chat_id, ctx_size(&c, cloud_p.is_some()) * 6 / 10).map_err(err)?.0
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

    // Tools of enabled MCP servers, skills and OpenAPI plugins are offered to any model as a text protocol
    // (a ```tool block); the user approves each call.
    let mut tools: Vec<(String, Src, Value)> = vec![];
    let (servers, pls, persona): (Vec<mcp::Server>, Vec<plugins::Plugin>, Option<String>) = {
        let c = conn(&db)?;
        let servers = if db::get(&c, "mcp_in_chat").as_deref() == Some("0") { vec![] } else { mcp::list(&c).map_err(err)?.into_iter().filter(|s| s.enabled).collect() };
        let pls: Vec<_> = plugins::list(&c).map_err(err)?.into_iter().filter(|p| p.enabled).collect();
        let persona = chat::persona_of(&c, chat_id).map_err(err)?.and_then(|id| plugins::get(&c, id).ok()).filter(|p| p.kind == "gpt" && p.enabled).map(|p| p.body);
        (servers, pls, persona)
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
    let mut parts: Vec<String> = persona.into_iter().collect();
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
        let (out, fail) = orchestrate(&backend, &history, opts.effort, sys_text.as_deref(), max_tokens, &srv.stop_flag, &status, |t| {
            if let Ok(mut g) = timing.lock() {
                let now = std::time::Instant::now();
                g.0 += 1;
                g.1.get_or_insert(now);
                g.2 = Some(now);
            }
            let _ = app.emit("chat-token", json!({ "chat_id": chat_id, "token": t }));
        })
        .await;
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
        let call = if failure.is_none() && round < 3 && !srv.stop_flag.load(SeqCst) { mcp::parse_tool_call(&out) } else { None };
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
            app.manage(mcp::Mcp::default());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            db_info, setup_info, status, install_model, start_model, chat_list, chat_create, chat_delete,
            chat_messages, chat_send, chat_stop, chat_set_options, catalog, activate_model, delete_model, download_pause, hw_notice_take, setting_get, setting_set, chat_rename, chat_search, chat_flag, chat_truncate, chat_context, code_open, code_current, code_tree, code_read, code_write, code_search, code_changes, code_change_diff, code_restore, code_git, code_shell, code_agent, code_agent_stop, bench_targets, bench_history, bench_clear, bench_stop, bench_run, chat_export, provider_probe, mcp_list, mcp_save, mcp_delete, mcp_tools, mcp_answer, mcp_log, mcp_call, plugin_list, plugin_import, plugin_save, plugin_clear_key, plugin_delete, plugin_tools, chat_set_persona, mcp_prereq, mcp_login, mcp_logout, mcp_resources, mcp_read, mcp_prompts, mcp_prompt, external_get, external_set, provider_list,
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
