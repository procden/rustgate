//! File dialogs, which exist only on Windows. Every place that uses one also accepts a typed path.

use std::path::PathBuf;

use egui::Ui;

use crate::theme::icon;

/// Whether file dialogs exist here.
pub const SUPPORTED: bool = cfg!(windows);

/// Asks for a file name straight away.
pub fn save_as(_name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    return rfd::FileDialog::new().set_file_name(_name).save_file();
    #[cfg(not(windows))]
    None
}

#[cfg(windows)]
pub fn open(ui: &mut Ui, extensions: &[&str]) -> Vec<PathBuf> {
    if !ui.button(format!("{}  Browse…", icon::FOLDER_OPEN)).clicked() { return vec![] }
    let mut d = rfd::FileDialog::new();
    if !extensions.is_empty() { d = d.add_filter("Supported files", extensions) }
    d.add_filter("All files", &["*"]).pick_files().unwrap_or_default()
}

#[cfg(windows)]
pub fn folder(ui: &mut Ui) -> Option<PathBuf> { save(ui, None) }

#[cfg(not(windows))]
pub fn folder(_: &mut Ui) -> Option<PathBuf> { None }

/// Asks where to save. The dialog itself asks before replacing a file.
#[cfg(windows)]
pub fn save(ui: &mut Ui, name: Option<&str>) -> Option<PathBuf> {
    if !ui.button(format!("{}  Browse…", icon::FOLDER_OPEN)).clicked() { return None }
    match name { Some(n) => rfd::FileDialog::new().set_file_name(n).save_file(), None => rfd::FileDialog::new().pick_folder() }
}

#[cfg(not(windows))]
pub fn open(_: &mut Ui, _: &[&str]) -> Vec<PathBuf> { let _ = icon::FOLDER_OPEN; vec![] }

#[cfg(not(windows))]
pub fn save(_: &mut Ui, _: Option<&str>) -> Option<PathBuf> { None }

pub fn home() -> PathBuf { std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default() }

/// The user's documents folder, or the closest there is.
pub fn documents() -> PathBuf {
    let home = home();
    let docs = home.join("Documents");
    if docs.is_dir() { docs } else { home }
}

/// Where WinBox keeps its list by default.
pub fn winbox_list() -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os("APPDATA")?).join("Mikrotik").join("Winbox").join("Addresses.cdb");
    p.exists().then_some(p)
}

/// Opens a folder in the file manager; for a file the folder it is in.
pub fn show(path: &str) {
    let p = std::path::Path::new(path);
    let dir = if p.is_dir() { Some(p) } else { p.parent() };
    // Only folders are opened: a file would be run.
    if let Some(d) = dir.filter(|d| d.is_dir()) { let _ = std::process::Command::new(if cfg!(windows) { "explorer.exe" } else { "xdg-open" }).arg(d).spawn(); }
}
