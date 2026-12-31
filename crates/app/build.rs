use std::{io::Write as _, path::PathBuf};

/// Packs the helpers for direct copies into the program. `RUSTGATE_HELPERS` names the folder they are in; without it
/// they are missing, and files between servers always go through this computer.
fn helpers() {
    println!("cargo::rerun-if-env-changed=RUSTGATE_HELPERS");
    let (from, to) = (std::env::var_os("RUSTGATE_HELPERS").map(PathBuf::from), PathBuf::from(std::env::var_os("OUT_DIR").expect("set by cargo")));
    for name in ["windows-x64", "linux-x64", "linux-arm64"] {
        let mut packed = vec![];
        if let Some(from) = &from {
            let path = from.join(name);
            println!("cargo::rerun-if-changed={}", path.display());
            match std::fs::read(&path) {
                Ok(d) => { let mut e = flate2::write::DeflateEncoder::new(&mut packed, flate2::Compression::best()); e.write_all(&d).and_then(|()| e.finish().map(|_| ())).expect("packing") }
                Err(e) => println!("cargo::warning=no helper {}: {e}", path.display()),
            }
        }
        std::fs::write(to.join(name), packed).expect("a file for the build");
    }
}

fn main() {
    helpers();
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
