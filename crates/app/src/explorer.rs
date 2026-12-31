//! Files on a server, alone or beside the files of this computer.

use std::{collections::{BTreeSet, HashMap, HashSet}, path::{Path, PathBuf}, sync::{Arc, mpsc::{Receiver, channel}}};

use egui::{Align, Key, Layout, RichText, Sense, TextEdit, Ui};
use egui_extras::{Column, TableBuilder};
use rustgate_core::{Connection, model::FileSettings};
use rustgate_proto::files::{Answer, Command, Entry, FilesSession, Job, JobState, Kind, MAX_EDIT, Policy, Unfinished, above, join, list::{local_name, mode_text}};

use crate::{code::{self, Code}, complete::{Complete, Style}, files, sidebar::item, theme::{self, icon}, transfers};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Column_ { Name, Size, Modified, Mode }

/// What a click in one of the two lists asks for.
enum Do {
    Go(String), Refresh, Home,
    /// Reads a folder to complete what is typed.
    Complete(String),
    /// Copies the chosen files to the other side.
    Copy, Edit(String), NewFolder, Rename(String), Delete, Mode(String), CopyPath(String), Find(String), StopFind,
    /// Files dragged over from the other side.
    Take(Vec<String>), SaveTo, Choose,
    /// Copies the chosen files to another connection.
    Send,
    /// Files dragged over from another session.
    Bring(Arc<Dragged>),
}

struct Pane {
    /// The session it belongs to.
    tab: u64,
    local: bool,
    path: String,
    /// What is typed in the path field.
    typed: String,
    complete: Complete,
    /// The home folder, once it is known.
    home: String,
    entries: Vec<Entry>,
    sort: (Column_, bool),
    filter: String,
    filtering: bool,
    /// Results of a search below this folder, by full path, and whether it stopped early.
    found: Option<(Vec<Entry>, bool)>,
    selected: BTreeSet<String>,
    last: Option<String>,
    busy: bool,
    error: Option<String>,
}

/// Files being dragged: from which session and side, and their full paths with whether each is a folder.
pub struct Dragged { pub tab: u64, pub local: bool, names: Vec<String>, pub items: Vec<(String, bool)> }

/// What needs another session.
pub enum Wish { Send(Vec<(String, bool)>), Take { from: u64, items: Vec<(String, bool)>, folder: String } }

enum Wait { Home, KnowHome, Complete(String), List(String), Find, Change, Load(String), Check, Save, Look(String) }

enum Dialog { NewFolder(bool, String), Rename(String, String), Delete(Vec<(String, bool)>), Mode(String, u32) }

struct Editor {
    path: String, code: Code,
    /// The text as it was read or saved last, and exactly what was on the server.
    original: String, there: Vec<u8>,
    /// Lines end as on Windows.
    windows: bool,
    /// The file does not exist yet.
    new: bool,
    saving: bool, changed: bool, closing: bool, error: Option<String>,
    /// What is being saved. The user can go on typing meanwhile.
    sent: String,
}

impl Editor {
    fn new(path: String, there: Vec<u8>) -> Option<Self> {
        let raw = String::from_utf8(there.clone()).ok()?;
        let windows = raw.contains("\r\n") && raw.replace("\r\n", "\n").replace('\n', "\r\n") == raw;
        let original = if windows { raw.replace("\r\n", "\n") } else { raw };
        // Programs and pictures are sometimes valid text by accident.
        if original.contains('\0') { return None }
        Some(Self { code: Code::new(original.clone(), code::lang(&path, &original)), path, original, there, windows, new: false, saving: false, changed: false, closing: false, error: None, sent: String::new() })
    }

    fn unsaved(&self) -> bool { self.new || self.code.text != self.original }

    fn bytes_of(&self, text: &str) -> Vec<u8> { if self.windows { text.replace('\n', "\r\n").into_bytes() } else { text.as_bytes().to_vec() } }
}

/// Chooses a file by typing its path or clicking through the folders.
struct Finder { typed: String, here: String, dir: Option<String>, list: Result<Vec<Entry>, String>, asked: Option<String>, at: usize, end: bool }

pub struct Explorer {
    s: FilesSession,
    remote: Pane,
    local: Option<Pane>,
    waiting: HashMap<u64, Wait>,
    listing: Option<Receiver<(String, Result<Vec<Entry>, String>)>>,
    completing: Option<Receiver<(String, Result<Vec<Entry>, String>)>>,
    dialog: Option<Dialog>,
    /// An open file dialog: where to put these files, or what to upload.
    asked: Option<(files::Dialog, Option<Vec<String>>)>,
    edit: Option<Editor>,
    finder: Option<Finder>,
    /// A file to open, and the folder it is in, once the home folder is known.
    opening: Option<(String, Option<String>)>,
    loading: bool,
    finished: HashSet<u64>,
    jobs_open: bool,
    all: bool,
    settings: FileSettings,
    /// Something to tell the user, and whether it is a problem.
    pub said: Vec<(bool, String)>,
    pub wishes: Vec<Wish>,
}

impl Pane {
    /// Whether what is dragged can be dropped here.
    fn takes(&self, d: &Dragged) -> bool { if d.tab == self.tab { d.local != self.local } else { !self.local } }

    fn drop(&self, d: Arc<Dragged>) -> Do { if d.tab == self.tab { Do::Take(d.names.clone()) } else { Do::Bring(d) } }

    fn new(local: bool, path: String) -> Self {
        Self { tab: 0, local, typed: path.clone(), path, complete: Complete::default(), home: if local { files::home().display().to_string() } else { String::new() }, entries: vec![], sort: (Column_::Name, false), filter: String::new(), filtering: false, found: None, selected: BTreeSet::new(), last: None, busy: true, error: None }
    }

    fn full(&self, name: &str) -> String {
        if self.found.is_some() { return name.into() }
        if self.local { Path::new(&self.path).join(name).display().to_string() } else { join(&self.path, name) }
    }

    fn up(&self) -> String {
        if !self.local { return above(&self.path).into() }
        match Path::new(&self.path).parent() { Some(p) => p.display().to_string(), None if cfg!(windows) => String::new(), None => self.path.clone() }
    }

    fn show(&mut self, path: String, r: Result<Vec<Entry>, String>) {
        self.busy = false;
        match r {
            Ok(e) => {
                if path != self.path { self.selected.clear(); self.filter.clear() }
                (self.entries, self.error, self.found) = (e, None, None);
                self.typed.clone_from(&path);
                self.path = path;
                self.complete.reset();
                self.selected.retain(|n| self.entries.iter().any(|e| e.name == *n));
            }
            Err(e) => self.error = Some(e),
        }
    }

    /// The folders in `dir`, to choose one that begins like what is typed. A folder that cannot be read has none.
    fn completed(&mut self, dir: String, r: Result<Vec<Entry>, String>) {
        let names = r.unwrap_or_default().into_iter().filter(|e| e.kind != Kind::File).map(|e| e.name).collect();
        self.complete.listed(Style { local: self.local }, &mut self.typed, &self.path, &self.home, dir, names);
    }

    /// What is shown, in order.
    fn rows(&self, hidden: bool) -> Vec<&Entry> {
        let filter = self.filter.to_lowercase();
        let mut v: Vec<&Entry> = self.found.as_ref().map_or(&self.entries, |f| &f.0).iter()
            .filter(|e| (hidden || !e.name.starts_with('.')) && (self.found.is_some() || e.name.to_lowercase().contains(&filter))).collect();
        v.sort_by(|a, b| {
            let by = match self.sort.0 {
                Column_::Name => std::cmp::Ordering::Equal,
                Column_::Size => a.size.cmp(&b.size),
                Column_::Modified => a.modified.cmp(&b.modified),
                Column_::Mode => a.mode.cmp(&b.mode),
            }.then_with(|| natural(&a.name, &b.name));
            // Folders stay on top either way.
            (a.kind != Kind::Folder).cmp(&(b.kind != Kind::Folder)).then(if self.sort.1 { by.reverse() } else { by })
        });
        v
    }

