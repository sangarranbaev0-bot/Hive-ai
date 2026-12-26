//! MCP host: JSON-RPC 2.0 to MCP servers over stdio (one JSON per line) or HTTP (POST, JSON or SSE reply).
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    process::Stdio,
    sync::{
        atomic::{AtomicU64, Ordering::SeqCst},
        Arc, Mutex,
    },
    time::Duration,
};
use tauri::{AppHandle, Emitter};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::{oneshot, Mutex as AMutex},
};

type R<T> = rusqlite::Result<T>;

#[derive(Serialize, Deserialize, Clone)]
pub struct Server {
    pub id: i64,
    pub name: String,
    /// "stdio" or "http"
    pub transport: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub url: String,
    pub enabled: bool,
    /// "ask" (confirm every call) or "auto"
    pub approve: String,
    /// HTTP servers: OAuth tokens are stored (filled by the command, not saved in the database)
    #[serde(default)]
    pub signed_in: bool,
}

const COLS: &str = "id, name, transport, command, args, env, url, enabled, approve";

fn row(r: &rusqlite::Row) -> R<Server> {
    let js = |s: String| s;
    Ok(Server {
        id: r.get(0)?,
        name: r.get(1)?,
        transport: r.get(2)?,
        command: r.get(3)?,
        args: serde_json::from_str(&js(r.get(4)?)).unwrap_or_default(),
        env: serde_json::from_str(&js(r.get(5)?)).unwrap_or_default(),
        url: r.get(6)?,
        enabled: r.get(7)?,
        approve: r.get(8)?,
        signed_in: false,
    })
}

pub fn list(c: &Connection) -> R<Vec<Server>> {
    let mut s = c.prepare(&format!("SELECT {COLS} FROM mcp_servers ORDER BY id"))?;
    let v = s.query_map([], row)?.collect();
    v
}

pub fn get(c: &Connection, id: i64) -> R<Server> {
    c.query_row(&format!("SELECT {COLS} FROM mcp_servers WHERE id = ?1"), [id], row)
}

pub fn save(c: &Connection, s: &Server) -> Result<i64, String> {
    let name = s.name.trim();
    if name.is_empty() || name.contains('/') {
        return Err("Укажите имя сервера без символа «/»".into());
    }
    match s.transport.as_str() {
        "stdio" if s.command.trim().is_empty() => return Err("Укажите команду запуска".into()),
        "http" if !(s.url.starts_with("https://") || s.url.starts_with("http://")) => return Err("URL должен начинаться с http:// или https://".into()),
        "stdio" | "http" => {}
        _ => return Err("Неизвестный тип подключения".into()),
    }
    if !["ask", "auto"].contains(&s.approve.as_str()) {
        return Err("Неизвестный режим разрешений".into());
    }
    let args = serde_json::to_string(&s.args).map_err(|e| e.to_string())?;
    let env = serde_json::to_string(&s.env).map_err(|e| e.to_string())?;
    if s.id > 0 {
        c.execute(
            "UPDATE mcp_servers SET name=?1, transport=?2, command=?3, args=?4, env=?5, url=?6, enabled=?7, approve=?8 WHERE id=?9",
            params![name, s.transport, s.command.trim(), args, env, s.url.trim(), s.enabled, s.approve, s.id],
        )
        .map_err(|e| e.to_string())?;
        Ok(s.id)
    } else {
        c.execute(
            "INSERT INTO mcp_servers(name, transport, command, args, env, url, enabled, approve) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![name, s.transport, s.command.trim(), args, env, s.url.trim(), s.enabled, s.approve],
        )
        .map_err(|_| "Сервер с таким именем уже есть".to_string())?;
        Ok(c.last_insert_rowid())
    }
}

pub fn delete(c: &Connection, id: i64) -> R<()> {
    c.execute("DELETE FROM mcp_servers WHERE id = ?1", [id]).map(|_| ())
}

#[derive(Serialize)]
pub struct LogRow {
    pub ts: i64,
    pub server: String,
    pub tool: String,
    pub args: String,
    pub approved: bool,
    pub ok: bool,
    pub result: String,
}

pub fn log_add(c: &Connection, server: &str, tool: &str, args: &Value, approved: bool, ok: bool, result: &str) {
    let short: String = result.chars().take(2000).collect();
    let _ = c.execute(
        "INSERT INTO mcp_log(server, tool, args, approved, ok, result) VALUES (?1,?2,?3,?4,?5,?6)",
        params![server, tool, args.to_string(), approved, ok, short],
    );
}

pub fn log_list(c: &Connection) -> R<Vec<LogRow>> {
    let mut s = c.prepare("SELECT ts, server, tool, args, approved, ok, result FROM mcp_log ORDER BY id DESC LIMIT 100")?;
    let v = s
        .query_map([], |r| Ok(LogRow { ts: r.get(0)?, server: r.get(1)?, tool: r.get(2)?, args: r.get(3)?, approved: r.get(4)?, ok: r.get(5)?, result: r.get(6)? }))?
        .collect();
    v
}

struct Stdio_ {
    _child: Child,
    stdin: ChildStdin,
    out: BufReader<ChildStdout>,
}

