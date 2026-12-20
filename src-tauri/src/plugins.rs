//! Plugins: Claude Skills (SKILL.md), GPT personas (instructions) and OpenAPI actions (HTTP tools).
//! Skills and actions reach the model through the same tool loop as MCP servers (see lib.rs).
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::time::Duration;

type R<T> = rusqlite::Result<T>;

#[derive(Serialize, Deserialize, Clone)]
pub struct Plugin {
    pub id: i64,
    pub name: String,
    /// "skill", "gpt" or "openapi"
    pub kind: String,
    pub description: String,
    /// skill: the SKILL.md text; gpt: instructions; openapi: the spec as JSON
    #[serde(default)]
    pub body: String,
    pub enabled: bool,
    /// openapi: "ask" or "auto"
    pub approve: String,
    pub base_url: String,
    /// header that carries the key, e.g. Authorization or X-API-Key
    pub auth_header: String,
    pub auth_prefix: String,
    #[serde(default)]
    pub has_key: bool,
}

const COLS: &str = "id, name, kind, description, body, enabled, approve, base_url, auth_header, auth_prefix";

fn row(r: &rusqlite::Row) -> R<Plugin> {
    Ok(Plugin {
        id: r.get(0)?,
        name: r.get(1)?,
        kind: r.get(2)?,
        description: r.get(3)?,
        body: r.get(4)?,
        enabled: r.get(5)?,
        approve: r.get(6)?,
        base_url: r.get(7)?,
        auth_header: r.get(8)?,
        auth_prefix: r.get(9)?,
        has_key: false,
    })
}

pub fn list(c: &Connection) -> R<Vec<Plugin>> {
    let mut s = c.prepare(&format!("SELECT {COLS} FROM plugins ORDER BY kind, name"))?;
    let v = s.query_map([], row)?.collect();
    v
}

pub fn get(c: &Connection, id: i64) -> R<Plugin> {
    c.query_row(&format!("SELECT {COLS} FROM plugins WHERE id = ?1"), [id], row)
}

pub fn insert(c: &Connection, p: &Plugin) -> Result<i64, String> {
    c.execute(
        "INSERT INTO plugins(name, kind, description, body, enabled, approve, base_url, auth_header, auth_prefix) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![p.name, p.kind, p.description, p.body, p.enabled, p.approve, p.base_url, p.auth_header, p.auth_prefix],
    )
    .map_err(|_| format!("Плагин «{}» уже есть. Удалите старый и импортируйте снова", p.name))?;
    Ok(c.last_insert_rowid())
}

