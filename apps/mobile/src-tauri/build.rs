use std::path::Path;

/// `frontendDist` of `tauri.conf.json`.
const PAGE: &str = "../../desktop/dist-mobile";

fn main() {
    // Tauri compiles the page in and refuses to go on without one, which would
    // stop every `cargo build --workspace` that never opens this application.
    // `tauri android build` makes the real page before it comes here.
    let index = Path::new(PAGE).join("index.html");
    if !index.exists() {
        std::fs::create_dir_all(PAGE).expect("the page's folder can be created");
        std::fs::write(index, "<!doctype html>\n").expect("a stand-in page can be written");
    }
    tauri_build::build();
}
