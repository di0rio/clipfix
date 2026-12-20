fn main() {
    // Re-embed the static frontend when it changes.
    println!("cargo:rerun-if-changed=../src");
    tauri_build::build()
}
