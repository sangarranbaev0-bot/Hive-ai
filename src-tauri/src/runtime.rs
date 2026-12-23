use crate::hw::quiet;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use serde::Serialize;
use std::{
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU16},
        Mutex,
    },
    time::Duration,
};
use tauri::{AppHandle, Emitter};
use tokio::io::AsyncWriteExt;

#[derive(Serialize, Clone)]
struct Progress<'a> {
    label: &'a str,
    done: u64,
    total: u64,
}

/// Error text with the whole cause chain (reqwest alone says just "error decoding response body").
pub fn err<E: std::error::Error>(e: E) -> String {
    let mut s = e.to_string();
    let mut cause = e.source();
    while let Some(c) = cause {
        s += &format!(": {c}");
        cause = c.source();
    }
    s
}

/// GET with up to 3 attempts; returns the body text.
pub async fn get_text(url: &str) -> Result<String, String> {
    let mut last = String::new();
    for i in 0..3 {
        if i > 0 {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        let r = async {
            net().get(url).timeout(Duration::from_secs(60)).send().await?.error_for_status()?.text().await
        }
        .await;
        match r {
            Ok(t) => return Ok(t),
            Err(e) => last = err(e),
        }
    }
    Err(last)
}

fn net() -> reqwest::Client {
    reqwest::Client::builder().user_agent("nexus-ai").build().unwrap()
}

/// Client for the local llama-server; never goes through a system proxy.
pub fn local() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

/// SHA-256 of a Hugging Face LFS file, from the `x-linked-etag` header of the first (pre-redirect) response.
pub async fn remote_sha256(url: &str) -> Option<String> {
    let c = reqwest::Client::builder().user_agent("nexus-ai").redirect(reqwest::redirect::Policy::none()).build().ok()?;
    let h = c.head(url).send().await.ok()?;
    let v = h.headers().get("x-linked-etag")?.to_str().ok()?.trim_matches('"').to_lowercase();
    (v.len() == 64 && v.chars().all(|c| c.is_ascii_hexdigit())).then_some(v)
}

/// Downloads to `dest`; when `expected` (SHA-256) is given, the file is verified before it replaces anything.
/// Set by the "pause" button; the running download stops and keeps its .part file.
pub static PAUSE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub async fn download(app: &AppHandle, url: &str, dest: &Path, label: &str, expected: Option<&str>) -> Result<(), String> {
    PAUSE.store(false, std::sync::atomic::Ordering::SeqCst);
    tokio::fs::create_dir_all(dest.parent().unwrap()).await.map_err(err)?;
    let part = dest.with_extension("part");
    let have = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
    let mut req = net().get(url);
    if have > 0 {
        req = req.header("Range", format!("bytes={have}-"));
    }
    let resp = req.send().await.map_err(err)?.error_for_status().map_err(err)?;
    let resumed = have > 0 && resp.status().as_u16() == 206;
    let mut hasher = Sha256::new();
    let mut done = 0u64;
    let mut f = if resumed {
        let mut old = tokio::fs::File::open(&part).await.map_err(err)?;
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = tokio::io::AsyncReadExt::read(&mut old, &mut buf).await.map_err(err)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        done = have;
        tokio::fs::OpenOptions::new().append(true).open(&part).await.map_err(err)?
    } else {
        tokio::fs::File::create(&part).await.map_err(err)?
    };
    let total = resp.content_length().unwrap_or(0) + if resumed { have } else { 0 };
    let mut last = done;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(err)?;
        f.write_all(&chunk).await.map_err(err)?;
        hasher.update(&chunk);
        done += chunk.len() as u64;
        if done - last > 1 << 20 {
            last = done;
            let _ = app.emit("progress", Progress { label, done, total });
            if PAUSE.load(std::sync::atomic::Ordering::SeqCst) {
                f.flush().await.map_err(err)?;
                return Err("paused".into());
            }
        }
    }
    f.flush().await.map_err(err)?;
    drop(f);
    if total > 0 && done != total {
        return Err("Загрузка прервана, нажмите «Продолжить»".into());
    }
    if let Some(want) = expected {
        let got: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if got != want {
            let _ = tokio::fs::remove_file(&part).await;
            return Err("Файл повреждён: контрольная сумма не совпала. Повторите загрузку".into());
        }
    }
    tokio::fs::rename(&part, dest).await.map_err(err)
}

