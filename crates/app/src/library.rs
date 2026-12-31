//! What the vault holds besides connections: logins, history, the recycle bin, templates and backups.

use egui::{Align, Layout, RichText, TextEdit, Ui};
use rustgate_core::{model::{LoginFrom, Settings}, vault::Vault};

use crate::{settings::Out, sidebar::Action, theme::{self, icon}};

#[derive(Default)]
pub struct Library { filter: String, sure: Option<String>, /** What agents did, in place of the visits. */ agents: bool }

/// A line with a picture, two texts and buttons on the right.
fn line(ui: &mut Ui, glyph: &str, color: egui::Color32, title: &str, below: &str, buttons: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(glyph).size(20.0).color(color));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            buttons(ui);
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.add(egui::Label::new(title).truncate());
                ui.add(egui::Label::new(RichText::new(below).size(12.0).weak()).truncate()).on_hover_text(below);
            });
        });
    });
}

impl Library {
    fn search(&mut self, ui: &mut Ui) {
        let r = ui.add(TextEdit::singleline(&mut self.filter).hint_text(format!("{}  Filter", icon::MAGNIFYING_GLASS)).desired_width(300.0).margin(egui::vec2(8.0, 6.0)));
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Filter this list"));
    }

    fn wanted(&self, text: &str) -> bool { let t = text.to_lowercase(); self.filter.to_lowercase().split_whitespace().all(|w| t.contains(w)) }