    fn chosen(&self) -> Vec<&Entry> { self.found.as_ref().map_or(&self.entries, |f| &f.0).iter().filter(|e| self.selected.contains(&e.name)).collect() }
}

/// Orders names the way people do: `file2` before `file10`.
fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    fn key(s: &str) -> Vec<(bool, u128, String)> {
        let mut out: Vec<(bool, u128, String)> = vec![];
        for c in s.chars().flat_map(char::to_lowercase) {
            let digit = c.is_ascii_digit();
            match out.last_mut() {
                Some((true, n, _)) if digit => *n = n.saturating_mul(10).saturating_add(c as u128 - '0' as u128),
                Some((false, _, t)) if !digit => t.push(c),
                _ => out.push(if digit { (true, c as u128 - '0' as u128, String::new()) } else { (false, 0, c.into()) }),
            }
        }
        out
    }
    // Numbers come before letters.
    key(a).into_iter().map(|(d, n, t)| (!d, n, t)).cmp(key(b).into_iter().map(|(d, n, t)| (!d, n, t))).then_with(|| a.cmp(b))
}

/// Lists a folder of this computer. An empty path means the drives of Windows.
fn read_local(path: &str) -> Result<Vec<Entry>, String> {
    if path.is_empty() {
        return Ok(('C'..='Z').chain(['A', 'B']).map(|c| format!("{c}:\\")).filter(|d| Path::new(d).is_dir()).map(|name| Entry { name, kind: Kind::Folder, ..Entry::default() }).collect());
    }
    let mut out = vec![];
    for e in std::fs::read_dir(path).map_err(|e| e.to_string())? {
        let Ok(e) = e else { continue };
        // Follows links, so that a linked folder can be opened.
        let Ok(m) = std::fs::metadata(e.path()).or_else(|_| e.metadata()) else { continue };
        let modified = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64);
        out.push(Entry { name: e.file_name().to_string_lossy().into_owned(), kind: if m.is_dir() { Kind::Folder } else { Kind::File }, size: if m.is_dir() { 0 } else { m.len() }, modified, ..Entry::default() });
    }
    Ok(out)
}

fn glyph(e: &Entry) -> &'static str {
    let ext = e.name.rsplit_once('.').map(|x| x.1.to_lowercase()).unwrap_or_default();
    match (e.kind, ext.as_str()) {
        (Kind::Folder, _) => icon::FOLDER,
        (Kind::Link, _) => icon::LINK_SIMPLE,
        (_, "zip" | "gz" | "tgz" | "xz" | "bz2" | "zst" | "7z" | "rar" | "tar") => icon::FILE_ZIP,
        (_, "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "ico" | "bmp") => icon::FILE_IMAGE,
        (_, "rs" | "py" | "js" | "ts" | "php" | "sh" | "c" | "h" | "cpp" | "java" | "go" | "html" | "css" | "json" | "xml" | "yml" | "yaml" | "toml" | "sql") => icon::FILE_CODE,
        (_, "txt" | "md" | "log" | "conf" | "cfg" | "ini" | "csv") => icon::FILE_TEXT,
        _ => icon::FILE,
    }
}

/// Where downloads go when no local folder is shown.
pub fn downloads(s: &FileSettings) -> PathBuf {
    if !s.local_dir.is_empty() { return s.local_dir.clone().into() }
    let d = files::home().join("Downloads");
    if d.is_dir() { d } else { files::home() }
}

impl Explorer {
    /// `both` also shows this computer's files.
    pub fn new(mut s: FilesSession, c: &Connection, settings: FileSettings, both: bool) -> Self {
        let start = c.files.remote_dir.trim().to_owned();
        let (mut waiting, mut remote) = (HashMap::new(), Pane::new(false, String::new()));
        if start.is_empty() { waiting.insert(s.send(Command::Home), Wait::Home); } else { remote.path.clone_from(&start); waiting.insert(s.send(Command::List(start.clone())), Wait::List(start)); waiting.insert(s.send(Command::Home), Wait::KnowHome); }
        let mut me = Self { s, remote, local: None, waiting, listing: None, completing: None, dialog: None, asked: None, edit: None, finder: None, opening: None, loading: false, finished: HashSet::new(), jobs_open: true, all: false, settings, said: vec![], wishes: vec![] };
        if both {
            let dir = if !c.files.local_dir.is_empty() { c.files.local_dir.clone() } else if !me.settings.local_dir.is_empty() { me.settings.local_dir.clone() } else { files::home().display().to_string() };
            me.local = Some(Pane::new(true, dir));
        }
        me
    }

    /// The folder on screen, once the server has shown one.
    pub fn folder(&self) -> Option<&str> { Some(self.remote.path.as_str()).filter(|p| !p.is_empty()) }

    /// Copies files for another part of the program. They do not appear in the list of transfers here.
    pub fn copy_for(&mut self, upload: bool, from: String, to: String, policy: Option<Policy>) { self.s.copy(upload, from, to, policy); }

    /// Deletes files that were moved elsewhere, if they still are what was copied.
    pub fn remove_copied(&mut self, items: Vec<(String, bool)>, copied: (usize, u64)) { self.send(Command::RemoveCopied(items, copied), Wait::Change) }

    pub fn session(&self) -> &FilesSession { &self.s }

    /// Shows what is new, if this folder is on screen.
    pub fn changed(&mut self, ctx: &egui::Context, folder: &str) { if self.remote.path.trim_end_matches('/') == folder.trim_end_matches('/') { self.refresh(ctx, false) } }

    pub fn copying(&self) -> usize { self.s.jobs().iter().filter(|j| j.active()).count() }

    /// Copies that are not complete, for the next session on the same server.
    pub fn unfinished(&self) -> Vec<Unfinished> { self.s.unfinished() }

    /// Goes on with copies that a lost connection interrupted.
    pub fn resume(&mut self, left: Vec<Unfinished>) {
        for u in left { self.s.copy(u.upload, u.from, u.to, Some(Policy::Resume)); }
    }

    /// Uploads files dropped from outside into the folder on screen.
    pub fn upload(&mut self, paths: &[PathBuf]) {
        for p in paths {
            let Some(name) = p.file_name() else { continue };
            self.s.copy(true, p.display().to_string(), join(&self.remote.path, &name.to_string_lossy()), None);
        }
        self.jobs_open = true;
    }

    fn send(&mut self, c: Command, w: Wait) { let id = self.s.send(c); self.waiting.insert(id, w); }

    fn go(&mut self, ctx: &egui::Context, local: bool, path: String) {
        if local {
            let Some(p) = &mut self.local else { return };
            p.busy = true;
            let ((tx, rx), ctx) = (channel(), ctx.clone());
            self.listing = Some(rx);
            // Network drives can take long to answer.
            std::thread::spawn(move || { let r = read_local(&path); let _ = tx.send((path, r)); ctx.request_repaint(); });
        } else {
            self.remote.busy = true;
            self.send(Command::List(path.clone()), Wait::List(path));
        }
    }

    fn refresh(&mut self, ctx: &egui::Context, local: bool) {
        let path = if local { self.local.as_ref().map(|p| p.path.clone()) } else { Some(self.remote.path.clone()) };
        if let Some(p) = path { self.go(ctx, local, p) }
    }

