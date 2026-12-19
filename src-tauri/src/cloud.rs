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

impl Backend {
    /// Streams the answer; `on_token` gets each piece. Returns (text so far, error).
    pub async fn stream(&self, history: &[Value], o: &Opts, stop: &AtomicBool, mut on_token: impl FnMut(&str)) -> (String, Option<String>) {
        let mut out = String::new();
        let anthropic = matches!(self, Backend::Cloud(p, _) if p.kind == "anthropic");
        let sent = match self {
            Backend::Local(port) => {
                let mut body = json!({ "messages": with_system(history, &o.system), "stream": true, "temperature": o.temperature });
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
        let r = read_sse(resp, stop, |d| {
            if d == "[DONE]" {
                return false;
            }
            let Ok(v) = serde_json::from_str::<Value>(d) else { return true };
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
                on_token(t);
            }
            true
        })
        .await;
        (out, r.err())
    }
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
    let v: Value = checked(request(p, key.as_deref(), reqwest::Method::GET, "/models")?).await?.json().await.map_err(err)?;
    Ok(v["data"].as_array().map_or(vec![], |a| a.iter().filter_map(|m| m["id"].as_str().map(String::from)).take(60).collect()))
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
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf).await;
            let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
            s.write_all(format!("{head}{body}").as_bytes()).await.unwrap();
        });
        port
    }

    fn provider(kind: &str, port: u16) -> Provider {
        Provider { id: 1, name: "t".into(), kind: kind.into(), base_url: format!("http://127.0.0.1:{port}"), model: "m".into(), headers: "{}".into(), enabled: true, timeout_s: 30, cloud_consent: true, has_key: false }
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
}