/// OAuth tokens of an HTTP server, kept in the credential store as JSON.
#[derive(Serialize, Deserialize, Clone)]
pub struct Tokens {
    pub access: String,
    pub refresh: Option<String>,
    /// unix seconds
    pub expires_at: i64,
    pub client_id: String,
    pub token_endpoint: String,
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn token_name(id: i64) -> String {
    format!("mcp-{id}")
}

pub fn load_tokens(id: i64) -> Option<Tokens> {
    serde_json::from_str(&crate::secrets::get_named(&token_name(id))?).ok()
}

pub fn forget_tokens(id: i64) {
    crate::secrets::delete_named(&token_name(id));
}

fn save_tokens(id: i64, t: &Tokens) {
    if let Ok(j) = serde_json::to_string(t) {
        let _ = crate::secrets::set_named(&token_name(id), &j);
    }
}

fn tokens_from(v: &Value, client_id: &str, endpoint: &str, old_refresh: Option<String>) -> Result<Tokens, String> {
    Ok(Tokens {
        access: v["access_token"].as_str().ok_or("В ответе сервера нет access_token")?.to_string(),
        refresh: v["refresh_token"].as_str().map(str::to_string).or(old_refresh),
        expires_at: now() + v["expires_in"].as_i64().unwrap_or(3600),
        client_id: client_id.to_string(),
        token_endpoint: endpoint.to_string(),
    })
}

enum Conn {
    Stdio(AMutex<Stdio_>),
    Http { id: i64, url: String, client: reqwest::Client, headers: HashMap<String, String>, sid: Mutex<Option<String>>, auth: Mutex<Option<Tokens>> },
}

pub struct Client {
    conn: Conn,
    next: AtomicU64,
    caps: Value,
    pub tools: Vec<Value>,
}

fn rpc_result(v: &Value) -> Result<Value, String> {
    match v.get("error") {
        Some(e) => Err(e["message"].as_str().unwrap_or("ошибка сервера MCP").to_string()),
        None => Ok(v["result"].clone()),
    }
}

/// Prefix of the error that tells the UI to show the "sign in" button.
pub const AUTH: &str = "AUTH:";

impl Client {
    async fn refresh(&self) -> Result<(), String> {
        let Conn::Http { id, client, auth, .. } = &self.conn else { return Ok(()) };
        let old = auth.lock().map_err(|e| e.to_string())?.clone().ok_or(format!("{AUTH} нужен вход"))?;
        let rt = old.refresh.clone().ok_or(format!("{AUTH} срок входа истёк, войдите снова"))?;
        let v: Value = client
            .post(&old.token_endpoint)
            .form(&[("grant_type", "refresh_token"), ("refresh_token", rt.as_str()), ("client_id", old.client_id.as_str())])
            .send()
            .await
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|_| format!("{AUTH} срок входа истёк, войдите снова"))?;
        let t = tokens_from(&v, &old.client_id, &old.token_endpoint, Some(rt)).map_err(|_| format!("{AUTH} срок входа истёк, войдите снова"))?;
        save_tokens(*id, &t);
        *auth.lock().map_err(|e| e.to_string())? = Some(t);
        Ok(())
    }

    async fn send(&self, msg: Value, want: Option<u64>, timeout: Duration) -> Result<Value, String> {
        let work = async {
            match &self.conn {
                Conn::Stdio(m) => {
                    let mut g = m.lock().await;
                    let line = format!("{msg}\n");
                    g.stdin.write_all(line.as_bytes()).await.map_err(|e| e.to_string())?;
                    g.stdin.flush().await.map_err(|e| e.to_string())?;
                    let Some(id) = want else { return Ok(Value::Null) };
                    loop {
                        let mut buf = String::new();
                        if g.out.read_line(&mut buf).await.map_err(|e| e.to_string())? == 0 {
                            return Err("Сервер MCP закрыл соединение".to_string());
                        }
                        // Anything that is not the reply (notifications, logs) is skipped.
                        if let Ok(v) = serde_json::from_str::<Value>(buf.trim()) {
                            if v["id"] == json!(id) && v.get("method").is_none() {
                                return rpc_result(&v);
                            }
                        }
                    }
                }
                Conn::Http { url, client, headers, sid, auth, .. } => {
                    // Up to two attempts: the second one follows a token refresh after HTTP 401.
                    let mut resp = None;
                    for attempt in 0..2 {
                        let expiring = auth.lock().map_err(|e| e.to_string())?.as_ref().is_some_and(|t| t.expires_at < now() + 30 && t.refresh.is_some());
                        if expiring {
                            self.refresh().await?;
                        }
                        let mut rb = client.post(url).header("Accept", "application/json, text/event-stream").json(&msg);
                        for (k, v) in headers {
                            rb = rb.header(k, v);
                        }
                        if let Some(t) = auth.lock().map_err(|e| e.to_string())?.as_ref() {
                            rb = rb.bearer_auth(&t.access);
                        }
                        if let Some(s) = sid.lock().map_err(|e| e.to_string())?.clone() {
                            rb = rb.header("Mcp-Session-Id", s);
                        }
                        let r = rb.send().await.map_err(|e| e.to_string())?;
                        if r.status().as_u16() == 401 {
                            if attempt == 0 && auth.lock().map_err(|e| e.to_string())?.is_some() {
                                self.refresh().await?;
                                continue;
                            }
                            return Err(format!("{AUTH} сервер требует вход"));
                        }
                        resp = Some(r);
                        break;
                    }
                    let resp = resp.ok_or("нет ответа")?;
                    if !resp.status().is_success() {
                        return Err(format!("HTTP {}", resp.status()));
                    }
                    if let Some(s) = resp.headers().get("mcp-session-id").and_then(|h| h.to_str().ok()) {
                        *sid.lock().map_err(|e| e.to_string())? = Some(s.to_string());
                    }
                    let Some(id) = want else { return Ok(Value::Null) };
                    let sse = resp.headers().get("content-type").and_then(|h| h.to_str().ok()).is_some_and(|t| t.contains("event-stream"));
                    let body = resp.text().await.map_err(|e| e.to_string())?;
                    let candidates: Vec<Value> = if sse {
                        body.lines().filter_map(|l| l.strip_prefix("data:")).filter_map(|d| serde_json::from_str(d.trim()).ok()).collect()
                    } else {
                        serde_json::from_str(&body).ok().into_iter().collect()
                    };
                    candidates.iter().find(|v| v["id"] == json!(id)).map_or_else(|| Err("Нет ответа сервера MCP".to_string()), rpc_result)
                }
            }
        };
        tokio::time::timeout(timeout, work).await.map_err(|_| "Сервер MCP не ответил вовремя".to_string())?
    }

