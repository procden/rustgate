//! Lets the AI agents on a server use folders of this computer: what is allowed, what they ask for, and what they did.

use std::{path::{Path, PathBuf}, time::{Duration, Instant}};

use egui::{RichText, Ui, vec2};
use rustgate_proto::{door::{Door, Stage}, mcp::{Gate, How, Rules}, ssh::Access};
use tokio::runtime::Handle;

use crate::{agents::sentence, theme::{self, icon}};

/// What the user is choosing.
#[derive(Default)]
struct Setup { folders: Vec<PathBuf>, typed: String, change: bool, wrong: String }

#[derive(Default)]
pub struct Reach {
    door: Option<Door>,
    setup: Option<Setup>,
    rules: Rules,
    /// The question on screen, and since when: a click that was meant for something else must not answer it.
    shown: Option<(u64, Instant)>,
    /// The last question that was told of.
    told: u64,
}

impl Reach {
    fn gate(&self) -> Option<&Gate> { self.door.as_ref().map(|d| &d.gate).filter(|g| !g.is_closed()) }

    pub fn is_open(&self) -> bool { self.gate().is_some() }

    pub fn asks(&self) -> bool { self.gate().is_some_and(|g| g.asks().is_some()) }

    /// Keeps up with the lock of RustGate. Returns whether there is a new question.
    pub fn poll(&mut self, locked: bool) -> bool {
        let Some(g) = self.gate() else { return false };
        g.lock(locked);
        match g.asks() { Some((id, ..)) if id != self.told => { self.told = id; true } _ => false }
    }

    /// Ends the access, and takes RustGate out of the settings of the agents.
    pub fn stop(&mut self) { self.door = None }

    /// The state in a few words, for the end of the panel.
    pub fn card(&mut self, ui: &mut Ui) {
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let open = self.is_open();
            ui.label(RichText::new(icon::DESKTOP).size(17.0).color(if open { theme::warn(ui) } else { ui.visuals().weak_text_color() }));
            ui.label(RichText::new("Your computer").color(ui.visuals().strong_text_color()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if open { if ui.add(egui::Button::new(RichText::new(format!("{}  Stop", icon::HAND_PALM)).color(egui::Color32::WHITE)).fill(theme::DANGER_FILL)).on_hover_text("Ends the access at once").clicked() { self.stop() } }
                else if ui.button("Open folders…").on_hover_text("Lets the agents on this server read, or also change, files of this computer").clicked() { self.setup = Some(Setup { folders: self.rules.folders.clone(), change: self.rules.change, ..Setup::default() }) }
            });
        });
        let stage = self.door.as_ref().map(Door::stage);
        match stage {
            Some(Stage::Opening) => { ui.horizontal(|ui| { ui.spinner(); ui.weak("Preparing the server…"); }); }
            Some(Stage::Failed(e)) => theme::notice(ui, theme::danger(ui), icon::WARNING_CIRCLE, &sentence(&e)),
            Some(Stage::Open(who)) => {
                let n = theme::count(self.rules.folders.len(), "folder", "folders");
                let r = ui.add(egui::Label::new(if self.rules.change { format!("Agents here can read {n}, and ask to change files there.") } else { format!("Agents here can read {n}.") }).wrap());
                r.on_hover_text(self.rules.folders.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join("\n"));
                let help = if who.is_empty() { "No agent was found that could be told of it.".into() } else { format!("{} {} of it. An agent that runs already has to be started again.", who.join(" and "), if who.len() == 1 { "knows" } else { "know" }) };
                ui.add(egui::Label::new(RichText::new(help).small().weak()).wrap());
                self.deeds(ui);
            }
            None => { ui.add(egui::Label::new(RichText::new("The agents on this server cannot reach it.").weak()).wrap()); }
        }
        ui.add_space(8.0);
    }

    fn deeds(&self, ui: &mut Ui) {
        let Some(g) = self.gate() else { return };
        let (list, all) = g.deeds();
        if all == 0 { return }
        egui::CollapsingHeader::new(format!("What they did here  {all}")).id_salt("deeds").show_unindented(ui, |ui| {
            egui::ScrollArea::vertical().max_height(160.0).auto_shrink([false, true]).show(ui, |ui| for d in list {
                let (glyph, color, how) = match d.how { How::Done => (icon::CHECK, theme::ok(ui), "Done"), How::Refused => (icon::HAND_PALM, theme::warn(ui), "Refused"), How::Failed => (icon::X, theme::danger(ui), "Not possible") };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(glyph).color(color));
                    ui.weak(theme::date(d.at, "%H:%M"));
                    ui.add(egui::Label::new(&d.text).truncate());
                }).response.on_hover_text(format!("{how}: {}", d.text));
            });
        });
    }

    /// The questions in front of everything else.
    pub fn ui(&mut self, ctx: &egui::Context, server: &str, rt: &Handle, access: impl Fn() -> Option<Access> + Send + Sync + 'static, keep_out: Vec<PathBuf>, wake: impl Fn() + Clone + Send + Sync + 'static) {
        if let Some(s) = &mut self.setup {
            match s.ui(ctx, server) {
                Some(true) => {
                    self.rules = Rules { folders: std::mem::take(&mut s.folders), change: s.change };
                    self.setup = None;
                    let gate = Gate::new(self.rules.clone(), keep_out, wake.clone());
                    self.told = 0;
                    self.door = Some(Door::open(rt, access, crate::helpers::get, gate, wake));
                }
                Some(false) => self.setup = None,
                None => {}
            }
        }
        self.question(ctx, server);
    }

    fn question(&mut self, ctx: &egui::Context, server: &str) {
        let Some((id, path, new, difference)) = self.gate().and_then(Gate::asks) else { self.shown = None; return };
        if self.shown.is_none_or(|s| s.0 != id) { self.shown = Some((id, Instant::now())) }
        let age = self.shown.map_or(Duration::ZERO, |s| s.1.elapsed());
        const WAIT: Duration = Duration::from_millis(900);
        if age < WAIT { ctx.request_repaint_after(WAIT - age) }
        let (mut answer, mut stop) = (None, false);
        let lines = |mark| difference.lines().filter(|l| l.starts_with(mark) && !l[1..].starts_with('↪')).count() as u32;
        let room = ctx.content_rect().size();
        theme::modal(ctx, "agent asks").show(ctx, |ui| {
            ui.set_width((room.x - 80.0).clamp(300.0, 820.0));
            ui.horizontal(|ui| { ui.label(RichText::new(icon::ROBOT).size(20.0).color(theme::warn(ui))); ui.label(RichText::new(if new { "Create this file on your computer?" } else { "Change this file on your computer?" }).size(18.0).strong()); });
            ui.add_space(4.0);
            ui.add(egui::Label::new(theme::name(&path.display().to_string(), 14.0, Some(ui.visuals().strong_text_color()))).wrap());
            ui.weak(format!("An AI agent on {server} asks for this. Look at the whole change before you agree."));
            ui.horizontal(|ui| { ui.weak("Lines:"); crate::changes::lines(ui, (lines('+'), lines('-'))) });
            ui.add_space(8.0);
            crate::changes::text(ui, &difference, (room.y - 330.0).clamp(120.0, 460.0));
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Neither has the focus, so that Enter pressed for something else does nothing.
                if ui.add_enabled(age >= WAIT, theme::primary("Allow once")).clicked() { answer = Some(true) }
                if ui.button("Refuse").clicked() { answer = Some(false) }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| if ui.button(RichText::new(format!("{}  Stop all access", icon::HAND_PALM)).color(theme::danger(ui))).on_hover_text("Refuses this, and closes your computer to the agents on this server").clicked() { stop = true });
            });
        });
        if stop { return self.stop() }
        if let (Some(yes), Some(g)) = (answer, self.gate()) { g.answer(id, yes) }
    }
}