/// The editable part of a plugin: on/off, permissions, address and key header of an API.
pub fn update(c: &Connection, p: &Plugin) -> Result<(), String> {
    if !["ask", "auto"].contains(&p.approve.as_str()) {
        return Err("Неизвестный режим разрешений".into());
    }
    let url = p.base_url.trim().trim_end_matches('/');
    if p.kind == "openapi" && !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Адрес API должен начинаться с http:// или https://".into());
    }
    if p.auth_header.contains(['\n', '\r', ':', ' ']) {
        return Err("Недопустимое имя заголовка".into());
    }
    c.execute(
        "UPDATE plugins SET enabled=?1, approve=?2, base_url=?3, auth_header=?4, auth_prefix=?5 WHERE id=?6",
        params![p.enabled, p.approve, url, p.auth_header.trim(), p.auth_prefix, p.id],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

pub fn delete(c: &Connection, id: i64) -> R<()> {
    c.execute("DELETE FROM plugins WHERE id = ?1", [id]).map(|_| ())
}

pub fn key_name(id: i64) -> String {
    format!("plugin-{id}")
}

// ---------- import ----------

fn slug(s: &str) -> String {
    let t: String = s.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    let t = t.split('-').filter(|x| !x.is_empty()).collect::<Vec<_>>().join("-");
    if t.is_empty() { "plugin".into() } else { t.chars().take(40).collect() }
}

/// getPet -> get_pet
fn snake(s: &str) -> String {
    let mut o = String::new();
    let mut prev_lower = false;
    for c in s.chars() {
        if c.is_uppercase() && prev_lower {
            o.push('_');
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
        o.push(c);
    }
    o
}

fn blank(name: String, kind: &str, description: String, body: String) -> Plugin {
    Plugin { id: 0, name, kind: kind.into(), description: description.chars().take(300).collect(), body, enabled: true, approve: "ask".into(), base_url: String::new(), auth_header: String::new(), auth_prefix: String::new(), has_key: false }
}

/// `name` and `description` from the YAML front matter of a SKILL.md.
fn front_matter(text: &str) -> Option<(String, String)> {
    let rest = text.trim_start().strip_prefix("---")?;
    let end = rest.find("\n---")?;
    let (mut name, mut desc, mut key) = (String::new(), String::new(), "");
    for line in rest[..end].lines() {
        if let Some(v) = line.strip_prefix("name:") {
            name = v.trim().trim_matches(['"', '\'']).to_string();
            key = "name";
        } else if let Some(v) = line.strip_prefix("description:") {
            let v = v.trim();
            desc = if v == ">" || v == "|" || v == ">-" || v == "|-" { String::new() } else { v.trim_matches(['"', '\'']).to_string() };
            key = "description";
        } else if line.starts_with(' ') && key == "description" {
            desc = format!("{desc} {}", line.trim()).trim().to_string();
        } else {
            key = "";
        }
    }
    (!name.is_empty()).then_some((name, desc))
}

fn skill_from(text: &str) -> Result<Plugin, String> {
    let (name, desc) = front_matter(text).ok_or("В SKILL.md нет name в заголовке (между строками ---)")?;
    Ok(blank(slug(&name), "skill", desc, text.to_string()))
}

fn parse_value(text: &str) -> Option<Value> {
    serde_json::from_str(text).ok().or_else(|| serde_yaml::from_str::<Value>(text).ok()).filter(Value::is_object)
}

fn security_of(spec: &Value) -> (String, String) {
    for (_, sc) in spec["components"]["securitySchemes"].as_object().into_iter().flatten() {
        if sc["type"] == "apiKey" && sc["in"] == "header" {
            return (sc["name"].as_str().unwrap_or("").to_string(), String::new());
        }
        if sc["type"] == "http" && sc["scheme"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("bearer")) {
            return ("Authorization".into(), "Bearer ".into());
        }
    }
    (String::new(), String::new())
}

fn openapi_from(spec: Value, source: Option<&str>, name: Option<&str>, desc: Option<&str>) -> Result<Plugin, String> {
    if spec.get("openapi").is_none() && spec.get("swagger").is_none() {
        return Err("Это не описание OpenAPI".into());
    }
    if operations(&spec).is_empty() {
        return Err("В описании API нет операций".into());
    }
    let title = name.map(str::to_string).or_else(|| spec["info"]["title"].as_str().map(str::to_string)).unwrap_or_else(|| "api".into());
    let description = desc.map(str::to_string).or_else(|| spec["info"]["description"].as_str().or(spec["info"]["summary"].as_str()).map(str::to_string)).unwrap_or_default();
    let server = spec["servers"][0]["url"].as_str().unwrap_or("");
    let base = match (reqwest::Url::parse(server), source.and_then(|s| reqwest::Url::parse(s).ok())) {
        (Ok(u), _) => u.to_string(),
        (Err(_), Some(src)) => src.join(server).map(|u| u.to_string()).unwrap_or_default(),
        _ => String::new(),
    };
    let (h, pfx) = security_of(&spec);
    let mut p = blank(slug(&title), "openapi", description, serde_json::to_string(&spec).map_err(|e| e.to_string())?);
    p.base_url = base.trim_end_matches('/').to_string();
    (p.auth_header, p.auth_prefix) = (h, pfx);
    Ok(p)
}

async fn fetch(url: &str) -> Result<String, String> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("Адрес должен начинаться с http:// или https://".into());
    }
    let r = reqwest::Client::builder().user_agent("nexus-ai").timeout(Duration::from_secs(30)).build().map_err(|e| e.to_string())?.get(url).send().await.map_err(|e| format!("Не удалось загрузить {url}: {e}"))?;
    if !r.status().is_success() {
        return Err(format!("Не удалось загрузить {url}: HTTP {}", r.status()));
    }
    r.text().await.map_err(|e| e.to_string())
}

