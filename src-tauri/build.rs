fn main() {
    // tauri-build does not watch the icons, so a new one would not reach the exe.
    println!("cargo:rerun-if-changed=icons");
    tauri_build::build()
}
