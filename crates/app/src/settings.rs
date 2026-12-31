//! The settings page. Changes apply at once.

use std::path::Path;

use egui::{RichText, TextEdit, Ui};
use rustgate_core::{Connection, Secret, model::{AgentSettings, Cursor, OpenIn, Settings, Snippet, Theme}, transfer::MergeOptions, vault::{MIN_PASSWORD_CHARS, Vault}};
use tokio::runtime::Handle;

use crate::{export::ExportPane, files, import::ImportPane, library::Library, palette::score, sidebar::Action, term::{SCHEMES, rgb, scheme}, theme::{self, icon}, toast::Toasts, tools::Tools};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page { Logins, Tools, History, Trash, General, Connections, Terminal, Snippets, Files, Agents, Mikrotik, Security, Templates, Import, Export, Backups, Keyboard, About }

/// A page, and the words it can be found by.
pub struct Entry { pub page: Page, pub icon: &'static str, pub name: &'static str, pub group: &'static str, pub words: &'static str }

const fn e(page: Page, icon: &'static str, name: &'static str, group: &'static str, words: &'static str) -> Entry { Entry { page, icon, name, group, words } }

pub const PAGES: [Entry; 18] = [
    e(Page::Logins, icon::KEY, "Saved logins", "Vault", "password credentials user account shared"),
    e(Page::History, icon::CLOCK_COUNTER_CLOCKWISE, "History", "Vault", "visits log recent"),
    e(Page::Trash, icon::TRASH, "Recycle bin", "Vault", "deleted restore undo"),
    e(Page::Tools, icon::WRENCH, "Network tools", "Vault", "ping trace route ports scan lookup dns wake on lan"),
    e(Page::General, icon::SLIDERS_HORIZONTAL, "General", "Settings", "theme dark light size zoom appearance compact language"),
    e(Page::Connections, icon::PLUGS_CONNECTED, "Connections", "Settings", "open tab window full screen reconnect reopen close confirm double click"),
    e(Page::Terminal, icon::TERMINAL_WINDOW, "Terminal", "Settings", "font size family persian arabic rtl utf-8 colour color scheme cursor scrollback paste copy select ssh"),
    e(Page::Snippets, icon::LIGHTNING, "Snippets", "Settings", "commands macros send text"),
    e(Page::Files, icon::FOLDERS, "Files", "Settings", "sftp ftp transfer hidden folder download upload parallel connections speed resume"),
    e(Page::Agents, icon::ROBOT, "AI agents", "Settings", "claude codex gemini notifications notify bell usage watch"),
    e(Page::Mikrotik, icon::HARD_DRIVES, "MikroTik", "Settings", "winbox router api"),
    e(Page::Security, icon::SHIELD_CHECK, "Security", "Settings", "lock master password clipboard trusted servers fingerprint minimise"),
    e(Page::Templates, icon::STAMP, "Templates", "Settings", "default new connection"),
    e(Page::Import, icon::DOWNLOAD_SIMPLE, "Import", "Data", "rdm mremoteng putty csv winbox openssh"),
    e(Page::Export, icon::UPLOAD_SIMPLE, "Export", "Data", "csv winbox rdp backup"),
    e(Page::Backups, icon::DATABASE, "Backups", "Data", "copy restore vault"),
    e(Page::Keyboard, icon::KEYBOARD, "Keyboard", "Help", "shortcuts keys"),
    e(Page::About, icon::INFO, "About and updates", "Help", "version update new upgrade location vault"),
];

pub enum Out { Stay, Back, Merge(Vec<Connection>, MergeOptions), Act(Action), EditLogin(String), Restore(Vec<String>), /** Shows a message of the desktop, to see whether they work. */ Notify }

pub struct SettingsPage {
    pub page: Page,
    s: Settings,
    search: String,
    current: Secret,
    new: Secret,
    repeat: Secret,
    message: Option<Result<String, String>>,
    /// A field had the keyboard in the last frame, so Escape only leaves that field.
    typing: bool,
    pub import: ImportPane,
    pub export: ExportPane,
    pub library: Library,
}