    /// Handles answers. Runs for hidden sessions too.
    pub fn receive(&mut self, ctx: &egui::Context) {
        if let Some((path, r)) = self.listing.as_ref().and_then(|l| l.try_recv().ok()) {
            self.listing = None;
            if let Some(p) = &mut self.local { p.show(path, r) }
        } else if self.listing.is_none() && self.local.as_ref().is_some_and(|p| p.busy) { self.refresh(ctx, true) }
        if let Some((dir, r)) = self.completing.as_ref().and_then(|l| l.try_recv().ok()) {
            self.completing = None;
            if let Some(p) = &mut self.local { p.completed(dir, r) }
        }
        while let Ok(reply) = self.s.replies.try_recv() {
            let Some(w) = self.waiting.remove(&reply.id) else { continue };
            match (w, reply.result) {
                (Wait::Home, Ok(Answer::Path(p))) => { self.remote.home.clone_from(&p); self.go(ctx, false, p) }
                (Wait::KnowHome, Ok(Answer::Path(p))) => self.remote.home = p,
                (Wait::Complete(dir), Ok(Answer::Entries(e))) => self.remote.completed(dir, Ok(e)),
                (Wait::Complete(dir), _) => self.remote.completed(dir, Ok(vec![])),
                (Wait::Home, _) => self.go(ctx, false, "/".into()),
                (Wait::List(p), Ok(Answer::Entries(e))) => self.remote.show(p, Ok(e)),
                (Wait::List(p), Err(e)) => self.remote.show(p, Err(e)),
                (Wait::Find, r) => {
                    self.remote.busy = false;
                    match r {
                        Ok(Answer::Found(f, more)) => { self.remote.found = Some((f.into_iter().map(|(p, e)| Entry { name: p, ..e }).collect(), more)); self.remote.selected.clear() }
                        Err(e) => self.said.push((true, format!("The search failed: {e}"))),
                        Ok(_) => {}
                    }
                }
                (Wait::Change, r) => { if let Err(e) = r { self.said.push((true, e)) } self.refresh(ctx, false) }
                (Wait::Load(path), r) => { self.loading = false; match r {
                    Ok(Answer::Content(b, _)) => match Editor::new(path, b) {
                        Some(e) => (self.edit, self.finder) = (Some(e), None),
                        None => self.said.push((true, "This is not a text file. Download it to open it with another program".into())),
                    },
                    Err(e) => self.said.push((true, format!("Could not open the file: {e}"))),
                    Ok(_) => {}
                } }
                (Wait::Look(dir), r) => if let Some(f) = &mut self.finder && f.asked.as_ref() == Some(&dir) {
                    f.asked = None;
                    f.list = match r { Ok(Answer::Entries(e)) => Ok(e), Err(e) => Err(e), Ok(_) => Ok(vec![]) };
                    (f.dir, f.at) = (Some(dir), 0);
                },
                (Wait::Check, r) => if let Some(e) = &mut self.edit {
                    // Someone else may have changed the file since it was opened.
                    if matches!(r, Ok(Answer::Content(b, _)) if b != e.there) { (e.saving, e.changed) = (false, true) } else { self.save() }
                },
                (Wait::Save, r) => if let Some(e) = &mut self.edit {
                    e.saving = false;
                    match r { Ok(_) => { e.original = std::mem::take(&mut e.sent); e.there = e.bytes_of(&e.original); (e.error, e.new) = (None, false); if e.closing { self.edit = None } self.said.push((false, "Saved".into())); self.refresh(ctx, false) } Err(m) => e.error = Some(m) }
                },
                _ => {}
            }
        }
        // Shows what has arrived.
        let mut fresh = (false, false);
        for j in self.s.jobs() {
            if j.active() || matches!(j.state, JobState::Paused(_)) { self.finished.remove(&j.id); continue }
            if transfers::staged(j.here()) || !self.finished.insert(j.id) { continue }
            let folder = |p: &str| if j.upload { above(p).to_owned() } else { Path::new(p).parent().map(|p| p.display().to_string()).unwrap_or_default() };
            if j.upload && folder(&j.to) == self.remote.path { fresh.1 = true }
            if !j.upload && self.local.as_ref().is_some_and(|l| folder(&j.to) == l.path) { fresh.0 = true }
            match &j.state {
                JobState::Failed(e) => self.said.push((true, format!("{} was not copied: {e}", j.name))),
                JobState::Done if !j.upload && self.local.is_none() => self.said.push((false, format!("{} is in {}", j.name, folder(&j.to)))),
                _ => {}
            }
        }
        if fresh.0 { self.refresh(ctx, true) }
        if fresh.1 { self.refresh(ctx, false) }
    }

    fn save(&mut self) {
        let Some(e) = &mut self.edit else { return };
        (e.saving, e.changed) = (true, false);
        e.sent.clone_from(&e.code.text);
        let c = Command::Write(e.path.clone(), e.bytes_of(&e.sent));
        self.send(c, Wait::Save);
    }

    /// Copies files from one side to the other. For downloads `to` may name another folder.
    fn copy(&mut self, local: bool, names: Vec<String>, to: Option<PathBuf>) {
        let from = if local { self.local.as_ref() } else { Some(&self.remote) };
        let Some(from) = from else { return };
        let items: Vec<(String, String)> = names.iter().map(|n| (from.full(n), n.rsplit(if local { std::path::MAIN_SEPARATOR } else { '/' }).next().unwrap_or(n).to_owned())).collect();
        let dir = to.or_else(|| self.local.as_ref().map(|l| l.path.clone().into())).unwrap_or_else(|| downloads(&self.settings));
        if !local && dir.as_os_str().is_empty() { return self.said.push((true, "Open a folder on this computer first".into())) }
        for (from, name) in items {
            let to = if local { join(&self.remote.path, &name) } else { dir.join(local_name(&name)).display().to_string() };
            self.s.copy(local, from, to, None);
        }
        self.jobs_open = true;
    }

    fn act(&mut self, ctx: &egui::Context, local: bool, d: Do) {
        let pane = if local { self.local.as_mut() } else { Some(&mut self.remote) };
        let Some(p) = pane else { return };
        match d {
            Do::Go(path) => self.go(ctx, local, path),
            Do::Complete(dir) => if local {
                let ((tx, rx), ctx) = (channel(), ctx.clone());
                self.completing = Some(rx);
                std::thread::spawn(move || { let r = read_local(&dir); let _ = tx.send((dir, r)); ctx.request_repaint(); });
            } else { self.send(Command::List(dir.clone()), Wait::Complete(dir)) },
            Do::Refresh => self.refresh(ctx, local),
            Do::Home => if local { self.go(ctx, true, files::home().display().to_string()) } else { p.busy = true; self.send(Command::Home, Wait::Home) },
            Do::Copy => { let names = p.selected.iter().cloned().collect(); self.copy(local, names, None) }
            Do::Take(names) => self.copy(!local, names, None),
            Do::SaveTo => { let names = p.selected.iter().cloned().collect(); self.asked = Some((files::Dialog::open(ctx, files::Ask::Folder), Some(names))) }
            Do::Send => {
                let items: Vec<(String, bool)> = p.chosen().iter().map(|e| (p.full(&e.name), e.kind == Kind::Folder)).collect();
                if !items.is_empty() { self.wishes.push(Wish::Send(items)) }
            }
            Do::Bring(d) => if d.local { let paths: Vec<PathBuf> = d.items.iter().map(|i| PathBuf::from(&i.0)).collect(); self.upload(&paths) }
                else { let folder = p.path.clone(); self.wishes.push(Wish::Take { from: d.tab, items: d.items.clone(), folder }) },
            Do::Choose => self.asked = Some((files::Dialog::open(ctx, files::Ask::Files(&[])), None)),
            Do::Edit(n) => { let path = p.full(&n); self.load(path) }
            Do::NewFolder => self.dialog = Some(Dialog::NewFolder(local, String::new())),
            Do::Rename(n) => self.dialog = Some(Dialog::Rename(p.full(&n), n.rsplit('/').next().unwrap_or(&n).to_owned())),
            Do::Delete => {
                let items: Vec<(String, bool)> = p.chosen().iter().map(|e| (p.full(&e.name), e.kind == Kind::Folder)).collect();
                if !items.is_empty() { self.dialog = Some(Dialog::Delete(items)) }
            }
            Do::Mode(n) => { let mode = p.chosen().iter().find(|e| e.name == n).and_then(|e| e.mode).unwrap_or(0o644); self.dialog = Some(Dialog::Mode(p.full(&n), mode)) }
            Do::CopyPath(n) => ctx.copy_text(p.full(&n)),
            Do::Find(text) => { p.busy = true; let path = p.path.clone(); self.send(Command::Find(path, text), Wait::Find) }
            Do::StopFind => { p.found = None; p.selected.clear() }
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, tab: u64, server: &str, settings: &FileSettings) {
        self.remote.tab = tab;
        if let Some(l) = &mut self.local { l.tab = tab }
        if self.settings != *settings { self.settings = settings.clone() }
        let ctx = ui.ctx().clone();
        self.receive(&ctx);
        let jobs: Vec<Job> = self.s.jobs().into_iter().filter(|j| !transfers::staged(j.here())).collect();
        if !jobs.is_empty() { self.jobs_ui(ui, &jobs) }
        let hidden = self.settings.show_hidden;
        let mut out: Vec<(bool, Do)> = vec![];
        let both = self.local.is_some();
        if let Some(l) = &mut self.local {
            let width = ui.available_width();
            egui::Panel::left(ui.scope_id().with("local")).frame(egui::Frame::new().inner_margin(8)).default_size(width * 0.5).size_range(220.0..=(width - 220.0).max(230.0)).show(ui, |ui| {
                ui.push_id("here", |ui| pane(ui, l, "This computer", icon::DESKTOP, hidden, true, &mut out));
            });
        }
        egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(8)).show(ui, |ui| ui.push_id("there", |ui| pane(ui, &mut self.remote, server, icon::HARD_DRIVES, hidden, both, &mut out)));
        for (local, d) in out { self.act(&ctx, local, d) }
        if let Some(found) = self.asked.as_ref().and_then(|(d, _)| d.done()) && let Some((_, names)) = self.asked.take() {
            match names { None => self.upload(&found), Some(names) => if let Some(dir) = found.into_iter().next() { self.copy(false, names, Some(dir)) } }
        }
        self.dialogs(&ctx);
        self.editors(&ctx, tab);
        if let Some(j) = jobs.iter().find(|j| matches!(j.state, JobState::Conflict(_))) {
            match conflict(&ctx, j, if j.upload { "on the server" } else { "on this computer" }, &mut self.all) { Some(Some(p)) => self.s.decide(j.id, p, self.all), Some(None) => self.s.cancel(j.id), None => {} }
        }
    }