/// Text for a path (folder with SKILL.md, .zip/.skill archive, any file), a URL, or the pasted text itself.
async fn load(source: &str) -> Result<(String, Option<String>), String> {
    let src = source.trim();
    if src.starts_with("http://") || src.starts_with("https://") {
        return Ok((fetch(src).await?, Some(src.to_string())));
    }
    let p = std::path::Path::new(src);
    if src.len() < 1024 && !src.contains('\n') && p.exists() {
        if p.is_dir() {
            return std::fs::read_to_string(p.join("SKILL.md")).map(|t| (t, None)).map_err(|_| "В папке нет файла SKILL.md".to_string());
        }
        let bytes = std::fs::read(p).map_err(|e| e.to_string())?;
        if bytes.starts_with(b"PK") {
            let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
            let mut best: Option<usize> = None;
            for i in 0..z.len() {
                let n = z.by_index(i).map_err(|e| e.to_string())?.name().map(|c| c.into_owned()).unwrap_or_default();
                if n.ends_with("SKILL.md") && best.map_or(true, |b| n.len() < z.name_for_index(b).and_then(|r| r.ok()).map_or(usize::MAX, |n| n.len())) {
                    best = Some(i);
                }
            }
            let mut f = z.by_index(best.ok_or("В архиве нет SKILL.md")?).map_err(|e| e.to_string())?;
            let mut t = String::new();
            std::io::Read::read_to_string(&mut f, &mut t).map_err(|e| e.to_string())?;
            return Ok((t, None));
        }
        return String::from_utf8(bytes).map(|t| (t, None)).map_err(|_| "Файл не текстовый".to_string());
    }
    Ok((src.to_string(), None))
}

/// Recognizes what was given and builds plugins (not saved yet). A GPT with actions yields the persona and one API plugin per action.
pub async fn prepare(source: &str) -> Result<Vec<Plugin>, String> {
    let (text, url) = load(source).await?;
    if text.trim_start().starts_with("---") {
        return skill_from(&text).map(|p| vec![p]);
    }
    let v = parse_value(&text).ok_or("Не удалось распознать: нужен SKILL.md, описание OpenAPI (JSON или YAML), манифест плагина или конфигурация GPT")?;
    if v.get("openapi").is_some() || v.get("swagger").is_some() {
        return openapi_from(v, url.as_deref(), None, None).map(|p| vec![p]);
    }
    // Old ChatGPT plugin manifest: points to the OpenAPI file.
    if let (Some(d), Some(api)) = (v["description_for_model"].as_str(), v["api"]["url"].as_str()) {
        let spec_url = match url.as_deref().and_then(|u| reqwest::Url::parse(u).ok()) {
            Some(b) => b.join(api).map(|u| u.to_string()).map_err(|e| e.to_string())?,
            None => api.to_string(),
        };
        let spec = parse_value(&fetch(&spec_url).await?).ok_or("Не удалось прочитать описание API из манифеста")?;
        let name = v["name_for_model"].as_str().or(v["name_for_human"].as_str());
        return openapi_from(spec, Some(&spec_url), name, Some(d)).map(|p| vec![p]);
    }
    if let Some(ins) = v["instructions"].as_str() {
        let name = slug(v["name"].as_str().ok_or("В конфигурации GPT нет name")?);
        let mut out = vec![blank(name.clone(), "gpt", v["description"].as_str().unwrap_or("").to_string(), ins.to_string())];
        for (i, a) in v["actions"].as_array().into_iter().flatten().enumerate() {
            let item = a.get("spec").or(a.get("openapi")).unwrap_or(a);
            let (spec, src) = match item.as_str() {
                Some(u) => (parse_value(&fetch(u).await?).ok_or("Не удалось прочитать описание действия")?, Some(u.to_string())),
                None => (item.clone(), None),
            };
            let mut p = openapi_from(spec, src.as_deref(), Some(&format!("{name}-actions-{}", i + 1)), None)?;
            p.description = format!("Действия GPT «{name}». {}", p.description);
            out.push(p);
        }
        return Ok(out);
    }
    Err("Не удалось определить тип: ожидается SKILL.md, OpenAPI, манифест плагина или GPT с полем instructions".into())
}

