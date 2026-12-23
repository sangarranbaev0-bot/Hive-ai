//! Streaming chat for the local llama-server and for external OpenAI/Anthropic-compatible APIs.
use crate::providers::Provider;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    time::Duration,
};

fn err<E: std::error::Error>(e: E) -> String {
    let mut s = e.to_string();
    let mut cause = e.source();
    while let Some(c) = cause {
        s += &format!(": {c}");
        cause = c.source();
    }
    s
}

/// Reads an SSE stream. `on_data` receives each `data:` payload and returns false to finish.
/// Stops quietly when `stop` is set; dropping the response closes the connection.
async fn read_sse(resp: reqwest::Response, stop: &AtomicBool, mut on_data: impl FnMut(&str) -> bool) -> Result<(), String> {
    let (mut buf, mut stream) = (Vec::<u8>::new(), resp.bytes_stream());
    while let Some(chunk) = stream.next().await {
        if stop.load(SeqCst) {
            return Ok(());
        }
        buf.extend_from_slice(&chunk.map_err(err)?);
        while let Some(i) = buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buf.drain(..=i).collect();
            let line = String::from_utf8_lossy(&line);
            if let Some(data) = line.trim().strip_prefix("data:") {
                if !on_data(data.trim()) {
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}

fn openai_delta(v: &Value) -> Option<&str> {
    v["choices"][0]["delta"]["content"].as_str()
}

/// Where a request goes: the local llama-server (by port) or an external API.
pub enum Backend {
    Local(u16),
    Cloud(Provider, Option<String>),
}

pub struct Opts {
    pub system: Option<String>,
    pub max_tokens: Option<u32>,
    pub temperature: f32,
}

fn with_system(history: &[Value], system: &Option<String>) -> Vec<Value> {
    let mut v = Vec::with_capacity(history.len() + 1);
    if let Some(s) = system {
        v.push(json!({ "role": "system", "content": s }));
    }
    v.extend_from_slice(history);
    v
}

/// Turns the last user message into text + image parts. `url` is a `data:image/...;base64,...` URL.
pub fn with_image(history: &mut [Value], url: &str, anthropic: bool) -> Result<(), String> {
    let (head, data) = url.split_once(",").ok_or("Некорректное изображение")?;
    let mime = head.strip_prefix("data:").and_then(|h| h.strip_suffix(";base64")).filter(|m| m.starts_with("image/")).ok_or("Некорректное изображение")?;
    let last = history.iter_mut().rev().find(|m| m["role"] == "user").ok_or("Нет сообщения")?;
    let text = last["content"].as_str().unwrap_or("").to_string();
    let img = if anthropic {
        json!({ "type": "image", "source": { "type": "base64", "media_type": mime, "data": data } })
    } else {
        json!({ "type": "image_url", "image_url": { "url": url } })
    };
    last["content"] = json!([{ "type": "text", "text": text }, img]);
    Ok(())
}

/// Adds several pictures to the last message of the history (the agent's tool result).
pub fn with_images(history: &mut [Value], urls: &[String], anthropic: bool) -> Result<(), String> {
    let (first, rest) = urls.split_first().ok_or("Нет изображений")?;
    with_image(history, first, anthropic)?;
    let last = history.iter_mut().rev().find(|m| m["role"] == "user").ok_or("Нет сообщения")?;
    for url in rest {
        let (head, data) = url.split_once(',').ok_or("Некорректное изображение")?;
        let mime = head.strip_prefix("data:").and_then(|h| h.strip_suffix(";base64")).ok_or("Некорректное изображение")?;
        let part = if anthropic { json!({ "type": "image", "source": { "type": "base64", "media_type": mime, "data": data } }) } else { json!({ "type": "image_url", "image_url": { "url": url } }) };
        last["content"].as_array_mut().ok_or("Нет сообщения")?.push(part);
    }
    Ok(())
}

/// Only the newest `keep` pictures stay in the context; older ones become a note in the text.
pub fn trim_images(history: &mut [Value], keep: usize) {
    let mut seen = 0;
    for m in history.iter_mut().rev() {
        let Some(a) = m["content"].as_array() else { continue };
        let mut text = Vec::new();
        let mut parts = Vec::new();
        for p in a.iter().rev() {
            if p["type"] == "text" {
                text.push(p["text"].as_str().unwrap_or("").to_string());
            } else if seen < keep {
                seen += 1;
                parts.push(p.clone());
            }
        }
        text.reverse();
        let had = a.len() - text.len();
        parts.reverse();
        let mut t = text.join("\n");
        if parts.len() < had {
            t.push_str(" [часть изображений убрана из контекста]");
        }
        m["content"] = if parts.is_empty() { json!(t) } else { let mut v = vec![json!({ "type": "text", "text": t })]; v.extend(parts); json!(v) };
    }
}

/// Picture parts in the format of the provider that gets them (OpenAI style or Anthropic style).
pub fn convert_images(history: &mut [Value], anthropic: bool) {
    for p in history.iter_mut().filter_map(|m| m["content"].as_array_mut()).flatten() {
        if anthropic && p["type"] == "image_url" {
            let url = p["image_url"]["url"].as_str().unwrap_or("").to_string();
            if let Some((head, data)) = url.split_once(',') {
                let mime = head.trim_start_matches("data:").trim_end_matches(";base64");
                *p = json!({ "type": "image", "source": { "type": "base64", "media_type": mime, "data": data } });
            }
        } else if !anthropic && p["type"] == "image" {
            let url = format!("data:{};base64,{}", p["source"]["media_type"].as_str().unwrap_or("image/png"), p["source"]["data"].as_str().unwrap_or(""));
            *p = json!({ "type": "image_url", "image_url": { "url": url } });
        }
    }
}

impl Backend {
    /// Streams the answer; `on_token` gets each piece. Returns (text so far, error).
    /// If the model fails before any text arrives, the provider's backup models are tried in turn
    /// (a wrong key is not retried: every model would fail the same way).
    pub async fn stream(&self, history: &[Value], o: &Opts, stop: &AtomicBool, mut on_token: impl FnMut(&str)) -> (String, Option<String>) {
        if let Backend::Cloud(p, key) = self {
            let backups: Vec<&str> = p.fallbacks.split(',').map(str::trim).filter(|m| !m.is_empty()).collect();
            if !backups.is_empty() {
                let mut last = (String::new(), None);
                for m in std::iter::once(p.model.as_str()).chain(backups) {
                    let b = Backend::Cloud(Provider { model: m.to_string(), fallbacks: String::new(), ..p.clone() }, key.clone());
                    last = b.stream_one(history, o, stop, &mut on_token).await;
                    let retry = !last.1.as_deref().is_some_and(|e| e.starts_with("401")) && last.0.is_empty() && !stop.load(SeqCst);
                    if !retry {
                        break;
                    }
                }
                return last;
            }
        }
        self.stream_one(history, o, stop, on_token).await
    }

    async fn stream_one(&self, history: &[Value], o: &Opts, stop: &AtomicBool, mut on_token: impl FnMut(&str)) -> (String, Option<String>) {
        if let Backend::Cloud(p, key) = self {
            if p.kind == "custom" {
                return custom_call(p, key.as_deref(), history, o, &mut on_token).await;
            }
        }
        let mut out = String::new();
        let anthropic = matches!(self, Backend::Cloud(p, _) if p.kind == "anthropic");
        let sent = match self {
            Backend::Local(port) => {
                // repeat_penalty: small local models fall into endless loops ("Mask.001, Mask.002, ...") without it
                let mut body = json!({ "messages": with_system(history, &o.system), "stream": true, "temperature": o.temperature, "repeat_penalty": 1.15 });
                if let Some(m) = o.max_tokens {
                    body["max_tokens"] = json!(m);
                }
                crate::runtime::local().post(format!("http://127.0.0.1:{port}/v1/chat/completions")).json(&body).send().await.map_err(err)
            }
            Backend::Cloud(p, key) => {
                let mut body = if anthropic {
                    json!({ "model": p.model, "max_tokens": o.max_tokens.unwrap_or(4096), "messages": history, "stream": true, "temperature": o.temperature.min(1.0) })
                } else {
                    json!({ "model": p.model, "messages": with_system(history, &o.system), "stream": true, "temperature": o.temperature })
                };
                if anthropic {
                    if let Some(sys) = &o.system {
                        body["system"] = json!(sys);
                    }
                } else if let Some(m) = o.max_tokens {
                    body["max_tokens"] = json!(m);
                }
                let path = if anthropic { "/messages" } else { "/chat/completions" };
                match request(p, key.as_deref(), reqwest::Method::POST, path) {
                    Ok(rb) => checked(rb.json(&body)).await,
                    Err(e) => Err(e),
                }
            }
        };
        let resp = match sent.and_then(|r| if r.status().is_success() { Ok(r) } else { Err(format!("HTTP {}", r.status())) }) {
            Ok(r) => r,
            Err(e) => return (out, Some(e)),
        };
        // a router can answer 200 and put the real failure into the stream
        let mut api_err: Option<String> = None;
        let r = read_sse(resp, stop, |d| {
            if d == "[DONE]" {
                return false;
            }
            let Ok(v) = serde_json::from_str::<Value>(d) else { return true };
            if let Some(m) = v["error"]["message"].as_str().or(v["error"].as_str()) {
                api_err = Some(m.chars().take(200).collect());
            }
            let t = if anthropic {
                if v["type"] == "message_stop" {
                    return false;
                }
                v["delta"]["text"].as_str()
            } else {
                openai_delta(&v)
            };
            if let Some(t) = t {
                out.push_str(t);
                crate::resource::touch();
                on_token(t);
            }
            true
        })
        .await;
        let e = r.err().or_else(|| if out.is_empty() && !stop.load(SeqCst) { Some(api_err.unwrap_or_else(|| "модель вернула пустой ответ".into())) } else { None });
        (out, e)
    }
}

/// Custom REST: one non-streaming call built from the user's template; the whole answer arrives at once.
async fn custom_call(p: &Provider, key: Option<&str>, history: &[Value], o: &Opts, on_token: &mut impl FnMut(&str)) -> (String, Option<String>) {
    let mut lines: Vec<String> = o.system.iter().cloned().collect();
    if history.len() == 1 {
        lines.push(history[0]["content"].as_str().unwrap_or("").to_string());
    } else {
        for m in history {
            let who = if m["role"] == "assistant" { "Ассистент" } else { "Пользователь" };
            lines.push(format!("{who}: {}", m["content"].as_str().unwrap_or("")));
        }
    }
    let body = crate::providers::render_template(&p.req_template, &p.model, &lines.join("\n"));
    let r = async {
        let rb = request(p, key, reqwest::Method::POST, "")?.header("content-type", "application/json").body(body);
        let text = checked(rb).await?.text().await.map_err(err)?;
        let v: Value = serde_json::from_str(&text).map_err(|e| format!("Ответ не JSON: {e}"))?;
        crate::providers::dig(&v, &p.resp_path)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("В ответе нет текста по пути {}", p.resp_path))
    }
    .await;
    match r {
        Ok(t) => {
            crate::resource::touch();
            on_token(&t);
            (t, None)
        }
        Err(e) => (String::new(), Some(e)),
    }
}

const PNG_RED: &str = "iVBORw0KGgoAAAANSUhEUgAAAEAAAABACAIAAAAlC+aJAAAAb0lEQVR4nO3PAQkAAAyEwO9feoshgnABdLep8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3IPanc8OLDQitxAAAAAElFTkSuQmCC";

/// Sends two tiny test requests: does the model accept images, does it call a tool. Costs a few tokens.
/// An HTTP 400/422 means "not supported"; auth and network errors are returned as errors.
pub async fn probe(p: &Provider, key: Option<String>) -> Result<(Option<bool>, Option<bool>), String> {
    if p.kind == "custom" {
        return Ok((None, None));
    }
    let anthropic = p.kind == "anthropic";
    let path = if anthropic { "/messages" } else { "/chat/completions" };
    let call = |body: Value| {
        let key = key.clone();
        async move {
            let rb = request(p, key.as_deref(), reqwest::Method::POST, path)?.json(&body);
            let resp = rb.send().await.map_err(err)?;
            let st = resp.status();
            if st.is_success() {
                return Ok(Some(resp.json::<Value>().await.map_err(err)?));
            }
            if st.as_u16() == 400 || st.as_u16() == 422 {
                return Ok(None);
            }
            Err(format!("{st}: {}", resp.text().await.unwrap_or_default().chars().take(200).collect::<String>()))
        }
    };
    let (vb, tb) = if anthropic {
        (
            json!({ "model": p.model, "max_tokens": 20, "messages": [{ "role": "user", "content": [
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": PNG_RED } },
                { "type": "text", "text": "What color is this image? Answer with one word." }] }] }),
            json!({ "model": p.model, "max_tokens": 100, "messages": [{ "role": "user", "content": "Call the ping function." }],
                "tools": [{ "name": "ping", "description": "ping", "input_schema": { "type": "object", "properties": {} } }] }),
        )
    } else {
        (
            json!({ "model": p.model, "max_tokens": 20, "messages": [{ "role": "user", "content": [
                { "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{PNG_RED}") } },
                { "type": "text", "text": "What color is this image? Answer with one word." }] }] }),
            json!({ "model": p.model, "max_tokens": 100, "messages": [{ "role": "user", "content": "Call the ping function." }],
                "tools": [{ "type": "function", "function": { "name": "ping", "description": "ping", "parameters": { "type": "object", "properties": {} } } }] }),
        )
    };
    // a model that only accepts the picture without looking at it must not pass: the colour has to come back
    let vision = call(vb).await?.is_some_and(|v| {
        let t = if anthropic { v["content"][0]["text"].as_str() } else { v["choices"][0]["message"]["content"].as_str() }.unwrap_or("").to_lowercase();
        t.contains("red") || t.contains("красн")
    });
    let tools = call(tb).await?.is_some_and(|v| {
        if anthropic {
            v["content"].as_array().is_some_and(|a| a.iter().any(|b| b["type"] == "tool_use"))
        } else {
            v["choices"][0]["message"]["tool_calls"].as_array().is_some_and(|a| !a.is_empty())
        }
    });
    Ok((Some(vision), Some(tools)))
}

