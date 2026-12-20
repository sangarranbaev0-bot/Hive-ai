//! Computer Control: file operations on the user's PC, limited to folders the user allowed.
//! Nothing is deleted for good (it goes to `.nexus-trash` inside the allowed folder), nothing is overwritten,
//! every path is checked after resolving links, and every call is logged by the caller.
use serde::Serialize;
use std::path::{Path, PathBuf};

pub const TRASH: &str = ".nexus-trash";
const EXEC_EXT: &[&str] = &["exe", "bat", "cmd", "ps1", "msi", "lnk", "com", "scr", "vbs", "js", "jar", "sh", "app"];

/// Allowed folders from the setting (one per line); lines that are not existing folders are ignored.
pub fn dirs(setting: &str) -> Vec<PathBuf> {
    setting.lines().map(str::trim).filter(|l| !l.is_empty()).filter_map(|l| Path::new(l).canonicalize().ok()).filter(|p| p.is_dir()).collect()
}

/// The path with links resolved, if it lies inside one of the allowed folders (the file itself may not exist yet).
pub fn within(allowed: &[PathBuf], p: &str) -> Result<PathBuf, String> {
    if allowed.is_empty() {
        return Err("Не разрешено ни одной папки: добавьте их в Настройках («Папки для управления компьютером»)".into());
    }
    let path = Path::new(p.trim());
    if !path.is_absolute() {
        return Err("Нужен полный путь".into());
    }
    if path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err("Путь с «..» не допускается".into());
    }
    let mut probe = path;
    while !probe.exists() {
        probe = probe.parent().ok_or("Неверный путь")?;
    }
    let real = probe.canonicalize().map_err(|e| e.to_string())?;
    if !allowed.iter().any(|a| real.starts_with(a)) {
        return Err(format!("Папка {} не входит в разрешённые", path.display()));
    }
    Ok(path.to_path_buf())
}

fn root_of<'a>(allowed: &'a [PathBuf], p: &Path) -> Option<&'a PathBuf> {
    let mut probe = p;
    while !probe.exists() {
        probe = probe.parent()?;
    }
    let real = probe.canonicalize().ok()?;
    allowed.iter().find(|a| real.starts_with(a))
}

#[derive(Serialize)]
pub struct Item {
    pub name: String,
    pub dir: bool,
    pub size: u64,
}

pub fn list(allowed: &[PathBuf], p: &str) -> Result<Vec<Item>, String> {
    let dir = within(allowed, p)?;
    let mut v: Vec<Item> = std::fs::read_dir(&dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let md = e.metadata().ok()?;
            Some(Item { name: e.file_name().to_string_lossy().to_string(), dir: md.is_dir(), size: md.len() })
        })
        .collect();
    v.sort_by(|a, b| b.dir.cmp(&a.dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    v.truncate(500);
    Ok(v)
}

/// Files and folders whose name contains `q` (case-insensitive), up to 200.
pub fn find(allowed: &[PathBuf], p: &str, q: &str) -> Result<Vec<String>, String> {
    let root = within(allowed, p)?;
    let q = q.to_lowercase();
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).map_err(|e| e.to_string())?.filter_map(|e| e.ok()) {
            let name = e.file_name().to_string_lossy().to_string();
            if name == TRASH {
                continue;
            }
            let Ok(md) = e.metadata() else { continue };
            if name.to_lowercase().contains(&q) {
                out.push(e.path().to_string_lossy().to_string());
                if out.len() >= 200 {
                    return Ok(out);
                }
            }
            if md.is_dir() && !e.file_type().map_or(true, |t| t.is_symlink()) {
                stack.push(e.path());
            }
        }
    }
    Ok(out)
}

pub fn mkdir(allowed: &[PathBuf], p: &str) -> Result<String, String> {
    let d = within(allowed, p)?;
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    Ok(format!("Папка создана: {}", d.display()))
}

