fn main() {
    println!("cargo:rerun-if-env-changed=TAURI_CONFIG");
    let is_dev = std::env::var("TAURI_CONFIG").ok().is_some_and(|raw| {
        raw.contains("\"com.zmair.kivio.dev\"") || raw.contains("\"com.zmair.kivio.test\"")
    });
    println!("cargo:rustc-env=KIVIO_IS_DEV_CHANNEL={is_dev}");
}
