use serde::{Serialize, Serializer};

/// A plain f32 turns 0.4 into 0.4000000059604645 in the model list.
fn one_decimal<S: Serializer>(v: &f32, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_f64((*v as f64 * 10.0).round() / 10.0)
}

#[derive(Serialize, Clone, Copy)]
pub struct Model {
    pub id: &'static str,
    pub name: &'static str,
    pub repo: &'static str,
    pub file: &'static str,
    #[serde(serialize_with = "one_decimal")]
    pub size_gb: f32,
    pub ram_gb: f32,
    /// transformer layers, for the GPU/CPU split
    pub layers: u32,
    /// "general" or "code"
    pub profile: &'static str,
    /// file of the picture projector in the same repo; empty = the model does not see pictures
    pub mmproj: &'static str,
}

const fn m(id: &'static str, name: &'static str, repo: &'static str, file: &'static str, size_gb: f32, ram_gb: f32, layers: u32, profile: &'static str) -> Model {
    Model { id, name, repo, file, size_gb, ram_gb, layers, profile, mmproj: "" }
}

const fn mv(id: &'static str, name: &'static str, repo: &'static str, file: &'static str, mmproj: &'static str, size_gb: f32, ram_gb: f32, layers: u32) -> Model {
    Model { id, name, repo, file, size_gb, ram_gb, layers, profile: "general", mmproj }
}

impl Model {
    pub fn sees(&self) -> bool {
        !self.mmproj.is_empty()
    }
    /// Where the projector lies next to the model file (runtime.rs looks for the same name).
    pub fn mmproj_name(&self) -> String {
        format!("mmproj-{}", self.file)
    }
    pub fn mmproj_url(&self) -> String {
        format!("https://huggingface.co/{}/resolve/main/{}", self.repo, self.mmproj)
    }
}

// shortcut: sizes and layer counts are approximate and the files are not pinned by hash in code
// (SHA-256 is taken from Hugging Face at download time); the Update Center stage pins them.
pub const CATALOG: &[Model] = &[
    m("qwen2.5-0.5b", "Qwen2.5 0.5B Instruct (Q4_K_M)", "Qwen/Qwen2.5-0.5B-Instruct-GGUF", "qwen2.5-0.5b-instruct-q4_k_m.gguf", 0.4, 1.5, 24, "general"),
    m("qwen2.5-1.5b", "Qwen2.5 1.5B Instruct (Q4_K_M)", "Qwen/Qwen2.5-1.5B-Instruct-GGUF", "qwen2.5-1.5b-instruct-q4_k_m.gguf", 1.1, 2.5, 28, "general"),
    m("qwen2.5-3b", "Qwen2.5 3B Instruct (Q4_K_M)", "Qwen/Qwen2.5-3B-Instruct-GGUF", "qwen2.5-3b-instruct-q4_k_m.gguf", 2.0, 4.0, 36, "general"),
    m("llama3.2-3b", "Llama 3.2 3B Instruct (Q4_K_M)", "bartowski/Llama-3.2-3B-Instruct-GGUF", "Llama-3.2-3B-Instruct-Q4_K_M.gguf", 2.0, 4.0, 28, "general"),
    m("qwen2.5-coder-1.5b", "Qwen2.5 Coder 1.5B Instruct (Q4_K_M)", "Qwen/Qwen2.5-Coder-1.5B-Instruct-GGUF", "qwen2.5-coder-1.5b-instruct-q4_k_m.gguf", 1.1, 2.5, 28, "code"),
    m("qwen2.5-coder-3b", "Qwen2.5 Coder 3B Instruct (Q4_K_M)", "Qwen/Qwen2.5-Coder-3B-Instruct-GGUF", "qwen2.5-coder-3b-instruct-q4_k_m.gguf", 2.1, 4.0, 36, "code"),
    // Candidates for weak PCs (4 GB video memory): the default stays Qwen2.5 3B until the benchmark on the real PC decides.
    m("qwen3-4b", "Qwen3 4B (Q4_K_M)", "Qwen/Qwen3-4B-GGUF", "Qwen3-4B-Q4_K_M.gguf", 2.5, 4.5, 36, "general"),
    // Sees pictures (photos, screenshots, references); not picked by Auto Select for plain text.
    mv("qwen2.5-vl-3b", "Qwen2.5-VL 3B (понимает картинки, Q4_K_M)", "ggml-org/Qwen2.5-VL-3B-Instruct-GGUF", "Qwen2.5-VL-3B-Instruct-Q4_K_M.gguf", "mmproj-Qwen2.5-VL-3B-Instruct-Q8_0.gguf", 2.8, 5.0, 36),
    m("phi4-mini", "Phi-4 mini 3.8B Instruct (Q4_K_M)", "bartowski/microsoft_Phi-4-mini-instruct-GGUF", "microsoft_Phi-4-mini-instruct-Q4_K_M.gguf", 2.5, 4.5, 32, "general"),
];

