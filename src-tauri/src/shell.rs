//! Window shell: tray icon, start with Windows, show-when-ready.
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

pub fn hidden_start() -> bool {
    std::env::args().any(|a| a == "--hidden")
}

pub fn show(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

pub fn tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Открыть Hive-ai", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Выход", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;
    let mut b = TrayIconBuilder::new()
        .tooltip("Hive-ai")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id.as_ref() {
            "open" => show(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|t, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                show(t.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        b = b.icon(icon.clone());
    }
    b.build(app)?;
    Ok(())
}

/// Windows only; the value starts the program without showing the window.
pub fn autostart_set(on: bool) -> Result<(), String> {
    if !cfg!(windows) {
        return Err("Автозапуск доступен только в Windows".into());
    }
    let mut c = std::process::Command::new("reg");
    if on {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        c.args(["add", RUN_KEY, "/v", "Hive-ai", "/t", "REG_SZ", "/d", &format!("\"{}\" --hidden", exe.display()), "/f"]);
    } else {
        c.args(["delete", RUN_KEY, "/v", "Hive-ai", "/f"]);
    }
    c.output().map_err(|e| e.to_string()).and_then(|o| if o.status.success() || !on { Ok(()) } else { Err(String::from_utf8_lossy(&o.stderr).into_owned()) })
}

pub fn autostart_get() -> bool {
    cfg!(windows) && std::process::Command::new("reg").args(["query", RUN_KEY, "/v", "Hive-ai"]).output().map(|o| o.status.success()).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    #[test]
    fn hidden_flag_is_off_in_tests() {
        assert!(!super::hidden_start());
    }
}