fn request(p: &Provider, key: Option<&str>, method: reqwest::Method, path: &str) -> Result<reqwest::RequestBuilder, String> {
    let anthropic = p.kind == "anthropic";
    let url = if anthropic { format!("{}/v1{path}", p.base_url) } else { format!("{}{path}", p.base_url) };
    let client = reqwest::Client::builder()
        .user_agent("nexus-ai")
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(p.timeout_s.clamp(10, 600) as u64))
        .build()
        .map_err(err)?;
    let mut rb = client.request(method, url);
    if anthropic {
        rb = rb.header("anthropic-version", "2023-06-01");
        if let Some(k) = key {
            rb = rb.header("x-api-key", k);
        }
    } else if let Some(k) = key {
        rb = rb.bearer_auth(k);
    }
    for (k, v) in serde_json::from_str::<HashMap<String, String>>(&p.headers).map_err(err)? {
        rb = rb.header(k, v);
    }
    Ok(rb)
}

async fn checked(rb: reqwest::RequestBuilder) -> Result<reqwest::Response, String> {
    let resp = rb.send().await.map_err(err)?;
    if resp.status().is_success() {
        return Ok(resp);
    }
    let st = resp.status();
    let body = resp.text().await.unwrap_or_default();
    Err(format!("{st}: {}", body.chars().take(300).collect::<String>()))
}