    fn jobs_ui(&mut self, ui: &mut Ui, jobs: &[Job]) {
        let active: Vec<&Job> = jobs.iter().filter(|j| j.active()).collect();
        egui::Panel::bottom(ui.scope_id().with("jobs")).show(ui, |ui| {
            ui.horizontal(|ui| {
                if theme::icon_button(ui, if self.jobs_open { icon::CARET_DOWN } else { icon::CARET_UP }, "Show or hide the transfers").clicked() { self.jobs_open = !self.jobs_open }
                ui.strong("Transfers");
                let paused = jobs.iter().filter(|j| matches!(j.state, JobState::Paused(_))).count();
                if active.is_empty() { ui.weak(if paused > 0 { format!("{paused} paused") } else { theme::count(jobs.len(), "finished", "finished") }); } else {
                    let rate: f64 = active.iter().map(|j| j.rate).sum();
                    ui.weak(format!("{} running  ·  {}/s", active.len(), theme::bytes(rate as u64)));
                    if !self.jobs_open {
                        let (done, total) = active.iter().fold((0, 0), |(a, b), j| (a + j.done, b + j.total));
                        ui.add(egui::ProgressBar::new(done as f32 / total.max(1) as f32).desired_width(180.0).desired_height(6.0));
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| if active.len() + paused < jobs.len() && ui.button("Clear finished").clicked() { self.s.clear(&transfers::root()) });
            });
            if !self.jobs_open { return }
            egui::ScrollArea::vertical().max_height(132.0).auto_shrink([false, true]).show(ui, |ui| for j in jobs.iter().rev() {
                match job_row(ui, j) {
                    Some(JobDo::Cancel) => self.s.cancel(j.id),
                    Some(JobDo::Pause) => self.s.pause(j.id),
                    Some(JobDo::Continue) => self.s.retry(j.id),
                    None => {}
                }
            });
            ui.add_space(4.0);
        });
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.dialog else { return };
        let (mut yes, mut no) = (false, false);
        let modal = theme::modal(ctx, "files").show(ctx, |ui| {
            ui.set_width(400.0);
            let name = |ui: &mut Ui, text: &mut String, hint: &str, yes: &mut bool| {
                let r = ui.add(TextEdit::singleline(text).hint_text(hint).desired_width(f32::INFINITY));
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, hint));
                if ui.memory(|m| m.focused().is_none()) && !r.lost_focus() { r.request_focus() }
                *yes |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            };
            let button = match d {
                Dialog::NewFolder(_, n) => { ui.heading("New folder"); name(ui, n, "Name", &mut yes); theme::primary("Create") }
                Dialog::Rename(_, n) => { ui.heading("Rename"); name(ui, n, "New name", &mut yes); theme::primary("Rename") }
                Dialog::Delete(items) => {
                    ui.heading(if let [(p, _)] = &items[..] { format!("Delete {}?", p.rsplit('/').next().unwrap_or(p)) } else { format!("Delete {} items?", items.len()) });
                    ui.label(if items.iter().any(|i| i.1) { "Folders are deleted with everything in them. This happens on the server and cannot be undone." } else { "This happens on the server and cannot be undone." });
                    theme::destructive("Delete")
                }
                Dialog::Mode(p, mode) => {
                    ui.heading("Permissions");
                    ui.weak(&*p);
                    egui::Grid::new("mode").num_columns(4).spacing([22.0, 8.0]).show(ui, |ui| {
                        for t in ["", "Read", "Write", "Run / enter"] { ui.weak(t); }
                        ui.end_row();
                        for (i, who) in ["Owner", "Group", "Everyone"].iter().enumerate() {
                            ui.label(*who);
                            for b in 0..3 {
                                let bit = 1 << (8 - i * 3 - b);
                                let mut on = *mode & bit != 0;
                                if ui.checkbox(&mut on, "").changed() { *mode ^= bit }
                            }
                            ui.end_row();
                        }
                    });
                    ui.monospace(format!("{:03o}   {}", *mode & 0o7777, mode_text(*mode)));
                    theme::primary("Apply")
                }
            };
            ui.add_space(6.0);
            ui.horizontal(|ui| { yes |= ui.add(button).clicked(); no = ui.button("Cancel").clicked() });
        });
        if yes && let Some(d) = self.dialog.take() {
            let bad = |n: &str| n.trim().is_empty() || n.contains('/') || matches!(n.trim(), "." | "..");
            match d {
                Dialog::NewFolder(_, n) | Dialog::Rename(_, n) if bad(&n) => self.said.push((true, "This name cannot be used".into())),
                Dialog::NewFolder(true, n) => if let Some(l) = &self.local {
                    if let Err(e) = std::fs::create_dir(Path::new(&l.path).join(local_name(n.trim()))) { self.said.push((true, format!("The folder was not created: {e}"))) }
                    self.refresh(ctx, true);
                },
                Dialog::NewFolder(false, n) => { let p = join(&self.remote.path, n.trim()); self.send(Command::MakeFolder(p), Wait::Change) }
                Dialog::Rename(from, n) => { let to = join(above(&from), n.trim()); if to != from { self.send(Command::Rename(from, to), Wait::Change) } }
                Dialog::Delete(items) => { self.remote.busy = true; self.send(Command::Remove(items), Wait::Change) }
                Dialog::Mode(p, m) => self.send(Command::Mode(p, m), Wait::Change),
            }
        } else if no || modal.should_close() { self.dialog = None }
    }

    fn load(&mut self, path: String) { self.loading = true; self.send(Command::Read(path.clone()), Wait::Load(path)) }

    /// Opens a file by its path, or lets the user choose one if that is empty. Other paths begin in `here`.
    pub fn edit_file(&mut self, path: String, here: Option<String>) { if self.edit.is_none() { self.opening = Some((path, here)) } }

    pub fn is_editing(&self) -> bool { self.edit.is_some() || self.finder.is_some() || self.opening.is_some() || self.loading }

    /// The text editor, also while the files are not on screen.
    pub fn editors(&mut self, ctx: &egui::Context, tab: u64) {
        self.receive(ctx);
        if !self.remote.home.is_empty() && let Some((path, here)) = self.opening.take() {
            let home = self.remote.home.clone();
            let here = here.map_or(home.clone(), |h| REMOTE.full(&h, &home, &home));
            if path.is_empty() { self.finder = Some(Finder { typed: format!("{}/", here.trim_end_matches('/')), here, dir: None, list: Ok(vec![]), asked: None, at: 0, end: true }) } else { self.load(REMOTE.full(&path, &here, &home)) }
        }
        let was = self.is_editing();
        self.finder_ui(ctx, tab);
        self.editor(ctx, tab);
        // The keyboard goes back to where it was, before the next key.
        if was && !self.is_editing() { ctx.request_repaint() }
    }

    fn finder_ui(&mut self, ctx: &egui::Context, tab: u64) {
        let Some(f) = &mut self.finder else { return };
        let home = self.remote.home.clone();
        let dir = REMOTE.full(REMOTE.split(&f.typed).0, &f.here, &home);
        let ask = (f.dir.as_ref() != Some(&dir) && f.asked.as_ref() != Some(&dir)).then(|| dir.clone());
        if ask.is_some() { f.asked.clone_from(&ask) }
        let part = REMOTE.split(&f.typed).1.to_lowercase();
        let known = f.dir.as_ref() == Some(&dir);
        let mut rows: Vec<Entry> = if known { f.list.iter().flatten().filter(|e| (part.starts_with('.') || !e.name.starts_with('.')) && e.name.to_lowercase().contains(&part)).cloned().collect() } else { vec![] };
        // What begins like the typed text comes first.
        rows.sort_by(|a, b| (!a.name.to_lowercase().starts_with(&part)).cmp(&!b.name.to_lowercase().starts_with(&part)).then((a.kind != Kind::Folder).cmp(&(b.kind != Kind::Folder))).then_with(|| natural(&a.name, &b.name)));
        let exact = rows.iter().any(|e| e.name.to_lowercase() == part);
        f.at = f.at.min(rows.len().saturating_sub(1));
        let (mut chosen, mut create, mut close) = (None, false, false);
        let modal = theme::modal(ctx, &format!("find file {tab}")).show(ctx, |ui| {
            ui.set_width(620.0_f32.min(ctx.content_rect().width() - 60.0));
            ui.horizontal(|ui| {
                ui.heading("Edit a file");
                if self.loading || f.asked.is_some() { ui.spinner(); }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| close = theme::icon_button(ui, icon::X, "Close (Esc)").clicked());
            });
            let id = ui.scope_id().with("path");
            let key = |k| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
            let (up, down, tab, enter) = (key(Key::ArrowUp), key(Key::ArrowDown), key(Key::Tab), key(Key::Enter));
            if up { f.at = f.at.saturating_sub(1) }
            if down && f.at + 1 < rows.len() { f.at += 1 }
            if tab && let Some(e) = rows.get(f.at) { f.typed = format!("{}{}{}", REMOTE.split(&f.typed).0, e.name, if e.kind == Kind::File { "" } else { "/" }); f.end = true }
            if enter { match rows.get(f.at) { Some(e) if !part.is_empty() || down || up || f.at > 0 => chosen = Some(e.clone()), None if known && f.list.is_ok() && !part.is_empty() => create = true, _ => {} } }
            let r = ui.add(TextEdit::singleline(&mut f.typed).id(id).lock_focus(true).hint_text("Path of the file").desired_width(f32::INFINITY));
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Path of the file"));
            if r.changed() { f.at = 0 }
            if !r.has_focus() { r.request_focus() }
            if std::mem::take(&mut f.end) {
                let mut s = egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
                s.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(f.typed.chars().count()))));
                s.store(ui.ctx(), id);
                ui.ctx().request_repaint();
            }
            ui.add_space(4.0);
            let height = (ctx.content_rect().height() * 0.5).clamp(140.0, 380.0);
            egui::ScrollArea::vertical().max_height(height).min_scrolled_height(height).auto_shrink(false).show(ui, |ui| {
                if let (true, Err(e)) = (known, &f.list) { theme::notice(ui, theme::warn(ui), icon::WARNING, &format!("This folder cannot be shown: {e}")) }
                for (i, e) in rows.iter().take(300).enumerate() {
                    let r = theme::Row { icon: glyph(e), text: &e.name, detail: &if e.kind == Kind::File { theme::bytes(e.size) } else { String::new() }, selected: i == f.at, ..Default::default() }.show(ui);
                    if (up || down) && i == f.at { r.scroll_to_me(None) }
                    if r.clicked() { chosen = Some(e.clone()) }
                }
                if known && f.list.is_ok() && !part.is_empty() && !exact { ui.add_space(4.0); create |= ui.button(format!("{}  Create {}", icon::PLUS, REMOTE.split(&f.typed).1)).clicked() }
                if known && f.list.is_ok() && rows.is_empty() && part.is_empty() { ui.weak("This folder is empty."); }
            });
            ui.label(RichText::new("Type a part of the name    Tab completes    Enter opens    Esc closes").size(12.0).weak());
        });
        close |= modal.should_close();
        let mut load = None;
        if let Some(e) = chosen {
            let path = join(&dir, &e.name);
            // A link can lead to either; only opening it tells.
            let folder = e.kind == Kind::Folder || e.kind == Kind::Link && e.size == 0;
            if folder { (f.typed, f.end, f.at) = (format!("{path}/"), true, 0) } else { load = Some(path) }
        } else if create {
            let path = join(&dir, REMOTE.split(&f.typed).1);
            if let Some(mut e) = Editor::new(path, vec![]) { e.new = true; (self.edit, self.finder) = (Some(e), None) }
        } else if close { self.finder = None }
        if let Some(d) = ask { self.send(Command::List(d.clone()), Wait::Look(d)) }
        if let Some(p) = load && !self.loading { self.load(p) }
    }

    fn editor(&mut self, ctx: &egui::Context, tab: u64) {
        let Some(e) = &mut self.edit else { return };
        let (mut save, mut close, mut over) = (false, false, false);
        let modal = theme::modal(ctx, &format!("edit file {tab}")).show(ctx, |ui| {
            let size = ctx.content_rect().size();
            let (width, height) = ((size.x - 90.0).clamp(300.0, 1300.0), (size.y - 90.0).max(240.0));
            ui.set_width(width);
            let top = ui.cursor().top();
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon::FILE_TEXT).size(19.0));
                let (dir, name) = e.path.rsplit_once('/').unwrap_or(("", &e.path));
                ui.label(theme::name(name, 16.0, Some(ui.visuals().strong_text_color())));
                if e.new { theme::chip(ui, "New file", theme::ACCENT) } else if e.unsaved() { theme::chip(ui, "Not saved", theme::warn(ui)) }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = theme::icon_button(ui, icon::X, "Close (Esc)").clicked();
                    ui.separator();
                    if theme::toggle(ui, e.code.wrap, icon::TEXT_ALIGN_LEFT, "Wrap", "Break long lines, so that all of them is visible").clicked() { e.code.wrap = !e.code.wrap }
                    if theme::icon_button(ui, icon::MAGNIFYING_GLASS, "Find and replace (Ctrl+F, Ctrl+H)").clicked() { e.code.search(false) }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(RichText::new(dir).weak()).truncate()));
                });
            });
            ui.add_space(2.0);
            let id = ui.scope_id().with("text");
            let notes = [e.error.is_some(), e.changed, e.closing && !e.saving].iter().filter(|n| **n).count() as f32 * 30.0;
            e.code.ui(ui, id, 14.0, height - (ui.cursor().top() - top) - 44.0 - notes);
            if let Some(m) = &e.error { theme::notice(ui, theme::danger(ui), icon::WARNING_CIRCLE, &format!("Not saved: {m}")) }
            if e.changed { theme::notice(ui, theme::warn(ui), icon::WARNING, "The file was changed on the server since you opened it.") }
            if e.closing && !e.saving { theme::notice(ui, theme::warn(ui), icon::WARNING, "Your changes are not saved.") }
            ui.horizontal(|ui| {
                if e.changed { over = ui.add(theme::destructive("Replace it with mine")).clicked() }
                else { save = ui.add_enabled(!e.saving && e.unsaved(), theme::primary(if e.closing { "Save and close" } else { "Save" })).on_hover_text("Ctrl+S").clicked() }
                close |= ui.button(if e.closing || e.changed { "Discard my changes" } else { "Close" }).clicked();
                if (e.closing || e.changed) && ui.button("Go on editing").clicked() { (e.closing, e.changed, e.code.focus) = (false, false, true) }
                if e.saving { ui.spinner(); }
                if width > 760.0 { ui.with_layout(Layout::right_to_left(Align::Center), code::help); }
            });
            save |= !e.saving && e.unsaved() && !e.changed && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::S));
        });
        if close && (e.closing || e.changed || !e.unsaved()) { self.edit = None; return }
        if close || modal.should_close() && !e.saving { if !e.unsaved() { self.edit = None; return } e.closing = true }
        if over { self.save() } else if save { (e.saving, e.error) = (true, None); let p = e.path.clone(); self.send(Command::Read(p), Wait::Check) }
    }
}