pub fn installed_tag(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join("VERSION")).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Newest llama.cpp release tag that carries a Windows x64 zip (None when GitHub is unreachable).
pub async fn latest_tag() -> Option<String> {
    let body = get_text("https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=5").await.ok()?;
    let rels: Vec<serde_json::Value> = serde_json::from_str(&body).ok()?;
    rels.iter()
        .filter(|r| r["draft"] != true)
        .find(|r| r["assets"].as_array().is_some_and(|a| a.iter().any(|x| x["name"].as_str().is_some_and(|n| n.contains("win") && n.contains("x64") && n.ends_with(".zip")))))
        .and_then(|r| r["tag_name"].as_str().map(String::from))
}

pub fn exe(dir: &Path) -> std::path::PathBuf {
    dir.join("llama-server.exe")
}

/// Download llama.cpp (Vulkan build with a GPU, CPU build without) if missing.
// shortcut: no version pinning or checksum; the Update Center stage adds both.
pub async fn ensure(app: &AppHandle, dir: &Path, gpu: bool) -> Result<(), String> {
    if exe(dir).exists() {
        return Ok(());
    }
    let body = get_text("https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=5").await?;
    let rels: Vec<serde_json::Value> = serde_json::from_str(&body)
        .map_err(|e| format!("Ответ GitHub не разобран ({e}): {}", body.chars().take(150).collect::<String>()))?;
    // Newest release that actually carries a Windows x64 build of the wanted flavor
    // (fresh releases upload their assets gradually).
    let flavor = if gpu { "vulkan" } else { "cpu" };
    let names = |r: &serde_json::Value| -> Vec<(String, String)> {
        r["assets"].as_array().map_or(vec![], |a| {
            a.iter()
                .filter_map(|x| Some((x["name"].as_str()?.to_lowercase(), x["browser_download_url"].as_str()?.to_string())))
                .collect()
        })
    };
    let (tag, url) = rels
        .iter()
        // llama.cpp marks every automated build as a pre-release, so only drafts are skipped.
        .filter(|r| r["draft"] != true)
        .find_map(|r| {
            names(r)
                .into_iter()
                .find(|(n, _)| {
                    n.ends_with(".zip")
                        && n.contains("win")
                        && n.contains("x64")
                        && n.contains(flavor)
                        && !["cuda", "sycl", "hip", "arm64", "opencl"].iter().any(|b| n.contains(b))
                })
                .map(|(_, u)| (r["tag_name"].as_str().unwrap_or("?").to_string(), u))
        })
        .ok_or_else(|| {
            let list: Vec<String> = rels.first().map_or(vec![], |r| names(r).into_iter().map(|(n, _)| n).collect());
            format!("Не найден файл llama.cpp ({flavor}) для Windows. Файлы последнего релиза: {}", list.join(", ").chars().take(400).collect::<String>())
        })?;
    let zip_path = dir.join("runtime.zip");
    download(app, &url, &zip_path, "llama.cpp", None).await?;
    let (z, d) = (zip_path.clone(), dir.to_path_buf());
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let mut ar = zip::ZipArchive::new(std::fs::File::open(&z).map_err(err)?).map_err(err)?;
        for i in 0..ar.len() {
            let mut e = ar.by_index(i).map_err(err)?;
            if e.is_dir() {
                continue;
            }
            let Some(name) = e.enclosed_name().and_then(|p| p.file_name().map(|n| n.to_owned())) else {
                continue;
            };
            std::io::copy(&mut e, &mut std::fs::File::create(d.join(name)).map_err(err)?).map_err(err)?;
        }
        Ok(())
    })
    .await
    .map_err(err)??;
    let _ = std::fs::remove_file(zip_path);
    if !exe(dir).exists() {
        return Err("В архиве llama.cpp нет llama-server.exe".into());
    }
    let _ = std::fs::write(dir.join("VERSION"), &tag);
    Ok(())
}