/// Connection check: asks the API for its model list (sends only the key, no user data).
pub async fn list_models(p: &Provider, key: Option<String>) -> Result<Vec<String>, String> {
    Ok(all_models(p, key).await?.into_iter().take(60).collect())
}

/// Some APIs list their models without a key (OpenRouter), so a working list proves nothing there: ask an endpoint that needs the key.
pub async fn verify_key(p: &Provider, key: &str) -> Result<(), String> {
    if p.base_url.contains("openrouter.ai") {
        checked(request(p, Some(key), reqwest::Method::GET, "/key")?).await?;
    }
    Ok(())
}

/// Every model id the API lists (Gemini prefixes them with "models/", which chat requests do not accept).
pub async fn all_models(p: &Provider, key: Option<String>) -> Result<Vec<String>, String> {
    let v: Value = checked(request(p, key.as_deref(), reqwest::Method::GET, "/models")?).await?.json().await.map_err(err)?;
    Ok(v["data"].as_array().map_or(vec![], |a| a.iter().filter_map(|m| m["id"].as_str().map(|s| s.trim_start_matches("models/").to_string())).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// One-shot HTTP server answering with the given SSE body; returns its port.
    async fn serve(body: &'static str) -> u16 {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let mut buf = [0u8; 8192];
                let _ = s.read(&mut buf).await;
                let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
                let _ = s.write_all(format!("{head}{body}").as_bytes()).await;
            }
        });
        port
    }

    fn provider(kind: &str, port: u16) -> Provider {
        Provider { id: 1, name: "t".into(), kind: kind.into(), base_url: format!("http://127.0.0.1:{port}"), model: "m".into(), headers: "{}".into(), enabled: true, timeout_s: 30, cloud_consent: true, has_key: false, price_in: 0.0, price_out: 0.0, budget: 0.0, req_template: String::new(), resp_path: String::new(), vision: None, tools: None, spent: 0.0, tokens: 0, fallbacks: String::new() }
    }

    fn opts() -> Opts {
        Opts { system: Some("s".into()), max_tokens: None, temperature: 0.5 }
    }

    #[tokio::test]
    async fn parses_openai_and_anthropic_streams() {
        std::env::set_var("NO_PROXY", "127.0.0.1");
        let stop = AtomicBool::new(false);
        let openai = "data: {\"choices\":[{\"delta\":{\"content\":\"При\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"вет\"}}]}\n\ndata: [DONE]\n\n";
        let port = serve(openai).await;
        let b = Backend::Cloud(provider("openai", port), Some("k".into()));
        let (out, e) = b.stream(&[], &opts(), &stop, |_| {}).await;
        assert_eq!((out.as_str(), e), ("Привет", None));

        let anth = "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n";
        let port = serve(anth).await;
        let b = Backend::Cloud(provider("anthropic", port), None);
        let (out, e) = b.stream(&[], &opts(), &stop, |_| {}).await;
        assert_eq!((out.as_str(), e), ("Hi", None));
    }

    #[tokio::test]
    async fn backup_model_answers_when_the_main_one_fails() {
        std::env::set_var("NO_PROXY", "127.0.0.1");
        // first connection: 429, the next ones: a normal answer
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut n = 0;
            while let Ok((mut s, _)) = l.accept().await {
                let mut buf = [0u8; 8192];
                let k = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..k]).to_string();
                n += 1;
                let reply = if req.contains("\"model\":\"main\"") {
                    "HTTP/1.1 429 Too Many Requests\r\nconnection: close\r\n\r\nlimit".to_string()
                } else {
                    format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\ndata: {{\"choices\":[{{\"delta\":{{\"content\":\"ok{n}\"}}}}]}}\n\ndata: [DONE]\n\n")
                };
                let _ = s.write_all(reply.as_bytes()).await;
            }
        });
        let stop = AtomicBool::new(false);
        let mut p = provider("openai", port);
        p.model = "main".into();
        p.fallbacks = "spare".into();
        let (out, e) = Backend::Cloud(p.clone(), None).stream(&[], &opts(), &stop, |_| {}).await;
        assert_eq!((out.as_str(), e), ("ok2", None));
        p.fallbacks = String::new();
        let (out, e) = Backend::Cloud(p, None).stream(&[], &opts(), &stop, |_| {}).await;
        assert!(out.is_empty() && e.unwrap().contains("429"));
    }

    #[tokio::test]
    async fn custom_rest_and_probe() {
        std::env::set_var("NO_PROXY", "127.0.0.1");
        let stop = AtomicBool::new(false);
        let port = serve(r#"{"out":[{"text":"готово"}]}"#).await;
        let mut p = provider("custom", port);
        p.req_template = r#"{"q":"{{prompt}}"}"#.into();
        p.resp_path = "out.0.text".into();
        let (out, e) = Backend::Cloud(p, None).stream(&[json!({"role":"user","content":"hi"})], &opts(), &stop, |_| {}).await;
        assert_eq!((out.as_str(), e), ("готово", None));

        let port = serve(r#"{"choices":[{"message":{"content":"Red","tool_calls":[{"id":"1"}]}}]}"#).await;
        assert_eq!(probe(&provider("openai", port), None).await.unwrap(), (Some(true), Some(true)));
        // the picture is accepted but not looked at: no colour in the answer
        let port = serve(r#"{"choices":[{"message":{"content":"OK"}}]}"#).await;
        assert_eq!(probe(&provider("openai", port), None).await.unwrap(), (Some(false), Some(false)));
    }

    #[test]
    fn only_the_newest_pictures_stay_and_formats_convert() {
        let mut h = vec![json!({ "role": "user", "content": "a" })];
        for n in 0..3 {
            h.push(json!({ "role": "user", "content": format!("m{n}") }));
            with_images(&mut h, &[format!("data:image/png;base64,P{n}"), format!("data:image/jpeg;base64,Q{n}")], false).unwrap();
        }
        trim_images(&mut h, 3);
        let n: usize = h.iter().filter_map(|m| m["content"].as_array()).map(|a| a.iter().filter(|p| p["type"] == "image_url").count()).sum();
        assert_eq!(n, 3);
        assert!(h[1]["content"].as_str().unwrap().contains("убрана"));
        convert_images(&mut h, true);
        assert_eq!(h[3]["content"][1]["source"]["data"], "P2");
        assert_eq!(h[3]["content"][1]["type"], "image");
        convert_images(&mut h, false);
        assert_eq!(h[3]["content"][1]["image_url"]["url"].as_str().unwrap().split(',').nth(1).unwrap().len(), 2);
    }

    #[test]
    fn image_parts() {
        let mut h = vec![json!({"role":"user","content":"что это?"})];
        with_image(&mut h, "data:image/png;base64,AAAA", false).unwrap();
        assert_eq!(h[0]["content"][1]["image_url"]["url"], "data:image/png;base64,AAAA");
        let mut h = vec![json!({"role":"user","content":"x"})];
        with_image(&mut h, "data:image/jpeg;base64,BB", true).unwrap();
        assert_eq!(h[0]["content"][1]["source"]["media_type"], "image/jpeg");
        assert!(with_image(&mut h, "data:text/html;base64,BB", true).is_err());
    }
}