/// Paths of a server.
const REMOTE: Style = Style { local: false };

/// Asks what to do about an existing file. Returns the answer once given; `None` in it cancels the copy.
pub fn conflict(ctx: &egui::Context, j: &Job, place: &str, all: &mut bool) -> Option<Option<Policy>> {
    let JobState::Conflict(path) = &j.state else { return None };
    exists(ctx, path, place, Some(all))
}

/// The same for a copy between two servers, whose answer always counts for all files.
pub fn exists(ctx: &egui::Context, path: &str, place: &str, all: Option<&mut bool>) -> Option<Option<Policy>> {
    let mut answer = None;
    let modal = theme::modal(ctx, "conflict").show(ctx, |ui| {
        ui.set_width(460.0);
        ui.heading("This file already exists");
        ui.add(egui::Label::new(RichText::new(path).monospace()).wrap());
        ui.weak(place);
        ui.add_space(6.0);
        let one = all.is_some();
        match all { Some(all) => { ui.checkbox(all, "Do the same for all others"); } None => { ui.label("Other files that exist there are treated the same way."); } }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let replace = ui.add(theme::primary("Replace"));
            if ui.memory(|m| m.focused().is_none()) { replace.request_focus() }
            if replace.clicked() { answer = Some(Policy::Replace) }
            if ui.button("Skip").clicked() { answer = Some(Policy::Skip) }
            if one && ui.button("Resume").on_hover_text("Adds what is missing at the end, if the existing file is the first part of this one").clicked() { answer = Some(Policy::Resume) }
            if ui.button("Keep both").clicked() { answer = Some(Policy::KeepBoth) }
        });
    });
    match answer { Some(p) => Some(Some(p)), None if modal.should_close() => Some(None), None => None }
}

