use serde::Serialize;

#[derive(Serialize, Clone, Copy)]
pub struct Model {
    pub id: &'static str,
    pub name: &'static str,
    pub repo: &'static str,
    pub file: &'static str,
    pub size_gb: f32,
    pub ram_gb: f32,
}

// shortcut: three small Qwen2.5 models, sizes approximate; real catalog and
// checksums come with the Model Manager stage.
pub const CATALOG: &[Model] = &[
    Model { id: "qwen2.5-0.5b", name: "Qwen2.5 0.5B Instruct (Q4_K_M)", repo: "Qwen/Qwen2.5-0.5B-Instruct-GGUF", file: "qwen2.5-0.5b-instruct-q4_k_m.gguf", size_gb: 0.4, ram_gb: 1.5 },
    Model { id: "qwen2.5-1.5b", name: "Qwen2.5 1.5B Instruct (Q4_K_M)", repo: "Qwen/Qwen2.5-1.5B-Instruct-GGUF", file: "qwen2.5-1.5b-instruct-q4_k_m.gguf", size_gb: 1.1, ram_gb: 2.5 },
    Model { id: "qwen2.5-3b", name: "Qwen2.5 3B Instruct (Q4_K_M)", repo: "Qwen/Qwen2.5-3B-Instruct-GGUF", file: "qwen2.5-3b-instruct-q4_k_m.gguf", size_gb: 2.0, ram_gb: 4.0 },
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

/// Auto Select, local only. Picks among installed models: the smallest for a simple message,
/// the largest that fits in RAM for a complex one. Returns the model and the reason shown to the user.
// shortcut: keyword/length heuristics over a general-purpose catalog; becomes benchmark-driven in the Benchmark stage.
pub fn route<'a>(installed: &[&'a Model], text: &str, ram_gb: f64) -> Option<(&'a Model, &'static str)> {
    let mut fit: Vec<&Model> = installed.iter().copied().filter(|m| (m.ram_gb as f64) <= ram_gb * 0.85).collect();
    if fit.is_empty() {
        fit = installed.to_vec();
    }
    fit.sort_by(|a, b| a.size_gb.total_cmp(&b.size_gb));
    let t = text.to_lowercase();
    let hard = text.chars().count() > 300
        || ["```", "def ", "function", "class ", "ошибк", "алгоритм", "код", "докаж", "проанализ", "сравни", "подробно", "почему", "debug"]
            .iter()
            .any(|k| t.contains(k));
    if fit.len() == 1 {
        return Some((fit[0], "установлена одна подходящая модель"));
    }
    if hard {
        fit.last().map(|m| (*m, "сложный запрос: берётся самая сильная из установленных"))
    } else {
        fit.first().map(|m| (*m, "простой запрос: берётся самая быстрая модель"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn router_picks_by_complexity_and_ram() {
        let all: Vec<&Model> = CATALOG.iter().collect();
        assert_eq!(route(&all, "привет", 16.0).unwrap().0.id, "qwen2.5-0.5b");
        assert_eq!(route(&all, "найди ошибку в моём коде", 16.0).unwrap().0.id, "qwen2.5-3b");
        // 3B needs ~4 GB; with 4 GB of RAM it does not fit, so the 1.5B is the strongest allowed
        assert_eq!(route(&all, "найди ошибку в моём коде", 4.0).unwrap().0.id, "qwen2.5-1.5b");
        assert_eq!(route(&[&CATALOG[1]], "привет", 8.0).unwrap().0.id, "qwen2.5-1.5b");
        assert!(route(&[], "x", 8.0).is_none());
    }
}
