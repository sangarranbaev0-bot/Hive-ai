//! Code Workspace: a project folder with safe file access, change history (undo), search, diff, git and a one-shot terminal.
//! Every path is checked to stay inside the project folder. Used by the editor window and by the Coding Agent.
use rusqlite::{params, Connection};
use serde::Serialize;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

const SKIP: &[&str] = &[".git", "node_modules", "target", "dist", "__pycache__", ".venv"];
const MAX_FILE: u64 = 1_000_000;
const MAX_OUT: usize = 100_000;

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Resolves `rel` inside `root`. Absolute paths, `..` and links that lead outside are refused.
pub fn safe(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let r = Path::new(rel);
    if r.is_absolute() || r.components().any(|c| matches!(c, Component::ParentDir | Component::Prefix(_) | Component::RootDir)) {
        return Err("Путь выходит за пределы папки проекта".into());
    }
    let root = root.canonicalize().map_err(|e| format!("Папка проекта недоступна: {e}"))?;
    let full = root.join(r);
    // the deepest existing part must lie inside the root (this resolves symlinks)
    let mut probe = full.as_path();
    while !probe.exists() {
        probe = probe.parent().ok_or("Неверный путь")?;
    }
    if !probe.canonicalize().map_err(|e| e.to_string())?.starts_with(&root) {
        return Err("Путь выходит за пределы папки проекта".into());
    }
    Ok(full)
}

#[derive(Serialize)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
}