// ---------- OpenAPI operations ----------

pub struct Op {
    pub name: String,
    pub method: String,
    pub path: String,
    pub summary: String,
    /// (name, "path" | "query", required)
    pub params: Vec<(String, String, bool)>,
    pub body: bool,
}

fn deref<'a>(spec: &'a Value, v: &'a Value) -> &'a Value {
    let mut cur = v;
    for _ in 0..5 {
        match cur["$ref"].as_str().and_then(|r| r.strip_prefix('#')) {
            Some(ptr) => cur = spec.pointer(ptr).unwrap_or(&Value::Null),
            None => break,
        }
    }
    cur
}

pub fn operations(spec: &Value) -> Vec<Op> {
    let mut out = vec![];
    for (path, item) in spec["paths"].as_object().into_iter().flatten() {
        for method in ["get", "post", "put", "patch", "delete"] {
            let op = &item[method];
            if !op.is_object() {
                continue;
            }
            let mut params = vec![];
            for p in item["parameters"].as_array().into_iter().flatten().chain(op["parameters"].as_array().into_iter().flatten()) {
                let p = deref(spec, p);
                if let (Some(n), Some(loc)) = (p["name"].as_str(), p["in"].as_str()) {
                    if loc == "path" || loc == "query" {
                        params.push((n.to_string(), loc.to_string(), p["required"] == json!(true) || loc == "path"));
                    }
                }
            }
            let name = op["operationId"].as_str().map(|o| slug(&snake(o))).unwrap_or_else(|| slug(&format!("{method}-{path}")));
            let summary = op["summary"].as_str().or(op["description"].as_str()).unwrap_or("").chars().take(200).collect();
            out.push(Op { name: name.replace('-', "_"), method: method.to_uppercase(), path: path.clone(), summary, params, body: deref(spec, &op["requestBody"])["content"]["application/json"].is_object() });
        }
    }
    out
}

/// Tools in MCP shape, so the chat treats them like any other tool.
pub fn tools(p: &Plugin) -> Vec<Value> {
    let Some(spec) = parse_value(&p.body) else { return vec![] };
    operations(&spec)
        .into_iter()
        .map(|o| {
            let mut props = Map::new();
            let mut req: Vec<Value> = vec![];
            for (n, loc, r) in &o.params {
                props.insert(n.clone(), json!({ "description": loc }));
                if *r {
                    req.push(json!(n));
                }
            }
            if o.body {
                props.insert("body".into(), json!({ "type": "object" }));
            }
            json!({ "name": o.name, "description": format!("{} {} {}", o.method, o.path, o.summary), "inputSchema": { "type": "object", "properties": props, "required": req } })
        })
        .collect()
}

/// Names of required arguments that are missing; the model gets this back instead of a pointless call.
pub fn missing_required(schema: &Value, args: &Value) -> Vec<String> {
    schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|k| args.get(*k).is_none_or(Value::is_null)).map(str::to_string).collect()
}

fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn plain(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_string)
}