/// What a button of a transfer asks for.
pub enum JobDo { Cancel, Pause, Continue }

/// One transfer, with its progress and buttons. In a narrow place these take two lines.
pub fn job_row(ui: &mut Ui, j: &Job) -> Option<JobDo> {
    let mut out = None;
    let narrow = ui.available_width() < 620.0;
    let (g, color) = match &j.state {
        JobState::Done => (icon::CHECK_CIRCLE, theme::ok(ui)),
        JobState::Failed(_) => (icon::WARNING_CIRCLE, theme::danger(ui)),
        JobState::Cancelled => (icon::X_CIRCLE, ui.visuals().weak_text_color()),
        JobState::Paused(_) => (icon::PAUSE_CIRCLE, theme::warn(ui)),
        _ => (if j.upload { icon::UPLOAD_SIMPLE } else { icon::DOWNLOAD_SIMPLE }, theme::ACCENT),
    };
    ui.push_id(j.id, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(g).size(17.0).color(color)).on_hover_text(if j.upload { "Upload" } else { "Download" });
            let name = |ui: &mut Ui| { ui.add(egui::Label::new(theme::name(&j.name, 14.0, None)).truncate()).on_hover_text(format!("{} → {}", j.from, j.to)); };
            if !narrow {
                ui.allocate_ui_with_layout(egui::vec2((ui.available_width() * 0.34).max(120.0), 24.0), Layout::left_to_right(Align::Center), |ui| { ui.set_min_width(ui.available_width()); name(ui) });
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                out = job_buttons(ui, j);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| if narrow { name(ui) } else { job_state(ui, j) });
            });
        });
        if narrow { ui.horizontal(|ui| { ui.add_space(25.0); job_state(ui, j) }); }
    });
    out
}

pub fn job_buttons(ui: &mut Ui, j: &Job) -> Option<JobDo> {
    let mut out = None;
    if j.state == JobState::Done && !j.upload && theme::icon_button(ui, icon::FOLDER_OPEN, "Open the folder").clicked() { files::show(&j.to) }
    let paused = matches!(j.state, JobState::Paused(_));
    if j.active() || paused {
        // Pause and continue share a place: a transfer can go on by itself just before the click.
        if theme::icon_button(ui, icon::X, "Cancel").clicked() { out = Some(JobDo::Cancel) }
        if paused { if theme::icon_button(ui, icon::PLAY, "Continue").clicked() { out = Some(JobDo::Continue) } }
        else if matches!(j.state, JobState::Running | JobState::Waiting) && theme::icon_button(ui, icon::PAUSE, "Pause").clicked() { out = Some(JobDo::Pause) }
    }
    else if j.state != JobState::Done && theme::icon_button(ui, icon::ARROW_CLOCKWISE, "Try again from where it stopped").clicked() { out = Some(JobDo::Continue) }
    out
}

pub fn job_state(ui: &mut Ui, j: &Job) {
    let many = if j.files.1 > 1 { format!("{} of {} files  ·  ", j.files.0, j.files.1) } else { String::new() };
    let skipped = if j.skipped > 0 { format!("  ·  {} skipped", j.skipped) } else { String::new() };
    match &j.state {
        JobState::Running | JobState::Conflict(_) => {
            let text = format!("{many}{} of {}{}", theme::bytes(j.done), theme::bytes(j.total), if j.rate > 0.0 { format!("  ·  {}/s", theme::bytes(j.rate as u64)) } else { String::new() });
            ui.add(egui::ProgressBar::new(if j.total == 0 { 0.0 } else { j.done as f32 / j.total as f32 }).desired_width((ui.available_width() - 290.0).max(60.0)).desired_height(6.0));
            ui.add(egui::Label::new(RichText::new(&text).weak()).truncate()).on_hover_text(text);
        }
        JobState::Paused(why) => { ui.add(egui::Label::new(if !why.is_empty() { why.clone() } else if j.total > 0 { format!("Paused at {} of {}", theme::bytes(j.done), theme::bytes(j.total)) } else { "Paused".into() }).truncate()).on_hover_text(why); }
        JobState::Waiting => { ui.weak("Waiting"); }
        JobState::Done => { ui.weak(format!("{many}{}{skipped}", theme::bytes(j.total))); }
        JobState::Cancelled => { ui.weak("Cancelled"); }
        JobState::Failed(e) => { ui.add(egui::Label::new(RichText::new(e).color(theme::danger(ui))).truncate()).on_hover_text(e); }
    }
}

