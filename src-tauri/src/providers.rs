use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

type R<T> = rusqlite::Result<T>;

#[derive(Serialize, Deserialize, Clone)]
pub struct Provider {
    pub id: i64,
    pub name: String,
    /// "openai" (any OpenAI-compatible API) or "anthropic"
    pub kind: String,
    pub base_url: String,
    pub model: String,
    /// extra HTTP headers as a JSON object
    pub headers: String,
    pub enabled: bool,
    pub timeout_s: i64,
    pub cloud_consent: bool,
    #[serde(default)]
    pub has_key: bool,
    /// price per 1M tokens, in the user's currency; 0 = unknown/free
    #[serde(default)]
    pub price_in: f64,
    #[serde(default)]
    pub price_out: f64,
    /// monthly budget, 0 = no limit
    #[serde(default)]
    pub budget: f64,
    /// kind "custom": JSON body with {{prompt}} and {{model}}; reply read from `resp_path` ("a.0.b")
    #[serde(default)]
    pub req_template: String,
    #[serde(default)]
    pub resp_path: String,
    /// capability checks, None = not checked yet
    #[serde(default)]
    pub vision: Option<bool>,
    #[serde(default)]
    pub tools: Option<bool>,
    /// this month's usage, filled by `list`
    #[serde(default)]
    pub spent: f64,
    #[serde(default)]
    pub tokens: i64,
}

const COLS: &str = "id, name, kind, base_url, model, headers, enabled, timeout_s, cloud_consent, price_in, price_out, budget, req_template, resp_path, vision, tools";

fn row(r: &rusqlite::Row) -> R<Provider> {
    Ok(Provider {
        id: r.get(0)?,
        name: r.get(1)?,
        kind: r.get(2)?,
        base_url: r.get(3)?,
        model: r.get(4)?,
        headers: r.get(5)?,
        enabled: r.get(6)?,
        timeout_s: r.get(7)?,
        cloud_consent: r.get(8)?,
        has_key: false,
        price_in: r.get(9)?,
        price_out: r.get(10)?,
        budget: r.get(11)?,
        req_template: r.get(12)?,
        resp_path: r.get(13)?,
        vision: r.get(14)?,
        tools: r.get(15)?,
        spent: 0.0,
        tokens: 0,
    })
}

pub fn list(c: &Connection) -> R<Vec<Provider>> {
    let mut s = c.prepare(&format!("SELECT {COLS} FROM providers ORDER BY id"))?;
    let rows = s.query_map([], row)?;
    let mut v: Vec<Provider> = rows.collect::<R<_>>()?;
    for p in &mut v {
        (p.tokens, p.spent) = usage_month(c, p.id)?;
    }
    Ok(v)
}

/// (tokens, cost) since the first of the current UTC month.
pub fn usage_month(c: &Connection, id: i64) -> R<(i64, f64)> {
    c.query_row(
        "SELECT COALESCE(SUM(tin + tout), 0), COALESCE(SUM(cost), 0) FROM usage
         WHERE provider_id = ?1 AND ts >= CAST(strftime('%s', 'now', 'start of month') AS INTEGER)",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
}

/// Rough count: ~4 characters per token. shortcut: no real tokenizer and hidden Effort passes are not counted;
/// switch to the `usage` field of the API reply if exact billing is needed.
pub fn est_tokens(s: &str) -> i64 {
    (s.chars().count() as i64 + 3) / 4
}

pub fn add_usage(c: &Connection, p: &Provider, tin: i64, tout: i64) -> R<()> {
    let cost = (tin as f64 * p.price_in + tout as f64 * p.price_out) / 1e6;
    c.execute("INSERT INTO usage(provider_id, tin, tout, cost) VALUES (?1,?2,?3,?4)", params![p.id, tin, tout, cost]).map(|_| ())
}

pub fn set_caps(c: &Connection, id: i64, vision: Option<bool>, tools: Option<bool>) -> R<()> {
    c.execute("UPDATE providers SET vision = ?1, tools = ?2 WHERE id = ?3", params![vision, tools, id]).map(|_| ())
}

/// Fills {{model}} and {{prompt}} with JSON-escaped text (no surrounding quotes).
pub fn render_template(t: &str, model: &str, prompt: &str) -> String {
    let esc = |s: &str| {
        let q = serde_json::to_string(s).unwrap_or_default();
        q[1..q.len().saturating_sub(1)].to_string()
    };
    t.replace("{{model}}", &esc(model)).replace("{{prompt}}", &esc(prompt))
}

/// Reads "a.0.b" from a JSON value.
pub fn dig<'a>(v: &'a serde_json::Value, path: &str) -> Option<&'a serde_json::Value> {
    path.split('.').try_fold(v, |v, k| k.parse::<usize>().ok().and_then(|i| v.get(i)).or_else(|| v.get(k)))
}

pub fn get(c: &Connection, id: i64) -> R<Provider> {
    c.query_row(&format!("SELECT {COLS} FROM providers WHERE id = ?1"), [id], row)
}