/// The request a tool call turns into: (method, url, query, body). Shown to the user before approval.
pub fn build_request(p: &Plugin, tool: &str, args: &Value) -> Result<(String, String, Vec<(String, String)>, Option<Value>), String> {
    let spec = parse_value(&p.body).ok_or("Описание API повреждено")?;
    let op = operations(&spec).into_iter().find(|o| o.name == tool).ok_or("Такой операции нет")?;
    let mut path = op.path.clone();
    let mut query = vec![];
    for (n, loc, req) in &op.params {
        match args.get(n).filter(|v| !v.is_null()) {
            Some(v) if loc == "path" => path = path.replace(&format!("{{{n}}}"), &enc(&plain(v))),
            Some(v) => query.push((n.clone(), plain(v))),
            None if *req => return Err(format!("Не хватает параметра {n}")),
            None => {}
        }
    }
    let base = p.base_url.trim_end_matches('/');
    if !(base.starts_with("http://") || base.starts_with("https://")) {
        return Err("Не задан адрес API (http:// или https://)".into());
    }
    Ok((op.method, format!("{base}{path}"), query, if op.body { args.get("body").cloned() } else { None }))
}

pub async fn call_api(p: &Plugin, key: Option<String>, tool: &str, args: &Value) -> Result<String, String> {
    let (method, url, query, body) = build_request(p, tool, args)?;
    let client = reqwest::Client::builder().user_agent("nexus-ai").timeout(Duration::from_secs(60)).build().map_err(|e| e.to_string())?;
    let mut rb = client.request(method.parse().map_err(|_| "метод")?, &url).query(&query);
    if let (Some(k), false) = (key, p.auth_header.is_empty()) {
        rb = rb.header(&p.auth_header, format!("{}{k}", p.auth_prefix));
    }
    if let Some(b) = body {
        rb = rb.json(&b);
    }
    let r = rb.send().await.map_err(|e| e.to_string())?;
    let st = r.status();
    let text: String = r.text().await.map_err(|e| e.to_string())?.chars().take(8000).collect();
    if st.is_success() { Ok(text) } else { Err(format!("HTTP {st}: {}", text.chars().take(500).collect::<String>())) }
}

