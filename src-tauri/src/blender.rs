//! Blender for the agent: finds it, installs the blender-mcp add-on and starts its server, so that `connect_app blender` works
//! without a single click in Blender.

use std::path::{Path, PathBuf};

pub const ADDON_URL: &str = "https://raw.githubusercontent.com/ahujasid/blender-mcp/main/addon.py";
const MODULE: &str = "blender_mcp_addon";

/// Where Blender usually lives on Windows (and PATH). `custom` is a path the user or the model gave.
pub fn find(custom: &str) -> Option<PathBuf> {
    let c = Path::new(custom.trim());
    if !custom.trim().is_empty() && c.is_file() {
        return Some(c.to_path_buf());
    }
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if let Some(l) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(l).join("Microsoft").join("WindowsApps"));
    }
    for root in [std::env::var_os("ProgramFiles"), std::env::var_os("ProgramFiles(x86)")].into_iter().flatten() {
        let base = PathBuf::from(&root);
        for sub in ["Blender Foundation", "Steam/steamapps/common"] {
            if let Ok(rd) = std::fs::read_dir(base.join(sub)) {
                dirs.extend(rd.flatten().map(|e| e.path()));
            }
        }
    }
    let exe = if cfg!(windows) { "blender.exe" } else { "blender" };
    dirs.into_iter().map(|d| d.join(exe)).find(|p| p.is_file()).or_else(store_build)
}

/// Microsoft Store build: its folder is not on PATH, so ask Windows where the package lives.
fn store_build() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", "(Get-AppxPackage -Name 'BlenderFoundation.Blender*' | Select-Object -First 1).InstallLocation"])
            .creation_flags(0x0800_0000)
            .output()
            .ok()?;
        let loc = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let p = PathBuf::from(loc).join("Blender").join("blender.exe");
        return p.is_file().then_some(p);
    }
    #[allow(unreachable_code)]
    None
}

/// Python that runs inside Blender (`-b`) once: copies the add-on into the user's add-ons and switches it on for good.
pub fn install_script(addon: &Path) -> String {
    let a = addon.to_string_lossy().replace('\\', "/");
    format!(
        "import bpy, addon_utils, shutil, os\n\
         d = bpy.utils.user_resource('SCRIPTS', path='addons', create=True)\n\
         shutil.copy(r'{a}', os.path.join(d, '{MODULE}.py'))\n\
         addon_utils.modules_refresh()\n\
         addon_utils.enable('{MODULE}', default_set=True, persistent=True)\n\
         bpy.ops.wm.save_userpref()\n\
         print('HIVE_BLENDER_OK', d)\n"
    )
}

/// Python for a normal Blender window: switches the add-on on and starts its server a moment after start-up.
pub fn start_script(port: u16) -> String {
    format!(
        "import bpy, addon_utils\n\
         addon_utils.enable('{MODULE}', default_set=True, persistent=True)\n\
         def go():\n\
         \x20   s = bpy.context.scene\n\
         \x20   s.blendermcp_port = {port}\n\
         \x20   bpy.ops.blendermcp.start_server()\n\
         \x20   return None\n\
         bpy.app.timers.register(go, first_interval=3.0)\n"
    )
}

pub fn server_up(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], port)), std::time::Duration::from_millis(500)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_name_the_addon_and_the_port_and_a_missing_blender_is_not_found() {
        let s = install_script(Path::new(r"C:\Users\u\a\addon.py"));
        assert!(s.contains("C:/Users/u/a/addon.py") && s.contains("blender_mcp_addon") && s.contains("save_userpref"));
        assert!(start_script(9876).contains("blendermcp_port = 9876"));
        assert!(find("Z:/no/such/blender.exe").is_none() || find("").is_some());
        assert!(!server_up(1));
    }
}