    pub async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next.fetch_add(1, SeqCst);
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }), Some(id), timeout).await
    }

    async fn notify(&self, method: &str) -> Result<(), String> {
        self.send(json!({ "jsonrpc": "2.0", "method": method }), None, Duration::from_secs(10)).await.map(|_| ())
    }

    pub async fn call(&self, tool: &str, args: Value) -> Result<String, String> {
        let r = self.request("tools/call", json!({ "name": tool, "arguments": args }), Duration::from_secs(120)).await?;
        // pictures a tool returns (a viewport screenshot, say) go to the model, not into the text
        for b in r["content"].as_array().into_iter().flatten() {
            if let (Some(d), Some(mt)) = (b["data"].as_str(), b["mimeType"].as_str()) {
                if b["type"] == "image" {
                    push_image(format!("data:{mt};base64,{d}"));
                }
            }
        }
        let text = text_of(&r["content"]);
        if r["isError"] == json!(true) {
            return Err(text);
        }
        Ok(text)
    }

    /// Resources the server offers (empty when it does not support them).
    pub async fn resources(&self) -> Result<Vec<Value>, String> {
        if self.caps.get("resources").is_none() {
            return Ok(vec![]);
        }
        let r = self.request("resources/list", json!({}), Duration::from_secs(30)).await?;
        Ok(r["resources"].as_array().cloned().unwrap_or_default())
    }

    pub async fn read_resource(&self, uri: &str) -> Result<String, String> {
        let r = self.request("resources/read", json!({ "uri": uri }), Duration::from_secs(60)).await?;
        Ok(r["contents"]
            .as_array()
            .map(|a| a.iter().map(|c| c["text"].as_str().map_or_else(|| "[двоичные данные]".to_string(), str::to_string)).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default())
    }

    pub async fn prompts(&self) -> Result<Vec<Value>, String> {
        if self.caps.get("prompts").is_none() {
            return Ok(vec![]);
        }
        let r = self.request("prompts/list", json!({}), Duration::from_secs(30)).await?;
        Ok(r["prompts"].as_array().cloned().unwrap_or_default())
    }

    /// A prompt template filled with arguments, as plain text.
    pub async fn get_prompt(&self, name: &str, args: Value) -> Result<String, String> {
        let r = self.request("prompts/get", json!({ "name": name, "arguments": args }), Duration::from_secs(30)).await?;
        Ok(r["messages"]
            .as_array()
            .map(|a| a.iter().map(|m| text_of(&m["content"])).collect::<Vec<_>>().join("\n\n"))
            .unwrap_or_default())
    }
}

/// Text of an MCP content value: one block or a list of blocks.
static IMAGES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A picture for the model's next step (a data: URL). At most 4 wait at a time.
pub fn push_image(url: String) {
    if let Ok(mut g) = IMAGES.lock() {
        if g.len() < 4 {
            g.push(url);
        }
    }
}

pub fn take_images() -> Vec<String> {
    IMAGES.lock().map(|mut g| std::mem::take(&mut *g)).unwrap_or_default()
}

fn text_of(c: &Value) -> String {
    let one = |b: &Value| b["text"].as_str().map_or_else(|| if b["type"] == "image" { "[изображение передано модели]".to_string() } else { format!("[{}]", b["type"].as_str().unwrap_or("данные")) }, str::to_string);
    match c.as_array() {
        Some(a) => a.iter().map(one).collect::<Vec<_>>().join("\n"),
        None if c.is_object() => one(c),
        None => String::new(),
    }
}

