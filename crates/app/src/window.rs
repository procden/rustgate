//! Sessions in windows of their own. They keep working while the main window is busy, minimised or locked.

use std::{path::PathBuf, sync::{Arc, Mutex}, time::Instant};

use egui::{Key, KeyboardShortcut, Modifiers, RichText, Ui, ViewportBuilder, ViewportCommand, ViewportId};

use crate::{app::{MOVE, confirm, drop_hint, interrupted}, session::{Look, Place, Request, Tab}, theme::{self, icon}, toast::Toasts};

/// What the main window and the others know in common.
pub struct Shared { pub look: Look, pub last_input: Instant }

impl Default for Shared { fn default() -> Self { Self { look: Look { locked: true, ..Look::default() }, last_input: Instant::now() } } }

#[derive(Default)]
struct Inner { full: bool, closing: bool, toasts: Toasts }

pub struct Window { pub id: ViewportId, at: Option<egui::Pos2>, size: egui::Vec2, inner: Arc<Mutex<Inner>> }

impl Window {
    /// `at` is where the tab was dropped, in points of the main window.
    pub fn new(ctx: &egui::Context, id: u64, at: Option<egui::Pos2>, full: bool) -> Self {
        let (outer, inner) = ctx.input(|i| (i.viewport().outer_rect, i.viewport().inner_rect));
        let at = match (at, inner, outer) {
            // The title bar comes under the pointer, as if the tab had become it.
            (Some(p), Some(i), _) => Some(i.min + p.to_vec2() - egui::vec2(120.0, 16.0)),
            // Several windows in a row must not cover each other completely.
            (None, _, Some(o)) => Some(o.min + egui::Vec2::splat(40.0 + 28.0 * (id % 6) as f32)),
            _ => None,
        };
        Self { id: ViewportId::from_hash_of(("session", id)), at, size: egui::vec2(1080.0, 720.0), inner: Arc::new(Mutex::new(Inner { full, ..Inner::default() })) }
    }

    /// Has to be called in every frame of the main window; the window closes without it.
    pub fn show(&self, ctx: &egui::Context, id: u64, tab: &Arc<Mutex<Tab>>, shared: &Arc<Mutex<Shared>>) {
        let mut b = ViewportBuilder::default().with_title(title(&tab.lock().expect("lock"))).with_inner_size(self.size).with_min_inner_size([460.0, 320.0])
            .with_icon(crate::app_icon()).with_fullscreen(self.inner.lock().expect("lock").full);
        if let Some(p) = self.at { b = b.with_position(p) }
        #[cfg(not(windows))]
        { b = b.with_app_id("rustgate") }
        let (tab, shared, inner) = (tab.clone(), shared.clone(), self.inner.clone());
        ctx.show_viewport_deferred(self.id, b, move |ui, _| {
            let window = ui.ctx().viewport_id();
            crate::winkeys::begin(window);
            inner.lock().expect("lock").ui(ui, id, &mut tab.lock().expect("lock"), &shared);
            crate::winkeys::end(window);
        });
    }
}

fn title(t: &Tab) -> String { format!("{} - RustGate", t.c.display_name()) }

impl Inner {
    fn ui(&mut self, ui: &mut Ui, id: u64, tab: &mut Tab, shared: &Mutex<Shared>) {
        let ctx = ui.ctx().clone();
        let look = {
            let mut s = shared.lock().expect("lock");
            if ctx.input(|i| !i.events.is_empty()) { s.last_input = Instant::now() }
            s.look.clone()
        };
        let state = |t: &crate::session::Tab| (t.is_open(), t.is_busy(), t.mark(&[]));
        let (before, front) = (state(&tab), ctx.input(|i| i.viewport().focused == Some(true)));
        tab.poll(&ctx, front, &look);
        if front && !look.locked { tab.looked() }
        // The main window shows a mark for what is connected.
        if before != state(&tab) { ctx.request_repaint_of(ViewportId::ROOT) }

        if look.locked { self.cover(ui) } else {
            let top = ctx.memory(|m| m.top_modal_layer().is_some());
            if !top && ctx.input_mut(|i| i.consume_shortcut(&MOVE)) { tab.out.push(Request::Attach) }
            if !top && ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::CTRL | Modifiers::SHIFT, Key::W))) { ctx.send_viewport_cmd(ViewportCommand::Close) }
            let files: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
            if !files.is_empty() && !tab.drop_files(&files) { self.toasts.error("Open the files of this server first, then drop here to upload") }
            if let Some(t) = tab.takes_files() && ctx.input(|i| !i.raw.hovered_files.is_empty()) { drop_hint(&ctx, t) }
            let place = Place { detached: true, full: self.full, ..Place::default() };
            let fill = ui.visuals().panel_fill;
            egui::CentralPanel::default().frame(egui::Frame::new().fill(fill)).show(ui, |ui| ui.push_id(id, |ui| tab.ui(ui, &look, &place)));
        }

        if ctx.input(|i| i.viewport().close_requested()) {
            if look.confirm && tab.is_busy() { ctx.send_viewport_cmd(ViewportCommand::CancelClose); self.closing = true } else { tab.out.push(Request::Close) }
        }
        if self.closing {
            let answer = if tab.is_busy() { confirm(&ctx, "Close this session?", &interrupted(1, tab.copying()), "Close") } else { Some(true) };
            if let Some(yes) = answer { self.closing = false; if yes { tab.out.push(Request::Close) } }
        }
        // What concerns only this window is done here.
        let mut rest = vec![];
        for r in tab.out.drain(..) {
            match r {
                Request::Say(true, t) => self.toasts.error(t),
                Request::Say(false, t) => self.toasts.info(t),
                Request::FullScreen(on) => {
                    self.full = on;
                    ctx.send_viewport_cmd(ViewportCommand::Fullscreen(on));
                    if on { rest.push(None) }
                    ctx.request_repaint_of(ViewportId::ROOT);
                }
                r => rest.push(Some(r)),
            }
        }
        for r in rest { match r { Some(r) => tab.out.push(r), None => tab.show_bar() } }
        if !tab.out.is_empty() { ctx.request_repaint_of(ViewportId::ROOT) }
        self.toasts.ui(&ctx);
    }

    /// Hides the session while RustGate is locked. It stays connected.
    fn cover(&self, ui: &mut Ui) {
        egui::CentralPanel::default().show(ui, |ui| ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.32);
            ui.label(RichText::new(icon::LOCK_KEY).size(44.0).color(theme::ACCENT));
            ui.label(RichText::new("RustGate is locked").size(20.0).strong());
            ui.weak("This session is still running.");
            ui.add_space(10.0);
            if ui.add(theme::primary("Unlock").min_size(egui::vec2(180.0, 32.0))).clicked() {
                ui.ctx().send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Minimized(false));
                ui.ctx().send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Focus);
            }
        }));
    }
}
