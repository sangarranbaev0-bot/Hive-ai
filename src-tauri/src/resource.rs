//! Smart Resource Engine: load monitor and performance modes (ECO / BALANCED / PERFORMANCE).
use std::sync::{atomic::{AtomicI64, Ordering::SeqCst}, Mutex};
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};

static LAST_USE: AtomicI64 = AtomicI64::new(0);
static SYS: Mutex<Option<System>> = Mutex::new(None);

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}
/// Any use of the model (a request, a streamed token, an agent step) postpones the idle unload.
pub fn touch() {
    LAST_USE.store(now(), SeqCst);
}
pub fn idle_secs() -> i64 {
    now() - LAST_USE.load(SeqCst).max(1)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode { Eco, Balanced, Performance }

impl Mode {
    pub fn parse(s: Option<&str>) -> Mode {
        match s { Some("eco") => Mode::Eco, Some("performance") => Mode::Performance, _ => Mode::Balanced }
    }
    /// 0 = llama.cpp default.
    pub fn threads(self, cores: usize) -> u32 {
        match self { Mode::Eco => (cores / 2).max(1) as u32, Mode::Balanced => 0, Mode::Performance => cores.max(1) as u32 }
    }
    pub fn ctx_cap(self, ctx: u32) -> u32 {
        if self == Mode::Eco { ctx.min(4096) } else { ctx }
    }
    /// Seconds of idle time after which the model is unloaded to free memory; 0 = never.
    pub fn idle_limit(self) -> i64 {
        match self { Mode::Eco => 300, Mode::Balanced => 1800, Mode::Performance => 0 }
    }
}

#[derive(serde::Serialize, Debug, PartialEq)]
pub struct GpuLoad { pub name: String, pub util: u32, pub vram_used_mb: u32, pub vram_total_mb: u32, pub temp_c: Option<u32> }

/// One line of `nvidia-smi --query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu --format=csv,noheader,nounits`.
pub fn parse_nvidia(out: &str) -> Option<GpuLoad> {
    let p: Vec<&str> = out.lines().next()?.split(',').map(|s| s.trim()).collect();
    if p.len() < 5 {
        return None;
    }
    Some(GpuLoad { name: p[0].to_string(), util: p[1].parse().ok()?, vram_used_mb: p[2].parse().ok()?, vram_total_mb: p[3].parse().ok()?, temp_c: p[4].parse().ok() })
}

/// None without an NVIDIA card or driver (AMD/Intel cards are not monitored).
pub fn gpu() -> Option<GpuLoad> {
    let mut cmd = std::process::Command::new("nvidia-smi");
    cmd.args(["--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu", "--format=csv,noheader,nounits"]);
    let o = crate::hw::quiet(&mut cmd).output().ok().filter(|o| o.status.success())?;
    parse_nvidia(&String::from_utf8_lossy(&o.stdout))
}

#[derive(serde::Serialize)]
pub struct Load { pub cpu: f32, pub ram_used_mb: u64, pub ram_total_mb: u64, pub cores: usize, pub gpu: Option<GpuLoad> }

pub fn sample() -> Load {
    let mut g = SYS.lock().unwrap();
    let sys = g.get_or_insert_with(|| System::new_with_specifics(RefreshKind::new().with_cpu(CpuRefreshKind::everything()).with_memory(MemoryRefreshKind::everything())));
    sys.refresh_cpu_usage();
    sys.refresh_memory();
    Load { cpu: sys.global_cpu_usage(), ram_used_mb: sys.used_memory() / 1_000_000, ram_total_mb: sys.total_memory() / 1_000_000, cores: sys.cpus().len(), gpu: gpu() }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn modes() {
        assert_eq!(Mode::parse(Some("eco")), Mode::Eco);
        assert_eq!(Mode::parse(Some("x")), Mode::Balanced);
        assert_eq!(Mode::Eco.threads(4), 2);
        assert_eq!(Mode::Eco.threads(1), 1);
        assert_eq!(Mode::Balanced.threads(4), 0);
        assert_eq!(Mode::Performance.threads(8), 8);
        assert_eq!(Mode::Eco.ctx_cap(8192), 4096);
        assert_eq!(Mode::Performance.ctx_cap(8192), 8192);
        assert_eq!(Mode::Performance.idle_limit(), 0);
        touch();
        assert!(idle_secs() < 5);
        let g = parse_nvidia("NVIDIA GeForce GTX 1050 Ti, 37, 1204, 4096, 52\n").unwrap();
        assert_eq!((g.util, g.vram_total_mb, g.temp_c), (37, 4096, Some(52)));
        assert_eq!(parse_nvidia("No devices were found"), None);
        assert_eq!(parse_nvidia("X, [N/A], 1, 2, 3"), None);
    }
}