/// One list of files. `both` tells whether the other side is shown too.
fn pane(ui: &mut Ui, p: &mut Pane, title: &str, picture: &str, hidden: bool, both: bool, out: &mut Vec<(bool, Do)>) {
    let local = p.local;
    let mut act = |d| out.push((local, d));
    // Holds the keyboard for the whole list.
    let list = ui.scope_id().with("list");
    ui.horizontal(|ui| {
        ui.label(RichText::new(picture).size(17.0).weak());
        ui.add(egui::Label::new(RichText::new(title).strong()).truncate());
        if p.busy { ui.add(egui::Spinner::new().size(14.0)); }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if theme::icon_button(ui, icon::FOLDER_PLUS, "New folder").clicked() { act(Do::NewFolder) }
            if theme::toggle(ui, p.filtering, icon::MAGNIFYING_GLASS, "", "Filter or search").clicked() { p.filtering = !p.filtering; if !p.filtering { p.filter.clear(); act(Do::StopFind) } }
            if theme::icon_button(ui, icon::ARROWS_CLOCKWISE, "Refresh (F5)").clicked() { act(Do::Refresh) }
        });
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        if theme::icon_button(ui, icon::ARROW_UP, "Folder above (Backspace)").clicked() { act(Do::Go(p.up())) }
        if theme::icon_button(ui, icon::HOUSE_SIMPLE, "Home folder").clicked() { act(Do::Home) }
        ui.add_space(4.0);
        path_field(ui, p, list, &mut act);
    });
    if p.filtering {
        ui.horizontal(|ui| {
            let r = ui.add(TextEdit::singleline(&mut p.filter).hint_text("Name contains…").desired_width((ui.available_width() - if local { 0.0 } else { 160.0 }).max(80.0)));
            if ui.memory(|m| m.focused().is_none()) { r.request_focus() }
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if !local && (ui.add_enabled(!p.filter.trim().is_empty() && !p.busy, egui::Button::new("Search subfolders")).clicked() || enter && !p.filter.trim().is_empty()) { act(Do::Find(p.filter.trim().into())) }
        });
    }
    if let Some((f, more)) = &p.found {
        ui.horizontal(|ui| {
            ui.weak(format!("{} below {}{}", theme::count(f.len(), "match", "matches"), p.path, if *more { ", there may be more" } else { "" }));
            if ui.button("Back to the folder").clicked() { act(Do::StopFind) }
        });
    }
    if let Some(e) = &p.error { theme::notice(ui, theme::danger(ui), icon::WARNING_CIRCLE, &format!("Could not open the folder: {e}")) }

    // One line of actions at the bottom, always in the same place.
    egui::Panel::bottom(ui.scope_id().with("actions")).show_separator_line(false).frame(egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 0, top: 6, bottom: 0 })).show(ui, |ui| ui.horizontal(|ui| {
        let (n, size) = p.chosen().iter().fold((0, 0), |(n, s), e| (n + 1, s + e.size));
        ui.add_enabled_ui(n > 0, |ui| {
            let (g, t) = if local { (icon::UPLOAD_SIMPLE, "Upload") } else { (icon::DOWNLOAD_SIMPLE, "Download") };
            let r = if n > 0 { ui.add(theme::primary(format!("{g}  {t}"))) } else { ui.button(format!("{g}  {t}")) };
            if r.on_disabled_hover_text("Choose files first").clicked() { act(Do::Copy) }
        });
        if !local && ui.add_enabled(n > 0, egui::Button::new(format!("{}  Send to…", icon::PAPER_PLANE_TILT))).on_hover_text("Copy or move to another open connection").on_disabled_hover_text("Choose files first").clicked() { act(Do::Send) }
        if !local && !both && files::supported() && ui.button(format!("{}  Upload…", icon::UPLOAD_SIMPLE)).clicked() { act(Do::Choose) }
        if n > 0 { ui.weak(format!("{n} selected{}", if size > 0 { format!(", {}", theme::bytes(size)) } else { String::new() })); } else { ui.weak(theme::count(p.entries.len(), "item", "items")); }
        if !local && n > 0 { ui.with_layout(Layout::right_to_left(Align::Center), |ui| if theme::icon_button(ui, icon::TRASH, "Delete (Del)").clicked() { act(Do::Delete) }); }
    }));

    let area = ui.available_rect_before_wrap();
    let id = list;
    let list = ui.interact(area, id, Sense::click());
    list.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Table, true, title));
    let rows: Vec<Entry> = p.rows(hidden).into_iter().cloned().collect();
    let mut scroll = None;
    if list.has_focus() && ui.memory(|m| m.top_modal_layer().is_none()) {
        ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter { vertical_arrows: true, ..Default::default() }));
        let key = |k| ui.input(|i| i.key_pressed(k));
        let at = p.last.as_ref().and_then(|l| rows.iter().position(|e| e.name == *l));
        if let Some(to) = if key(Key::ArrowDown) { Some(at.map_or(0, |i| i + 1)) } else if key(Key::ArrowUp) { Some(at.map_or(0, |i| i.saturating_sub(1))) } else { None } && let Some(e) = rows.get(to) {
            if !ui.input(|i| i.modifiers.shift) { p.selected.clear() }
            p.selected.insert(e.name.clone());
            (p.last, scroll) = (Some(e.name.clone()), Some(to));
        }
        if key(Key::F5) { act(Do::Refresh) }
        if key(Key::Backspace) { act(Do::Go(p.up())) }
        if key(Key::Delete) && !local { act(Do::Delete) }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::A)) { p.selected = rows.iter().map(|e| e.name.clone()).collect() }
        if let Some(e) = at.and_then(|i| rows.get(i)) {
            if key(Key::Enter) { open(p, e, both, &mut act) }
            if key(Key::F2) && !local { act(Do::Rename(e.name.clone())) }
        }
    }
    if list.clicked() { list.request_focus(); p.selected.clear() }
    let over = list.dnd_hover_payload::<Dragged>().is_some_and(|d| p.takes(&d)) || ui.rect_contains_pointer(area) && egui::DragAndDrop::payload::<Dragged>(ui.ctx()).is_some_and(|d| p.takes(&d));
    if rows.is_empty() && !p.busy && p.error.is_none() {
        let (t, h) = if !p.filter.is_empty() || p.found.is_some() { ("Nothing matches", "") } else { ("This folder is empty", if local { "" } else { "Drag files here to upload them" }) };
        theme::empty(ui, icon::FOLDER_OPEN, t, h);
    } else {
        let wide = area.width() > 470.0 && !local;
        let dates = area.width() > 330.0;
        let mut t = TableBuilder::new(ui).id_salt("files").striped(false).sense(Sense::click_and_drag()).auto_shrink(false).cell_layout(Layout::left_to_right(Align::Center)).column(Column::remainder().at_least(90.0).clip(true)).column(Column::exact(78.0));
        if dates { t = t.column(Column::exact(122.0)) }
        if wide { t = t.column(Column::exact(88.0)) }
        if let Some(i) = scroll { t = t.scroll_to_row(i, None) }
        let columns = [(Column_::Name, "Name"), (Column_::Size, "Size"), (Column_::Modified, "Modified"), (Column_::Mode, "Permissions")];
        t.header(26.0, |mut h| for (c, name) in columns.into_iter().filter(|(c, _)| (dates || *c != Column_::Modified) && (wide || *c != Column_::Mode)) {
            h.col(|ui| {
                let on = p.sort.0 == c;
                let text = if on { format!("{name} {}", if p.sort.1 { icon::CARET_DOWN } else { icon::CARET_UP }) } else { name.into() };
                if ui.add(egui::Button::new(RichText::new(text).size(12.0).weak()).frame(false)).clicked() { p.sort = (c, on && !p.sort.1) }
            });
        }).body(|b| b.rows(26.0, rows.len(), |mut row| {
            let e = &rows[row.index()];
            let selected = p.selected.contains(&e.name);
            row.set_selected(selected);
            row.col(|ui| {
                let color = if e.kind == Kind::Folder { theme::ACCENT } else { ui.visuals().weak_text_color() };
                ui.label(RichText::new(glyph(e)).size(16.0).color(color));
                ui.add(egui::Label::new(theme::name(&e.name, 14.0, None)).truncate().selectable(false));
            });
            row.col(|ui| { if e.kind == Kind::File { ui.add(egui::Label::new(RichText::new(theme::bytes(e.size)).weak()).selectable(false)); } });
            if dates { row.col(|ui| { if let Some(t) = e.modified { ui.add(egui::Label::new(RichText::new(theme::date(t, "%Y-%m-%d %H:%M")).weak()).selectable(false)); } }); }
            if wide { row.col(|ui| { if let Some(m) = e.mode { ui.add(egui::Label::new(RichText::new(mode_text(m)).monospace().size(12.0).weak()).selectable(false)).on_hover_text(format!("{:o}  {}", m, e.owner)); } }); }
            let r = row.response();
            let choose = |p: &mut Pane| { p.selected = [e.name.clone()].into(); p.last = Some(e.name.clone()) };
            if r.clicked() {
                let m = r.ctx.input(|i| i.modifiers);
                if m.shift && let Some(from) = p.last.as_ref().and_then(|l| rows.iter().position(|e| e.name == *l)) {
                    let to = rows.iter().position(|x| x.name == e.name).unwrap_or(from);
                    p.selected = rows[from.min(to)..=from.max(to)].iter().map(|e| e.name.clone()).collect();
                } else if m.command {
                    if selected { p.selected.remove(&e.name); } else { p.selected.insert(e.name.clone()); }
                    p.last = Some(e.name.clone());
                } else { choose(p) }
                r.ctx.memory_mut(|m| m.request_focus(id));
            }
            if (r.secondary_clicked() || r.drag_started()) && !selected { choose(p) }
            if r.dragged() {
                let names: Vec<String> = p.selected.iter().cloned().collect();
                r.show_tooltip_text(if names.len() == 1 { names[0].clone() } else { format!("{} items", names.len()) });
                let items = p.chosen().iter().map(|e| (p.full(&e.name), e.kind == Kind::Folder)).collect();
                r.dnd_set_drag_payload(Dragged { tab: p.tab, local, names, items });
            }
            if let Some(d) = r.dnd_release_payload::<Dragged>() && p.takes(&d) { act(p.drop(d)) }
            if r.double_clicked() { open(p, e, both, &mut act) }
            r.context_menu(|ui| {
                ui.set_width(220.0);
                let one = p.selected.len() < 2;
                if one && e.kind != Kind::File && item(ui, icon::FOLDER_OPEN, "Open") { act(Do::Go(p.full(&e.name))) }
                if local { if item(ui, icon::UPLOAD_SIMPLE, "Upload") { act(Do::Copy) } } else {
                    if item(ui, icon::DOWNLOAD_SIMPLE, "Download") { act(Do::Copy) }
                    if files::supported() && item(ui, icon::DOWNLOAD_SIMPLE, "Download to…") { act(Do::SaveTo) }
                    if item(ui, icon::PAPER_PLANE_TILT, "Send to another connection…") { act(Do::Send) }
                    if one && e.kind == Kind::File && e.size <= MAX_EDIT && item(ui, icon::NOTE_PENCIL, "Edit") { act(Do::Edit(e.name.clone())) }
                    ui.separator();
                    if one && item(ui, icon::PENCIL_SIMPLE, "Rename") { act(Do::Rename(e.name.clone())) }
                    if one && e.mode.is_some() && item(ui, icon::LOCK_KEY, "Permissions") { act(Do::Mode(e.name.clone())) }
                }
                if one && item(ui, icon::COPY, "Copy path") { act(Do::CopyPath(e.name.clone())) }
                if !local { ui.separator(); if item(ui, icon::TRASH, "Delete") { act(Do::Delete) } }
            });
        }));
    }
    if let Some(d) = list.dnd_release_payload::<Dragged>() && p.takes(&d) { act(p.drop(d)) }
    if over {
        let layer = ui.painter();
        layer.rect_filled(area, 8.0, theme::ACCENT.gamma_multiply(0.10));
        layer.rect_stroke(area, 8.0, (1.5, theme::ACCENT), egui::StrokeKind::Inside);
    }
}

