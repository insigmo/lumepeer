use std::path::Path;

/// `frontendDist` of `tauri.conf.json`.
const PAGE: &str = "../../desktop/dist-mobile";

fn main() -> std::io::Result<()> {
    // Tauri compiles the page in and refuses to go on without one, which would
    // stop every `cargo build --workspace` that never opens this application.
    // `tauri android build` makes the real page before it comes here.
    let index = Path::new(PAGE).join("index.html");
    if !index.exists() {
        std::fs::create_dir_all(PAGE)?;
        std::fs::write(index, "<!doctype html>\n")?;
    }
    tauri_build::build();
    Ok(())
}