/// Finds `cmd` in PATH the way Windows does, trying the PATHEXT extensions (`npx` is really `npx.cmd`).
pub fn resolve_in(cmd: &str, dirs: &[std::path::PathBuf], exts: &[String]) -> std::path::PathBuf {
    let p = std::path::Path::new(cmd);
    if p.components().count() > 1 {
        return p.to_path_buf();
    }
    for d in dirs {
        let plain = d.join(cmd);
        if p.extension().is_some() && plain.is_file() {
            return plain;
        }
        for e in exts {
            let f = d.join(format!("{cmd}{e}"));
            if f.is_file() {
                return f;
            }
        }
        if exts.is_empty() && plain.is_file() {
            return plain;
        }
    }
    p.to_path_buf()
}

pub fn resolve_command(cmd: &str) -> std::path::PathBuf {
    let dirs: Vec<_> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into()).split(';').filter(|e| !e.is_empty()).map(str::to_string).collect()
    } else {
        vec![]
    };
    resolve_in(cmd, &dirs, &exts)
}

/// Is the program needed by a server (npx, uvx, ...) installed?
pub fn command_exists(cmd: &str) -> bool {
    resolve_command(cmd).is_file()
}

pub async fn connect(s: &Server) -> Result<Client, String> {
    connect_with(s, if s.transport == "http" { load_tokens(s.id) } else { None }).await
}

pub async fn connect_with(s: &Server, tokens: Option<Tokens>) -> Result<Client, String> {
    let conn = if s.transport == "http" {
        let client = reqwest::Client::builder().user_agent("nexus-ai").connect_timeout(Duration::from_secs(15)).build().map_err(|e| e.to_string())?;
        // For HTTP servers the "environment" table holds extra request headers (for example an API key).
        Conn::Http { id: s.id, url: s.url.clone(), client, headers: s.env.clone(), sid: Mutex::new(None), auth: Mutex::new(tokens) }
    } else {
        let mut cmd = Command::new(resolve_command(&s.command));
        cmd.args(&s.args).envs(&s.env).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let mut child = cmd.spawn().map_err(|e| format!("Не удалось запустить «{}»: {e}", s.command))?;
        let stdin = child.stdin.take().ok_or("нет stdin")?;
        let out = BufReader::new(child.stdout.take().ok_or("нет stdout")?);
        Conn::Stdio(AMutex::new(Stdio_ { _child: child, stdin, out }))
    };
    let mut c = Client { conn, next: AtomicU64::new(1), caps: Value::Null, tools: vec![] };
    let init = c
        .request(
            "initialize",
            json!({ "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "nexus-ai", "version": env!("CARGO_PKG_VERSION") } }),
            // the first start of `uvx`/`npx` downloads the server, which does not fit into a minute on a slow PC
            Duration::from_secs(if s.transport == "stdio" { 180 } else { 60 }),
        )
        .await?;
    c.caps = init["capabilities"].clone();
    c.notify("notifications/initialized").await?;
    let t = c.request("tools/list", json!({}), Duration::from_secs(30)).await?;
    c.tools = t["tools"].as_array().cloned().unwrap_or_default();
    Ok(c)
}

fn b64(b: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

fn random_token() -> String {
    use rand::RngCore;
    let mut b = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut b);
    b64(&b)
}

async fn get_json(c: &reqwest::Client, url: &str) -> Option<Value> {
    let r = c.get(url).send().await.ok()?;
    if r.status().is_success() {
        r.json().await.ok()
    } else {
        None
    }
}

/// OAuth 2.1 sign-in for an HTTP server: discovery, dynamic client registration, PKCE, a browser round trip to a
/// loopback address, token exchange. `open` shows the sign-in page to the user. Returns the tokens.
pub async fn login(s: &Server, open: impl Fn(&str)) -> Result<Tokens, String> {
    let client = reqwest::Client::builder().user_agent("nexus-ai").timeout(Duration::from_secs(30)).build().map_err(|e| e.to_string())?;
    let origin = reqwest::Url::parse(&s.url).map_err(|e| e.to_string())?.origin().ascii_serialization();
    let auth_server = match get_json(&client, &format!("{origin}/.well-known/oauth-protected-resource")).await {
        Some(v) => v["authorization_servers"][0].as_str().unwrap_or(&origin).trim_end_matches('/').to_string(),
        None => origin.clone(),
    };
    let meta = match get_json(&client, &format!("{auth_server}/.well-known/oauth-authorization-server")).await {
        Some(m) => m,
        None => get_json(&client, &format!("{auth_server}/.well-known/openid-configuration")).await.ok_or("Не удалось найти настройки входа (OAuth) у сервера")?,
    };
    let field = |k: &str| meta[k].as_str().map(str::to_string).ok_or(format!("В настройках входа сервера нет {k}"));
    let (auth_ep, token_ep) = (field("authorization_endpoint")?, field("token_endpoint")?);
    let reg_ep = field("registration_endpoint").map_err(|_| "Сервер не поддерживает автоматическую регистрацию приложения. Используйте заголовок с ключом вместо входа".to_string())?;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.map_err(|e| e.to_string())?;
    let redirect = format!("http://127.0.0.1:{}/callback", listener.local_addr().map_err(|e| e.to_string())?.port());
    let reg: Value = client
        .post(&reg_ep)
        .json(&json!({ "client_name": "Hive-ai", "redirect_uris": [redirect], "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"], "token_endpoint_auth_method": "none" }))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|_| "Сервер отклонил регистрацию приложения".to_string())?;
    let client_id = reg["client_id"].as_str().ok_or("Сервер не выдал client_id")?.to_string();

    use sha2::{Digest, Sha256};
    let (verifier, state) = (random_token(), random_token());
    let challenge = b64(&Sha256::digest(verifier.as_bytes()));
    let url = reqwest::Url::parse_with_params(
        &auth_ep,
        [("response_type", "code"), ("client_id", &client_id), ("redirect_uri", &redirect), ("code_challenge", &challenge), ("code_challenge_method", "S256"), ("state", &state)],
    )
    .map_err(|e| e.to_string())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Недопустимый адрес входа".into());
    }
    open(url.as_str());

    let code = tokio::time::timeout(Duration::from_secs(300), async {
        loop {
            let (mut sock, _) = listener.accept().await.map_err(|e| e.to_string())?;
            let mut buf = vec![0u8; 8192];
            let n = tokio::io::AsyncReadExt::read(&mut sock, &mut buf).await.map_err(|e| e.to_string())?;
            let line = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or("").to_string();
            let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
            let q: HashMap<String, String> = reqwest::Url::parse(&format!("http://x{path}")).map(|u| u.query_pairs().into_owned().collect()).unwrap_or_default();
            let ok = path.starts_with("/callback") && q.get("state") == Some(&state) && q.contains_key("code");
            let page = if ok { "Вход выполнен. Эту вкладку можно закрыть и вернуться в Hive-ai." } else { "Вход не выполнен." };
            let _ = sock.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\nconnection: close\r\n\r\n<meta charset=utf-8><body style='font-family:sans-serif'>{page}").as_bytes()).await;
            if ok {
                return Ok::<String, String>(q["code"].clone());
            }
            if let Some(e) = q.get("error") {
                return Err(format!("Сервер отказал во входе: {e}"));
            }
        }
    })
    .await
    .map_err(|_| "Время на вход вышло (5 минут)".to_string())??;

    let v: Value = client
        .post(&token_ep)
        .form(&[("grant_type", "authorization_code"), ("code", code.as_str()), ("redirect_uri", redirect.as_str()), ("client_id", client_id.as_str()), ("code_verifier", verifier.as_str())])
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|_| "Не удалось получить токен".to_string())?;
    tokens_from(&v, &client_id, &token_ep, None)
}