impl SettingsPage {
    pub fn new(page: Page, s: &Settings) -> Self {
        Self { page, s: s.clone(), search: String::new(), current: Secret::default(), new: Secret::default(), repeat: Secret::default(), message: None, typing: false, import: ImportPane::default(), export: ExportPane::new(), library: Library::default() }
    }

    pub fn ui(&mut self, ui: &mut Ui, vault: &mut Vault, rt: &Handle, tools: &mut Tools, updates: &mut crate::update::Updates, toasts: &mut Toasts) -> Out {
        let mut out = Out::Stay;
        egui::Panel::left("settings menu").resizable(false).exact_size(214.0).show(ui, |ui| {
            ui.add_space(8.0);
            if ui.add(egui::Button::new(format!("{}  Back", icon::ARROW_LEFT)).frame_when_inactive(false)).on_hover_text("Esc").clicked() { out = Out::Back }
            ui.add_space(4.0);
            let r = ui.add(TextEdit::singleline(&mut self.search).hint_text("Find a setting").desired_width(f32::INFINITY).margin(egui::Margin::symmetric(8, 6)));
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Find a setting"));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                let mut group = "";
                let found: Vec<&Entry> = PAGES.iter().filter(|p| score(&self.search, p.name, p.words).is_some()).collect();
                if found.is_empty() { ui.weak("Nothing found"); }
                if enter && let Some(p) = found.first() { self.page = p.page; self.search.clear() }
                for p in found {
                    if p.group != group { group = p.group; ui.add_space(9.0); ui.label(RichText::new(group.to_uppercase()).size(11.0).weak()); ui.add_space(2.0) }
                    let n = match p.page { Page::Trash => vault.db.trash.len(), Page::Logins => vault.db.logins.len(), Page::Snippets => self.s.snippets.len(), Page::Templates => vault.db.templates.len(), _ => 0 };
                    let detail = if n > 0 { n.to_string() } else { String::new() };
                    if (theme::Row { icon: p.icon, text: p.name, detail: &detail, selected: self.page == p.page, ..Default::default() }).show(ui).clicked() { self.page = p.page }
                }
            });
        });
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) && !self.typing && !egui::Popup::is_any_open(ui.ctx()) && ui.memory(|m| m.top_modal_layer().is_none()) { out = Out::Back }
        egui::CentralPanel::default().show(ui, |ui| egui::ScrollArea::vertical().id_salt(self.page as u8).auto_shrink(false).show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin::symmetric(20, 14)).show(ui, |ui| {
                let wide = matches!(self.page, Page::Import | Page::Export | Page::History);
                ui.set_max_width(ui.available_width().min(if wide { 1060.0 } else { 780.0 }));
                ui.label(RichText::new(PAGES.iter().find(|p| p.page == self.page).map_or("", |p| p.name)).size(24.0).strong());
                ui.add_space(8.0);
                let more = match self.page {
                    Page::General => { self.general(ui); None }
                    Page::Connections => { self.connections(ui); None }
                    Page::Terminal => { self.terminal(ui); None }
                    Page::Snippets => { self.snippets(ui); None }
                    Page::Files => { self.files(ui); None }
                    Page::Agents => self.agents(ui),
                    Page::Security => { self.security(ui, vault); None }
                    Page::Mikrotik => { self.mikrotik(ui); None }
                    Page::Tools => { tools.ui(ui, rt, &vault.db.connections); None }
                    Page::Import => self.import.ui(ui, &vault.db.connections).map(|(items, options)| Out::Merge(items, options)),
                    Page::Export => { self.export.ui(ui, vault, &mut self.s.export_profiles, toasts); None }
                    Page::About => { updates.section(ui, rt, &mut self.s.check_updates); about(ui, vault.path()); None }
                    Page::Keyboard => { keyboard(ui); None }
                    Page::Logins => self.library.logins(ui, vault),
                    Page::History => self.library.history(ui, vault, &mut self.s),
                    Page::Trash => self.library.trash(ui, vault, &mut self.s),
                    Page::Templates => self.library.templates(ui, vault),
                    Page::Backups => { self.library.backups(ui, vault, &mut self.s); None }
                };
                if let Some(m) = more { out = m }
            });
        }));
        self.typing = ui.memory(|m| m.focused().is_some());
        // Saved once the user has finished dragging or typing.
        let busy = ui.ctx().egui_is_using_pointer() || ui.ctx().egui_wants_keyboard_input();
        if self.s != vault.db.settings && (!busy || !matches!(out, Out::Stay)) {
            vault.db.settings = self.s.clone();
            if let Err(e) = vault.save() { toasts.error(format!("Settings were not saved: {e}")) }
        }
        out
    }

    fn general(&mut self, ui: &mut Ui) {
        theme::section(ui, "Appearance", "", |ui| egui::Grid::new("appearance").num_columns(2).min_col_width(180.0).spacing([12.0, 10.0]).show(ui, |ui| {
            ui.label("Theme");
            theme::segmented(ui, &mut self.s.theme, &[(Theme::System, if cfg!(windows) { "Same as Windows" } else { "Same as the system" }.into()), (Theme::Light, "Light".into()), (Theme::Dark, "Dark".into())]);
            ui.end_row();
            ui.label("Interface size");
            theme::segmented(ui, &mut self.s.zoom, &[80, 90, 100, 110, 125, 150].map(|z| (z, format!("{z}%"))));
            ui.end_row();
            ui.label("Lists");
            theme::segmented(ui, &mut self.s.compact, &[(false, "Comfortable".into()), (true, "Compact".into())]);
            ui.end_row();
        }));
    }

    fn agents(&mut self, ui: &mut Ui) -> Option<Out> {
        theme::section(ui, "Notifications", if cfg!(windows) { "Shown by Windows while you work in another program, and inside RustGate otherwise." } else { "Shown by your desktop while you work in another program, and inside RustGate otherwise." }, |ui| {
            crate::agents::tell(ui, &mut self.s.agents);
            ui.add(egui::Label::new(RichText::new("With one of these on, RustGate looks for agents on every SSH server you connect to. Otherwise it looks only where you open the list of agents. The bell in that list has the same choices.").weak()).wrap());
            ui.add_space(6.0);
            ui.button(format!("{}  Show a test notification", icon::BELL)).clicked().then_some(Out::Notify)
        })
    }

    /// Takes over what was changed elsewhere while the settings are open.
    pub fn set_agents(&mut self, a: AgentSettings) { self.s.agents = a }

    fn connections(&mut self, ui: &mut Ui) {
        theme::section(ui, "Opening", "", |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(36.0);
                ui.label("Open connections in");
                theme::segmented(ui, &mut self.s.open_in, &[(OpenIn::Tab, "A tab".into()), (OpenIn::Window, "Their own window".into()), (OpenIn::FullScreen, "Full screen".into())]);
            });
            ui.checkbox(&mut self.s.reuse_tabs, "Go to the open session instead of connecting a second time");
            ui.checkbox(&mut self.s.reopen, "Open the connections of last time again after starting");
        });
        theme::section(ui, "While connected", "", |ui| {
            ui.checkbox(&mut self.s.reconnect, "Connect again when a connection breaks");
            ui.checkbox(&mut self.s.confirm_close, "Ask before closing something that is connected");
        });
    }

    fn terminal(&mut self, ui: &mut Ui) {
        let t = &mut self.s.terminal;
        theme::section(ui, "Look", "", |ui| {
            egui::Grid::new("fonts").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                ui.label("Font");
                font_choice(ui, "font", &mut t.font, "Built-in (Hack)", false);
                ui.end_row();
                ui.label("Persian and Arabic font");
                font_choice(ui, "rtl font", &mut t.rtl_font, "Built-in (Vazir Code)", true);
                ui.end_row();
                ui.label("Font size");
                ui.add(egui::Slider::new(&mut self.s.terminal_font_size, 8..=32));
                ui.end_row();
            });
            sample(ui, t, self.s.terminal_font_size as f32);
            ui.checkbox(&mut t.rtl, "Show Persian, Arabic and Hebrew from right to left").on_hover_text("Turn this off if a program on the server already reverses the text itself");
            ui.add_enabled(t.rtl, egui::Checkbox::new(&mut t.rtl_align, "Start these lines at the right edge")).on_hover_text("Paragraphs of several rows always do");
            ui.weak("A connection can have its own font, size and text encoding. Change them under Display, above the session.");
            ui.add_space(4.0);
            ui.horizontal(|ui| { ui.set_min_height(36.0); ui.label("Cursor"); theme::segmented(ui, &mut t.cursor, &[(Cursor::Block, "Block".into()), (Cursor::Bar, "Bar".into()), (Cursor::Underline, "Underline".into())]); });
            ui.add_space(4.0);
            let now = scheme(&t.scheme).name;
            let width = (ui.available_width() - 20.0) / 3.0;
            egui::Grid::new("schemes").spacing([10.0, 10.0]).show(ui, |ui| for (i, s) in SCHEMES.iter().enumerate() {
                let (rect, r) = ui.allocate_exact_size(egui::vec2(width, 74.0), egui::Sense::click());
                let on = s.name == now;
                r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, s.name));
                let p = ui.painter();
                p.rect_filled(rect, 8.0, rgb(s.bg));
                p.rect_stroke(rect, 8.0, if on { egui::Stroke::new(2.0, theme::ACCENT) } else { ui.visuals().widgets.noninteractive.bg_stroke }, egui::StrokeKind::Inside);
                let font = egui::FontId::monospace(12.0);
                let at = p.text(rect.min + egui::vec2(12.0, 12.0), egui::Align2::LEFT_TOP, "root@web", font.clone(), rgb(s.color(2)));
                p.text(at.right_top(), egui::Align2::LEFT_TOP, ":~# ls", font.clone(), rgb(s.fg));
                for c in 1..7 { p.rect_filled(egui::Rect::from_min_size(rect.left_bottom() + egui::vec2(12.0 + (c - 1) as f32 * 15.0, -20.0), egui::vec2(11.0, 8.0)), 2.0, rgb(s.color(c))); }
                p.text(rect.right_bottom() - egui::vec2(10.0, 9.0), egui::Align2::RIGHT_BOTTOM, s.name, egui::FontId::proportional(12.0), rgb(s.fg));
                if r.clicked() { t.scheme = s.name.into() }
                if i % 3 == 2 { ui.end_row() }
            });
        });
        theme::section(ui, "Behaviour", "", |ui| {
            ui.checkbox(&mut t.mouse, "Let programs such as tmux and htop use the mouse").on_hover_text("While they do, hold Shift to select text. Turn this off to always select");
            ui.checkbox(&mut t.copy_on_select, "Copy text as soon as it is selected");
            ui.checkbox(&mut t.right_click_paste, "Right-click pastes, instead of opening a menu");
            ui.checkbox(&mut t.warn_multiline_paste, "Ask before pasting several lines");
            ui.horizontal(|ui| { ui.label("Keep"); ui.add(egui::DragValue::new(&mut t.scrollback).range(100..=200_000).speed(100.0).suffix(" lines")); ui.label("to scroll back to"); });
        });
    }

    fn snippets(&mut self, ui: &mut Ui) {
        ui.weak("Commands and texts you use often. In a session, choose Send at the top to use one.");
        ui.add_space(6.0);
        let mut gone = None;
        for (i, s) in self.s.snippets.iter_mut().enumerate() {
            ui.push_id(i, |ui| theme::card(ui, |ui| {
                ui.horizontal(|ui| {
                    let r = ui.add(TextEdit::singleline(&mut s.name).hint_text("Name, for example Disk space").desired_width(260.0));
                    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Name of the snippet"));
                    ui.checkbox(&mut s.enter, "Press Enter after it");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| if theme::icon_button(ui, icon::TRASH, "Delete snippet").clicked() { gone = Some(i) });
                });
                let r = ui.add(TextEdit::multiline(&mut s.text).hint_text("df -h").code_editor().desired_rows(1).desired_width(f32::INFINITY));
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Text of the snippet"));
            }));
            ui.add_space(6.0);
        }
        if let Some(i) = gone { self.s.snippets.remove(i); }
        if ui.add(theme::primary(format!("{}  New snippet", icon::PLUS))).clicked() { self.s.snippets.push(Snippet { enter: true, ..Snippet::default() }) }
    }

    fn files(&mut self, ui: &mut Ui) {
        let f = &mut self.s.files;
        theme::section(ui, "Files on servers", "For SFTP and FTP connections, and for the files beside a terminal.", |ui| {
            ui.checkbox(&mut f.show_hidden, "Show hidden files, whose names start with a dot");
            ui.checkbox(&mut f.keep_times, "Keep the date of copied files");
            ui.horizontal(|ui| { ui.label("Copy"); ui.add(egui::DragValue::new(&mut f.parallel).range(1..=8).speed(0.1)); ui.label("files at the same time"); });
            ui.horizontal(|ui| { ui.label("Download a large file over"); ui.add(egui::DragValue::new(&mut f.connections).range(1..=16).speed(0.1)); ui.label(if f.connections == 1 { "connection" } else { "connections at once" }); });
            ui.weak("More connections are faster if the server or the way to it limits each one. Interrupted downloads go on where they stopped.");
            ui.add_space(4.0);
            ui.label("Folder on this computer to start in");
            ui.horizontal(|ui| {
                let r = ui.add(TextEdit::singleline(&mut f.local_dir).hint_text("Your own folder").desired_width(ui.available_width() - 130.0));
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Folder on this computer to start in"));
                if let Some(p) = files::folder(ui) { f.local_dir = p.display().to_string() }
            });
        });
        let f = &mut self.s.files;
        theme::section(ui, "Files between two servers", "What Send to… starts with, between SSH, SFTP and remote desktops. You can choose the other way for each copy. Dragged files always go the way chosen here.", |ui| {
            ui.radio_value(&mut f.direct, true, "Straight from one server to the other");
            ui.indent("direct", |ui| {
                ui.weak("Usually faster, and goes on when RustGate is closed. A small helper from RustGate runs on both servers meanwhile. If they do not reach each other, the files go through this computer.");
                ui.checkbox(&mut f.relay, "Let a public relay help if the servers do not find each other");
                ui.weak("The relays belong to the makers of iroh, the library used for this. They learn the addresses of the servers, but the files stay encrypted.");
            });
            ui.radio_value(&mut f.direct, false, "Through this computer");
            ui.indent("gateway", |ui| ui.weak("Nothing is started on the servers. RustGate must stay open until everything is copied. FTP always works this way."));
            if !crate::helpers::any() { theme::notice(ui, theme::warn(ui), icon::INFO, "This build of RustGate comes without the helper, so everything goes through this computer."); }
        });
    }

    fn security(&mut self, ui: &mut Ui, vault: &mut Vault) {
        theme::section(ui, "Automatic lock", "Hides everything and forgets the encryption key after a time without input. Open sessions keep running.", |ui| ui.horizontal(|ui| {
            let mut on = self.s.auto_lock_minutes > 0;
            if ui.checkbox(&mut on, "Lock after").changed() { self.s.auto_lock_minutes = if on { 15 } else { 0 } }
            let one = if self.s.auto_lock_minutes == 1 { " minute" } else { " minutes" };
            if on { ui.add(egui::DragValue::new(&mut self.s.auto_lock_minutes).range(1..=720).suffix(one)); }
        }));
        theme::section(ui, "Locking and copying", "", |ui| {
            ui.checkbox(&mut self.s.lock_on_minimize, "Lock when the main window is minimised");
            ui.horizontal(|ui| { ui.label("Clear copied passwords after"); ui.add(egui::DragValue::new(&mut self.s.clipboard_seconds).range(5..=600).suffix(" seconds")); });
        });
        theme::section(ui, "Master password", "It encrypts your connections and cannot be recovered if you forget it.", |ui| {
            for (s, hint) in [(&mut self.current, "Current password"), (&mut self.new, "New password"), (&mut self.repeat, "Repeat new password")] {
                let r = ui.add(TextEdit::singleline(s.expose_mut()).password(true).hint_text(hint).desired_width(300.0));
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, hint));
            }
            ui.weak(format!("At least {MIN_PASSWORD_CHARS} characters."));
            if !self.repeat.is_empty() && self.new != self.repeat { theme::notice(ui, theme::danger(ui), icon::WARNING_CIRCLE, "The new passwords do not match."); }
            let ready = !self.current.is_empty() && !self.new.is_empty() && self.new == self.repeat;
            if ui.add_enabled(ready, theme::primary("Change password")).clicked() {
                self.message = Some(if vault.verify_password(self.current.expose()) {
                    vault.change_password(self.new.expose()).map(|()| "Master password changed.".into()).map_err(|e| e.to_string())
                } else { Err("The current password is wrong.".into()) });
                (self.current, self.new, self.repeat) = Default::default();
            }
            match &self.message {
                Some(Ok(m)) => theme::notice(ui, theme::ok(ui), icon::CHECK_CIRCLE, m),
                Some(Err(m)) => theme::notice(ui, theme::danger(ui), icon::WARNING_CIRCLE, m),
                None => {}
            }
        });
        let mut forget = None;
        theme::section(ui, "Trusted servers", "Servers whose identity you approved. Remove one to be asked again.", |ui| {
            if vault.db.trust.iter().next().is_none() { ui.weak("None yet."); }
            for (key, fingerprint) in vault.db.trust.iter() {
                ui.horizontal(|ui| {
                    if theme::icon_button(ui, icon::TRASH, "Forget").clicked() { forget = Some(key.clone()) }
                    ui.vertical(|ui| { ui.label(key); ui.add(egui::Label::new(RichText::new(fingerprint).monospace().size(11.0).weak()).truncate()); });
                });
            }
        });
        if let Some(k) = forget {
            vault.db.trust.forget(&k);
            if let Err(e) = vault.save() { self.message = Some(Err(e.to_string())) }
        }
    }

    fn mikrotik(&mut self, ui: &mut Ui) {
        theme::section(ui, "WinBox program", "Needed to open routers in WinBox. RustGate gives it the address, the WinBox port and the user name of the connection.", |ui| {
            ui.horizontal(|ui| {
                let r = ui.add(TextEdit::singleline(&mut self.s.winbox_path).hint_text(if cfg!(windows) { "C:\\Tools\\WinBox.exe" } else { "/home/me/WinBox/WinBox" }).desired_width(ui.available_width() - 130.0));
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Location of WinBox"));
                if let Some(p) = files::open(ui, if cfg!(windows) { &["exe"] } else { &[] }).into_iter().next() { self.s.winbox_path = p.display().to_string() }
            });
            if self.s.winbox_path.is_empty() { ui.weak("Download it from mikrotik.com, then choose the file here."); }
            else if Path::new(&self.s.winbox_path).is_file() { theme::notice(ui, theme::ok(ui), icon::CHECK_CIRCLE, "Found") }
            else { theme::notice(ui, theme::danger(ui), icon::WARNING_CIRCLE, "There is no file at this location.") }
        });
        theme::section(ui, "Built-in panel", "Uses the same address, port, user name and password as WinBox. Nothing has to be turned on in the router.", |ui| {
            ui.label("The account's user group needs the \"winbox\" and \"telnet\" policies. The standard groups full, write and read have both.");
        });
        theme::section(ui, "RouterOS API (optional)", "Only for routers whose WinBox port you cannot reach. Choose it under Connection method in the connection.", |ui| {
            const COMMANDS: &str = "/certificate add name=api common-name=router key-usage=tls-server\n/certificate sign api\n/ip service set api-ssl certificate=api disabled=no";
            ui.label("Run this once in the router's terminal to turn on the encrypted API:");
            ui.add(egui::Label::new(RichText::new(COMMANDS).monospace()).wrap());
            if ui.button(format!("{}  Copy", icon::COPY)).clicked() { ui.ctx().copy_text(COMMANDS.into()) }
        });
    }
}