pub fn find(id: &str) -> Option<&'static Model> {
    CATALOG.iter().find(|m| m.id == id)
}

pub fn url(m: &Model) -> String {
    format!("https://huggingface.co/{}/resolve/main/{}", m.repo, m.file)
}

pub fn recommend(class: &str) -> &'static str {
    match class {
        "A" | "B" | "C" => "qwen2.5-3b",
        "D" => "qwen2.5-1.5b",
        _ => "qwen2.5-0.5b",
    }
}

pub fn is_code(text: &str) -> bool {
    let t = text.to_lowercase();
    ["```", "def ", "function", "class ", "код", "функци", "скрипт", "python", "javascript", "rust", "sql", "ошибк", "debug", "compile"].iter().any(|k| t.contains(k))
}

pub fn is_hard(text: &str) -> bool {
    let t = text.to_lowercase();
    text.chars().count() > 300 || is_code(text) || ["алгоритм", "докаж", "проанализ", "сравни", "подробно", "почему"].iter().any(|k| t.contains(k))
}

/// Auto Select, local only. Picks among installed models: for a simple message the fastest (measured speed
/// when known, else the smallest); for a complex one the strongest that fits in RAM, a code model for code.
/// `speed(id)` is the measured tokens/s. Returns the model and the reason shown to the user.
// shortcut: strength = file size; no quality benchmark yet (Benchmark stage).
pub fn route<'a>(installed: &[&'a Model], text: &str, ram_gb: f64, speed: impl Fn(&str) -> Option<f64>) -> Option<(&'a Model, &'static str)> {
    // the picture model is chosen only when there is a picture (see chat_send)
    let text_only: Vec<&Model> = installed.iter().copied().filter(|m| !m.sees()).collect();
    let installed: &[&Model] = if text_only.is_empty() { installed } else { &text_only };
    let mut fit: Vec<&Model> = installed.iter().copied().filter(|m| (m.ram_gb as f64) <= ram_gb * 0.85).collect();
    if fit.is_empty() {
        fit = installed.to_vec();
    }
    fit.sort_by(|a, b| a.size_gb.total_cmp(&b.size_gb));
    if fit.len() == 1 {
        return Some((fit[0], "установлена одна подходящая модель"));
    }
    if is_code(text) {
        if let Some(m) = fit.iter().rev().find(|m| m.profile == "code") {
            return Some((m, "код: берётся специализированная модель"));
        }
    }
    if is_hard(text) {
        let general: Vec<&Model> = fit.iter().copied().filter(|m| m.profile == "general").collect();
        return general.last().or(fit.last()).map(|m| (*m, "сложный запрос: берётся самая сильная из установленных"));
    }
    if fit.iter().all(|m| speed(m.id).is_some()) {
        return fit.iter().max_by(|a, b| speed(a.id).unwrap().total_cmp(&speed(b.id).unwrap())).map(|m| (*m, "простой запрос: берётся самая быстрая по замеру"));
    }
    fit.first().map(|m| (*m, "простой запрос: берётся самая быстрая модель"))
}

