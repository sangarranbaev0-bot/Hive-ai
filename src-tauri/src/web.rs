//! Web reading for the agent: one GET, text only, never to the user's own machine or network.

use std::net::IpAddr;

/// Local and private addresses are refused (the agent must not poke at services on the PC or the home network).
/// shortcut: a public name that resolves to a private address is not caught; add a resolver check if that matters.
pub fn allowed(url: &str) -> Result<reqwest::Url, String> {
    let u = reqwest::Url::parse(url.trim()).map_err(|_| "Некорректный адрес".to_string())?;
    if !matches!(u.scheme(), "http" | "https") {
        return Err("Только адреса http и https".into());
    }
    let host = u.host_str().ok_or("Нет адреса сайта")?.to_lowercase();
    let private = match host.trim_matches(|c| c == '[' || c == ']').parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) => a.is_loopback() || a.is_private() || a.is_link_local() || a.is_unspecified(),
        Ok(IpAddr::V6(a)) => a.is_loopback() || a.is_unspecified() || (a.segments()[0] & 0xfe00) == 0xfc00 || (a.segments()[0] & 0xffc0) == 0xfe80,
        Err(_) => host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") || host.ends_with(".internal") || !host.contains('.'),
    };
    if private {
        return Err("Локальные и внутренние адреса недоступны".into());
    }
    Ok(u)
}

/// Page text: scripts, styles and tags dropped, blank runs collapsed.
pub fn html_text(h: &str) -> String {
    let lower = h.to_lowercase();
    let mut out = String::new();
    let (mut i, mut skip_until): (usize, Option<&str>) = (0, None);
    let b = h.as_bytes();
    while i < b.len() {
        if let Some(end) = skip_until {
            match lower[i..].find(end) {
                Some(p) => i += p + end.len(),
                None => break,
            }
            skip_until = None;
            continue;
        }
        if b[i] == b'<' {
            if lower[i..].starts_with("<script") {
                skip_until = Some("</script>");
            } else if lower[i..].starts_with("<style") {
                skip_until = Some("</style>");
            } else if lower[i..].starts_with("<!--") {
                skip_until = Some("-->");
            }
            if skip_until.is_none() {
                match h[i..].find('>') {
                    Some(p) => {
                        i += p + 1;
                        out.push(' ');
                    }
                    None => break,
                }
            }
            continue;
        }
        let ch = h[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    let out = out.replace("&nbsp;", " ").replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The page as it is (no markup stripping): for a file such as a script.
pub async fn fetch_raw(url: &str) -> Result<String, String> {
    get(url).await.map(|r| r.1)
}

pub async fn fetch(url: &str) -> Result<String, String> {
    let (ctype, text) = get(url).await?;
    Ok(if ctype.contains("html") { html_text(&text) } else { text })
}

async fn get(url: &str) -> Result<(String, String), String> {
    let u = allowed(url)?;
    let client = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 Hive-ai")
        .timeout(std::time::Duration::from_secs(20))
        // a redirect must not lead to a local address
        .redirect(reqwest::redirect::Policy::custom(|a| if a.previous().len() > 5 || allowed(a.url().as_str()).is_err() { a.stop() } else { a.follow() }))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client.get(u).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("Ответ сайта: {}", resp.status()));
    }
    if resp.content_length().is_some_and(|n| n > 3_000_000) {
        return Err("Страница слишком большая".into());
    }
    let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(1_500_000)]).to_string();
    Ok((ctype, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_local_addresses_and_strips_markup() {
        for u in ["http://localhost:8080/x", "http://127.0.0.1/", "http://192.168.1.5/", "http://10.0.0.1/", "http://[::1]/", "http://169.254.169.254/", "http://intranet/", "file:///etc/passwd", "ftp://a.com"] {
            assert!(allowed(u).is_err(), "{u}");
        }
        assert!(allowed("https://example.com/a?b=1").is_ok());
        let t = html_text("<html><head><style>a{}</style><script>var x='<b>'</script></head><body><h1>Привет</h1><!-- c --><p>мир&nbsp;&amp; ты</p></body></html>");
        assert_eq!(t, "Привет мир & ты");
    }
}
