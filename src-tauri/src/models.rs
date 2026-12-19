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
