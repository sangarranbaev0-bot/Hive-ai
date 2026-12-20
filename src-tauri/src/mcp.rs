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

enum Conn {
    Stdio(AMutex<Stdio_>),
    Http { url: String, client: reqwest::Client, sid: Mutex<Option<String>> },
}

pub struct Client {
    conn: Conn,
    next: AtomicU64,
    pub tools: Vec<Value>,
}

fn rpc_result(v: &Value) -> Result<Value, String> {
    match v.get("error") {
        Some(e) => Err(e["message"].as_str().unwrap_or("ошибка сервера MCP").to_string()),
        None => Ok(v["result"].clone()),
    }
}

impl Client {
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
                Conn::Http { url, client, sid } => {
                    let mut rb = client.post(url).header("Accept", "application/json, text/event-stream").json(&msg);
                    if let Some(s) = sid.lock().map_err(|e| e.to_string())?.clone() {
                        rb = rb.header("Mcp-Session-Id", s);
                    }
                    let resp = rb.send().await.map_err(|e| e.to_string())?;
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
        let text = r["content"]
            .as_array()
            .map(|a| a.iter().map(|c| c["text"].as_str().map_or_else(|| format!("[{}]", c["type"].as_str().unwrap_or("данные")), str::to_string)).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default();
        if r["isError"] == json!(true) {
            return Err(text);
        }
        Ok(text)
    }
}

pub async fn connect(s: &Server) -> Result<Client, String> {
    let conn = if s.transport == "http" {
        let client = reqwest::Client::builder().user_agent("nexus-ai").connect_timeout(Duration::from_secs(15)).build().map_err(|e| e.to_string())?;
        Conn::Http { url: s.url.clone(), client, sid: Mutex::new(None) }
    } else {
        let mut cmd = Command::new(&s.command);
        cmd.args(&s.args).envs(&s.env).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let mut child = cmd.spawn().map_err(|e| format!("Не удалось запустить «{}»: {e}", s.command))?;
        let stdin = child.stdin.take().ok_or("нет stdin")?;
        let out = BufReader::new(child.stdout.take().ok_or("нет stdout")?);
        Conn::Stdio(AMutex::new(Stdio_ { _child: child, stdin, out }))
    };
    let mut c = Client { conn, next: AtomicU64::new(1), tools: vec![] };
    c.request(
        "initialize",
        json!({ "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "nexus-ai", "version": env!("CARGO_PKG_VERSION") } }),
        Duration::from_secs(30),
    )
    .await?;
    c.notify("notifications/initialized").await?;
    let t = c.request("tools/list", json!({}), Duration::from_secs(30)).await?;
    c.tools = t["tools"].as_array().cloned().unwrap_or_default();
    Ok(c)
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
    for (srv, t) in tools.iter().take(20) {
        let params: Vec<&str> = t["inputSchema"]["properties"].as_object().map(|o| o.keys().map(String::as_str).collect()).unwrap_or_default();
        let d: String = t["description"].as_str().unwrap_or("").chars().take(160).collect();
        s.push_str(&format!("- {srv}/{}: {d} (параметры: {})\n", t["name"].as_str().unwrap_or("?"), params.join(", ")));
    }
    s
}

/// Reads a ```tool {...}``` block from a model answer: (server, tool, args).
pub fn parse_tool_call(out: &str) -> Option<(String, String, Value)> {
    let a = out.find("```tool")? + 7;
    let body = &out[a..];
    let body = &body[..body.find("```").unwrap_or(body.len())];
    let v: Value = serde_json::from_str(body.trim()).ok()?;
    Some((v["server"].as_str()?.to_string(), v["tool"].as_str()?.to_string(), if v["args"].is_object() { v["args"].clone() } else { json!({}) }))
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
        Server { id: 1, name: "t".into(), transport: transport.into(), command: String::new(), args: vec![], env: HashMap::new(), url: String::new(), enabled: true, approve: "ask".into() }
    }

    #[tokio::test]
    async fn stdio_server_lists_and_calls_tools() {
        let dir = std::env::temp_dir().join(format!("nexus-mcp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("srv.py");
        std::fs::write(&script, PY).unwrap();
        let mut s = server("stdio");
        s.command = "python3".into();
        s.args = vec![script.to_string_lossy().into_owned()];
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
}