/// What is wrong with opening this folder, if anything.
fn unfit(p: &Path) -> Option<&'static str> {
    if !p.is_absolute() { return Some("Write the complete path of the folder.") }
    if !p.is_dir() { return Some("There is no such folder on this computer.") }
    let real = p.canonicalize().unwrap_or_else(|_| p.to_owned());
    if real.parent().is_none() { return Some("This is a whole drive. Choose the folders that the work is about.") }
    if crate::files::home().canonicalize().is_ok_and(|h| h.starts_with(&real)) { return Some("This holds everything of yours. Choose the folders that the work is about.") }
    None
}

impl Setup {
    fn add(&mut self, p: PathBuf) {
        match unfit(&p) { Some(e) => self.wrong = e.into(), None => { self.wrong.clear(); self.typed.clear(); if !self.folders.contains(&p) { self.folders.push(p) } } }
    }

    fn ui(&mut self, ctx: &egui::Context, server: &str) -> Option<bool> {
        let mut out = None;
        let modal = theme::modal(ctx, "open folders").show(ctx, |ui| {
            ui.set_width(480.0);
            ui.label(RichText::new("Let AI agents use folders of your computer?").size(18.0).strong());
            ui.add_space(6.0);
            ui.add(egui::Label::new(format!("Agents such as Claude Code that run in your account on {server} can then work with files here.")).wrap());
            ui.add_space(8.0);
            for t in ["Only the folders you choose are open, and never the vault or places for keys", "Through this connection alone, without an open port", "It ends when you press Stop or disconnect, and waits while RustGate is locked"] {
                ui.horizontal_top(|ui| { ui.label(RichText::new(icon::CHECK).color(theme::ok(ui))); ui.add(egui::Label::new(t).wrap()); });
            }
            ui.add_space(4.0);
            theme::notice(ui, theme::warn(ui), icon::WARNING, "Whatever an agent reads leaves your computer: it goes to the server and to the company behind the AI. Others who control your account there can read it too.");
            ui.add_space(10.0);
            ui.label(RichText::new("Folders").color(ui.visuals().strong_text_color()));
            let mut gone = None;
            for (i, f) in self.folders.iter().enumerate() {
                ui.horizontal(|ui| ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::icon_button(ui, icon::X, "Take this folder out").clicked() { gone = Some(i) }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| { ui.label(icon::FOLDER_SIMPLE); ui.add(egui::Label::new(f.display().to_string()).truncate()); });
                }));
            }
            if let Some(i) = gone { self.folders.remove(i); }
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut self.typed).hint_text("Path of a folder").desired_width(250.0).margin(egui::Margin::symmetric(8, 6)));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.add_enabled(!self.typed.trim().is_empty(), egui::Button::new("Add")).clicked() || enter) && !self.typed.trim().is_empty() { self.add(PathBuf::from(self.typed.trim())) }
                if let Some(p) = crate::files::folder(ui) { self.add(p) }
            });
            if !self.wrong.is_empty() { ui.label(RichText::new(&self.wrong).color(theme::danger(ui))); }
            ui.add_space(8.0);
            ui.checkbox(&mut self.change, "Agents may ask to change files there");
            ui.add(egui::Label::new(RichText::new("You see every change first, and allow or refuse it.").weak()).wrap());
            ui.add_space(14.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(!self.folders.is_empty(), theme::primary("Open them").min_size(vec2(90.0, 28.0))).on_disabled_hover_text("Choose a folder first").clicked() { out = Some(true) }
                if ui.button("Cancel").clicked() { out = Some(false) }
            });
        });
        if modal.should_close() { out = Some(false) }
        out
    }
}