/// Login, then keep the tokens in the credential store.
pub async fn login_and_store(s: &Server, open: impl Fn(&str)) -> Result<(), String> {
    let t = login(s, open).await?;
    crate::secrets::set_named(&token_name(s.id), &serde_json::to_string(&t).map_err(|e| e.to_string())?)
}

#[derive(Default)]
pub struct Mcp {
    clients: Mutex<HashMap<i64, Arc<Client>>>,
    pending: Mutex<HashMap<u64, oneshot::Sender<bool>>>,
    req: AtomicU64,
}

impl Mcp {
    /// Connected client for the server; connects on first use and keeps the process running.
    pub async fn client(&self, s: &Server) -> Result<Arc<Client>, String> {
        if let Some(c) = self.clients.lock().map_err(|e| e.to_string())?.get(&s.id) {
            return Ok(c.clone());
        }
        let c = Arc::new(connect(s).await?);
        self.clients.lock().map_err(|e| e.to_string())?.insert(s.id, c.clone());
        Ok(c)
    }

    /// Forgets the connection (also stops a stdio process); the next call reconnects.
    pub fn drop_client(&self, id: i64) {
        if let Ok(mut g) = self.clients.lock() {
            g.remove(&id);
        }
    }

    /// Asks the user in the UI; no answer within two minutes counts as "no".
    pub async fn ask(&self, app: &AppHandle, server: &str, tool: &str, args: &Value) -> bool {
        let id = self.req.fetch_add(1, SeqCst);
        let (tx, rx) = oneshot::channel();
        if let Ok(mut g) = self.pending.lock() {
            g.insert(id, tx);
        }
        let _ = app.emit("mcp-approve", json!({ "id": id, "server": server, "tool": tool, "args": args }));
        let r = tokio::time::timeout(Duration::from_secs(120), rx).await;
        if let Ok(mut g) = self.pending.lock() {
            g.remove(&id);
        }
        matches!(r, Ok(Ok(true)))
    }

    pub fn answer(&self, id: u64, allow: bool) {
        if let Some(tx) = self.pending.lock().ok().and_then(|mut g| g.remove(&id)) {
            let _ = tx.send(allow);
        }
    }
}

