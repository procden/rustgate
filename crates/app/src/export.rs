//! Settings page that exports connections.

use std::{collections::BTreeSet, path::{Path, PathBuf}};

use egui::{RichText, TextEdit, Ui};
use rustgate_core::{Connection, Protocol, Secret, transfer::{self, ExportProfile, Field, Format}, vault::{MIN_PASSWORD_CHARS, Vault, write_private}};

use crate::{files, theme::{self, icon}, toast::Toasts};

pub struct ExportPane {
    pub p: ExportProfile,
    excluded: BTreeSet<String>,
    path: String,
    /// The path is still the suggested one and follows the format.
    suggested: bool,
    replace: bool,
    file_password: Secret,
    repeat: Secret,
    master: Secret,
    template: String,
    error: Option<String>,
    profile_name: String,
}

fn help(f: Format) -> &'static str {
    match f {
        Format::RustGate => "The most complete format, for backups and for moving to another computer. Tick Passwords below to include them.",
        Format::Csv => "A table for Excel or other programs, with the columns you choose.",
        Format::MRemoteNg => "A confCons.xml for mRemoteNG. MikroTik entries are left out.",
        Format::Winbox => "A router list for WinBox, with addresses, WinBox ports, groups and comments.",
        Format::Rdp => "One .rdp file for each RDP connection. These cannot hold passwords.",
        Format::SshConfig => "Host entries for the config file in your .ssh folder. These cannot hold passwords.",
        Format::Rdm | Format::Putty => "",
    }
}

pub fn folders(all: &[Connection]) -> Vec<String> {
    let mut out = BTreeSet::new();
    for c in all {
        for (i, _) in c.folder.match_indices('/') { out.insert(c.folder[..i].to_owned()); }
        if !c.folder.is_empty() { out.insert(c.folder.clone()); }
    }
    out.into_iter().collect()
}

impl ExportPane {
    pub fn new() -> Self {
        let mut s = Self {
            p: ExportProfile::default(), excluded: BTreeSet::new(), path: String::new(), suggested: true, replace: false, file_password: Secret::default(), repeat: Secret::default(),
            master: Secret::default(), template: files::winbox_list().map(|p| p.display().to_string()).unwrap_or_default(), error: None, profile_name: String::new(),
        };
        s.suggest();
        s
    }

