use serde::Serialize;
use std::{path::Path, process::Command};
use sysinfo::{Disks, System};

#[derive(Serialize, Clone)]
pub struct Gpu {
    pub name: String,
    pub vram_mb: Option<u64>,
}

#[derive(Serialize, Clone)]
pub struct Hardware {
    pub cpu: String,
    pub cores: usize,
    pub ram_gb: f64,
    pub free_disk_gb: f64,
    pub avx2: bool,
    pub gpu: Option<Gpu>,
    pub class: String,
}

/// Run a child process without flashing a console window on Windows.
pub fn quiet(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

#[cfg(target_arch = "x86_64")]
fn avx2() -> bool {
    is_x86_feature_detected!("avx2")
}
#[cfg(not(target_arch = "x86_64"))]
fn avx2() -> bool {
    false
}

fn detect_gpu() -> Option<Gpu> {
    if let Ok(o) = quiet(Command::new("nvidia-smi").args([
        "--query-gpu=name,memory.total",
        "--format=csv,noheader,nounits",
    ]))
    .output()
    {
        let s = String::from_utf8_lossy(&o.stdout);
        if o.status.success() {
            if let Some(line) = s.lines().next() {
                let mut p = line.split(',');
                if let (Some(n), Some(m)) = (p.next(), p.next()) {
                    if let Ok(mb) = m.trim().parse() {
                        return Some(Gpu { name: n.trim().into(), vram_mb: Some(mb) });
                    }
                }
            }
        }
    }
    // Non-NVIDIA: name only, VRAM unknown (WMI reports it capped at 4 GB).
    let o = quiet(Command::new("powershell").args([
        "-NoProfile",
        "-Command",
        "(Get-CimInstance Win32_VideoController).Name",
    ]))
    .output()
    .ok()?;
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.contains("Basic") && !l.contains("Remote"))
        .map(|n| Gpu { name: n.into(), vram_mb: None })
}

pub fn classify(vram_gb: f64, has_gpu: bool, ram_gb: f64) -> &'static str {
    // Thresholds sit below the nominal sizes: Windows reports ~7.5 GB on an 8 GB PC
    // (memory reserved for the iGPU/firmware), and 15.x on 16 GB.
    if vram_gb >= 11.0 && ram_gb >= 28.0 {
        "A"
    } else if vram_gb >= 5.5 && ram_gb >= 14.0 {
        "B"
    } else if has_gpu && ram_gb >= 7.0 {
        "C"
    } else if ram_gb >= 7.0 {
        "D"
    } else if ram_gb >= 3.5 {
        "E"
    } else {
        "F"
    }
}

pub fn detect(dir: &Path) -> Hardware {
    let mut sys = System::new();
    sys.refresh_memory();
    sys.refresh_cpu_all();
    let ram_gb = sys.total_memory() as f64 / 1e9;
    let disks = Disks::new_with_refreshed_list();
    let free = disks
        .iter()
        .filter(|d| dir.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map_or(0, |d| d.available_space());
    let gpu = detect_gpu();
    let vram_gb = gpu.as_ref().and_then(|g| g.vram_mb).unwrap_or(0) as f64 / 1024.0;
    Hardware {
        cpu: sys.cpus().first().map_or("?".into(), |c| c.brand().trim().to_string()),
        cores: sys.physical_core_count().unwrap_or(sys.cpus().len()),
        ram_gb,
        free_disk_gb: free as f64 / 1e9,
        avx2: avx2(),
        class: classify(vram_gb, gpu.is_some(), ram_gb).to_string(),
        gpu,
    }
}

#[cfg(test)]
mod tests {
    use super::classify;

    #[test]
    fn classes() {
        assert_eq!(classify(4.0, true, 8.0), "C"); // GTX 1050 Ti, 8 GB RAM
        assert_eq!(classify(4.0, true, 7.5), "C"); // same PC as Windows reports it
        assert_eq!(classify(24.0, true, 64.0), "A");
        assert_eq!(classify(8.0, true, 16.0), "B");
        assert_eq!(classify(0.0, false, 16.0), "D");
        assert_eq!(classify(0.0, false, 6.0), "E");
        assert_eq!(classify(0.0, false, 3.0), "F");
    }
}

pub fn total_ram_gb() -> f64 {
    let mut sys = System::new();
    sys.refresh_memory();
    sys.total_memory() as f64 / 1e9
}