pub fn tree(root: &Path, rel: &str) -> Result<Vec<Entry>, String> {
    let dir = safe(root, rel)?;
    let mut v: Vec<Entry> = std::fs::read_dir(&dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let md = e.metadata().ok()?;
            (!(md.is_dir() && SKIP.contains(&name.as_str()))).then(|| Entry { name, dir: md.is_dir(), size: md.len() })
        })
        .collect();
    v.sort_by(|a, b| b.dir.cmp(&a.dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    v.truncate(1000);
    Ok(v)
}

pub fn read(root: &Path, rel: &str) -> Result<String, String> {
    let p = safe(root, rel)?;
    let md = std::fs::metadata(&p).map_err(|e| e.to_string())?;
    if !md.is_file() {
        return Err("Это не файл".into());
    }
    if md.len() > MAX_FILE {
        return Err("Файл больше 1 МБ, редактор его не открывает".into());
    }
    String::from_utf8(std::fs::read(&p).map_err(|e| e.to_string())?).map_err(|_| "Файл не текстовый (не UTF-8)".into())
}

/// Writes a file (creating folders) and records the old and new text so the change can be seen and undone.
pub fn write(c: &Connection, root: &Path, rel: &str, content: &str, author: &str) -> Result<(), String> {
    if content.len() as u64 > MAX_FILE {
        return Err("Файл больше 1 МБ".into());
    }
    let p = safe(root, rel)?;
    let old = if p.is_file() { read(root, rel).ok() } else { None };
    if old.as_deref() == Some(content) {
        return Ok(());
    }
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(&p, content).map_err(|e| e.to_string())?;
    c.execute(
        "INSERT INTO code_history(ts, root, path, old, new, author) VALUES (?1,?2,?3,?4,?5,?6)",
        params![now(), root.to_string_lossy(), rel, old, content, author],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[derive(Serialize)]
pub struct Change {
    pub id: i64,
    pub ts: i64,
    pub path: String,
    pub author: String,
    pub created: bool,
    pub added: usize,
    pub removed: usize,
}

pub fn changes(c: &Connection, root: &Path) -> rusqlite::Result<Vec<Change>> {
    let mut s = c.prepare("SELECT id, ts, path, author, old, new FROM code_history WHERE root = ?1 ORDER BY id DESC LIMIT 100")?;
    let v = s
        .query_map([root.to_string_lossy()], |r| {
            let (old, new): (Option<String>, Option<String>) = (r.get(4)?, r.get(5)?);
            let d = diff(old.as_deref().unwrap_or(""), new.as_deref().unwrap_or(""));
            Ok(Change {
                id: r.get(0)?,
                ts: r.get(1)?,
                path: r.get(2)?,
                author: r.get(3)?,
                created: old.is_none(),
                added: d.lines().filter(|l| l.starts_with('+')).count(),
                removed: d.lines().filter(|l| l.starts_with('-')).count(),
            })
        })?
        .collect();
    v
}

/// Newest history id of the folder (0 if none): the mark for "undo everything this agent run did".
pub fn last_id(c: &Connection, root: &Path) -> i64 {
    c.query_row("SELECT COALESCE(MAX(id), 0) FROM code_history WHERE root = ?1", [root.to_string_lossy()], |r| r.get(0)).unwrap_or(0)
}

/// Undoes every change made by the agent after `since`, newest first. Returns how many were undone.
pub fn undo_agent_since(c: &Connection, root: &Path, since: i64) -> Result<usize, String> {
    let ids: Vec<i64> = c
        .prepare("SELECT id FROM code_history WHERE root = ?1 AND id > ?2 AND author = 'агент' ORDER BY id DESC")
        .and_then(|mut s| s.query_map(params![root.to_string_lossy(), since], |r| r.get(0)).and_then(|r| r.collect()))
        .map_err(|e| e.to_string())?;
    for id in &ids {
        restore(c, *id)?;
    }
    Ok(ids.len())
}

pub fn change_diff(c: &Connection, id: i64) -> rusqlite::Result<String> {
    c.query_row("SELECT old, new FROM code_history WHERE id = ?1", [id], |r| {
        Ok(diff(r.get::<_, Option<String>>(0)?.as_deref().unwrap_or(""), r.get::<_, Option<String>>(1)?.as_deref().unwrap_or("")))
    })
}

/// Undo: puts the old text back (or removes a file that the change created) and records that as a new change.
pub fn restore(c: &Connection, id: i64) -> Result<(), String> {
    let (root, path, old): (String, String, Option<String>) = c
        .query_row("SELECT root, path, old FROM code_history WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(|e| e.to_string())?;
    let root = PathBuf::from(root);
    match old {
        Some(text) => write(c, &root, &path, &text, "отмена"),
        None => {
            let p = safe(&root, &path)?;
            let cur = read(&root, &path).ok();
            if p.is_file() {
                std::fs::remove_file(&p).map_err(|e| e.to_string())?;
            }
            c.execute("INSERT INTO code_history(ts, root, path, old, new, author) VALUES (?1,?2,?3,?4,NULL,'отмена')", params![now(), root.to_string_lossy(), path, cur])
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
    }
}

/// Line diff: "+" added, "-" removed, " " context (2 lines around changes, "..." between distant hunks).
pub fn diff(old: &str, new: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    if a.len() * b.len() > 4_000_000 {
        return format!("(файл слишком большой для построчного сравнения: было {} строк, стало {})", a.len(), b.len());
    }
    // longest common subsequence
    let mut l = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            l[i][j] = if a[i] == b[j] { l[i + 1][j + 1] + 1 } else { l[i + 1][j].max(l[i][j + 1]) };
        }
    }
    let mut lines: Vec<(char, &str)> = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            lines.push((' ', a[i]));
            i += 1;
            j += 1;
        } else if j < b.len() && (i == a.len() || l[i][j + 1] > l[i + 1][j]) {
            lines.push(('+', b[j]));
            j += 1;
        } else {
            lines.push(('-', a[i]));
            i += 1;
        }
    }
    let keep: Vec<bool> = (0..lines.len()).map(|k| lines[k.saturating_sub(2)..(k + 3).min(lines.len())].iter().any(|x| x.0 != ' ')).collect();
    let mut out = String::new();
    let mut skipped = false;
    for (k, (c, t)) in lines.iter().enumerate() {
        if keep[k] {
            if skipped && !out.is_empty() {
                out.push_str("...\n");
            }
            skipped = false;
            out.push(*c);
            out.push_str(t);
            out.push('\n');
        } else {
            skipped = true;
        }
    }
    out
}

pub fn search(root: &Path, q: &str) -> Result<Vec<(String, usize, String)>, String> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let q = q.to_lowercase();
    let mut out = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).map_err(|e| e.to_string())?.filter_map(|e| e.ok()) {
            let p = e.path();
            let Ok(md) = e.metadata() else { continue };
            if md.is_dir() {
                if !SKIP.contains(&e.file_name().to_string_lossy().as_ref()) && !md.file_type().is_symlink() {
                    stack.push(p);
                }
            } else if md.len() <= MAX_FILE {
                if let Ok(text) = std::fs::read_to_string(&p) {
                    let rel = p.strip_prefix(&root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
                    for (n, line) in text.lines().enumerate() {
                        if line.to_lowercase().contains(&q) {
                            out.push((rel.clone(), n + 1, line.trim().chars().take(200).collect()));
                            if out.len() >= 200 {
                                return Ok(out);
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Runs a program in the project folder with a time limit; returns exit code and output (stdout + stderr, capped).
pub async fn exec(root: &Path, mut cmd: tokio::process::Command, secs: u64) -> Result<String, String> {
    cmd.current_dir(root).kill_on_drop(true).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // no console window
    let out = tokio::time::timeout(Duration::from_secs(secs), cmd.output())
        .await
        .map_err(|_| format!("Команда не завершилась за {secs} с и остановлена"))?
        .map_err(|e| format!("Не удалось запустить: {e}"))?;
    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    if text.len() > MAX_OUT {
        text = format!("{}\n[вывод обрезан]", text.chars().take(MAX_OUT).collect::<String>());
    }
    Ok(format!("{text}\n[код выхода: {}]", out.status.code().map_or("?".into(), |c| c.to_string())))
}

/// The terminal: one command line, run by the system shell in the project folder.
pub async fn shell(root: &Path, line: &str) -> Result<String, String> {
    #[cfg(windows)]
    let mut c = tokio::process::Command::new("cmd");
    #[cfg(windows)]
    c.args(["/C", line]);
    #[cfg(not(windows))]
    let mut c = tokio::process::Command::new("sh");
    #[cfg(not(windows))]
    c.args(["-c", line]);
    exec(root, c, 60).await
}

/// Environment variables the agent's programs may see; everything else (API keys, tokens in the user's environment) is dropped.
const KEEP_ENV: &[&str] = &[
    "PATH", "PATHEXT", "SystemRoot", "SYSTEMROOT", "windir", "ComSpec", "COMSPEC", "SystemDrive", "TEMP", "TMP", "TMPDIR", "HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA",
    "ProgramData", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "HOMEDRIVE", "HOMEPATH", "USERNAME", "USER", "LANG", "LC_ALL", "TERM", "OS", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE",
];

/// Kills a process and everything it started (a plain kill leaves the children of cmd.exe / sh running).
fn kill_tree(pid: u32) {
    #[cfg(windows)]
    let _ = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).creation_flags(0x0800_0000).status()
    };
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("pkill").args(["-KILL", "-P", &pid.to_string()]).status();
        let _ = std::process::Command::new("kill").args(["-KILL", &pid.to_string()]).status();
    }
}

/// The agent's command line: the terminal's shell, but with a scrubbed environment, no input and the whole process tree
/// stopped on timeout. Not a sandbox: the program still runs with the user's rights and can reach the network and the disk.
pub async fn agent_shell(root: &Path, line: &str, secs: u64) -> Result<String, String> {
    #[cfg(windows)]
    let (mut c, flag) = (tokio::process::Command::new("cmd"), "/C");
    #[cfg(not(windows))]
    let (mut c, flag) = (tokio::process::Command::new("sh"), "-c");
    c.args([flag, line]).env_clear().current_dir(root).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
    for k in KEEP_ENV {
        if let Ok(v) = std::env::var(k) {
            c.env(k, v);
        }
    }
    #[cfg(windows)]
    c.creation_flags(0x0800_0000);
    let child = c.spawn().map_err(|e| format!("Не удалось запустить: {e}"))?;
    let pid = child.id().unwrap_or(0);
    let out = match tokio::time::timeout(Duration::from_secs(secs), child.wait_with_output()).await {
        Ok(r) => r.map_err(|e| format!("Не удалось запустить: {e}"))?,
        Err(_) => {
            if pid != 0 {
                kill_tree(pid);
            }
            return Err(format!("Команда не завершилась за {secs} с и остановлена вместе с дочерними процессами"));
        }
    };
    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    if text.len() > MAX_OUT {
        text = format!("{}\n[вывод обрезан]", text.chars().take(MAX_OUT).collect::<String>());
    }
    Ok(format!("{text}\n[код выхода: {}]", out.status.code().map_or("?".into(), |c| c.to_string())))
}

/// Git with a fixed set of operations; arguments are never taken from the caller except the commit message.
pub async fn git(root: &Path, op: &str, msg: &str) -> Result<String, String> {
    let run = |args: &[&str]| {
        let mut c = tokio::process::Command::new("git");
        c.args(args);
        exec(root, c, 30)
    };
    match op {
        "status" => run(&["status", "--short", "--branch"]).await,
        "diff" => run(&["diff", "--no-color"]).await,
        "log" => run(&["log", "--oneline", "-20"]).await,
        "init" => run(&["init"]).await,
        "commit" => {
            if msg.trim().is_empty() {
                return Err("Нужно сообщение коммита".into());
            }
            let a = run(&["add", "-A"]).await?;
            Ok(format!("{a}{}", run(&["commit", "-m", msg.trim()]).await?))
        }
        _ => Err("Неизвестная операция git".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(n: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nexus-code-{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn paths_cannot_leave_the_project() {
        let root = tmp("safe");
        let outside = tmp("outside");
        std::fs::write(outside.join("secret.txt"), "x").unwrap();
        assert!(safe(&root, "a/b.txt").is_ok());
        for bad in ["../x", "a/../../x", "/etc/passwd"] {
            assert!(safe(&root, bad).is_err(), "{bad}");
        }
        #[cfg(windows)]
        assert!(safe(&root, "C:\\Windows\\x").is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
            assert!(safe(&root, "link/secret.txt").is_err());
            assert!(safe(&root, "link/new.txt").is_err());
        }
    }

    #[test]
    fn write_history_diff_restore_search_tree() {
        let root = tmp("rw");
        let c = crate::db::open(&root.join("..").join(format!("nexus-code-db-{}.db", std::process::id()))).unwrap();
        write(&c, &root, "src/a.py", "print(1)\nprint(2)\nprint(3)\n", "user").unwrap();
        write(&c, &root, "src/a.py", "print(1)\nprint(22)\nprint(3)\n", "агент").unwrap();
        write(&c, &root, "src/a.py", "print(1)\nprint(22)\nprint(3)\n", "агент").unwrap(); // no change: nothing recorded
        let ch = changes(&c, &root).unwrap();
        assert_eq!(ch.len(), 2);
        assert_eq!((ch[0].added, ch[0].removed, ch[0].created), (1, 1, false));
        assert!(ch[1].created);
        let d = change_diff(&c, ch[0].id).unwrap();
        assert!(d.contains("-print(2)") && d.contains("+print(22)"), "{d}");
        assert_eq!(undo_agent_since(&c, &root, last_id(&c, &root)).unwrap(), 0);
        restore(&c, ch[0].id).unwrap();
        assert!(read(&root, "src/a.py").unwrap().contains("print(2)\n"));
        restore(&c, ch[1].id).unwrap(); // undo of a creation removes the file
        assert!(read(&root, "src/a.py").is_err());
        write(&c, &root, "x/b.txt", "Привет мир\n", "user").unwrap();
        assert_eq!(search(&root, "ПРИВЕТ").unwrap()[0], ("x/b.txt".into(), 1, "Привет мир".into()));
        std::fs::create_dir_all(root.join("node_modules")).unwrap();
        let t = tree(&root, "").unwrap();
        assert!(t.iter().any(|e| e.name == "x" && e.dir) && !t.iter().any(|e| e.name == "node_modules"));
        assert!(read(&root, "../x").is_err());
    }

    #[test]
    fn diff_hunks_and_context() {
        let a: String = (1..=20).map(|n| format!("l{n}\n")).collect();
        let b = a.replace("l10\n", "ten\n");
        let d = diff(&a, &b);
        assert_eq!(d, " l8\n l9\n-l10\n+ten\n l11\n l12\n");
        assert_eq!(diff("a\n", "a\n"), "");
    }

    #[tokio::test]
    async fn terminal_runs_in_project_and_times_out() {
        let root = tmp("sh");
        std::fs::write(root.join("f.txt"), "1").unwrap();
        #[cfg(unix)]
        {
            let o = shell(&root, "ls; echo err 1>&2; exit 3").await.unwrap();
            assert!(o.contains("f.txt") && o.contains("err") && o.contains("[код выхода: 3]"), "{o}");
        }
        assert!(git(&root, "rm -rf", "").await.is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agent_commands_get_a_clean_environment_and_die_with_their_children() {
        let root = tmp("agent");
        std::env::set_var("HIVE_TEST_SECRET", "s3cret");
        let o = agent_shell(&root, "echo [$HIVE_TEST_SECRET] [$PATH]", 10).await.unwrap();
        assert!(o.contains("[]") && !o.contains("s3cret") && !o.contains("[]  "), "{o}");
        assert!(!o.contains("[] []"), "PATH must stay: {o}");
        let t = std::time::Instant::now();
        let e = agent_shell(&root, "sleep 30 & sleep 30", 1).await.unwrap_err();
        assert!(e.contains("остановлена") && t.elapsed().as_secs() < 5, "{e}");
    }
}
