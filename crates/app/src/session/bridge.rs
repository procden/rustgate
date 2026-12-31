//! What a session does for files that go from one connection to another.

use std::path::{Path, PathBuf};

use egui::{Ui, ViewportId};
use rustgate_core::Protocol;
use rustgate_proto::{direct::Machine, files::{Job, Policy, join}, rdp::{Desk, Offered}, ssh::Access};

use super::{Look, Request, Session, State, Tab, combo};
use crate::{explorer::{Dragged, JobDo, Wish}, theme::{self, icon}, transfers::What};

/// How a session can take part.
pub enum End {
    /// Its files can be read and written. Holds the folder on screen, if any.
    Files(Option<String>),
    /// Files go through its clipboard.
    Desktop,
    /// It could, but its settings do not allow it.
    Off(&'static str),
}

impl Tab {
    /// Whether files can go to this session now. `None` if its kind has no files.
    pub fn end_of_transfer(&self) -> Option<End> {
        if !matches!(self.state, State::Connected) { return None }
        match &self.session {
            Some(Session::Files(f)) => Some(End::Files(f.folder().map(Into::into))),
            Some(Session::Ssh(x)) => Some(End::Files(x.files.as_ref().and_then(|f| f.folder()).map(Into::into))),
            Some(Session::Rdp(s, ..)) => Some(if s.offers.is_some() { End::Desktop } else { End::Off("Its clipboard is turned off in the settings of the connection") }),
            _ => None,
        }
    }

    /// Whether the helper for direct copies can run at the other end, or why not.
    pub fn direct(&self) -> Result<(), &'static str> {
        let packed = |m| if crate::helpers::there(m) { Ok(()) } else { Err("This build of RustGate comes without the helper for it.") };
        match &self.session {
            Some(Session::Ssh(_)) => packed(Machine::LinuxX64),
            // It is started with the keyboard there.
            Some(Session::Rdp(..)) if self.view_only() => Err("Not possible while a remote desktop is only watched."),
            Some(Session::Rdp(s, ..)) => packed(Machine::Windows).and(s.desk.as_ref().map(|_| ()).ok_or("Not possible with this remote desktop.")),
            Some(Session::Files(_)) => Err("Not possible with FTP."),
            _ => Err("Not possible with this connection."),
        }
    }

    pub fn access(&self) -> Option<Access> { if let (Some(Session::Ssh(x)), true) = (&self.session, self.is_connected()) { Some(x.s.access()) } else { None } }

    pub fn desk(&self) -> Option<Desk> { if let (Some(Session::Rdp(s, ..)), true) = (&self.session, self.is_connected()) { s.desk.clone() } else { None } }

    pub fn is_connected(&self) -> bool { matches!(self.state, State::Connected) && self.session.is_some() }

    /// Starts to bring files here, each into a folder of its own below `dir`.
    pub fn fetch(&mut self, what: &What, dir: &Path, again: bool) -> Result<(), String> {
        match (&mut self.session, what) {
            (Some(Session::Files(_) | Session::Ssh(_)), What::Files(items)) => {
                let f = self.explorer_for_copies().ok_or("the files of this server are not open")?;
                for (n, (path, _)) in items.iter().enumerate() {
                    let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
                    let to = dir.join(n.to_string()).join(rustgate_proto::files::list::local_name(name));
                    f.copy_for(false, path.clone(), to.display().to_string(), again.then_some(Policy::Resume));
                }
                Ok(())
            }
            (Some(Session::Rdp(s, ..)), What::Copied) => { s.downloads.as_ref().ok_or("the clipboard of this connection is turned off")?.download(dir.join("0")); Ok(()) }
            _ => Err("this session has no such files".into()),
        }
    }

    /// Starts to write files into a folder of the server; an empty one means the folder on screen. Returns that folder, or `None` while it is not known.
    pub fn store(&mut self, files: &[(PathBuf, String)], folder: &str, again: bool, look: &Look) -> Result<Option<String>, String> {
        if let Some(Session::Ssh(x)) = &mut self.session { x.editing = false; if x.files.is_none() { x.files_on = true; x.open(&self.c, look) } }
        let f = self.explorer_for_copies().ok_or("this session has no files")?;
        let folder = if folder.trim().is_empty() { match f.folder() { Some(p) => p.to_owned(), None => return Ok(None) } } else { folder.trim().to_owned() };
        for (from, name) in files { f.copy_for(true, from.display().to_string(), join(&folder, name), again.then_some(Policy::Resume)) }
        Ok(Some(folder))
    }

    fn explorer_for_copies(&mut self) -> Option<&mut crate::explorer::Explorer> {
        match &mut self.session { Some(Session::Files(f)) => Some(f), Some(Session::Ssh(x)) => x.files.as_deref_mut(), _ => None }
    }

    /// The copies from and into folders of this computer below `dir`.
    pub fn jobs_in(&mut self, dir: &Path) -> Result<Vec<Job>, String> {
        if let Some(Session::Rdp(s, ..)) = &self.session {
            let d = s.downloads.as_ref().map(|d| d.shown()).unwrap_or_default();
            let jobs: Vec<Job> = d.jobs.into_iter().filter(|j| j.here().starts_with(dir)).collect();
            return match d.error { Some(e) if jobs.is_empty() && !d.asking => Err(e), _ => Ok(jobs) };
        }
        Ok(self.explorer_for_copies().map(|f| f.session().jobs().into_iter().filter(|j| j.here().starts_with(dir)).collect()).unwrap_or_default())
    }