/// Shows where one is, takes another folder, and completes it with Tab.
fn path_field(ui: &mut Ui, p: &mut Pane, list: egui::Id, act: &mut impl FnMut(Do)) {
    let (id, style) = (ui.scope_id().with("path"), Style { local: p.local });
    let has_focus = ui.memory(|m| m.has_focus(id));
    let mut end = false;
    if has_focus {
        let key = |m, k| ui.input_mut(|i| i.consume_key(m, k));
        let open = p.complete.choices.as_ref().is_some_and(|c| !c.is_empty());
        let back = key(egui::Modifiers::SHIFT, Key::Tab) || open && key(egui::Modifiers::NONE, Key::ArrowUp);
        if (back || key(egui::Modifiers::NONE, Key::Tab) || open && key(egui::Modifiers::NONE, Key::ArrowDown))
            && let Some(dir) = p.complete.tab(style, &mut p.typed, &p.path, &p.home, back) { act(Do::Complete(dir)) }
    }
    let shown = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_default();
    // Completing puts the cursor behind the new text.
    if has_focus && shown != p.typed { end = true }
    let mut r = ui.add(TextEdit::singleline(&mut p.typed).id(id).lock_focus(true).hint_text(if p.local { "All drives" } else { "/" }).desired_width(f32::INFINITY));
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, if p.local { "Folder on this computer" } else { "Folder on the server" }));
    if end && let Some(mut s) = egui::text_edit::TextEditState::load(ui.ctx(), id) {
        let c = egui::text::CCursor::new(p.typed.chars().count());
        s.cursor.set_char_range(Some(egui::text::CCursorRange::one(c)));
        s.store(ui.ctx(), id);
        ui.ctx().request_repaint();
    }
    ui.data_mut(|d| d.insert_temp(id, p.typed.clone()));
    if r.changed() { p.complete.close() }
    if has_focus && p.complete.is_waiting() { ui.ctx().set_cursor_icon(egui::CursorIcon::Progress) }
    let mut picked = None;
    if let Some(c) = &p.complete.choices {
        let list = egui::Popup::from_response(&r).id(id.with("choices")).open(true).close_behavior(egui::PopupCloseBehavior::IgnoreClicks).width(r.rect.width()).show(|ui| {
            if c.is_empty() { ui.weak("No folder begins like this"); return }
            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| for (i, n) in c.iter().enumerate() {
                let row = theme::Row { icon: icon::FOLDER, text: n, selected: p.complete.at == Some(i), ..Default::default() }.show(ui);
                if p.complete.at == Some(i) && end { row.scroll_to_me(None) }
                if row.clicked() { picked = Some(i) }
            });
            ui.label(RichText::new("Tab  next      Enter  open").size(12.0).weak());
        });
        // A click on the list must not count as leaving the field.
        if r.lost_focus() && list.is_some_and(|l| l.response.contains_pointer()) && !ui.input(|i| i.key_pressed(Key::Enter)) { r.request_focus(); if picked.is_none() { return } }
    }
    if let Some(i) = picked { p.complete.pick(style, &mut p.typed, i); p.complete.close(); ui.memory_mut(|m| m.request_focus(list)); return act(Do::Go(style.full(&p.typed, &p.path, &p.home))) }
    if r.lost_focus() {
        p.complete.close();
        // Then the arrow keys go through the list.
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter)) { act(Do::Go(style.full(&p.typed, &p.path, &p.home))); ui.memory_mut(|m| m.request_focus(list)) } else { p.typed.clone_from(&p.path) }
    }
    r = r.on_hover_text("Type a folder and press Enter. Tab completes its name.");
    let _ = r;
}

/// Enter or a double click: folders open, files go to the other side or into the editor.
fn open(p: &Pane, e: &Entry, both: bool, act: &mut impl FnMut(Do)) {
    match e.kind {
        Kind::Folder | Kind::Link => act(Do::Go(p.full(&e.name))),
        Kind::File if both => act(Do::Copy),
        Kind::File => if e.size <= MAX_EDIT { act(Do::Edit(e.name.clone())) } else { act(Do::Copy) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_ordered_like_people_do() {
        let mut v = ["file10", "File2", "a", "10", "9", "file1b"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["9", "10", "a", "file1b", "File2", "file10"]);
    }

    #[test]
    fn folders_first_and_filters() {
        let e = |name: &str, kind, size| Entry { name: name.into(), kind, size, ..Entry::default() };
        let mut p = Pane::new(false, "/x".into());
        p.show("/x".into(), Ok(vec![e("b", Kind::File, 1), e(".h", Kind::File, 9), e("z", Kind::Folder, 0), e("a", Kind::File, 5)]));
        let names = |p: &Pane, h| p.rows(h).iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        assert_eq!((names(&p, true), names(&p, false)), (vec!["z".into(), ".h".into(), "a".into(), "b".into()], vec!["z".into(), "a".into(), "b".into()]));
        p.sort = (Column_::Size, true);
        assert_eq!(names(&p, false), ["z", "a", "b"]);
        p.filter = "A".into();
        assert_eq!(names(&p, true), ["a"]);
        assert_eq!((p.up(), p.full("a")), ("/".into(), "/x/a".into()));
    }
}