#[derive(Default)]
pub struct Server {
    child: Mutex<Option<Child>>,
    pub port: AtomicU16,
    pub model: Mutex<String>,
    pub model_id: Mutex<String>,
    pub stop_flag: AtomicBool,
}

impl Server {
    pub fn stop(&self) {
        self.port.store(0, std::sync::atomic::Ordering::SeqCst);
        if let Some(mut c) = self.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    pub fn alive(&self) -> bool {
        self.port.load(std::sync::atomic::Ordering::SeqCst) != 0
            && self.child.lock().unwrap().as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }

    /// Kills llama-server processes of THIS app left over from an earlier run (they keep gigabytes of memory and make the next start fail).
    fn kill_orphans(exe: &Path) {
        let mut sys = sysinfo::System::new();
        sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
        for p in sys.processes().values() {
            if p.exe().is_some_and(|e| e == exe) && p.pid().as_u32() != std::process::id() {
                p.kill();
            }
        }
    }

    pub async fn start(&self, exe: &Path, model: &Path, ngl: u32, ctx: u32, threads: u32) -> Result<u16, String> {
        self.start_with(exe, model, ngl, ctx, threads, &[]).await
    }

    /// `extra` non-empty = a helper server (embeddings): it must not kill the chat server as an "orphan".
    pub async fn start_with(&self, exe: &Path, model: &Path, ngl: u32, ctx: u32, threads: u32, extra: &[&str]) -> Result<u16, String> {
        self.stop();
        if extra.is_empty() {
            Self::kill_orphans(exe);
        }
        let port = std::net::TcpListener::bind("127.0.0.1:0").map_err(err)?.local_addr().map_err(err)?.port();
        let mut args: Vec<String> = vec![
            "-m".into(), model.to_string_lossy().into_owned(),
            "-c".into(), ctx.to_string(),
            "--host".into(), "127.0.0.1".into(),
            "--port".into(), port.to_string(),
            "-ngl".into(), ngl.to_string(),
        ];
        if threads > 0 {
            args.extend(["-t".into(), threads.to_string()]);
        }
        args.extend(extra.iter().map(|s| s.to_string()));
        // a picture model has its projector next to it (installed by install_model)
        if extra.is_empty() {
            if let Some(name) = model.file_name() {
                let proj = model.with_file_name(format!("mmproj-{}", name.to_string_lossy()));
                if proj.exists() {
                    args.extend(["--mmproj".into(), proj.to_string_lossy().into_owned()]);
                }
            }
        }
        // The server's own messages go to a file, so a crash can be explained (it is overwritten at every start).
        let log_path = exe.parent().unwrap().join(if extra.is_empty() { "llama-server.log" } else { "llama-embed.log" });
        let log = std::fs::File::create(&log_path).map(Stdio::from).unwrap_or_else(|_| Stdio::null());
        let child = quiet(
            Command::new(exe)
                .current_dir(exe.parent().unwrap())
                .args(&args)
                .stdout(Stdio::null())
                .stderr(log),
        )
        .spawn()
        .map_err(err)?;
        *self.child.lock().unwrap() = Some(child);
        let health = format!("http://127.0.0.1:{port}/health");
        for _ in 0..240 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let exited = {
                let mut g = self.child.lock().unwrap();
                g.as_mut().and_then(|c| c.try_wait().ok().flatten())
            };
            if let Some(st) = exited {
                self.stop();
                let tail = std::fs::read(&log_path).map(|b| String::from_utf8_lossy(&b[b.len().saturating_sub(600)..]).trim().to_string()).unwrap_or_default();
                return Err(format!("llama-server завершился ({st}). Последние строки журнала: {tail}"));
            }
            let ok = local().get(&health).timeout(Duration::from_secs(2)).send().await;
            if ok.is_ok_and(|r| r.status().is_success()) {
                self.port.store(port, std::sync::atomic::Ordering::SeqCst);
                return Ok(port);
            }
        }
        self.stop();
        Err("Модель не загрузилась за 2 минуты".into())
    }
}