/// Skills the model may load, one line each.
pub fn skill_prompt(skills: &[Plugin]) -> String {
    let mut s = String::from("Доступны навыки с инструкциями. Если задача подходит под описание, сначала загрузи навык инструментом skills/load_skill (args: {\"name\": \"имя\"}). Навыки:\n");
    for k in skills.iter().take(15) {
        s.push_str(&format!("- {}: {}\n", k.name, k.description.chars().take(120).collect::<String>()));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const SKILL: &str = "---\nname: Code Review\ndescription: >\n  Reviews code for bugs\n  and style.\n---\n# Steps\n1. Read the diff.\n";
    const SPEC: &str = r#"{"openapi":"3.0.0","info":{"title":"Pet Store","description":"pets"},"servers":[{"url":"/v1"}],
      "components":{"securitySchemes":{"k":{"type":"apiKey","in":"header","name":"X-Key"}}},
      "paths":{"/pets/{id}":{"get":{"operationId":"getPet","summary":"Get a pet","parameters":[{"name":"id","in":"path","required":true},{"name":"verbose","in":"query"}]}},
               "/pets":{"post":{"operationId":"addPet","requestBody":{"content":{"application/json":{"schema":{}}}}}}}}"#;

    fn mem() -> Connection {
        let dir = std::env::temp_dir().join(format!("nexus-pl-{}-{}", std::process::id(), rand::random::<u32>()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::db::open(&dir.join("t.db")).unwrap()
    }

    #[tokio::test]
    async fn imports_skill_openapi_and_gpt() {
        let s = prepare(SKILL).await.unwrap();
        assert_eq!((s[0].name.as_str(), s[0].kind.as_str(), s[0].description.as_str()), ("code-review", "skill", "Reviews code for bugs and style."));

        let yaml = "openapi: 3.0.0\ninfo: {title: Mini}\nservers: [{url: 'https://x.test/api'}]\npaths:\n  /a:\n    get: {operationId: ping}\n";
        let o = prepare(yaml).await.unwrap();
        assert_eq!((o[0].kind.as_str(), o[0].base_url.as_str()), ("openapi", "https://x.test/api"));

        let gpt = json!({ "name": "Travel Helper", "description": "trips", "instructions": "Be brief.", "actions": [{ "spec": serde_json::from_str::<Value>(SPEC).unwrap() }] });
        let g = prepare(&gpt.to_string()).await.unwrap();
        assert_eq!((g.len(), g[0].kind.as_str(), g[1].kind.as_str(), g[1].name.as_str()), (2, "gpt", "openapi", "travel-helper-actions-1"));
        assert_eq!((g[1].auth_header.as_str(), g[1].base_url.as_str()), ("X-Key", ""));

        // folder and archive with SKILL.md
        let dir = std::env::temp_dir().join(format!("nexus-skill-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sk")).unwrap();
        std::fs::write(dir.join("sk/SKILL.md"), SKILL).unwrap();
        assert_eq!(prepare(dir.join("sk").to_str().unwrap()).await.unwrap()[0].name, "code-review");
        let zp = dir.join("a.skill");
        let mut zw = zip::ZipWriter::new(std::fs::File::create(&zp).unwrap());
        zw.start_file("sk/SKILL.md", zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut zw, SKILL.as_bytes()).unwrap();
        zw.finish().unwrap();
        assert_eq!(prepare(zp.to_str().unwrap()).await.unwrap()[0].name, "code-review");
        assert!(prepare("просто текст").await.is_err());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn db_roundtrip_and_validation() {
        let c = mem();
        let mut p = blank("api".into(), "openapi", String::new(), SPEC.into());
        let id = insert(&c, &p).unwrap();
        assert!(insert(&c, &p).is_err(), "duplicate name");
        p = get(&c, id).unwrap();
        assert!(update(&c, &p).is_err(), "openapi needs an address");
        p.base_url = "https://x.test/".into();
        p.auth_header = "X-Key".into();
        update(&c, &p).unwrap();
        assert_eq!(get(&c, id).unwrap().base_url, "https://x.test");
        p.auth_header = "Bad Header".into();
        assert!(update(&c, &p).is_err());
        assert_eq!(list(&c).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn api_call_builds_request_and_sends_key() {
        std::env::set_var("NO_PROXY", "127.0.0.1");
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let mut buf = vec![0u8; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let ok = req.to_lowercase().contains("x-key: sekret");
                let body = format!("{}|{}", req.lines().next().unwrap_or(""), req.rsplit("\r\n\r\n").next().unwrap_or(""));
                let head = format!("HTTP/1.1 {} X\r\ncontent-type: text/plain\r\nconnection: close\r\n\r\n", if ok { 200 } else { 403 });
                let _ = s.write_all(format!("{head}{body}").as_bytes()).await;
            }
        });
        let mut p = prepare(SPEC).await.unwrap().remove(0);
        p.base_url = format!("http://127.0.0.1:{port}/v1");
        let t = tools(&p);
        assert_eq!(t.len(), 2);
        assert_eq!(t.iter().find(|x| x["name"] == "get_pet").unwrap()["inputSchema"]["required"], json!(["id"]));
        let r = call_api(&p, Some("sekret".into()), "get_pet", &json!({ "id": "a b/1", "verbose": true })).await.unwrap();
        assert!(r.starts_with("GET /v1/pets/a%20b%2F1?verbose=true "), "{r}");
        let r = call_api(&p, Some("sekret".into()), "add_pet", &json!({ "body": { "n": 1 } })).await.unwrap();
        assert!(r.starts_with("POST /v1/pets ") && r.ends_with(r#"{"n":1}"#), "{r}");
        assert!(call_api(&p, None, "get_pet", &json!({ "id": "1" })).await.unwrap_err().starts_with("HTTP 403"));
        assert!(call_api(&p, None, "get_pet", &json!({})).await.unwrap_err().contains("id"));
        assert_eq!(missing_required(&t.iter().find(|x| x["name"] == "get_pet").unwrap()["inputSchema"], &json!({})), vec!["id"]);
    }
}
