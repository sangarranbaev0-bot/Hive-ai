// The Tauri-built NSIS installer is embedded as the payload. Without it (local check) an empty file stands in.
fn main() {
    println!("cargo:rerun-if-env-changed=HIVE_PAYLOAD");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("empty.bin");
    let path = match std::env::var("HIVE_PAYLOAD") {
        Ok(p) if !p.is_empty() => p,
        _ => {
            std::fs::write(&out, []).unwrap();
            out.to_string_lossy().into_owned()
        }
    };
    println!("cargo:rerun-if-changed={path}");
    println!("cargo:rustc-env=HIVE_PAYLOAD_PATH={path}");
}