/// Tool list for the model: short lines so a small context is not eaten.
pub fn tool_prompt(tools: &[(String, Value)]) -> String {
    let mut s = String::from(
        "У тебя есть инструменты. Если нужен инструмент, ответь ТОЛЬКО блоком такого вида и жди результата:\n```tool\n{\"server\":\"имя сервера\",\"tool\":\"имя инструмента\",\"args\":{}}\n```\nЕсли инструмент не нужен, отвечай как обычно. Инструменты:\n",
    );
    for (srv, t) in tools.iter().take(40) {
        let params: Vec<&str> = t["inputSchema"]["properties"].as_object().map(|o| o.keys().map(String::as_str).collect()).unwrap_or_default();
        let d: String = t["description"].as_str().unwrap_or("").chars().take(160).collect();
        s.push_str(&format!("- {srv}/{}: {d} (параметры: {})\n", t["name"].as_str().unwrap_or("?"), params.join(", ")));
    }
    s
}

/// Small models go on after the call block and invent its result; everything after the call is cut off.
pub fn cut_after_call(out: &str) -> &str {
    let mut from = 0;
    while let Some(a) = out[from..].find("```").map(|i| from + i) {
        let Some(end) = out[a + 3..].find("```").map(|i| a + 3 + i + 3) else { break };
        if parse_tool_call(&out[a..end]).is_some() {
            return &out[..end];
        }
        from = end;
    }
    out
}

fn call_from(body: &str) -> Option<(String, String, Value)> {
    let v: Value = serde_json::from_str(body.trim()).ok()?;
    let tool = v["tool"].as_str()?;
    // small models write "server":"main","tool":"agent/blender_start": the prefix in the tool name wins
    let (server, tool) = match tool.split_once('/') {
        Some(split) => split,
        None => (v["server"].as_str()?, tool),
    };
    let args = ["args", "arguments", "parameters"].iter().map(|k| &v[*k]).find(|a| a.is_object()).cloned().unwrap_or_else(|| json!({}));
    Some((server.to_string(), tool.to_string(), args))
}