/// Rename or move. The target must not exist: nothing is overwritten.
pub fn mv(allowed: &[PathBuf], from: &str, to: &str) -> Result<String, String> {
    let (a, b) = (within(allowed, from)?, within(allowed, to)?);
    if !a.exists() {
        return Err("Источника нет".into());
    }
    if allowed.iter().any(|r| *r == a.canonicalize().unwrap_or_default()) {
        return Err("Разрешённую папку целиком переносить нельзя".into());
    }
    if b.exists() {
        return Err("Назначение уже существует, ничего не перезаписываю".into());
    }
    if let Some(d) = b.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&a, &b).or_else(|_| copy_all(&a, &b).and_then(|_| if a.is_dir() { std::fs::remove_dir_all(&a) } else { std::fs::remove_file(&a) }.map_err(|e| e.to_string()))).map_err(|e| e.to_string())?;
    Ok(format!("Перемещено: {} → {}", a.display(), b.display()))
}

fn copy_all(a: &Path, b: &Path) -> Result<(), String> {
    if a.is_dir() {
        std::fs::create_dir_all(b).map_err(|e| e.to_string())?;
        for e in std::fs::read_dir(a).map_err(|e| e.to_string())?.filter_map(|e| e.ok()) {
            if e.file_type().map_or(false, |t| t.is_symlink()) {
                continue;
            }
            copy_all(&e.path(), &b.join(e.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(a, b).map(|_| ()).map_err(|e| e.to_string())
    }
}

pub fn copy(allowed: &[PathBuf], from: &str, to: &str) -> Result<String, String> {
    let (a, b) = (within(allowed, from)?, within(allowed, to)?);
    if !a.exists() {
        return Err("Источника нет".into());
    }
    if b.exists() {
        return Err("Назначение уже существует, ничего не перезаписываю".into());
    }
    if b.starts_with(&a) {
        return Err("Нельзя копировать папку в саму себя".into());
    }
    if let Some(d) = b.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    copy_all(&a, &b)?;
    Ok(format!("Скопировано: {} → {}", a.display(), b.display()))
}

/// "Delete" = move into `.nexus-trash` of the allowed folder it lies in. The result says where it went, so it can be moved back.
pub fn trash(allowed: &[PathBuf], p: &str, now: i64) -> Result<String, String> {
    let a = within(allowed, p)?;
    if !a.exists() {
        return Err("Такого файла или папки нет".into());
    }
    let real = a.canonicalize().map_err(|e| e.to_string())?;
    if allowed.iter().any(|r| *r == real) {
        return Err("Разрешённую папку целиком удалять нельзя".into());
    }
    let root = root_of(allowed, &a).ok_or("Папка не разрешена")?;
    if real.components().any(|c| c.as_os_str() == TRASH) {
        return Err("Это уже корзина".into());
    }
    let dest = root.join(TRASH).join(format!("{now}-{}", a.file_name().map_or("item".into(), |n| n.to_string_lossy().to_string())));
    std::fs::create_dir_all(dest.parent().unwrap_or(root)).map_err(|e| e.to_string())?;
    std::fs::rename(&a, &dest).map_err(|e| e.to_string())?;
    Ok(format!("Убрано в корзину: {} (вернуть можно переносом из {})", a.display(), dest.display()))
}

/// Zips a folder into a new .zip file (both inside allowed folders, the zip not inside the source).
pub fn backup(allowed: &[PathBuf], src: &str, dest: &str) -> Result<String, String> {
    use std::io::Write;
    let (s, d) = (within(allowed, src)?, within(allowed, dest)?);
    if !s.is_dir() {
        return Err("Источник должен быть папкой".into());
    }
    if d.exists() {
        return Err("Файл копии уже существует, ничего не перезаписываю".into());
    }
    if d.starts_with(&s) {
        return Err("Копию нельзя класть внутрь самой папки".into());
    }
    if d.extension().map_or(true, |e| e != "zip") {
        return Err("Имя копии должно заканчиваться на .zip".into());
    }
    let file = std::fs::File::create(&d).map_err(|e| e.to_string())?;
    let mut z = zip::ZipWriter::new(file);
    let opt = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let (mut n, mut stack) = (0, vec![s.clone()]);
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).map_err(|e| e.to_string())?.filter_map(|e| e.ok()) {
            let (path, t) = (e.path(), e.file_type().map_err(|e| e.to_string())?);
            if t.is_symlink() || e.file_name() == TRASH {
                continue;
            }
            let name = path.strip_prefix(&s).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            if t.is_dir() {
                stack.push(path);
            } else {
                z.start_file(name, opt).map_err(|e| e.to_string())?;
                z.write_all(&std::fs::read(&path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
                n += 1;
            }
        }
    }
    z.finish().map_err(|e| e.to_string())?;
    Ok(format!("Резервная копия {} ({n} файлов)", d.display()))
}

/// Programs and scripts: opening them runs code, so they are never started without a fresh yes.
pub fn is_executable(p: &str) -> bool {
    Path::new(p).extension().and_then(|e| e.to_str()).map_or(false, |e| EXEC_EXT.contains(&e.to_lowercase().as_str()))
}

/// What to open: an http(s) link, or a path inside an allowed folder.
pub fn open_target(allowed: &[PathBuf], t: &str) -> Result<String, String> {
    let t = t.trim();
    if t.starts_with("https://") || t.starts_with("http://") {
        return Ok(t.to_string());
    }
    let p = within(allowed, t)?;
    if !p.exists() {
        return Err("Файла нет".into());
    }
    Ok(p.to_string_lossy().to_string())
}

pub fn system_info() -> String {
    use sysinfo::{Disks, System};
    let mut s = System::new_all();
    s.refresh_all();
    let disks = Disks::new_with_refreshed_list();
    let free: Vec<String> = disks.iter().map(|d| format!("{}: свободно {:.0} из {:.0} ГБ", d.mount_point().display(), d.available_space() as f64 / 1e9, d.total_space() as f64 / 1e9)).collect();
    format!(
        "ОС: {} {}\nПроцессор: {} ядер\nОЗУ: занято {:.1} из {:.1} ГБ\nДиски:\n{}",
        System::name().unwrap_or_default(),
        System::os_version().unwrap_or_default(),
        s.cpus().len(),
        s.used_memory() as f64 / 1e9,
        s.total_memory() as f64 / 1e9,
        free.join("\n")
    )
}


// ---- Desktop: windows, clipboard, screenshot, keyboard, mouse (Windows PowerShell; the text goes through an environment variable, never into the script) ----

fn ps(script: &str, text: &str) -> Result<String, String> {
    let mut cmd = std::process::Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(format!("[Console]::OutputEncoding=[Text.Encoding]::UTF8; $ErrorActionPreference='Stop'; {script}"))
        .env("NEXUS_TEXT", text);
    let o = crate::hw::quiet(&mut cmd).output().map_err(|e| format!("PowerShell недоступен: {e}"))?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).chars().take(300).collect())
    }
}

