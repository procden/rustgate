fn main() {
    println!("cargo::rerun-if-changed=res");
    let version = concat!("\"FileVersion\", \"", env!("CARGO_PKG_VERSION"), "\"");
    assert!(include_str!("res/app.rc").contains(version), "res/app.rc names another version than Cargo.toml");
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        embed_resource::compile("res/app.rc", embed_resource::NONE).manifest_required().expect("Windows resources");
        // Media Foundation is missing on some Windows editions; load it on first use instead of at start.
        println!("cargo::rustc-link-arg-bins=/DELAYLOAD:mfplat.dll");
        println!("cargo::rustc-link-arg-bins=delayimp.lib");
    }
}