/// Reads a tool call from a model answer: (server, tool, args). Small models are sloppy, so this accepts a ```tool or
/// ```json block, a bare JSON object, "tool":"server/name", and "arguments"/"parameters" instead of "args".
pub fn parse_tool_call(out: &str) -> Option<(String, String, Value)> {
    for (i, seg) in out.split("```").enumerate() {
        if i % 2 == 1 {
            if let Some(r) = call_from(seg.split_once('\n').map_or(seg, |x| x.1)) {
                return Some(r);
            }
        }
    }
    let (a, b) = (out.find('{')?, out.rfind('}')?);
    out.get(a..=b).and_then(call_from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    const PY: &str = r#"
import sys, json
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m: continue
    if m["method"] == "initialize":
        r = {"protocolVersion": "2025-03-26", "capabilities": {}, "serverInfo": {"name": "t", "version": "1"}}
    elif m["method"] == "tools/list":
        print(json.dumps({"jsonrpc": "2.0", "method": "notifications/message", "params": {}}), flush=True)
        r = {"tools": [{"name": "echo", "description": "echo text", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}}]}
    elif m["method"] == "tools/call":
        a = m["params"]["arguments"]
        r = {"content": [{"type": "text", "text": "эхо: " + a.get("text", "")}], "isError": m["params"]["name"] == "bad"}
    else:
        r = {}
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
"#;

    fn server(transport: &str) -> Server {
        Server { id: 1, name: "t".into(), transport: transport.into(), command: String::new(), args: vec![], env: HashMap::new(), url: String::new(), enabled: true, approve: "ask".into(), signed_in: false }
    }

    #[test]
    fn tool_name_with_the_server_prefix_is_accepted() {
        let r = parse_tool_call("```tool\n{\"server\":\"blender\",\"tool\":\"blender/run\",\"args\":{\"a\":1}}\n```").unwrap();
        assert_eq!((r.0.as_str(), r.1.as_str(), r.2["a"].as_i64()), ("blender", "run", Some(1)));
        let r = parse_tool_call("{\"server\":\"main\",\"tool\":\"agent/blender_start\"}").unwrap();
        assert_eq!((r.0.as_str(), r.1.as_str()), ("agent", "blender_start"));
    }

    #[test]
    fn invented_result_after_a_call_is_cut() {
        let call = "План.\n```tool\n{\"server\":\"b\",\"tool\":\"shot\"}\n```";
        assert_eq!(cut_after_call(&format!("{call}\n\nСнимок сделан: две формы.")), call);
        let code = "```python\nprint(1)\n```\nготово";
        assert_eq!(cut_after_call(code), code);
    }

    #[tokio::test]
    async fn stdio_server_lists_and_calls_tools() {
        let dir = std::env::temp_dir().join(format!("nexus-mcp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("srv.py");
        std::fs::write(&script, PY).unwrap();
        let mut s = server("stdio");
        s.command = if cfg!(windows) { "python" } else { "python3" }.into();
        s.args = vec![script.to_string_lossy().into_owned()];
        // Windows Python would otherwise use the ANSI code page for stdin/stdout.
        s.env.insert("PYTHONIOENCODING".into(), "utf-8".into());
        let c = connect(&s).await.unwrap();
        assert_eq!(c.tools[0]["name"], "echo");
        assert_eq!(c.call("echo", json!({ "text": "привет" })).await.unwrap(), "эхо: привет");
        assert!(c.call("bad", json!({})).await.is_err(), "isError becomes Err");
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn http_server_json_and_sse() {
        std::env::set_var("NO_PROXY", "127.0.0.1");
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let mut buf = vec![0u8; 16384];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let id = req.split("\"id\":").nth(1).and_then(|r| r.split([',', '}']).next()).unwrap_or("0").trim().to_string();
                let (ctype, body) = if req.contains("\"initialize\"") {
                    ("application/json", format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{}}}}"#))
                } else if req.contains("tools/list") {
                    ("text/event-stream", format!("event: message\ndata: {{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"tools\":[{{\"name\":\"t1\"}}]}}}}\n\n"))
                } else {
                    ("application/json", String::new())
                };
                let head = format!("HTTP/1.1 200 OK\r\ncontent-type: {ctype}\r\nmcp-session-id: abc\r\nconnection: close\r\n\r\n");
                let _ = s.write_all(format!("{head}{body}").as_bytes()).await;
            }
        });
        let mut s = server("http");
        s.url = format!("http://127.0.0.1:{port}/mcp");
        let c = connect(&s).await.unwrap();
        assert_eq!(c.tools[0]["name"], "t1");
    }

    #[test]
    fn tool_blocks_and_validation() {
        let out = "Сейчас посмотрю.\n```tool\n{\"server\":\"fs\",\"tool\":\"read\",\"args\":{\"path\":\"a\"}}\n```";
        let (s, t, a) = parse_tool_call(out).unwrap();
        assert_eq!((s.as_str(), t.as_str(), a["path"].as_str()), ("fs", "read", Some("a")));
        assert!(parse_tool_call("обычный ответ").is_none());
        assert!(parse_tool_call("```tool\nне json\n```").is_none());
        let (s, t, a) = parse_tool_call("```json\n{\"tool\":\"fs/read\",\"arguments\":{\"path\":\"b\"}}\n```").unwrap();
        assert_eq!((s.as_str(), t.as_str(), a["path"].as_str()), ("fs", "read", Some("b")));
        let (s, t, _) = parse_tool_call("Вызываю: {\"server\":\"x\",\"tool\":\"y\"} вот").unwrap();
        assert_eq!((s.as_str(), t.as_str()), ("x", "y"));
        assert!(parse_tool_call("```python\nprint({\"a\": 1})\n```").is_none());
        let dir = std::env::temp_dir().join(format!("nexus-mcp2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = crate::db::open(&dir.join("t.db")).unwrap();
        let mut sv = server("stdio");
        sv.id = 0;
        assert!(save(&c, &sv).is_err());
        sv.command = "x".into();
        sv.name = "a/b".into();
        assert!(save(&c, &sv).is_err());
        sv.name = "ok".into();
        let id = save(&c, &sv).unwrap();
        assert!(save(&c, &sv).is_err(), "duplicate name");
        assert_eq!(get(&c, id).unwrap().name, "ok");
        log_add(&c, "ok", "t", &json!({}), true, true, "r");
        assert_eq!(log_list(&c).unwrap().len(), 1);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn resolves_cmd_files_like_windows() {
        let dir = std::env::temp_dir().join(format!("nexus-res-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("npx.cmd"), "").unwrap();
        let dirs = vec![dir.clone()];
        let exts = vec![".EXE".to_string(), ".cmd".to_string()];
        assert_eq!(resolve_in("npx", &dirs, &exts), dir.join("npx.cmd"));
        assert_eq!(resolve_in("nope", &dirs, &exts), std::path::PathBuf::from("nope"));
        std::fs::remove_dir_all(dir).ok();
    }

    /// Minimal HTTP router for the OAuth and MCP tests: (method, path, headers+body) -> (status, content-type, body).
    async fn router(handler: impl Fn(&str, &str, &str) -> (u16, &'static str, String) + Send + Sync + 'static) -> u16 {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let mut buf = vec![0u8; 16384];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let first = req.lines().next().unwrap_or("").to_string();
                let (method, path) = (first.split_whitespace().next().unwrap_or("").to_string(), first.split_whitespace().nth(1).unwrap_or("").to_string());
                let (st, ct, body) = handler(&method, &path, &req);
                let head = format!("HTTP/1.1 {st} X\r\ncontent-type: {ct}\r\nmcp-session-id: abc\r\nconnection: close\r\n\r\n");
                let _ = s.write_all(format!("{head}{body}").as_bytes()).await;
            }
        });
        port
    }

    #[tokio::test]
    async fn oauth_login_with_pkce_and_bearer_use() {
        std::env::set_var("NO_PROXY", "127.0.0.1");
        let seen = Arc::new(Mutex::new(String::new()));
        let seen2 = seen.clone();
        let port_cell = Arc::new(std::sync::OnceLock::<u16>::new());
        let pc = port_cell.clone();
        let port = router(move |m, p, req| {
            let base = format!("http://127.0.0.1:{}", pc.get().copied().unwrap_or(0));
            match (m, p) {
                ("GET", "/.well-known/oauth-protected-resource") => (200, "application/json", format!(r#"{{"authorization_servers":["{base}"]}}"#)),
                ("GET", "/.well-known/oauth-authorization-server") => (
                    200,
                    "application/json",
                    format!(r#"{{"authorization_endpoint":"{base}/authorize","token_endpoint":"{base}/token","registration_endpoint":"{base}/register"}}"#),
                ),
                ("POST", "/register") => (201, "application/json", r#"{"client_id":"cid"}"#.into()),
                ("POST", "/token") => {
                    *seen2.lock().unwrap() = req.to_string();
                    (200, "application/json", r#"{"access_token":"AT","refresh_token":"RT","expires_in":3600}"#.into())
                }
                ("POST", "/mcp") => {
                    if !req.to_lowercase().contains("authorization: bearer at") {
                        return (401, "text/plain", String::new());
                    }
                    let id = req.split("\"id\":").nth(1).and_then(|r| r.split([',', '}']).next()).unwrap_or("0").trim().to_string();
                    if req.contains("\"initialize\"") {
                        (200, "application/json", format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"capabilities":{{"resources":{{}},"prompts":{{}}}}}}}}"#))
                    } else if req.contains("tools/list") {
                        (200, "application/json", format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"tools":[]}}}}"#))
                    } else if req.contains("resources/list") {
                        (200, "application/json", format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"resources":[{{"uri":"file:///a","name":"a"}}]}}}}"#))
                    } else if req.contains("resources/read") {
                        (200, "application/json", format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"contents":[{{"uri":"file:///a","text":"содержимое"}}]}}}}"#))
                    } else if req.contains("prompts/list") {
                        (200, "application/json", format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"prompts":[{{"name":"p"}}]}}}}"#))
                    } else if req.contains("prompts/get") {
                        (200, "application/json", format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"messages":[{{"role":"user","content":{{"type":"text","text":"привет, мир"}}}}]}}}}"#))
                    } else {
                        (200, "application/json", String::new())
                    }
                }
                _ => (404, "text/plain", String::new()),
            }
        })
        .await;
        port_cell.set(port).unwrap();
        let mut s = server("http");
        s.url = format!("http://127.0.0.1:{port}/mcp");

        // Without a token the server answers 401 and the error asks the user to sign in.
        assert!(connect_with(&s, None).await.err().unwrap().starts_with(AUTH));

        // The "browser": opens the sign-in URL by calling the redirect address with a code.
        let challenge = Arc::new(Mutex::new(String::new()));
        let ch = challenge.clone();
        let t = login(&s, move |u| {
            let url = reqwest::Url::parse(u).unwrap();
            let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
            assert_eq!(q["code_challenge_method"], "S256");
            *ch.lock().unwrap() = q["code_challenge"].clone();
            let cb = format!("{}?code=thecode&state={}", q["redirect_uri"], q["state"]);
            tokio::spawn(async move {
                let _ = reqwest::Client::builder().no_proxy().build().unwrap().get(cb).send().await;
            });
        })
        .await
        .unwrap();
        assert_eq!((t.access.as_str(), t.refresh.as_deref(), t.client_id.as_str()), ("AT", Some("RT"), "cid"));
        let body = seen.lock().unwrap().clone();
        assert!(body.contains("code=thecode") && body.contains("grant_type=authorization_code"));
        let verifier = body.split("code_verifier=").nth(1).unwrap().split(['&', '\r', '\n']).next().unwrap().to_string();
        use sha2::{Digest, Sha256};
        assert_eq!(b64(&Sha256::digest(verifier.as_bytes())), *challenge.lock().unwrap(), "PKCE challenge matches the verifier");

        // With the token the connection works, and resources and prompts are readable.
        let c = connect_with(&s, Some(t)).await.unwrap();
        assert_eq!(c.resources().await.unwrap()[0]["name"], "a");
        assert_eq!(c.read_resource("file:///a").await.unwrap(), "содержимое");
        assert_eq!(c.prompts().await.unwrap()[0]["name"], "p");
        assert_eq!(c.get_prompt("p", json!({})).await.unwrap(), "привет, мир");
    }

    /// Real server from npm; needs Node and network, so it only runs on request: cargo test -- --ignored
    #[tokio::test]
    #[ignore]
    async fn real_filesystem_server() {
        let dir = std::env::temp_dir().join(format!("nexus-real-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "hello mcp").unwrap();
        let mut s = server("stdio");
        s.command = "npx".into();
        s.args = vec!["-y".into(), "@modelcontextprotocol/server-filesystem".into(), dir.to_string_lossy().into_owned()];
        let c = connect(&s).await.unwrap();
        assert!(c.tools.iter().any(|t| t["name"] == "read_text_file"));
        let r = c.call("read_text_file", json!({ "path": dir.join("a.txt").to_string_lossy() })).await.unwrap();
        assert!(r.contains("hello mcp"), "{r}");
        std::fs::remove_dir_all(dir).ok();
    }
}
