#[path = "src/build_channel.rs"]
mod build_channel;

fn main() {
    println!("cargo:rerun-if-env-changed=TAURI_CONFIG");
    println!("cargo:rerun-if-changed=../../src-tauri/tauri.conf.json");
    let base = std::fs::read_to_string("../../src-tauri/tauri.conf.json").ok();
    let overlay = std::env::var("TAURI_CONFIG").ok();
    let is_dev = build_channel::resolve_is_dev_channel(base.as_deref(), overlay.as_deref());
    println!("cargo:rustc-env=KIVIO_IS_DEV_CHANNEL={is_dev}");
}
