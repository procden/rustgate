//! Settings page that imports connections.

use std::path::{Path, PathBuf};

use egui::{RichText, TextEdit, Ui};
use egui_extras::{Column, TableBuilder};
use rustgate_core::{Connection, Protocol, Secret, model::clean_folder, transfer::{self, CsvLayout, Duplicates, Field, Format, MergeOptions, ParseOptions, TransferError}};
use zeroize::Zeroizing;

use crate::{files, theme::{self, icon}};

const MAX_FILE: u64 = 64 * 1024 * 1024;

struct Item { take: bool, c: Connection, known: bool }

struct Loaded { name: String, bytes: Zeroizing<Vec<u8>>, format: Format }

#[derive(Default)]
pub struct ImportPane {
    path: String,
    files: Vec<Loaded>,
    password: Secret,
    ask_password: bool,
    csv: Option<CsvLayout>,
    items: Vec<Item>,
    skipped: Vec<String>,
    locked: usize,
    error: Option<String>,
    options: MergeOptions,
    winbox: bool,
    filter: String,
}

fn help(f: Format) -> &'static str {
    match f {
        Format::RustGate => "An export (.rgx, .json) or another RustGate vault.",
        Format::Rdm => "In RDM: File, Export, Export vault (.rdm). Do not set a master key. RDM's .json and .csv exports work too.",
        Format::MRemoteNg => "confCons.xml, with its passwords.",
        Format::Winbox => "The saved router list (.cdb), with WinBox ports, groups and passwords.",
        Format::Rdp => "One or more .rdp files, or a folder of them.",
        Format::Putty => "In regedit, export HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions.",
        Format::SshConfig => "The config file in your .ssh folder.",
        Format::Csv => "Any table. You choose what each column means.",
    }
}

impl ImportPane {
    pub fn load(&mut self, paths: &[PathBuf], known: &[Connection]) {
        let options = std::mem::take(&mut self.options);
        *self = Self { options, path: paths.first().map(|p| p.display().to_string()).unwrap_or_default(), ..Self::default() };
        for p in paths {
            if let Err(e) = self.read(p) { self.error = Some(format!("{}: {e}", p.display())) }
        }
        self.parse(known);
    }

    fn read(&mut self, p: &Path) -> anyhow::Result<()> {
        if p.is_dir() {
            for f in std::fs::read_dir(p)? {
                let f = f?.path();
                if f.extension().is_some_and(|e| e.eq_ignore_ascii_case("rdp")) { self.read(&f)? }
            }
            anyhow::ensure!(!self.files.is_empty(), "the folder has no .rdp files");
            return Ok(());
        }
        anyhow::ensure!(std::fs::metadata(p)?.len() <= MAX_FILE, "the file is too large");
        let bytes = Zeroizing::new(std::fs::read(p)?);
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let format = transfer::detect(&name, &bytes).ok_or(TransferError::Unknown)?;
        self.files.push(Loaded { name, bytes, format });
        Ok(())
    }

    fn parse(&mut self, known: &[Connection]) {
        (self.items, self.skipped, self.locked, self.ask_password) = Default::default();
        for f in &self.files {
            if f.format == Format::Csv && self.csv.is_none() {
                self.csv = transfer::decode_text(&f.bytes).and_then(|t| transfer::csv_preview(&t, None)).ok().map(|(l, _)| l);
            }
            let o = ParseOptions { password: self.password.clone(), csv: self.csv.clone() };
            match transfer::parse(f.format, &f.name, &f.bytes, &o) {
                Ok(r) => {
                    self.skipped.extend(r.skipped);
                    self.locked += r.locked_passwords;
                    self.items.extend(r.connections.into_iter().map(|c| Item { take: true, known: transfer::duplicate_of(known, &c).is_some(), c }));
                }
                Err(e) => {
                    self.ask_password |= matches!(e, TransferError::NeedsPassword | TransferError::WrongPassword);
                    if !matches!(e, TransferError::NeedsPassword) { self.error = Some(format!("{}: {e}", f.name)) }
                }
            }
        }
        self.items.sort_by_key(|i| (i.c.folder.to_lowercase(), i.c.display_name().to_lowercase()));
    }

