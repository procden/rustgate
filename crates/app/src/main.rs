#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod bidi;
mod clipboard;
mod complete;
mod downloads;
mod editor;
mod explorer;
mod export;
mod files;
mod fonts;
mod home;
mod import;
mod keys;
mod launch;
mod library;
mod palette;
mod quick;
mod router;
mod screen;
mod session;
mod settings;
mod sidebar;
mod split;
mod term;
mod theme;
mod toast;
mod tools;
mod window;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod winkeys;

use std::path::PathBuf;

/// `vault.rgvault` next to the program makes it portable; otherwise the per-user data folder is used.
fn vault_path() -> PathBuf {
    const FILE: &str = "vault.rgvault";
    if let Some(dir) = std::env::var_os("RUSTGATE_DATA") {
        return PathBuf::from(dir).join(FILE);
    }
    let portable = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join(FILE)));
    if let Some(p) = portable.filter(|p| p.exists()) {
        return p;
    }
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))
    };
    base.unwrap_or_default().join("RustGate").join(FILE)
}

fn app_icon() -> std::sync::Arc<egui::IconData> {
    static ICON: std::sync::LazyLock<std::sync::Arc<egui::IconData>> = std::sync::LazyLock::new(|| eframe::icon_data::from_png_bytes(include_bytes!("../res/icon.png")).expect("bundled icon").into());
    ICON.clone()
}

fn main() -> eframe::Result {
    // The TLS libraries write session keys to the file this names, which would expose traffic.
    // SAFETY: no other thread exists yet.
    unsafe { std::env::remove_var("SSLKEYLOGFILE") };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("RustGate").with_inner_size([1280.0, 800.0]).with_min_inner_size([760.0, 480.0]).with_icon(app_icon()),
        ..Default::default()
    };
    eframe::run_native("RustGate", options, Box::new(|cc| {
        theme::apply(&cc.egui_ctx);
        theme::add_fonts(&cc.egui_ctx);
        Ok(Box::new(app::App::new(vault_path())?))
    }))
}