/// Validates input and inserts or updates; returns the id. Changing the URL resets the data-sending consent.
pub fn save(c: &Connection, p: &Provider) -> Result<i64, String> {
    if !["openai", "anthropic", "custom"].contains(&p.kind.as_str()) {
        return Err("Неизвестный тип API".into());
    }
    let url = p.base_url.trim().trim_end_matches('/');
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Base URL должен начинаться с https:// или http://".into());
    }
    if p.name.trim().is_empty() || p.model.trim().is_empty() {
        return Err("Укажите название и модель".into());
    }
    if serde_json::from_str::<std::collections::HashMap<String, String>>(&p.headers).is_err() {
        return Err("Дополнительные заголовки: нужен JSON-объект вида {\"Имя\": \"значение\"}".into());
    }
    if p.kind == "custom" {
        if p.resp_path.trim().is_empty() {
            return Err("Custom REST: укажите путь к тексту ответа, например choices.0.message.content".into());
        }
        if serde_json::from_str::<serde_json::Value>(&render_template(&p.req_template, "m", "p")).is_err() || !p.req_template.contains("{{prompt}}") {
            return Err("Custom REST: шаблон запроса должен быть JSON и содержать {{prompt}}".into());
        }
    }
    let (price_in, price_out, budget) = (p.price_in.max(0.0), p.price_out.max(0.0), p.budget.max(0.0));
    let timeout = p.timeout_s.clamp(10, 600);
    if p.id > 0 {
        let old = get(c, p.id).map_err(|e| e.to_string())?;
        let consent = old.cloud_consent && old.base_url == url;
        c.execute(
            "UPDATE providers SET name=?1, kind=?2, base_url=?3, model=?4, headers=?5, enabled=?6, timeout_s=?7, cloud_consent=?8,
             price_in=?10, price_out=?11, budget=?12, req_template=?13, resp_path=?14 WHERE id=?9",
            params![p.name.trim(), p.kind, url, p.model.trim(), p.headers, p.enabled, timeout, consent, p.id, price_in, price_out, budget, p.req_template, p.resp_path.trim()],
        )
        .map_err(|e| e.to_string())?;
        Ok(p.id)
    } else {
        c.execute(
            "INSERT INTO providers(name, kind, base_url, model, headers, enabled, timeout_s, price_in, price_out, budget, req_template, resp_path)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![p.name.trim(), p.kind, url, p.model.trim(), p.headers, p.enabled, timeout, price_in, price_out, budget, p.req_template, p.resp_path.trim()],
        )
        .map_err(|e| e.to_string())?;
        Ok(c.last_insert_rowid())
    }
}

pub fn delete(c: &Connection, id: i64) -> R<()> {
    c.execute("DELETE FROM providers WHERE id = ?1", [id]).map(|_| ())
}

pub fn consent(c: &Connection, id: i64) -> R<()> {
    c.execute("UPDATE providers SET cloud_consent = 1 WHERE id = ?1", [id]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Provider {
        Provider { id: 0, name: "T".into(), kind: "openai".into(), base_url: "https://api.example.com/v1/".into(), model: "m".into(), headers: "{}".into(), enabled: true, timeout_s: 120, cloud_consent: false, has_key: false, price_in: 0.0, price_out: 0.0, budget: 0.0, req_template: String::new(), resp_path: String::new(), vision: None, tools: None, spent: 0.0, tokens: 0 }
    }

    #[test]
    fn save_validates_and_consent_resets_on_url_change() {
        let dir = std::env::temp_dir().join(format!("nexus-prov-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = crate::db::open(&dir.join("t.db")).unwrap();
        let mut p = sample();
        p.kind = "x".into();
        assert!(save(&c, &p).is_err());
        p = sample();
        p.base_url = "ftp://x".into();
        assert!(save(&c, &p).is_err());
        p = sample();
        p.headers = "[1]".into();
        assert!(save(&c, &p).is_err());
        let id = save(&c, &sample()).unwrap();
        assert_eq!(get(&c, id).unwrap().base_url, "https://api.example.com/v1");
        consent(&c, id).unwrap();
        let mut q = get(&c, id).unwrap();
        q.name = "Renamed".into();
        save(&c, &q).unwrap();
        assert!(get(&c, id).unwrap().cloud_consent);
        q.base_url = "https://evil.example.com".into();
        save(&c, &q).unwrap();
        assert!(!get(&c, id).unwrap().cloud_consent);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn custom_template_usage_and_paths() {
        let dir = std::env::temp_dir().join(format!("nexus-prov2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = crate::db::open(&dir.join("t2.db")).unwrap();
        let mut p = sample();
        p.kind = "custom".into();
        assert!(save(&c, &p).is_err());
        p.req_template = r#"{"m":"{{model}}","q":"{{prompt}}"}"#.into();
        assert!(save(&c, &p).is_err(), "resp_path is required");
        p.resp_path = "out.0.text".into();
        p.price_in = 1.0;
        p.price_out = 2.0;
        let id = save(&c, &p).unwrap();
        let got = get(&c, id).unwrap();
        add_usage(&c, &got, 1_000_000, 500_000).unwrap();
        let l = list(&c).unwrap();
        assert_eq!((l[0].tokens, l[0].spent), (1_500_000, 2.0));
        let body = render_template(&got.req_template, "x", "a \"b\"\nc");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["q"], "a \"b\"\nc");
        let r: serde_json::Value = serde_json::from_str(r#"{"out":[{"text":"ok"}]}"#).unwrap();
        assert_eq!(dig(&r, "out.0.text").and_then(|x| x.as_str()), Some("ok"));
        assert_eq!(est_tokens("12345678"), 2);
    }
}