    fn suggest(&mut self) {
        if self.suggested {
            let d = files::documents();
            self.path = self.p.file_name().map_or_else(|| d.join("RustGate RDP files"), |n| d.join(n)).display().to_string();
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, vault: &Vault, profiles: &mut Vec<ExportProfile>, toasts: &mut Toasts) {
        let all = &vault.db.connections;
        let before = (self.p.format, self.p.encrypt);
        self.profiles(ui, profiles);
        theme::section(ui, "1.  Format", "", |ui| {
            theme::segmented(ui, &mut self.p.format, &Format::EXPORT.map(|f| (f, f.label().into())));
            ui.weak(help(self.p.format));
            match self.p.format {
                Format::Csv => self.columns(ui),
                Format::Winbox => self.winbox(ui),
                _ => {}
            }
        });
        self.what(ui, all);
        self.protection(ui);
        if before != (self.p.format, self.p.encrypt) { self.replace = false; self.suggest() }

        let n = self.chosen(all).len();
        let step = if self.p.can_encrypt() || self.p.passwords && self.p.can_hold_passwords() { "4.  Save" } else { "3.  Save" };
        theme::section(ui, step, "", |ui| {
            let one = self.p.file_name();
            ui.horizontal(|ui| {
                ui.label(if one.is_some() { "File" } else { "Folder" });
                let r = ui.add(TextEdit::singleline(&mut self.path).desired_width(ui.available_width() - 130.0));
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Where to save the export"));
                if r.changed() { (self.suggested, self.replace) = (false, false) }
                if let Some(p) = files::save(ui, one) { (self.path, self.suggested, self.replace) = (p.display().to_string(), false, one.is_some()) }
            });
            if one.is_some() && Path::new(self.path.trim()).exists() { ui.checkbox(&mut self.replace, "Replace the file that is already there"); }
            if let Some(e) = &self.error { theme::notice(ui, theme::danger(ui), icon::WARNING_CIRCLE, e); }
            let text = format!("Export {}", theme::count(n, "connection", "connections"));
            if ui.add_enabled(n > 0 && !self.path.trim().is_empty(), theme::primary(text)).clicked() {
                match self.run(vault) {
                    Ok(m) => { (self.file_password, self.repeat, self.master, self.error, self.replace) = Default::default(); toasts.info(m) }
                    Err(e) => self.error = Some(format!("{e:#}")),
                }
            }
        });
    }

    fn profiles(&mut self, ui: &mut Ui, profiles: &mut Vec<ExportProfile>) {
        theme::card(ui, |ui| ui.horizontal(|ui| {
            ui.label("Saved export");
            let known = profiles.iter().position(|p| p.name == self.p.name && !p.name.is_empty());
            egui::ComboBox::from_id_salt("profiles").width(220.0).selected_text(known.map_or("None", |i| profiles[i].name.as_str())).show_ui(ui, |ui| {
                if profiles.is_empty() { ui.weak("Set up an export below, then save it here."); }
                for p in profiles.iter() { if ui.selectable_label(p.name == self.p.name, &p.name).clicked() { self.p = p.clone(); self.excluded.clear(); self.suggested = true; self.suggest() } }
            });
            if let Some(i) = known {
                if ui.add_enabled(profiles[i] != self.p, egui::Button::new("Save changes")).clicked() { profiles[i] = self.p.clone() }
                if theme::icon_button(ui, icon::TRASH, "Delete this saved export").clicked() { profiles.remove(i); self.p.name.clear() }
            }
            ui.separator();
            let r = ui.add(TextEdit::singleline(&mut self.profile_name).hint_text("Name for these choices").desired_width(180.0));
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Name for a new saved export"));
            let name = self.profile_name.trim().to_owned();
            if ui.add_enabled(!name.is_empty() && !profiles.iter().any(|p| p.name == name), egui::Button::new("Save as new")).clicked() {
                self.p.name = name;
                profiles.push(self.p.clone());
                self.profile_name.clear();
            }
        }));
        ui.add_space(6.0);
    }

    fn columns(&mut self, ui: &mut Ui) {
        let l = &mut self.p.csv;
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label("Separator");
            theme::segmented(ui, &mut l.delimiter, &[(',', "Comma".into()), (';', "Semicolon".into()), ('\t', "Tab".into())]);
            ui.checkbox(&mut l.header, "Write titles in the first row");
        });
        ui.weak("Columns, in this order. Drag to reorder, click to remove.");
        let (mut remove, mut moved) = (None, None);
        ui.horizontal_wrapped(|ui| for (i, f) in l.columns.iter().enumerate() {
            let Some(f) = f else { continue };
            let r = ui.add(egui::Button::new(format!("{}  {}  {}", icon::DOTS_SIX_VERTICAL, f.label(), icon::X)).sense(egui::Sense::click_and_drag()));
            if r.clicked() { remove = Some(i) }
            r.dnd_set_drag_payload(i);
            if r.dnd_hover_payload::<usize>().is_some() { ui.painter().rect_stroke(r.rect, 6.0, egui::Stroke::new(1.5, theme::ACCENT), egui::StrokeKind::Outside); }
            if let Some(from) = r.dnd_release_payload::<usize>() { moved = Some((*from, i)) }
        });
        if let Some((from, to)) = moved && from < l.columns.len() { let c = l.columns.remove(from); l.columns.insert(to.min(l.columns.len()), c) }
        if let Some(i) = remove { l.columns.remove(i); }
        let missing: Vec<Field> = Field::ALL.into_iter().filter(|f| !l.columns.contains(&Some(*f))).collect();
        if !missing.is_empty() {
            ui.horizontal_wrapped(|ui| { ui.weak("Add"); for f in missing { if ui.button(format!("{}  {}", icon::PLUS, f.label())).clicked() { l.columns.push(Some(f)) } } });
        }
    }

    fn winbox(&mut self, ui: &mut Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("Your current WinBox list");
            let r = ui.add(TextEdit::singleline(&mut self.template).hint_text("Addresses.cdb").desired_width(ui.available_width() - 130.0));
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Current WinBox list"));
            if let Some(p) = files::open(ui, &["cdb"]).into_iter().next() { self.template = p.display().to_string() }
        });
        ui.weak("RustGate works on a copy. Routers already in the list are updated, new ones are added, and the rest is kept.");
        if self.template.trim().is_empty() {
            theme::notice(ui, theme::warn(ui), icon::WARNING, "MikroTik does not document this format. Without an existing list to copy from, WinBox may refuse the file.");
        }
        theme::notice(ui, theme::warn(ui), icon::INFO, "In WinBox choose Open to use the new file. Import replaces the list you have, so export that one first.");
    }

    fn chosen<'a>(&self, all: &'a [Connection]) -> Vec<&'a Connection> { self.p.select(all).into_iter().filter(|c| !self.excluded.contains(&c.id)).collect() }

    fn what(&mut self, ui: &mut Ui, all: &[Connection]) {
        theme::section(ui, "2.  What to export", "", |ui| {
            ui.horizontal(|ui| {
                ui.label("Folder");
                egui::ComboBox::from_id_salt("scope").width(240.0).selected_text(if self.p.folder.is_empty() { "Everything" } else { &self.p.folder }).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.p.folder, String::new(), "Everything");
                    for f in folders(all) { let label = f.clone(); ui.selectable_value(&mut self.p.folder, f, label); }
                });
                ui.add_space(8.0);
                for p in Protocol::ALL {
                    let mut on = self.p.protocols.contains(&p) && self.p.format.supports(p);
                    if ui.add_enabled(self.p.format.supports(p), egui::Checkbox::new(&mut on, p.label())).changed() { if on { self.p.protocols.push(p) } else { self.p.protocols.retain(|x| *x != p) } }
                }
            });
            ui.horizontal(|ui| {
                ui.label("Include");
                ui.checkbox(&mut self.p.usernames, "User names");
                ui.checkbox(&mut self.p.notes, "Notes");
                ui.checkbox(&mut self.p.folders, "Folders");
                let can = self.p.can_hold_passwords();
                let mut on = self.p.passwords && can;
                if ui.add_enabled(can, egui::Checkbox::new(&mut on, "Passwords")).on_disabled_hover_text("This format cannot hold passwords").changed() { self.p.passwords = on }
            });
            let items = self.p.select(all);
            let n = items.iter().filter(|c| !self.excluded.contains(&c.id)).count();
            egui::CollapsingHeader::new(format!("{n} of {} connections", items.len())).id_salt("pick").show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Select all").clicked() { self.excluded.clear() }
                    if ui.button("Select none").clicked() { self.excluded = items.iter().map(|c| c.id.clone()).collect() }
                });
                egui::ScrollArea::vertical().max_height(260.0).auto_shrink([false, true]).show_rows(ui, 26.0, items.len(), |ui, rows| for c in &items[rows] {
                    ui.horizontal(|ui| {
                        let mut on = !self.excluded.contains(&c.id);
                        if ui.checkbox(&mut on, c.display_name()).changed() { if on { self.excluded.remove(&c.id); } else { self.excluded.insert(c.id.clone()); } }
                        ui.weak(format!("{}  {}", c.protocol.label(), c.host));
                    });
                });
            });
        });
    }

    fn protection(&mut self, ui: &mut Ui) {
        let passwords = self.p.passwords && self.p.can_hold_passwords();
        if !self.p.can_encrypt() && !passwords { return }
        theme::section(ui, "3.  Protection", "", |ui| {
            if self.p.can_encrypt() {
                ui.checkbox(&mut self.p.encrypt, if self.p.format == Format::RustGate { "Encrypt the file with a password" } else { "Protect the passwords in the file with a password" });
                if self.p.encrypt {
                    ui.horizontal(|ui| for (s, hint) in [(&mut self.file_password, "File password"), (&mut self.repeat, "Repeat file password")] {
                        let r = ui.add(TextEdit::singleline(s.expose_mut()).password(true).hint_text(hint).desired_width(220.0));
                        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, hint));
                    });
                    ui.weak(format!("At least {MIN_PASSWORD_CHARS} characters. You need it to import the file."));
                }
            }
            if self.p.exposes_passwords() { theme::notice(ui, theme::danger(ui), icon::WARNING, "Anyone who gets this file can read your passwords. Delete it when you no longer need it."); }
            if passwords {
                ui.horizontal(|ui| {
                    ui.label("Your master password");
                    let r = ui.add(TextEdit::singleline(self.master.expose_mut()).password(true).desired_width(220.0));
                    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Your master password"));
                    ui.label(RichText::new("needed because passwords leave the vault").weak());
                });
            }
        });
    }

    fn run(&mut self, vault: &Vault) -> anyhow::Result<String> {
        use anyhow::{Context as _, ensure};
        let encrypt = self.p.encrypt && self.p.can_encrypt();
        if encrypt {
            ensure!(self.file_password == self.repeat, "the file passwords do not match");
            ensure!(self.file_password.expose().chars().count() >= MIN_PASSWORD_CHARS, "the file password needs at least {MIN_PASSWORD_CHARS} characters");
        }
        if self.p.passwords && self.p.can_hold_passwords() { ensure!(vault.verify_password(self.master.expose()), "the master password is wrong") }
        let path = PathBuf::from(self.path.trim().trim_matches('"'));
        ensure!(path.is_absolute(), "give the full location, starting with a drive or /");
        let template = if self.p.format == Format::Winbox && !self.template.trim().is_empty() {
            let t = PathBuf::from(self.template.trim().trim_matches('"'));
            ensure!(!same_file(&t, &path), "choose another file name, so that your WinBox list is not overwritten");
            Some(std::fs::read(&t).with_context(|| format!("cannot read {}", t.display()))?)
        } else { None };
        // Other programs know nothing of shared logins, so each connection gets its own.
        let full: Vec<Connection> = self.chosen(&vault.db.connections).into_iter().map(|c| vault.db.with_login(c)).collect();
        let items: Vec<&Connection> = full.iter().collect();
        let out = transfer::export(&self.p, &items, &self.file_password, template.as_deref())?;
        if self.p.file_name().is_some() {
            ensure!(self.replace || !path.exists(), "there is already a file with this name");
            let file = out.first().context("nothing to export")?;
            write_private(&path, &file.bytes).with_context(|| format!("cannot write {}", path.display()))?;
        } else {
            std::fs::create_dir_all(&path).with_context(|| format!("cannot create {}", path.display()))?;
            if let Some(f) = out.iter().find(|f| path.join(&f.name).exists()) { anyhow::bail!("{} is already in that folder. Choose an empty one", f.name) }
            for f in &out { write_private(&path.join(&f.name), &f.bytes).with_context(|| format!("cannot write {}", f.name))? }
        }
        Ok(format!("{} exported to {}", theme::count(items.len(), "connection", "connections"), path.file_name().unwrap_or_default().display()))
    }
}

fn same_file(a: &Path, b: &Path) -> bool { matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b) }