pub fn windows() -> Result<String, String> {
    ps("Get-Process | Where-Object { $_.MainWindowTitle } | ForEach-Object { $_.ProcessName + ' | ' + $_.MainWindowTitle }", "")
}
pub fn clipboard_get() -> Result<String, String> {
    ps("Get-Clipboard -Raw", "").map(|t| t.chars().take(4000).collect())
}
pub fn clipboard_set(text: &str) -> Result<String, String> {
    ps("Set-Clipboard -Value $env:NEXUS_TEXT", text)?;
    Ok(format!("В буфер обмена записано символов: {}", text.chars().count()))
}
/// Saves a PNG of the whole primary screen inside an allowed folder; the model cannot see pictures, the file is for the user.
pub fn screenshot(allowed: &[PathBuf], dest: &str) -> Result<String, String> {
    let p = within(allowed, dest)?;
    if p.extension().and_then(|e| e.to_str()).map(str::to_lowercase).as_deref() != Some("png") || p.exists() {
        return Err("Нужен новый файл с расширением .png".into());
    }
    ps("Add-Type -AssemblyName System.Windows.Forms,System.Drawing; $b=[Windows.Forms.SystemInformation]::PrimaryMonitorSize; $bmp=New-Object Drawing.Bitmap $b.Width,$b.Height; $g=[Drawing.Graphics]::FromImage($bmp); $g.CopyFromScreen(0,0,0,0,$bmp.Size); $bmp.Save($env:NEXUS_TEXT,[Drawing.Imaging.ImageFormat]::Png)", &p.to_string_lossy())?;
    Ok(format!("Снимок экрана сохранён: {}", p.display()))
}
/// Escapes characters that SendKeys treats as commands, so typed text is typed literally.
pub fn sendkeys_escape(t: &str) -> String {
    t.chars().map(|c| if "+^%~(){}[]".contains(c) { format!("{{{c}}}") } else if c == '\n' { "{ENTER}".to_string() } else { c.to_string() }).collect()
}
pub fn type_text(text: &str) -> Result<String, String> {
    if text.chars().count() > 2000 {
        return Err("Слишком длинный текст (максимум 2000 символов)".into());
    }
    ps("Add-Type -AssemblyName System.Windows.Forms; [Windows.Forms.SendKeys]::SendWait($env:NEXUS_TEXT)", &sendkeys_escape(text))?;
    Ok("Текст набран в активном окне".into())
}
/// `keys` in SendKeys notation, for example `^c` (Ctrl+C) or `{ENTER}`.
pub fn key_press(keys: &str) -> Result<String, String> {
    if keys.is_empty() || keys.len() > 100 {
        return Err("Некорректная комбинация клавиш".into());
    }
    ps("Add-Type -AssemblyName System.Windows.Forms; [Windows.Forms.SendKeys]::SendWait($env:NEXUS_TEXT)", keys)?;
    Ok(format!("Нажато: {keys}"))
}
pub fn mouse_click(x: i64, y: i64) -> Result<String, String> {
    if !(0..=10000).contains(&x) || !(0..=10000).contains(&y) {
        return Err("Координаты вне экрана".into());
    }
    ps(&format!("Add-Type -MemberDefinition '[DllImport(\"user32.dll\")] public static extern bool SetCursorPos(int x,int y); [DllImport(\"user32.dll\")] public static extern void mouse_event(int f,int dx,int dy,int d,int e);' -Name M -Namespace N; [N.M]::SetCursorPos({x},{y}) | Out-Null; [N.M]::mouse_event(2,0,0,0,0); [N.M]::mouse_event(4,0,0,0,0)"), "")?;
    Ok(format!("Клик в точке {x},{y}"))
}