/// Layers to offload to the GPU: 99 = everything, 0 = none, between = hybrid (the rest runs on the CPU).
pub fn gpu_layers(m: &Model, vram_gb: f64) -> u32 {
    let usable = vram_gb * 0.85 - 0.6; // room for the context cache and the driver
    let size = m.size_gb as f64;
    if usable >= size * 1.1 {
        99
    } else if usable < size * 0.1 {
        0
    } else {
        ((m.layers as f64 * usable / size).floor() as u32).clamp(1, m.layers.saturating_sub(1))
    }
}

/// Rough speed in tokens/s before any measurement.
// shortcut: memory-bandwidth rule of thumb by PC class, not a measurement; replaced by the measured value after the first reply.
pub fn estimate_tps(m: &Model, class: &str, ngl: u32) -> f64 {
    let bw: f64 = match class {
        "A" => 300.0,
        "B" => 200.0,
        "C" => 100.0,
        "D" => 20.0,
        "E" => 12.0,
        _ => 8.0,
    };
    let bw = if ngl >= 99 { bw } else { bw.min(20.0) };
    (0.6 * bw / m.size_gb as f64 * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<&'static Model> {
        CATALOG[..6].iter().collect() // the original six; the router test predates the candidates
    }

    #[test]
    fn size_is_serialized_without_float_noise() {
        for m in CATALOG {
            let v = serde_json::to_value(m).unwrap()["size_gb"].to_string();
            assert!(v.split('.').nth(1).map_or(true, |d| d.len() == 1), "{} {v}", m.id);
        }
    }

    #[test]
    fn router_picks_by_complexity_ram_code_and_speed() {
        let none = |_: &str| None;
        let a = all();
        assert_eq!(route(&a, "привет", 16.0, none).unwrap().0.id, "qwen2.5-0.5b");
        assert_eq!(route(&a, "докажи теорему", 16.0, none).unwrap().0.id, "llama3.2-3b");
        assert_eq!(route(&a, "найди ошибку в моём коде", 16.0, none).unwrap().0.id, "qwen2.5-coder-3b");
        // 3B needs ~4 GB; with 4 GB of RAM it does not fit
        assert_eq!(route(&a, "найди ошибку в моём коде", 4.0, none).unwrap().0.id, "qwen2.5-coder-1.5b");
        assert_eq!(route(&[&CATALOG[1]], "привет", 8.0, none).unwrap().0.id, "qwen2.5-1.5b");
        assert!(route(&[], "x", 8.0, none).is_none());
        // the picture model is never taken for plain text while a text model is installed, and is the fallback when alone
        let vl = find("qwen2.5-vl-3b").unwrap();
        assert!(vl.sees() && vl.mmproj_name() == "mmproj-Qwen2.5-VL-3B-Instruct-Q4_K_M.gguf" && vl.mmproj_url().ends_with("mmproj-Qwen2.5-VL-3B-Instruct-Q8_0.gguf"));
        assert_eq!(route(&[vl, &CATALOG[1]], "докажи теорему", 16.0, none).unwrap().0.id, "qwen2.5-1.5b");
        assert_eq!(route(&[vl], "привет", 16.0, none).unwrap().0.id, "qwen2.5-vl-3b");
        let fast = |id: &str| Some(if id == "qwen2.5-1.5b" { 30.0 } else { 10.0 });
        let two = [&CATALOG[0], &CATALOG[1]];
        assert_eq!(route(&two, "привет", 8.0, fast).unwrap().0.id, "qwen2.5-1.5b");
    }

    #[test]
    fn gpu_split() {
        let m3 = find("qwen2.5-3b").unwrap();
        assert_eq!(gpu_layers(m3, 4.0), 99); // GTX 1050 Ti 4 GB: 3B fits entirely
        assert_eq!(gpu_layers(m3, 2.0), 19); // hybrid
        assert_eq!(gpu_layers(m3, 0.5), 0);
        assert!(estimate_tps(m3, "C", 99) > estimate_tps(m3, "C", 10));
    }
}