    pub fn logins(&mut self, ui: &mut Ui, vault: &mut Vault) -> Option<Out> {
        let mut out = None;
        ui.weak("Save a user name and password once and use it in many connections. When the password changes, change it here only.");
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.add(theme::primary(format!("{}  New login", icon::PLUS))).clicked() { out = Some(Out::Act(Action::NewLogin)) }
            if vault.db.logins.len() > 6 { self.search(ui) }
        });
        ui.add_space(6.0);
        if vault.db.logins.is_empty() { theme::empty(ui, icon::KEY, "No saved logins yet", "Give a folder a login, and every connection in it can use that."); return out }
        let mut gone = None;
        theme::card(ui, |ui| for l in &vault.db.logins {
            if !self.wanted(&format!("{} {}", l.name, l.username)) { continue }
            let used = vault.db.connections.iter().filter(|c| vault.db.login_of(c).is_some_and(|x| x.id == l.id)).count();
            let below = [l.username.as_str(), &if used > 0 { format!("used by {}", theme::count(used, "connection", "connections")) } else { "not used".into() }].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  ");
            ui.push_id(&l.id, |ui| line(ui, icon::KEY, theme::ACCENT, l.display_name(), &below, |ui| {
                if self.sure.as_deref() == Some(&l.id) {
                    if ui.button("Keep").clicked() { self.sure = None }
                    if ui.add(theme::destructive("Delete")).clicked() { gone = Some(l.id.clone()) }
                    if used > 0 { ui.colored_label(theme::danger(ui), "Its connections will ask for a login"); }
                } else {
                    if theme::icon_button(ui, icon::TRASH, "Delete").clicked() { self.sure = Some(l.id.clone()) }
                    if theme::icon_button(ui, icon::PENCIL_SIMPLE, "Edit").clicked() { out = Some(Out::EditLogin(l.id.clone())) }
                }
            }));
        });
        if let Some(id) = gone {
            vault.db.logins.retain(|l| l.id != id);
            for f in vault.db.folders.values_mut() { if f.login.as_ref() == Some(&id) { f.login = None } }
            for c in &mut vault.db.connections { if c.login == LoginFrom::Saved(id.clone()) { c.login = LoginFrom::Own } }
            self.sure = None;
            let _ = vault.save();
        }
        out
    }

    pub fn history(&mut self, ui: &mut Ui, vault: &mut Vault, s: &mut Settings) -> Option<Out> {
        let mut out = None;
        ui.horizontal(|ui| {
            self.search(ui);
            ui.checkbox(&mut s.keep_history, "Keep a history");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| if !vault.db.history.is_empty() || !vault.db.deeds.is_empty() {
                if self.sure.as_deref() == Some("history") {
                    if ui.button("Keep").clicked() { self.sure = None }
                    if ui.add(theme::destructive("Delete everything")).clicked() { vault.db.history.clear(); vault.db.deeds.clear(); self.sure = None; let _ = vault.save(); }
                } else if ui.button("Clear history").clicked() { self.sure = Some("history".into()) }
            });
        });
        ui.add_space(6.0);
        if vault.db.deeds.is_empty() { self.agents = false } else {
            theme::segmented(ui, &mut self.agents, &[(false, "Connections".into()), (true, "AI agents on this computer".into())]);
            ui.add_space(6.0);
        }
        if self.agents { self.deeds(ui, vault); return out }
        if vault.db.history.is_empty() { theme::empty(ui, icon::CLOCK_COUNTER_CLOCKWISE, "Nothing here yet", "Connections you open are listed here with date and duration."); return out }
        let mut day = String::new();
        let rows: Vec<_> = vault.db.history.iter().rev().filter(|v| self.wanted(&format!("{} {} {}", v.name, v.address, v.protocol.label()))).take(300).collect();
        if rows.is_empty() { ui.weak("Nothing matches."); }
        for v in rows {
            let d = theme::date(v.at as i64, "%A, %-d %B %Y");
            if d != day { ui.add_space(8.0); ui.label(RichText::new(&d).strong()); day = d }
            let below = [v.address.clone(), if v.seconds > 0 { theme::duration(v.seconds) } else { String::new() }, v.error.clone().unwrap_or_default()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  ");
            line(ui, theme::protocol_icon(v.protocol), theme::protocol(ui, v.protocol), &format!("{}   {}", theme::date(v.at as i64, "%H:%M"), v.name), &below, |ui| {
                if vault.db.find(&v.id).is_some() && ui.button("Connect").clicked() { out = Some(Out::Act(Action::Open(v.id.clone()))) }
                if v.error.is_some() { theme::chip(ui, "Problem", theme::warn(ui)) }
            });
        }
        out
    }

    /// What AI agents did on this computer, or wanted to do.
    fn deeds(&self, ui: &mut Ui, vault: &Vault) {
        let mut day = String::new();
        let rows: Vec<_> = vault.db.deeds.iter().rev().filter(|d| self.wanted(&format!("{} {}", d.server, d.text))).take(300).collect();
        if rows.is_empty() { ui.weak("Nothing matches."); }
        for r in rows {
            let d = theme::date(r.at as i64, "%A, %-d %B %Y");
            if d != day { ui.add_space(8.0); ui.label(RichText::new(&d).strong()); day = d }
            let glyph = if r.look { icon::EYE } else if r.text.starts_with("Run ") { icon::TERMINAL_WINDOW } else { icon::PENCIL_SIMPLE };
            line(ui, glyph, if r.look { ui.visuals().weak_text_color() } else { theme::warn(ui) }, &r.text, &format!("{}  ·  {}", theme::date(r.at as i64, "%H:%M"), r.server), |ui| {
                if r.refused { theme::chip(ui, "Refused", theme::warn(ui)) } else if r.failed { theme::chip(ui, "Not possible", theme::danger(ui)) }
                if theme::icon_button(ui, icon::COPY, "Copy the whole text").clicked() { ui.ctx().copy_text(r.text.clone()) }
            });
        }
    }

    pub fn trash(&mut self, ui: &mut Ui, vault: &mut Vault, s: &mut Settings) -> Option<Out> {
        let mut out = None;
        ui.horizontal(|ui| {
            ui.label("Deleted connections stay here for");
            ui.add(egui::DragValue::new(&mut s.trash_days).range(1..=365).suffix(" days"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| if !vault.db.trash.is_empty() {
                if self.sure.as_deref() == Some("trash") {
                    if ui.button("Keep").clicked() { self.sure = None }
                    if ui.add(theme::destructive("Delete for good")).clicked() { vault.db.trash.clear(); self.sure = None; let _ = vault.save(); }
                } else if ui.button("Empty the bin").clicked() { self.sure = Some("trash".into()) }
            });
        });
        ui.add_space(6.0);
        if vault.db.trash.is_empty() { theme::empty(ui, icon::TRASH, "The recycle bin is empty", ""); return out }
        theme::card(ui, |ui| for d in vault.db.trash.iter().rev() {
            let c = &d.connection;
            let below = [c.address(), c.folder.clone(), format!("deleted {}", theme::since(d.at))].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  ");
            line(ui, theme::protocol_icon(c.protocol), theme::protocol(ui, c.protocol), c.display_name(), &below, |ui| if ui.button(format!("{}  Restore", icon::ARROW_BEND_UP_LEFT)).clicked() { out = Some(Out::Restore(vec![c.id.clone()])) });
        });
        out
    }

    pub fn templates(&mut self, ui: &mut Ui, vault: &mut Vault) -> Option<Out> {
        ui.weak("Starting values for new connections. To make one, open or create a connection in the editor, go to More and choose \"Use as template\".");
        ui.add_space(6.0);
        if vault.db.templates.is_empty() { theme::empty(ui, icon::STAMP, "No templates yet", "New connections start with RustGate's own values."); return None }
        let mut gone = None;
        theme::card(ui, |ui| for (p, c) in &vault.db.templates {
            let below = [if c.port == p.default_port() { String::new() } else { format!("port {}", c.port) }, if c.username.is_empty() { String::new() } else { format!("user {}", c.username) }, c.folder.clone(), c.tags.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  ");
            line(ui, theme::protocol_icon(*p), theme::protocol(ui, *p), &format!("New {} connections", p.label()), if below.is_empty() { "Own options" } else { &below }, |ui| if ui.button("Remove").clicked() { gone = Some(*p) });
        });
        if let Some(p) = gone { vault.db.templates.remove(&p); let _ = vault.save(); }
        None
    }

    pub fn backups(&mut self, ui: &mut Ui, vault: &mut Vault, s: &mut Settings) {
        theme::section(ui, "Daily copies", "The encrypted vault is copied once a day when you unlock it. The copies open with the master password of that day.", |ui| {
            ui.horizontal(|ui| { ui.label("Keep"); ui.add(egui::DragValue::new(&mut s.backups).range(0..=90).suffix(" copies")); if s.backups == 0 { ui.colored_label(theme::warn(ui), "No copies are made"); } });
        });
        theme::section(ui, "Copies you have", "To go back to one, close RustGate and put the copy in the place of the vault file, with the vault's name.", |ui| {
            let list = vault.backups().unwrap_or_default();
            if list.is_empty() { ui.weak("None yet."); }
            for p in list.iter().rev() {
                ui.horizontal(|ui| {
                    ui.label(icon::DATABASE);
                    ui.label(p.file_stem().unwrap_or_default().to_string_lossy().trim_start_matches("vault-"));
                    if let Ok(m) = p.metadata() { ui.weak(theme::bytes(m.len())); }
                });
            }
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(vault.backup_dir().display().to_string()).monospace().size(12.0)).truncate());
                if theme::icon_button(ui, icon::COPY, "Copy location").clicked() { ui.ctx().copy_text(vault.backup_dir().display().to_string()) }
            });
        });
    }
}