/// Text from a picture with the OCR built into Windows 10/11 (languages of the user profile); nothing is downloaded or sent anywhere.
pub fn ocr(allowed: &[PathBuf], path: &str) -> Result<String, String> {
    let p = within(allowed, path)?;
    if !p.is_file() || !["png", "jpg", "jpeg", "bmp", "gif"].contains(&p.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase().as_str()) {
        return Err("Нужен файл изображения (png, jpg, bmp, gif)".into());
    }
    let script = "Add-Type -AssemblyName System.Runtime.WindowsRuntime; \
$null=[Windows.Media.Ocr.OcrEngine,Windows.Foundation,ContentType=WindowsRuntime]; \
$null=[Windows.Graphics.Imaging.BitmapDecoder,Windows.Foundation,ContentType=WindowsRuntime]; \
$null=[Windows.Storage.StorageFile,Windows.Foundation,ContentType=WindowsRuntime]; \
$asTask=([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]; \
function Await($op,$t){ $task=$asTask.MakeGenericMethod($t).Invoke($null,@($op)); $task.Wait(-1) | Out-Null; $task.Result }; \
$f=Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync($env:NEXUS_TEXT)) ([Windows.Storage.StorageFile]); \
$s=Await ($f.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream]); \
$d=Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($s)) ([Windows.Graphics.Imaging.BitmapDecoder]); \
$b=Await ($d.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap]); \
$e=[Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages(); \
if(-not $e){ throw 'Нет языка распознавания: добавьте язык в настройках Windows' }; \
(Await ($e.RecognizeAsync($b)) ([Windows.Media.Ocr.OcrResult])).Text";
    let t = ps(script, &p.to_string_lossy())?;
    Ok(if t.is_empty() { "Текст не найден".to_string() } else { t.chars().take(6000).collect() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(n: &str) -> (PathBuf, Vec<PathBuf>) {
        let d = std::env::temp_dir().join(format!("nexus-pc-{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("docs")).unwrap();
        let a = dirs(&d.to_string_lossy());
        (d.canonicalize().unwrap(), a)
    }

    #[test]
    fn only_allowed_folders_and_no_dotdot() {
        let (d, a) = setup("allow");
        let out = std::env::temp_dir().join(format!("nexus-pc-out-{}", std::process::id()));
        std::fs::create_dir_all(&out).unwrap();
        let s = |p: &Path| p.to_string_lossy().to_string();
        assert!(within(&a, &s(&d.join("docs/new.txt"))).is_ok());
        assert!(within(&a, &s(&out)).is_err());
        assert!(within(&a, &format!("{}/docs/../../x", d.display())).is_err());
        assert!(within(&a, "relative/path").is_err());
        assert!(within(&[], &s(&d)).unwrap_err().contains("Не разрешено ни одной"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&out, d.join("link")).unwrap();
            assert!(within(&a, &s(&d.join("link/x.txt"))).is_err(), "a link out of the folder is refused");
        }
        assert!(dirs("/нет/такой\n\n").is_empty());
    }

    #[test]
    fn file_operations_never_overwrite_or_destroy() {
        let (d, a) = setup("ops");
        let p = |r: &str| d.join(r).to_string_lossy().to_string();
        std::fs::write(d.join("docs/a.txt"), "1").unwrap();
        std::fs::write(d.join("docs/b.txt"), "2").unwrap();
        assert!(mkdir(&a, &p("new/sub")).is_ok() && d.join("new/sub").is_dir());
        assert!(mv(&a, &p("docs/a.txt"), &p("docs/b.txt")).unwrap_err().contains("уже существует"));
        assert_eq!(std::fs::read_to_string(d.join("docs/b.txt")).unwrap(), "2");
        mv(&a, &p("docs/a.txt"), &p("new/a2.txt")).unwrap();
        assert!(!d.join("docs/a.txt").exists() && d.join("new/a2.txt").exists());
        copy(&a, &p("docs"), &p("docs_copy")).unwrap();
        assert!(d.join("docs_copy/b.txt").exists() && d.join("docs/b.txt").exists());
        assert!(copy(&a, &p("docs"), &p("docs/inner")).is_err());
        assert_eq!(find(&a, &d.to_string_lossy(), "A2").unwrap().len(), 1);
        assert!(list(&a, &p("docs")).unwrap().iter().any(|i| i.name == "b.txt"));
        // "delete" goes to the trash and can be found there; the allowed folder itself cannot be removed
        let r = trash(&a, &p("docs/b.txt"), 7).unwrap();
        assert!(r.contains(TRASH) && !d.join("docs/b.txt").exists() && d.join(TRASH).join("7-b.txt").exists());
        assert!(trash(&a, &d.to_string_lossy(), 8).is_err());
        assert!(mv(&a, &d.to_string_lossy(), &p("elsewhere")).is_err());
        // backup
        assert!(backup(&a, &p("new"), &p("new/copy.zip")).is_err(), "not inside itself");
        assert!(backup(&a, &p("new"), &p("copy.txt")).is_err());
        let r = backup(&a, &p("new"), &p("new.zip")).unwrap();
        assert!(r.contains("1 файл"));
        assert!(backup(&a, &p("new"), &p("new.zip")).is_err(), "no overwrite");
        let z = zip::ZipArchive::new(std::fs::File::open(d.join("new.zip")).unwrap()).unwrap();
        assert_eq!(z.file_names().filter_map(|n| n.ok()).collect::<Vec<_>>(), vec!["a2.txt"]);
    }

    #[test]
    fn executables_and_links() {
        assert!(is_executable("C:\\x\\setup.EXE") && is_executable("/a/b.sh") && !is_executable("/a/b.txt") && !is_executable("/a/b"));
        let (d, a) = setup("open");
        assert_eq!(open_target(&a, "https://example.com").unwrap(), "https://example.com");
        assert!(open_target(&a, "file:///etc/passwd").is_err() && open_target(&a, "javascript:alert(1)").is_err());
        assert!(open_target(&a, &d.join("none.txt").to_string_lossy()).is_err());
        assert!(system_info().contains("ОЗУ"));
    }
    #[test]
    fn sendkeys_literal() {
        assert_eq!(sendkeys_escape("a+b (c)\n"), "a{+}b {(}c{)}{ENTER}");
    }
}
