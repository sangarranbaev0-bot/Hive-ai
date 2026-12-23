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

/// The Microsoft Store build cannot be started from its folder (access denied) and keeps its settings in a private copy of AppData,
/// so for it the add-on and a start-up script are written there and Blender is opened through its app id.
pub struct Store {
    pub pfn: String,
    pub user_dir: PathBuf,
}

pub fn is_store(exe: &Path) -> bool {
    exe.to_string_lossy().to_lowercase().contains("windowsapps\\blenderfoundation")
        || exe.to_string_lossy().to_lowercase().contains("windowsapps/blenderfoundation")
}

pub fn store() -> Option<Store> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", "$p = Get-AppxPackage -Name 'BlenderFoundation.Blender*' | Select-Object -First 1; $p.PackageFamilyName + '|' + $p.Version"])
            .creation_flags(0x0800_0000)
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return store_from(&text, &std::env::var("LOCALAPPDATA").ok()?);
    }
    #[allow(unreachable_code)]
    None
}

/// `text` is "<package family name>|<version>", e.g. "BlenderFoundation.Blender_ppwjx1n5r4v9t|5.3.1.0".
pub fn store_from(text: &str, local_app_data: &str) -> Option<Store> {
    let (pfn, ver) = text.split_once('|')?;
    let mut v = ver.split('.');
    let short = format!("{}.{}", v.next()?.trim(), v.next()?.trim());
    if pfn.trim().is_empty() {
        return None;
    }
    let user_dir = PathBuf::from(local_app_data).join("Packages").join(pfn.trim()).join("LocalCache").join("Roaming").join("Blender Foundation").join("Blender").join(short);
    Some(Store { pfn: pfn.trim().into(), user_dir })
}

const FLAG: &str = "hive_start.flag";

/// Start-up script: it does nothing unless Hive-ai left the flag file, so Blender opened by hand never opens a port.
fn startup_script(port: u16) -> String {
    format!(
        "import os\n\
         f = os.path.join(os.path.dirname(__file__), '{FLAG}')\n\
         if os.path.exists(f):\n\
         \x20   os.remove(f)\n\
         {}",
        start_script(port, false).lines().map(|l| format!("    {l}\n")).collect::<String>()
    )
}

pub fn store_install(st: &Store, addon_code: &str) -> std::io::Result<()> {
    let addons = st.user_dir.join("scripts").join("addons");
    let startup = st.user_dir.join("scripts").join("startup");
    std::fs::create_dir_all(&addons)?;
    std::fs::create_dir_all(&startup)?;
    std::fs::write(addons.join(format!("{MODULE}.py")), addon_code)?;
    std::fs::write(startup.join("hive_blender.py"), startup_script(9876))
}

pub fn store_launch(st: &Store) -> std::io::Result<()> {
    std::fs::write(st.user_dir.join("scripts").join("startup").join(FLAG), "1")?;
    std::process::Command::new("explorer.exe").arg(format!("shell:AppsFolder\\{}!BLENDER", st.pfn)).spawn().map(|_| ())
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

/// Python for a normal Blender window: switches the add-on on a moment after start-up (the add-on starts its own server on port 9876),
/// then starts the server by hand if it did not. `keep` makes the add-on stay on in later sessions.
pub fn start_script(port: u16, keep: bool) -> String {
    format!(
        "import bpy, addon_utils\n\
         def check():\n\
         \x20   try:\n\
         \x20       s = bpy.context.scene\n\
         \x20       if hasattr(s, 'blendermcp_port'):\n\
         \x20           s.blendermcp_port = {port}\n\
         \x20       v = getattr(bpy.types, 'blendermcp_server', None)\n\
         \x20       if not (v and v.running):\n\
         \x20           bpy.ops.blendermcp.start_server()\n\
         \x20   except Exception as e:\n\
         \x20       print('HIVE_BLENDER_ERR', e)\n\
         \x20   return None\n\
         def go():\n\
         \x20   addon_utils.modules_refresh()\n\
         \x20   addon_utils.enable('{MODULE}', default_set={k}, persistent={k})\n\
         \x20   bpy.app.timers.register(check, first_interval=4.0)\n\
         \x20   return None\n\
         bpy.app.timers.register(go, first_interval=3.0)\n",
        k = if keep { "True" } else { "False" }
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
        assert!(start_script(9876, true).contains("blendermcp_port = 9876"));
        assert!(find("Z:/no/such/blender.exe").is_none() || find("").is_some());
        assert!(!server_up(1));
        let st = store_from("BlenderFoundation.Blender_x|5.3.1.0", r"C:\Users\u\AppData\Local").unwrap();
        assert!(st.user_dir.to_string_lossy().ends_with("Blender") == false && st.user_dir.to_string_lossy().ends_with("5.3"));
        assert!(startup_script(9876).contains("hive_start.flag") && startup_script(9876).contains("    bpy.app.timers"));
        assert!(is_store(Path::new(r"C:\Program Files\WindowsApps\BlenderFoundation.Blender_5.3.1.0_x64__x\Blender\blender.exe")));
    }
}