    pub fn steer(&mut self, id: u64, what: &JobDo) {
        if let Some(Session::Rdp(s, ..)) = &self.session {
            if let Some(d) = &s.downloads { match what { JobDo::Cancel => d.cancel(id), JobDo::Pause => d.pause(id), JobDo::Continue => d.resume(id) } }
        } else if let Some(f) = self.explorer_for_copies() {
            let s = f.session();
            match what { JobDo::Cancel => s.cancel(id), JobDo::Pause => s.pause(id), JobDo::Continue => s.retry(id) }
        }
    }

    pub fn decide(&mut self, id: u64, p: Policy) { if let Some(f) = self.explorer_for_copies() { f.session().decide(id, p, false) } }

    /// Drops everything about files below `dir`, also what waits for the next connection.
    pub fn forget_copies(&mut self, dir: &Path) {
        self.left.retain(|u| !Path::new(if u.upload { &u.from } else { &u.to }).starts_with(dir));
        self.left_rdp.forget(dir);
        if let Some(Session::Rdp(s, ..)) = &self.session { if let Some(d) = &s.downloads { d.forget(dir) } }
        else if let Some(f) = self.explorer_for_copies() { f.session().forget(dir) }
    }

    pub fn show_changes(&mut self, ctx: &egui::Context, folder: &str) { if let Some(f) = self.explorer_for_copies() { f.changed(ctx, folder) } }

    pub fn remove_copied(&mut self, items: Vec<(String, bool)>, copied: (usize, u64)) -> bool { self.explorer_for_copies().map(|f| f.remove_copied(items, copied)).is_some() }

    /// Puts files on the clipboard of a remote desktop.
    pub fn offer(&self, paths: Vec<PathBuf>) -> Option<u64> { if let Some(Session::Rdp(s, ..)) = &self.session { s.offers.as_ref().map(|o| o.offer(paths)) } else { None } }

    pub fn offered(&self, id: u64) -> Option<Offered> { if let Some(Session::Rdp(s, ..)) = &self.session { s.offers.as_ref()?.state(id) } else { None } }

    /// Whether a server can still paste files from below `dir`.
    pub fn offers_below(&self, dir: &Path) -> bool { if let Some(Session::Rdp(s, ..)) = &self.session { s.offers.as_ref().is_some_and(|o| o.below(dir)) } else { false } }

    pub fn withdraw(&self, id: u64) { if let Some(Session::Rdp(s, ..)) = &self.session && let Some(o) = &s.offers { o.withdraw(id) } }

    /// Presses Ctrl+V on a remote desktop.
    pub fn paste_there(&mut self) {
        if self.view_only() { return self.out.push(Request::Say(true, "This session only watches. Press Ctrl+V on the server another way, or allow keys in the Tools menu".into())) }
        if let Some(Session::Rdp(s, ..)) = &mut self.session { combo(s, &[0x1D, 0x2F]) }
    }

    /// Files of this computer for a remote desktop.
    pub(super) fn offer_own(&mut self, paths: &[PathBuf]) { if !paths.is_empty() { self.own_offer = self.offer(paths.to_vec()) } }

    /// Says what is wrong with files that were offered from this computer.
    pub(super) fn watch_offer(&mut self) {
        let Some(id) = self.own_offer else { return };
        let Some(o) = self.offered(id) else { self.own_offer = None; return };
        if let Some(e) = o.error { self.own_offer = None; self.out.push(Request::Say(true, format!("{} cannot be pasted: {e}", o.name))) }
        else if o.files > 0 || !o.alive {
            self.own_offer = None;
            if o.left_out > 0 { self.out.push(Request::Say(true, format!("{} left out, because of links or very long names", theme::count(o.left_out, "file was", "files were")))) }
        }
    }

    /// Passes on what the lists of files want from other sessions.
    pub(super) fn wishes(&mut self) {
        let Some(f) = self.explorer_for_copies() else { return };
        let all = std::mem::take(&mut f.wishes);
        self.out.extend(all.into_iter().map(|w| match w {
            Wish::Send(items) => Request::Send(What::Files(items)),
            Wish::Take { from, items, folder } => Request::Take { from, what: What::Files(items), folder },
        }));
    }

    /// Takes files dragged from the list of another session onto this remote desktop.
    pub(super) fn drop_on_desktop(&mut self, ui: &Ui) {
        if self.c.protocol != Protocol::Rdp || !matches!(self.end_of_transfer(), Some(End::Desktop)) { return }
        let area = ui.max_rect();
        let Some(d) = egui::DragAndDrop::payload::<Dragged>(ui.ctx()).filter(|_| ui.rect_contains_pointer(area)) else { return };
        let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, ui.scope_id().with("drop files")));
        p.rect_filled(area, 0.0, theme::ACCENT.gamma_multiply(0.16));
        p.rect_stroke(area, 0.0, (2.0, theme::ACCENT), egui::StrokeKind::Inside);
        p.text(area.center(), egui::Align2::CENTER_CENTER, format!("{}  Release to copy these files here", icon::PAPER_PLANE_TILT), egui::FontId::proportional(18.0), ui.visuals().strong_text_color());
        if !ui.input(|i| i.pointer.any_released()) { return }
        egui::DragAndDrop::clear_payload(ui.ctx());
        if d.local { let paths: Vec<PathBuf> = d.items.iter().map(|i| PathBuf::from(&i.0)).collect(); self.offer_own(&paths) }
        else { self.out.push(Request::Take { from: d.tab, what: What::Files(d.items.clone()), folder: String::new() }) }
        ui.ctx().request_repaint_of(ViewportId::ROOT);
    }
}
