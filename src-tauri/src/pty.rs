//! Interactive terminal: a real shell on a pseudo-terminal (ConPTY on Windows), started in the project folder.
//! The user types, so there is no allow-list here; the agent never uses this (it has its own confirmed commands).
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use serde::Serialize;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};

struct Session {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
}

#[derive(Default)]
pub struct Ptys {
    map: Arc<Mutex<HashMap<u32, Session>>>,
    next: AtomicU32,
}

#[derive(Serialize, Clone)]
struct Data {
    id: u32,
    data: String,
}

/// Splits a byte buffer into the longest valid UTF-8 text and the unfinished tail (a character cut by a read).
pub fn split_utf8(buf: &[u8]) -> (String, Vec<u8>) {
    match std::str::from_utf8(buf) {
        Ok(s) => (s.to_string(), vec![]),
        Err(e) if e.error_len().is_none() => {
            let n = e.valid_up_to();
            (String::from_utf8_lossy(&buf[..n]).into_owned(), buf[n..].to_vec())
        }
        Err(_) => (String::from_utf8_lossy(buf).into_owned(), vec![]),
    }
}

fn shell() -> CommandBuilder {
    if cfg!(windows) {
        let mut c = CommandBuilder::new("powershell.exe");
        c.arg("-NoLogo");
        c
    } else {
        CommandBuilder::new(std::env::var("SHELL").unwrap_or_else(|_| "bash".into()))
    }
}

impl Ptys {
    pub fn open(&self, app: AppHandle, cwd: &Path, cols: u16, rows: u16) -> Result<u32, String> {
        let a2 = app.clone();
        self.open_cmd(
            shell(),
            cwd,
            (cols, rows),
            move |id, data| { let _ = app.emit("pty-data", Data { id, data }); },
            move |id| { let _ = a2.emit("pty-exit", id); },
        )
    }

    fn open_cmd(
        &self,
        mut cmd: CommandBuilder,
        cwd: &Path,
        (cols, rows): (u16, u16),
        on_data: impl Fn(u32, String) + Send + 'static,
        on_exit: impl Fn(u32) + Send + 'static,
    ) -> Result<u32, String> {
        let pair = native_pty_system()
            .openpty(PtySize { rows: rows.max(2), cols: cols.max(10), pixel_width: 0, pixel_height: 0 })
            .map_err(|e| e.to_string())?;
        cmd.cwd(cwd);
        cmd.env("TERM", "xterm-256color");
        let child = pair.slave.spawn_command(cmd).map_err(|e| format!("Не удалось запустить оболочку: {e}"))?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        self.map.lock().map_err(|e| e.to_string())?.insert(id, Session { master: pair.master, writer, child });
        let map = self.map.clone();
        std::thread::spawn(move || {
            let (mut buf, mut tail) = ([0u8; 4096], Vec::<u8>::new());
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                tail.extend_from_slice(&buf[..n]);
                let (text, rest) = split_utf8(&tail);
                tail = rest;
                if !text.is_empty() {
                    on_data(id, text);
                }
            }
            if let Ok(mut m) = map.lock() {
                m.remove(&id);
            }
            on_exit(id);
        });
        Ok(id)
    }

    pub fn write(&self, id: u32, data: &str) -> Result<(), String> {
        let mut m = self.map.lock().map_err(|e| e.to_string())?;
        let s = m.get_mut(&id).ok_or("Терминал закрыт")?;
        s.writer.write_all(data.as_bytes()).and_then(|_| s.writer.flush()).map_err(|e| e.to_string())
    }

    pub fn resize(&self, id: u32, cols: u16, rows: u16) -> Result<(), String> {
        let m = self.map.lock().map_err(|e| e.to_string())?;
        let s = m.get(&id).ok_or("Терминал закрыт")?;
        s.master.resize(PtySize { rows: rows.max(2), cols: cols.max(10), pixel_width: 0, pixel_height: 0 }).map_err(|e| e.to_string())
    }

    pub fn close(&self, id: u32) {
        if let Ok(mut m) = self.map.lock() {
            if let Some(mut s) = m.remove(&id) {
                let _ = s.child.kill();
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn utf8_tail_is_kept() {
        let b = "ы".as_bytes(); // two bytes
        let (t, rest) = split_utf8(&[b"ok ".as_slice(), &b[..1]].concat());
        assert_eq!((t.as_str(), rest.len()), ("ok ", 1));
        let (t2, rest2) = split_utf8(&[rest, b[1..].to_vec()].concat());
        assert_eq!((t2.as_str(), rest2.len()), ("ы", 0));
    }

    #[test]
    fn shell_runs_in_folder_and_echoes_input() {
        use std::sync::mpsc::channel;
        let dir = std::env::temp_dir();
        let p = Ptys::default();
        let mut cmd = CommandBuilder::new("sh");
        cmd.args(["-c", "pwd; read x; echo got:$x"]);
        let (tx, rx) = channel();
        let (tx2, rx2) = channel();
        let id = p.open_cmd(cmd, &dir, (80, 24), move |_, s| { let _ = tx.send(s); }, move |i| { let _ = tx2.send(i); }).unwrap();
        p.write(id, "привет\n").unwrap();
        rx2.recv_timeout(std::time::Duration::from_secs(5)).expect("shell did not finish");
        let out: String = rx.try_iter().collect();
        assert!(out.contains(dir.to_str().unwrap().trim_end_matches('/')) && out.contains("got:привет"), "{out:?}");
        assert!(p.write(id, "x").is_err(), "finished session is removed");
    }
}