fn about(ui: &mut Ui, path: &Path) {
    theme::section(ui, &format!("RustGate {}", env!("CARGO_PKG_VERSION")), "Remote desktop, SSH, VNC, MikroTik and files in one encrypted place.", |ui| {
        ui.weak("Your vault");
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(RichText::new(path.display().to_string()).monospace()).wrap());
            if theme::icon_button(ui, icon::COPY, "Copy location").clicked() { ui.ctx().copy_text(path.display().to_string()) }
        });
        ui.weak("Copy this file to back up everything. It opens only with your master password.");
        ui.add_space(6.0);
        ui.weak("RustGate is open source, under the MIT or the Apache 2.0 license. It contains the work of many other projects, whose licenses come with each release. Names of other products belong to their owners.");
    });
}

/// Chooses one of the installed fonts. The list is read when it is opened for the first time.
pub fn font_choice(ui: &mut Ui, id: &str, value: &mut String, default: &str, rtl: bool) {
    let shown = if value.is_empty() { default.to_owned() } else { value.clone() };
    let r = egui::ComboBox::from_id_salt(id).width(260.0).height(320.0).selected_text(shown).show_ui(ui, |ui| {
        ui.selectable_value(value, String::new(), default);
        let Some(l) = crate::fonts::lists(ui.ctx()) else { ui.horizontal(|ui| { ui.spinner(); ui.weak("Looking for fonts"); }); return };
        for n in if rtl { &l.rtl } else { &l.mono } { ui.selectable_value(value, n.clone(), n); }
    });
    r.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, if rtl { "Persian and Arabic font" } else { "Font" }));
}

