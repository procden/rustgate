//! File dialogs. Every place that uses one also accepts a typed path.

use std::{path::PathBuf, sync::{Arc, Mutex, mpsc}};

use egui::{Context, Ui};

use crate::theme::icon;

/// What a dialog asks for.
pub enum Ask { Files(&'static [&'static str]), Folder, Save(String) }

impl Ask {
    fn show(self) -> Vec<PathBuf> {
        let d = rfd::FileDialog::new();
        match self {
            Ask::Files(extensions) => {
                let d = if extensions.is_empty() { d } else { d.add_filter("Supported files", extensions) };
                d.add_filter("All files", &["*"]).pick_files().unwrap_or_default()
            }
            Ask::Folder => d.pick_folder().into_iter().collect(),
            // The dialog itself asks before replacing a file.
            Ask::Save(name) => d.set_file_name(name).save_file().into_iter().collect(),
        }
    }
}

/// A dialog that may still be open. Windows waits for it; elsewhere the program goes on meanwhile, because
/// the desktop would otherwise report that it hangs.
pub struct Dialog(mpsc::Receiver<Vec<PathBuf>>);

impl Dialog {
    pub fn open(ctx: &Context, ask: Ask) -> Self {
        let (tx, rx) = mpsc::channel();
        if cfg!(windows) { let _ = tx.send(ask.show()); } else {
            let (ctx, window) = (ctx.clone(), ctx.viewport_id());
            let _ = std::thread::Builder::new().name("dialog".into()).spawn(move || { let _ = tx.send(ask.show()); ctx.request_repaint_of(window); });
        }
        Self(rx)
    }

    /// What was chosen, once the dialog is closed. Nothing if it was cancelled.
    pub fn done(&self) -> Option<Vec<PathBuf>> {
        match self.0.try_recv() { Ok(l) => Some(l), Err(mpsc::TryRecvError::Empty) => None, Err(mpsc::TryRecvError::Disconnected) => Some(vec![]) }
    }
}

/// Whether file dialogs exist here. Linux shows them through the desktop or through zenity.
pub fn supported() -> bool {
    static S: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        let var = std::env::var_os;
        cfg!(windows)
            || var("DBUS_SESSION_BUS_ADDRESS").is_some()
            || var("XDG_RUNTIME_DIR").is_some_and(|d| PathBuf::from(d).join("bus").exists())
            || var("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("zenity").is_file()))
    });
    *S
}

/// A dialog that belongs to a button, and the last frame that showed the button.
type Open = Option<(Arc<Mutex<Dialog>>, u64)>;

/// Opens a dialog on `clicked`, and returns what was chosen in the frame after it was closed. If whatever holds
/// the button was closed meanwhile, the answer is dropped: it must not end up in another connection.
/// The place in the source tells the buttons apart.
#[track_caller]
fn ask(ui: &Ui, clicked: bool, what: impl FnOnce() -> Ask) -> Vec<PathBuf> {
    let (ctx, id) = (ui.ctx(), ui.scope_id().with(std::panic::Location::caller()));
    let now = ctx.cumulative_pass_nr();
    let mut open = ctx.data(|d| d.get_temp::<Open>(id)).flatten().filter(|(_, seen)| seen + 1 >= now);
    if clicked && open.is_none() { open = Some((Arc::new(Mutex::new(Dialog::open(ctx, what()))), now)) }
    let done = open.as_ref().and_then(|(d, _)| d.lock().expect("lock").done());
    let open = if done.is_some() { None } else { open.map(|(d, _)| (d, now)) };
    ctx.data_mut(|d| d.insert_temp::<Open>(id, open));
    done.unwrap_or_default()
}

#[track_caller]
fn browse(ui: &mut Ui, what: impl FnOnce() -> Ask) -> Vec<PathBuf> {
    if !supported() { return vec![] }
    let clicked = ui.button(format!("{}  Browse…", icon::FOLDER_OPEN)).clicked();
    ask(ui, clicked, what)
}

#[track_caller]
pub fn open(ui: &mut Ui, extensions: &'static [&'static str]) -> Vec<PathBuf> { browse(ui, || Ask::Files(extensions)) }

#[track_caller]
pub fn folder(ui: &mut Ui) -> Option<PathBuf> { browse(ui, || Ask::Folder).pop() }

/// Asks where to save: a file with this name, or several files in a folder.
#[track_caller]
pub fn save(ui: &mut Ui, name: Option<&str>) -> Option<PathBuf> { browse(ui, || name.map_or(Ask::Folder, |n| Ask::Save(n.into()))).pop() }

/// Asks for a folder with a button of its own.
#[track_caller]
pub fn folder_by(ui: &Ui, clicked: bool) -> Option<PathBuf> { ask(ui, clicked, || Ask::Folder).pop() }

/// Where to save something under this name: asked for on Windows, otherwise in the folder for downloads.
pub fn target(name: &str, dir: &str) -> Option<PathBuf> { if cfg!(windows) { Ask::Save(name.into()).show().pop() } else { Some(PathBuf::from(dir).join(name)) } }

pub fn home() -> PathBuf { std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default() }

/// The user's documents folder, or the closest there is.
pub fn documents() -> PathBuf {
    let home = home();
    let docs = home.join("Documents");
    if docs.is_dir() { docs } else { home }
}

/// Where WinBox keeps its list by default.
pub fn winbox_list() -> Option<PathBuf> {
    let p = if cfg!(windows) { PathBuf::from(std::env::var_os("APPDATA")?).join("Mikrotik").join("Winbox") } else { home().join(".local/share/MikroTik/WinBox") }.join("Addresses.cdb");
    p.exists().then_some(p)
}

/// Opens a folder in the file manager; for a file the folder it is in.
pub fn show(path: &str) {
    let p = std::path::Path::new(path);
    let dir = if p.is_dir() { Some(p) } else { p.parent() };
    // Only folders are opened: a file would be run.
    if let Some(d) = dir.filter(|d| d.is_dir()) { let _ = std::process::Command::new(if cfg!(windows) { "explorer.exe" } else { "xdg-open" }).arg(d).spawn(); }
}