    /// Returns the entries to add once the user confirms.
    pub fn ui(&mut self, ui: &mut Ui, known: &[Connection]) -> Option<(Vec<Connection>, MergeOptions)> {
        let mut again = false;
        let mut load: Option<Vec<PathBuf>> = None;
        theme::section(ui, "1.  Choose a file", "Drop files anywhere in this window, or give their location. Nothing is saved until you confirm.", |ui| {
            ui.horizontal(|ui| {
                let r = ui.add(TextEdit::singleline(&mut self.path).hint_text("Location of a file, or of a folder with .rdp files").desired_width(ui.available_width() - 230.0));
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "File to import"));
                let go = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.add_enabled(!self.path.trim().is_empty(), egui::Button::new("Open")).clicked() || go) && !self.path.trim().is_empty() { load = Some(vec![self.path.trim().trim_matches('"').into()]) }
                let picked = files::open(ui, &["rgx", "rgvault", "json", "rdm", "xml", "cdb", "rdp", "reg", "csv", "tsv", "txt"]);
                if !picked.is_empty() { load = Some(picked) }
            });
            if let Some(e) = &self.error { theme::notice(ui, theme::danger(ui), icon::WARNING_CIRCLE, e); }
            if self.files.is_empty() {
                ui.add_space(4.0);
                egui::Grid::new("formats").num_columns(2).spacing([20.0, 8.0]).show(ui, |ui| for f in Format::IMPORT {
                    ui.strong(f.label());
                    ui.add(egui::Label::new(RichText::new(help(f)).weak()).wrap());
                    ui.end_row();
                });
                if let Some(p) = files::winbox_list() && ui.button(format!("{}  Use the WinBox list on this computer", icon::HARD_DRIVES)).clicked() { load = Some(vec![p]) }
            } else {
                for f in self.files.iter_mut().take(5) {
                    ui.horizontal(|ui| {
                        ui.label(format!("{}  {}", icon::FILE, f.name));
                        ui.weak("read as");
                        egui::ComboBox::from_id_salt(&f.name).width(190.0).selected_text(f.format.label()).show_ui(ui, |ui| for k in Format::IMPORT { again |= ui.selectable_value(&mut f.format, k, k.label()).changed() });
                    });
                }
                if self.files.len() > 5 { ui.weak(format!("and {} more", self.files.len() - 5)); }
            }
            if self.ask_password {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("File password");
                    let r = ui.add(TextEdit::singleline(self.password.expose_mut()).password(true).desired_width(260.0));
                    again |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    again |= ui.add(theme::primary("Unlock file")).clicked();
                });
            }
        });
        if let Some(p) = load { self.load(&p, known); return None }
        if let Some(i) = self.files.iter().position(|f| f.format == Format::Csv) { again |= self.mapping(ui, i) }
        if again { self.error = None; self.parse(known); return None }
        if self.items.is_empty() {
            if !self.files.is_empty() && !self.skipped.is_empty() { self.notes(ui) }
            return None;
        }
        self.review(ui)
    }

    /// Lets the user say what each CSV column means. Returns whether that changed.
    fn mapping(&mut self, ui: &mut Ui, file: usize) -> bool {
        let Ok(text) = transfer::decode_text(&self.files[file].bytes) else { return false };
        let Some(l) = &mut self.csv else { return false };
        let before = l.clone();
        theme::section(ui, "Columns", "Choose what each column holds. RustGate guessed from the titles.", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Separator");
                theme::segmented(ui, &mut l.delimiter, &[(',', "Comma".into()), (';', "Semicolon".into()), ('\t', "Tab".into()), ('|', "Bar".into())]);
                ui.checkbox(&mut l.header, "The first row holds titles");
                ui.label("Rows without a protocol are");
                egui::ComboBox::from_id_salt("default protocol").selected_text(l.protocol.label()).show_ui(ui, |ui| for p in Protocol::ALL { ui.selectable_value(&mut l.protocol, p, p.label()); });
            });
            let Ok((_, rows)) = transfer::csv_preview(&text, Some(l)) else { return };
            let width = rows.iter().map(Vec::len).max().unwrap_or(0).min(60);
            l.columns.resize(width, None);
            egui::ScrollArea::horizontal().id_salt("mapping scroll").show(ui, |ui| egui::Grid::new("mapping").striped(true).min_col_width(120.0).show(ui, |ui| {
                for i in 0..width {
                    let mut choice = l.columns[i];
                    egui::ComboBox::from_id_salt(("column", i)).width(125.0).selected_text(choice.map_or("Ignore", Field::label)).show_ui(ui, |ui| {
                        ui.selectable_value(&mut choice, None, "Ignore");
                        for f in Field::ALL { ui.selectable_value(&mut choice, Some(f), f.label()); }
                    });
                    if choice != l.columns[i] {
                        // One column per meaning.
                        if choice.is_some() { l.columns.iter_mut().filter(|c| **c == choice).for_each(|c| *c = None) }
                        l.columns[i] = choice;
                    }
                }
                ui.end_row();
                for (n, row) in rows.iter().take(4).enumerate() {
                    for i in 0..width {
                        let hide = l.columns[i] == Some(Field::Password) && !(n == 0 && l.header);
                        let v: String = row.get(i).map(|v| if hide && !v.is_empty() { "••••••".into() } else { v.chars().take(40).collect() }).unwrap_or_default();
                        if n == 0 && l.header { ui.strong(v); } else { ui.label(v); }
                    }
                    ui.end_row();
                }
            }));
        });
        *l != before
    }

    fn notes(&self, ui: &mut Ui) {
        if self.locked > 0 {
            theme::notice(ui, theme::warn(ui), icon::KEY, &format!("{} encrypted by the other program and cannot be read. Import works, but without those passwords.", if self.locked == 1 { "1 saved password is".into() } else { format!("{} saved passwords are", self.locked) }));
        }
        if !self.skipped.is_empty() {
            egui::CollapsingHeader::new(format!("{} cannot be imported", theme::count(self.skipped.len(), "entry", "entries"))).show(ui, |ui| for s in self.skipped.iter().take(200) { ui.weak(s); });
        }
    }

    fn review(&mut self, ui: &mut Ui) -> Option<(Vec<Connection>, MergeOptions)> {
        let mut done = false;
        theme::section(ui, "2.  Choose how to import", "", |ui| {
            egui::Grid::new("options").num_columns(2).min_col_width(150.0).spacing([12.0, 8.0]).show(ui, |ui| {
                ui.label("Put into folder");
                ui.add(TextEdit::singleline(&mut self.options.folder).hint_text("Top level").desired_width(300.0));
                ui.end_row();
                ui.label("Already saved");
                theme::segmented(ui, &mut self.options.duplicates, &[(Duplicates::Skip, "Skip".into()), (Duplicates::Update, "Update".into()), (Duplicates::KeepBoth, "Keep both".into())]);
                ui.end_row();
                ui.label("");
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.options.keep_folders, "Keep folders");
                    ui.checkbox(&mut self.options.passwords, "Import passwords");
                    if self.items.iter().any(|i| i.c.protocol == Protocol::Mikrotik) { ui.checkbox(&mut self.winbox, "Open routers in WinBox"); }
                });
                ui.end_row();
            });
            self.notes(ui);
        });
        theme::section(ui, "3.  Review", "", |ui| {
            let filter = self.filter.to_lowercase();
            ui.horizontal(|ui| {
                ui.add(TextEdit::singleline(&mut self.filter).hint_text("Filter").desired_width(200.0));
                let shown = |i: &Item| i.c.matches(&filter);
                if ui.button("Select all").clicked() { self.items.iter_mut().filter(|i| shown(i)).for_each(|i| i.take = true) }
                if ui.button("Select none").clicked() { self.items.iter_mut().filter(|i| shown(i)).for_each(|i| i.take = false) }
                if ui.button("Only new").clicked() { self.items.iter_mut().for_each(|i| i.take = !i.known) }
            });
            self.table(ui, &filter);
            ui.add_space(6.0);
            let skip = self.options.duplicates == Duplicates::Skip;
            let n = self.items.iter().filter(|i| i.take && !(skip && i.known)).count();
            ui.horizontal(|ui| {
                done = ui.add_enabled(n > 0, theme::primary(format!("Import {}", theme::count(n, "connection", "connections")))).clicked();
                if ui.button("Start over").clicked() { *self = Self { options: self.options.clone(), ..Self::default() } }
                let known = self.items.iter().filter(|i| i.take && i.known).count();
                if skip && known > 0 { ui.weak(format!("{known} already saved are skipped")); }
            });
        });
        if !done { return None }
        let winbox = self.winbox;
        let items = std::mem::take(&mut self.items).into_iter().filter(|i| i.take).map(|mut i| { i.c.mikrotik.open_in_winbox |= winbox; i.c }).collect();
        Some((items, std::mem::take(&mut self.options)))
    }

    fn table(&mut self, ui: &mut Ui, filter: &str) {
        let shown: Vec<usize> = (0..self.items.len()).filter(|i| self.items[*i].c.matches(filter)).collect();
        let o = self.options.clone();
        let height = (shown.len() as f32 * 27.0 + 40.0).min(380.0);
        egui::ScrollArea::horizontal().id_salt("review scroll").show(ui, |ui| TableBuilder::new(ui).id_salt("review").cell_layout(egui::Layout::left_to_right(egui::Align::Center)).striped(true).max_scroll_height(height).min_scrolled_height(height.min(200.0))
            .column(Column::exact(28.0)).column(Column::initial(210.0).clip(true).resizable(true)).column(Column::initial(180.0).clip(true).resizable(true))
            .column(Column::initial(200.0).clip(true).resizable(true)).column(Column::initial(110.0).clip(true).resizable(true)).column(Column::exact(80.0)).column(Column::remainder().at_least(90.0))
            .header(26.0, |mut h| for t in ["", "Name", "Folder", "Address", "User name", "Password", "Result"] { h.col(|ui| { ui.strong(t); }); })
            .body(|b| b.rows(26.0, shown.len(), |mut row| {
                let item = &mut self.items[shown[row.index()]];
                let label = |ui: &mut Ui, s: &str| { ui.add(egui::Label::new(s).truncate()); };
                row.col(|ui| { ui.add(egui::Checkbox::without_text(&mut item.take)); });
                let c = &item.c;
                row.col(|ui| {
                    ui.label(RichText::new(theme::protocol_icon(c.protocol)).size(16.0).color(theme::protocol(ui, c.protocol))).on_hover_text(c.protocol.label());
                    label(ui, c.display_name());
                });
                row.col(|ui| label(ui, &clean_folder(&format!("{}/{}", o.folder, if o.keep_folders { &c.folder } else { "" }))));
                row.col(|ui| label(ui, &if c.protocol == Protocol::Mikrotik { format!("{} (WinBox {})", c.host, c.mikrotik.winbox_port) } else { format!("{}:{}", c.host, c.port) }));
                row.col(|ui| label(ui, &c.username));
                row.col(|ui| label(ui, if c.password.is_empty() { "None" } else if o.passwords { "Included" } else { "Left out" }));
                row.col(|ui| match (item.take, item.known, o.duplicates) {
                    (false, ..) | (_, true, Duplicates::Skip) => { ui.weak(if item.known { "Already saved" } else { "Not imported" }); }
                    (_, true, Duplicates::Update) => { ui.colored_label(theme::warn(ui), "Update"); }
                    _ => { ui.colored_label(theme::ok(ui), "New"); }
                });
            })));
    }
}