/// Shows how text will look in a terminal.
fn sample(ui: &mut Ui, t: &rustgate_core::model::TerminalSettings, size: f32) {
    thread_local! { static SAMPLE: rustgate_proto::terminal::Shell = {
        let s = rustgate_proto::terminal::Shell::new(rustgate_proto::terminal::Size { cols: 80, rows: 2 }, "").0;
        s.terminal.lock().expect("lock").say("\x1b[?25l\x1b[32mroot@web\x1b[0m:~# echo \"سلام دنیا، می\u{200c}توانید فارسی بنویسید\"\r\nسلام دنیا، می\u{200c}توانید فارسی بنویسید ۱۲۳");
        s
    } }
    SAMPLE.with(|s| crate::term::preview(ui, s, t, size));
}

fn keyboard(ui: &mut Ui) {
    const KEYS: [(&str, &[(&str, &str)]); 5] = [
        ("Everywhere", &[("/", "Search everything, unless you are typing in a field or session"), ("Ctrl+Shift+K", "Search everything, also inside a terminal"), ("Ctrl+Shift+N", "New connection"), ("Ctrl+Shift+B", "Show or hide the list"), ("Ctrl+Shift+L", "Lock"), ("Ctrl+Enter", "Save and connect in the editor")]),
        ("Sessions", &[("Ctrl+Alt+Enter", "Full screen on or off, also in remote desktops"), ("F11", "Full screen on or off, except in remote desktops"), ("Ctrl+Shift+D", "Move to its own window or back, except in remote desktops"), ("Ctrl+Tab", "Next tab, except in remote desktops"), ("Ctrl+Shift+W", "Close tab, except in remote desktops"), ("Drag a tab to an edge", "Show it beside the session there"), ("Drag a tab to the middle", "Move it to its own window"), ("Middle click", "Close a tab")]),
        ("Terminal", &[("Ctrl+Shift+E", "Edit what you are typing in a text editor"), ("Ctrl+Shift+F", "Find"), ("Ctrl+C", "Copy if text is selected, otherwise stop the program"), ("Ctrl+V, Ctrl+Shift+V", "Paste text, or send a picture to an SSH server"), ("Ctrl+Shift+C", "Copy"), ("Shift+PageUp", "Scroll back"), ("Ctrl+wheel, Ctrl++, Ctrl+-", "Larger or smaller text"), ("Ctrl+0", "Text size of the settings")]),
        ("Text editor", &[("Ctrl+S", "Save the file"), ("Ctrl+Enter", "Send the command"), ("Ctrl+F, Ctrl+H", "Find, replace"), ("F3, Shift+F3", "Next, previous match"), ("Ctrl+G", "Go to a line"), ("Ctrl+Z, Ctrl+Y", "Undo, redo"), ("Ctrl+/", "Turn lines into comments and back"), ("Tab, Shift+Tab", "Move the selected lines right or left")]),
        ("Lists and files", &[("Enter, F2, Delete", "Open, edit or delete"), ("Alt+Up, Alt+Down", "Move a connection or folder in the list"), ("Ctrl+click, Shift+click", "Select several"), ("Tab", "Complete the folder typed above the list"), ("Backspace", "Folder above"), ("F5", "Refresh")]),
    ];
    for (title, keys) in KEYS {
        theme::section(ui, title, "", |ui| egui::Grid::new(title).num_columns(2).min_col_width(190.0).spacing([24.0, 6.0]).show(ui, |ui| for (k, what) in keys { ui.monospace(*k); ui.label(*what); ui.end_row(); }));
    }
}
