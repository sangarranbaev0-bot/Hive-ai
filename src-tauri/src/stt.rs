//! Speech recognition through whisper.cpp (whisper-cli.exe) and a ggml model. Everything runs on this PC.
use crate::{hw::quiet, runtime};
use std::{path::{Path, PathBuf}, process::Command};
use tauri::AppHandle;

pub const MODELS: [(&str, &str, &str); 2] = [
    ("tiny", "ggml-tiny.bin", "≈75 МБ, быстро, точность ниже"),
    ("base", "ggml-base.bin", "≈142 МБ, медленнее, точнее"),
];

pub fn model_path(dir: &Path, id: &str) -> Option<PathBuf> {
    MODELS.iter().find(|m| m.0 == id).map(|m| dir.join(m.1))
}

pub fn exe(dir: &Path) -> Option<PathBuf> {
    ["whisper-cli.exe", "main.exe"].iter().map(|n| dir.join(n)).find(|p| p.exists())
}

/// Windows x64 CPU build among the release assets (no CUDA/BLAS/cuBLAS variants).
pub fn pick_asset(names: &[(String, String)]) -> Option<String> {
    names
        .iter()
        .find(|(n, _)| {
            n.ends_with(".zip") && n.contains("x64") && n.contains("bin") && !["cublas", "cuda", "blas", "win32"].iter().any(|b| n.contains(b))
        })
        .map(|(_, u)| u.clone())
}

pub async fn ensure_exe(app: &AppHandle, dir: &Path) -> Result<(), String> {
    if exe(dir).is_some() {
        return Ok(());
    }
    let body = runtime::get_text("https://api.github.com/repos/ggml-org/whisper.cpp/releases?per_page=5").await?;
    let rels: Vec<serde_json::Value> = serde_json::from_str(&body).map_err(runtime::err)?;
    let mut all = vec![];
    for r in rels.iter().filter(|r| r["draft"] != true) {
        let names: Vec<(String, String)> = r["assets"].as_array().map_or(vec![], |a| {
            a.iter().filter_map(|x| Some((x["name"].as_str()?.to_lowercase(), x["browser_download_url"].as_str()?.to_string()))).collect()
        });
        if let Some(u) = pick_asset(&names) {
            return unpack(app, dir, &u).await;
        }
        all.extend(names.into_iter().map(|n| n.0));
    }
    Err(format!(
        "В релизах whisper.cpp нет готовой сборки для Windows (файлы: {}). Положите whisper-cli.exe в папку {} вручную.",
        all.join(", ").chars().take(300).collect::<String>(),
        dir.display()
    ))
}

async fn unpack(app: &AppHandle, dir: &Path, url: &str) -> Result<(), String> {
    let zip_path = dir.join("whisper.zip");
    runtime::download(app, url, &zip_path, "whisper.cpp", None).await?;
    let (z, d) = (zip_path.clone(), dir.to_path_buf());
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let mut ar = zip::ZipArchive::new(std::fs::File::open(&z).map_err(runtime::err)?).map_err(runtime::err)?;
        for i in 0..ar.len() {
            let mut e = ar.by_index(i).map_err(runtime::err)?;
            if e.is_dir() {
                continue;
            }
            let Some(name) = e.enclosed_name().and_then(|p| p.file_name().map(|n| n.to_owned())) else { continue };
            std::io::copy(&mut e, &mut std::fs::File::create(d.join(name)).map_err(runtime::err)?).map_err(runtime::err)?;
        }
        Ok(())
    })
    .await
    .map_err(runtime::err)??;
    let _ = std::fs::remove_file(zip_path);
    if exe(dir).is_some() { Ok(()) } else { Err("В архиве whisper.cpp нет whisper-cli.exe".into()) }
}

/// Removes whisper markers such as [BLANK_AUDIO] and timestamps.
pub fn clean(out: &str) -> String {
    out.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !(l.starts_with('[') && l.ends_with(']')) && !l.starts_with("whisper_") && !l.starts_with("system_info"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `lang`: "auto" or a two-letter code.
pub fn transcribe(dir: &Path, model: &Path, wav: &Path, lang: &str) -> Result<String, String> {
    let exe = exe(dir).ok_or("whisper.cpp не установлен")?;
    if !lang.chars().all(|c| c.is_ascii_alphabetic()) || lang.len() > 5 {
        return Err("Недопустимый язык".into());
    }
    let mut cmd = Command::new(exe);
    cmd.args(["-m"]).arg(model).arg("-f").arg(wav).args(["-l", lang, "-nt", "-np"]);
    quiet(&mut cmd);
    let o = cmd.output().map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(format!("whisper завершился с ошибкой: {}", String::from_utf8_lossy(&o.stderr).chars().take(300).collect::<String>()));
    }
    Ok(clean(&String::from_utf8_lossy(&o.stdout)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn asset_and_clean() {
        let n = |s: &str| (s.to_string(), format!("u/{s}"));
        let names = vec![n("whisper-cublas-12.4.0-bin-x64.zip"), n("whisper-bin-win32.zip"), n("whisper-bin-x64.zip"), n("source.zip")];
        assert_eq!(pick_asset(&names).as_deref(), Some("u/whisper-bin-x64.zip"));
        assert_eq!(pick_asset(&names[3..]), None);
        assert_eq!(clean("whisper_init: x\n [BLANK_AUDIO]\n Привет, мир.\n\n как дела?\n"), "Привет, мир. как дела?");
    }
}
