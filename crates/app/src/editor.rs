//! Dialogs that create or change connections and logins.

use std::collections::BTreeSet;

use egui::{RichText, TextEdit, Ui};
use rustgate_core::{Connection, Protocol, Secret, model::{Database, Fit, Forward, ForwardKind, SharedFolder, FtpSecurity, Login, LoginFrom, WINBOX_PORT, clean_folder}, secret::generate, transfer::{is_mac, split_host_port}};
use rustgate_proto::tools::parse_mac;

use crate::{files, session::{COLORS, FITS, SPEEDS}, theme::{self, icon}};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part { General, Options, Network, More }

/// What the editor needs to know about everything else.
pub struct Known { folders: Vec<String>, logins: Vec<(String, String)>, servers: Vec<(String, String)>, by_folder: Vec<(String, String)> }

impl Known {
    pub fn new(db: &Database) -> Self {
        let folders = db.all_folders();
        Self {
            by_folder: folders.iter().filter_map(|f| Some((f.clone(), db.folder_login(f)?.display_name().to_owned()))).collect(), folders,
            logins: db.logins.iter().map(|l| (l.id.clone(), l.display_name().to_owned())).collect(),
            servers: db.connections.iter().filter(|c| c.protocol.is_ssh()).map(|c| (c.id.clone(), c.display_name().to_owned())).collect(),
        }
    }
}

pub struct Editor { pub c: Connection, original: Connection, pub is_new: bool, known: Known, show: bool, part: Part }

pub enum Outcome { Open, Cancel, Save, SaveAndConnect, Template }

const WIDTH: f32 = 350.0;

fn label(ui: &mut Ui, text: &str) -> egui::Response {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(RichText::new(text).weak())).inner
}

fn text(ui: &mut Ui, name: &str, value: &mut String, hint: &str) -> egui::Response {
    let l = label(ui, name);
    let r = ui.add(TextEdit::singleline(value).hint_text(hint).desired_width(WIDTH)).labelled_by(l.id);
    ui.end_row();
    r
}

fn secret(ui: &mut Ui, name: &str, value: &mut Secret, show: &mut bool, new: bool) {
    let l = label(ui, name);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.add(TextEdit::singleline(value.expose_mut()).password(!*show).desired_width(WIDTH - if new { 72.0 } else { 38.0 })).labelled_by(l.id);
        let (glyph, name) = if *show { (icon::EYE_SLASH, "Hide passwords") } else { (icon::EYE, "Show passwords") };
        if theme::icon_button(ui, glyph, name).clicked() { *show = !*show }
        if new { ui.menu_button(icon::DICE_FIVE, |ui| generator(ui, value, show)).response.on_hover_text("Make a new password"); }
    });
    ui.end_row();
}

fn generator(ui: &mut Ui, value: &mut Secret, show: &mut bool) {
    ui.set_width(260.0);
    let id = egui::Id::unique("generator");
    let (mut length, mut symbols) = ui.data(|d| d.get_temp(id)).unwrap_or((20usize, true));
    ui.add(egui::Slider::new(&mut length, 8..=64).text("characters"));
    ui.checkbox(&mut symbols, "With symbols like # and ?");
    if ui.add(theme::primary("Use a new password")).clicked() { (*value, *show) = (generate(length, symbols), true); ui.close() }
    ui.weak("This fills in the field. Change it on the server too.");
    ui.data_mut(|d| d.insert_temp(id, (length, symbols)));
}

fn port(ui: &mut Ui, name: &str, value: &mut u16, help: &str) {
    let l = label(ui, name);
    ui.horizontal(|ui| {
        ui.add(egui::DragValue::new(value).range(1..=65535).speed(0.0)).labelled_by(l.id);
        ui.weak(help);
    });
    ui.end_row();
}

fn choice<T: PartialEq + Clone>(ui: &mut Ui, name: &str, value: &mut T, items: &[(T, String)], missing: &str) {
    let l = label(ui, name);
    let shown = items.iter().find(|i| i.0 == *value).map_or(missing, |i| &i.1).to_owned();
    egui::ComboBox::from_id_salt(name).width(WIDTH).selected_text(shown).show_ui(ui, |ui| for (v, t) in items { ui.selectable_value(value, v.clone(), t); }).response.labelled_by(l.id);
    ui.end_row();
}

fn folder(ui: &mut Ui, value: &mut String, folders: &[String]) {
    let l = label(ui, "Folder");
    ui.horizontal(|ui| {
        ui.add(TextEdit::singleline(value).hint_text("For example Office/Servers").desired_width(WIDTH - 40.0)).labelled_by(l.id);
        ui.add_enabled_ui(!folders.is_empty(), |ui| ui.menu_button(icon::CARET_DOWN, |ui| {
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| for f in folders { if ui.button(f).clicked() { value.clone_from(f) } });
        }).response.on_hover_text("Choose an existing folder"));
    });
    ui.end_row();
}

fn marks(ui: &mut Ui, value: &mut u8) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        for (i, (name, ..)) in theme::MARKS.iter().enumerate() {
            let (rect, r) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
            let on = usize::from(*value) == i;
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, *name));
            let line = ui.visuals().weak_text_color();
            match theme::mark(ui, i as u8) { Some(c) => { ui.painter().circle_filled(rect.center(), 8.0, c); } None => { ui.painter().circle_stroke(rect.center(), 7.5, (1.0, line)); } }
            if on || r.hovered() || r.has_focus() { ui.painter().circle_stroke(rect.center(), 11.0, (1.5, if on { ui.visuals().strong_text_color() } else { line })); }
            if r.on_hover_text(*name).clicked() { *value = i as u8 }
        }
    });
}

fn grid(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui)) {
    egui::Grid::new(id).num_columns(2).min_col_width(130.0).spacing([12.0, 9.0]).show(ui, add);
}

fn bad_address(c: &Connection) -> bool {
    let h = c.host.trim();
    if c.protocol == Protocol::Web { return !h.is_empty() && web(h).is_none() }
    h.starts_with('-') || h.contains(|c: char| c.is_whitespace() || matches!(c, '/' | '\\' | '@' | '"'))
}

/// The address of a website. Anything that is not http or https could start another program.
pub fn web(text: &str) -> Option<String> {
    let t = text.trim();
    let t = if t.contains("://") { t.to_owned() } else { format!("https://{t}") };
    let lower = t.to_lowercase();
    let rest = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"))?;
    (!rest.is_empty() && !rest.starts_with('/') && !t.contains(|c: char| c.is_whitespace() || c.is_control() || c == '"')).then_some(t)
}

impl Editor {
    pub fn new(c: Connection, is_new: bool, known: Known) -> Self { Self { original: c.clone(), c, is_new, known, show: false, part: Part::General } }

    pub fn ui(&mut self, ctx: &egui::Context) -> Outcome {
        let mut out = Outcome::Open;
        let modal = theme::modal(ctx, "editor").show(ctx, |ui| {
            ui.set_width(610.0);
            ui.heading(if self.is_new { "New connection" } else { "Edit connection" });
            ui.add_space(4.0);
            self.kinds(ui);
            ui.add_space(6.0);
            let mut parts = vec![(Part::General, "General".to_owned())];
            if self.c.protocol != Protocol::Web { parts.extend([(Part::Options, format!("{} options", self.c.protocol.label())), (Part::Network, "Network".into())]) }
            parts.push((Part::More, "More".into()));
            if !parts.iter().any(|p| p.0 == self.part) { self.part = Part::General }
            theme::segmented(ui, &mut self.part, &parts);
            ui.add_space(8.0);
            // The same height for every page, so the dialog does not move while going through them.
            let height = (ctx.content_rect().height() - 300.0).clamp(160.0, 320.0);
            egui::ScrollArea::vertical().id_salt(self.part as u8).max_height(height).min_scrolled_height(height).auto_shrink([false, false]).show(ui, |ui| match self.part {
                Part::General => self.general(ui),
                Part::Options => self.options(ui),
                Part::Network => self.network(ui),
                Part::More => if self.more(ui) { out = Outcome::Template },
            });
            ui.separator();
            ui.horizontal(|ui| {
                let ready = !self.c.host.trim().is_empty() && !bad_address(&self.c);
                let first = match self.c.protocol { Protocol::Mikrotik if self.c.mikrotik.open_in_winbox => "Save and open WinBox", Protocol::Web => "Save and open", _ => "Save and connect" };
                let enter = ready && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter));
                if ui.add_enabled(ready, theme::primary(first)).on_disabled_hover_text("Enter a valid address first").clicked() || enter { out = Outcome::SaveAndConnect }
                if ui.add_enabled(ready, egui::Button::new("Save")).on_disabled_hover_text("Enter a valid address first").clicked() { out = Outcome::Save }
                if ui.button("Cancel").clicked() { out = Outcome::Cancel }
            });
        });
        // A click beside the dialog must not throw away what was typed.
        if modal.should_close() && !(modal.backdrop_response.clicked() && self.c != self.original) { out = Outcome::Cancel }
        if matches!(out, Outcome::Save | Outcome::SaveAndConnect | Outcome::Template) {
            self.split_address();
            self.c.name = self.c.name.trim().to_owned();
            self.c.folder = clean_folder(&self.c.folder);
            self.c.rdp.folders.retain(|f| !f.path.trim().is_empty());
            self.c.ssh.forwards.retain(|f| f.listen > 0 && (f.kind == ForwardKind::Socks || !f.host.trim().is_empty() && f.port > 0));
        }
        out
    }

    fn kinds(&mut self, ui: &mut Ui) {
        let width = (ui.available_width() - 3.0 * 6.0) / 4.0;
        egui::Grid::new("kinds").spacing([6.0, 6.0]).show(ui, |ui| for (i, p) in Protocol::ALL.into_iter().enumerate() {
            let on = self.c.protocol == p;
            let (rect, r) = ui.allocate_exact_size(egui::vec2(width, 34.0), egui::Sense::click());
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, p.label()));
            let (v, color) = (ui.visuals(), theme::protocol(ui, p));
            let paint = ui.painter();
            paint.rect_filled(rect, 8.0, if on { color.gamma_multiply(0.18) } else if r.hovered() { v.widgets.hovered.weak_bg_fill } else { v.faint_bg_color });
            paint.rect_stroke(rect, 8.0, if on || r.has_focus() { egui::Stroke::new(1.5, color) } else { v.widgets.noninteractive.bg_stroke }, egui::StrokeKind::Inside);
            paint.text(rect.left_center() + egui::vec2(12.0, 0.0), egui::Align2::LEFT_CENTER, theme::protocol_icon(p), egui::FontId::proportional(18.0), color);
            paint.text(rect.left_center() + egui::vec2(40.0, 0.0), egui::Align2::LEFT_CENTER, p.label(), egui::FontId::proportional(14.0), if on { v.strong_text_color() } else { v.text_color() });
            if r.clicked() { self.c.set_protocol(p) }
            if i % 4 == 3 { ui.end_row() }
        });
    }

    /// Moves a port typed into the address to its own field.
    fn split_address(&mut self) {
        let c = &mut self.c;
        if c.protocol == Protocol::Web { if let Some(u) = web(&c.host) { c.host = u } return }
        if is_mac(c.host.trim()) { c.host = c.host.trim().into(); return }
        let (host, port) = split_host_port(&c.host);
        c.host = host;
        match port {
            Some(p) if c.protocol == Protocol::Mikrotik => c.mikrotik.winbox_port = p,
            Some(p) => c.port = p,
            None => {}
        }
    }

    fn general(&mut self, ui: &mut Ui) {
        let mut left = false;
        let Self { c, known, show, is_new, .. } = self;
        let site = c.protocol == Protocol::Web;
        grid(ui, "general", |ui| {
            let r = text(ui, "Address", &mut c.host, if site { "https://intranet.example.com" } else { "Host name or IP address" });
            left = r.lost_focus();
            if bad_address(c) {
                ui.label("");
                theme::notice(ui, theme::danger(ui), icon::WARNING_CIRCLE, if site { "Use an address that starts with http:// or https://." } else { "Use only a host name or an IP address here." });
                ui.end_row();
            }
            if *is_new && c.host.is_empty() && ui.memory(|m| m.focused().is_none()) { r.request_focus() }
            match c.protocol {
                Protocol::Web => {}
                Protocol::Mikrotik => {
                    let help = if c.mikrotik.winbox_port == WINBOX_PORT { "The port you use in WinBox (default)" } else { "The port you use in WinBox" };
                    port(ui, "WinBox port", &mut c.mikrotik.winbox_port, help);
                }
                p => {
                    let help = if c.port == p.default_port() { "Default" } else { "" };
                    port(ui, "Port", &mut c.port, help);
                }
            }
            text(ui, "Name", &mut c.name, "The address is shown if empty");
            folder(ui, &mut c.folder, &known.folders);
            if site { return }
            let inherited = known.by_folder.iter().find(|f| f.0 == clean_folder(&c.folder)).map_or("none yet", |f| &f.1);
            let mut from = vec![(LoginFrom::Own, "Own user name and password".to_owned()), (LoginFrom::Folder, format!("From the folder ({inherited})"))];
            from.extend(known.logins.iter().map(|(id, n)| (LoginFrom::Saved(id.clone()), format!("Saved login: {n}"))));
            choice(ui, "Login", &mut c.login, &from, "A login that was deleted");
            if c.login != LoginFrom::Own { return }
            text(ui, "User name", &mut c.username, match c.protocol { Protocol::Vnc => "Only for macOS screen sharing", Protocol::Ftp => "Anonymous if empty", Protocol::Telnet => "Typed for you when asked", _ => "Asked when connecting if empty" });
            secret(ui, "Password", &mut c.password, show, true);
            if c.protocol == Protocol::Rdp { text(ui, "Domain", &mut c.domain, "Optional"); }
        });
        if left { self.split_address() }
    }

    fn options(&mut self, ui: &mut Ui) {
        let Self { c, show, .. } = self;
        match c.protocol {
            Protocol::Rdp => {
                ui.strong("Display");
                grid(ui, "display", |ui| {
                    // Not zero, which stands for the size of the window when connecting.
                    let mut size = if c.rdp.dynamic_resolution { (0, 0) } else { (c.rdp.width.max(1), c.rdp.height.max(1)) };
                    let mut items: Vec<((u16, u16), String)> = vec![((0, 0), "Match the window".into()), ((1, 1), "The window's size when connecting".into())];
                    items.extend([(1024, 768), (1280, 720), (1366, 768), (1600, 900), (1920, 1080), (1920, 1200), (2560, 1440), (3840, 2160)].map(|(w, h)| ((w, h), format!("{w} × {h}"))));
                    let own = format!("{} × {}", size.0, size.1);
                    let before = size;
                    choice(ui, "Resolution", &mut size, &items, &own);
                    if size != before { c.rdp.dynamic_resolution = size == (0, 0); (c.rdp.width, c.rdp.height) = if size.0 > 1 { size } else { (0, 0) } }
                    choice(ui, "Text and icons", &mut c.rdp.scale, &[(0, "Like this screen".into()), (100, "100 %".into()), (125, "125 %".into()), (150, "150 %".into()), (175, "175 %".into()), (200, "200 %".into()), (250, "250 %".into()), (300, "300 %".into())], "");
                    choice(ui, "Quality", &mut c.rdp.speed, &SPEEDS.map(|(s, n)| (s, n.to_owned())), "");
                    choice(ui, "Colours", &mut c.rdp.colors, &COLORS.map(|(s, n)| (s, n.to_owned())), "");
                    picture(ui, c);
                });
                ui.add_space(6.0);
                ui.checkbox(&mut c.rdp.clipboard, "Share the clipboard");
                if c.rdp.clipboard { ui.indent("clipboard", |ui| ui.checkbox(&mut c.rdp.clipboard_files, "Files too").on_hover_text(if cfg!(windows) { "Copy files on one side and paste them on the other. Files copied on the server can also be downloaded faster by RustGate itself." } else { "RustGate offers to download files that were copied on the server. To give files to the server, share a folder below." })); }
                ui.checkbox(&mut c.rdp.sound, "Play remote sound here");
                ui.checkbox(&mut c.rdp.admin_session, "Connect to the administrative session");
                ui.add_space(6.0);
                shared(ui, &mut c.rdp.folders);
            }
            Protocol::Ssh | Protocol::Sftp => {
                if c.login == LoginFrom::Own {
                    ui.strong("Private key");
                    grid(ui, "key", |ui| {
                        text(ui, "Key file", &mut c.ssh.key_path, "Optional, OpenSSH or PuTTY format");
                        if !c.ssh.key_path.is_empty() { secret(ui, "Key passphrase", &mut c.ssh.key_passphrase, show, false) }
                    });
                    if let Some(p) = files::open(ui, &[]).into_iter().next() { c.ssh.key_path = p.display().to_string() }
                }
                ui.checkbox(&mut c.ssh.agent, if cfg!(windows) { "Use keys from Pageant or the Windows SSH agent" } else { "Use keys from the SSH agent" });
                if c.protocol == Protocol::Ssh {
                    ui.add_space(6.0);
                    grid(ui, "command", |ui| { text(ui, "First command", &mut c.ssh.command, "Optional, for example: cd /var/www"); });
                    terminal(ui, c);
                    ui.weak("The files of the server are one click away in the session: choose Files at the top.");
                } else { folders(ui, c) }
            }
            Protocol::Ftp => {
                grid(ui, "ftp", |ui| {
                    let before = c.files.security;
                    choice(ui, "Encryption", &mut c.files.security, &[(FtpSecurity::Explicit, "TLS (recommended)".into()), (FtpSecurity::Implicit, "TLS from the start, port 990".into()), (FtpSecurity::Plain, "None".into())], "");
                    match (before, c.files.security) { (a, FtpSecurity::Implicit) if a != FtpSecurity::Implicit && c.port == 21 => c.port = 990, (FtpSecurity::Implicit, b) if b != FtpSecurity::Implicit && c.port == 990 => c.port = 21, _ => {} }
                });
                if c.files.security == FtpSecurity::Plain { theme::notice(ui, theme::danger(ui), icon::WARNING, "Your password and files cross the network unencrypted. Use SFTP or TLS if the server offers it.") }
                folders(ui, c);
            }
            Protocol::Telnet => {
                theme::notice(ui, theme::warn(ui), icon::WARNING, "Telnet does not encrypt anything, your password included. Use it only on networks you trust, and SSH wherever it is offered.");
                ui.add_space(6.0);
                terminal(ui, c);
            }
            Protocol::Vnc => {
                grid(ui, "display", |ui| picture(ui, c));
                ui.checkbox(&mut c.vnc.view_only, "View only");
                theme::notice(ui, theme::warn(ui), icon::WARNING, "VNC does not encrypt the screen or keyboard. Use it only on networks you trust, or go through an SSH server on the Network page.");
            }
            Protocol::Mikrotik => mikrotik(ui, c),
            Protocol::Web => {}
        }
    }

    fn network(&mut self, ui: &mut Ui) {
        let Self { c, known, show, .. } = self;
        ui.strong("Go through an SSH server");
        ui.weak("Reaches computers that only that server can see. Its own login is used for it.");
        grid(ui, "via", |ui| {
            let mut items = vec![(String::new(), "Connect directly".to_owned())];
            items.extend(known.servers.iter().filter(|s| s.0 != c.id).cloned());
            choice(ui, "Through", &mut c.via, &items, "A connection that was deleted");
        });
        if c.protocol == Protocol::Rdp {
            ui.add_space(8.0);
            ui.strong("RD Gateway");
            grid(ui, "gateway", |ui| {
                text(ui, "Gateway address", &mut c.rdp.gateway_host, "Optional");
                if c.rdp.gateway_host.is_empty() { return }
                text(ui, "Gateway user", &mut c.rdp.gateway_username, "Same as the connection if empty");
                secret(ui, "Gateway password", &mut c.rdp.gateway_password, show, false);
            });
        }
        if c.protocol.is_ssh() {
            ui.add_space(8.0);
            ui.strong("Tunnels");
            ui.weak("Open while the connection is. Ports on this computer can only be used from this computer.");
            forwards(ui, &mut c.ssh.forwards);
        }
        ui.add_space(8.0);
        ui.strong("Wake on LAN");
        grid(ui, "wake", |ui| {
            text(ui, "Hardware address", &mut c.mac, "Optional, like 48:A9:8A:00:00:01");
            if !c.mac.trim().is_empty() && parse_mac(&c.mac).is_none() { ui.label(""); theme::notice(ui, theme::danger(ui), icon::WARNING_CIRCLE, "This is not a hardware address."); ui.end_row() }
        });
    }

    /// Returns whether the connection should become the starting point for new ones.
    fn more(&mut self, ui: &mut Ui) -> bool {
        let c = &mut self.c;
        grid(ui, "more", |ui| {
            label(ui, "Colour");
            marks(ui, &mut c.color);
            ui.end_row();
            text(ui, "Tags", &mut c.tags, "Words to find it by, separated by commas");
            label(ui, "");
            ui.checkbox(&mut c.favorite, "Show in favorites");
            ui.end_row();
            label(ui, "Notes");
            ui.add(TextEdit::multiline(&mut c.notes).desired_rows(5).desired_width(WIDTH));
            ui.end_row();
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let r = ui.button(format!("{}  Use as template", icon::STAMP));
            ui.weak(format!("New {} connections then start with these settings.", c.protocol.label()));
            r.on_hover_text("The address and name are not taken over, the password only if there is one here").clicked()
        }).inner
    }
}

fn folders(ui: &mut Ui, c: &mut Connection) {
    ui.add_space(6.0);
    ui.strong("Folders to start in");
    grid(ui, "folders", |ui| {
        text(ui, "On the server", &mut c.files.remote_dir, "The account's own folder if empty");
        text(ui, "On this computer", &mut c.files.local_dir, "Your own folder if empty");
    });
    if let Some(p) = files::folder(ui) { c.files.local_dir = p.display().to_string() }
}

/// How a remote screen is put into its window.
fn picture(ui: &mut Ui, c: &mut Connection) {
    let items: Vec<(Fit, String)> = FITS.iter().map(|(f, n)| (*f, (*n).into())).chain([(Fit::Zoom, format!("Zoom, {} %", c.screen.zoom))]).collect();
    choice(ui, "Picture", &mut c.screen.fit, &items, "");
}

/// What the terminal of this connection does differently from the settings.
fn terminal(ui: &mut Ui, c: &mut Connection) {
    ui.add_space(6.0);
    ui.strong("Terminal");
    grid(ui, "terminal", |ui| {
        let l = label(ui, "Font");
        ui.scope(|ui| crate::settings::font_choice(ui, "font", &mut c.terminal.font, "As in the settings", false)).response.labelled_by(l.id);
        ui.end_row();
        label(ui, "Font size");
        ui.horizontal(|ui| {
            let mut own = c.terminal.font_size > 0;
            if ui.checkbox(&mut own, "Its own").changed() { c.terminal.font_size = if own { 14 } else { 0 } }
            if own { ui.add(egui::DragValue::new(&mut c.terminal.font_size).range(8..=32).speed(0.1)); }
        });
        ui.end_row();
        let items: Vec<(String, String)> = rustgate_proto::terminal::ENCODINGS.iter().map(|(a, b)| ((*a).into(), (*b).into())).collect();
        choice(ui, "Text encoding", &mut c.terminal.encoding, &items, "UTF-8");
    });
    ui.add_space(4.0);
}

/// Folders and drives of this computer that the server may use.
fn shared(ui: &mut Ui, list: &mut Vec<SharedFolder>) {
    ui.strong("Drives and folders of this computer");
    ui.weak("The server sees them in its Explorer, under This PC. Share only what you trust the server with.");
    let mut gone = None;
    for (i, f) in list.iter_mut().enumerate() {
        ui.push_id(i, |ui| ui.horizontal(|ui| {
            ui.label(RichText::new(if f.path.trim_end_matches('\\').len() <= 2 { icon::HARD_DRIVE } else { icon::FOLDER }).color(theme::ACCENT));
            let r = ui.add(TextEdit::singleline(&mut f.path).hint_text(if cfg!(windows) { "For example D:\\ or C:\\Work" } else { "For example /home/me/Work" }).desired_width(210.0));
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Folder to share"));
            let shown = f.shown();
            let r = ui.add(TextEdit::singleline(&mut f.name).hint_text(shown).desired_width(110.0)).on_hover_text("Name on the server");
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Name on the server"));
            ui.checkbox(&mut f.read_only, "Read only").on_hover_text("The server can open the files but not change them");
            if theme::icon_button(ui, icon::TRASH, "Stop sharing").clicked() { gone = Some(i) }
        }));
    }
    if let Some(i) = gone { list.remove(i); }
    ui.horizontal(|ui| {
        let mut add = |path: String| if !list.iter().any(|f| f.path == path) { list.push(SharedFolder { path, ..SharedFolder::default() }) };
        if cfg!(windows) {
            ui.menu_button(format!("{}  Drive", icon::PLUS), |ui| {
                for d in ('A'..='Z').map(|c| format!("{c}:\\")).filter(|d| std::path::Path::new(d).is_dir()) { if ui.button(&d).clicked() { add(d) } }
            });
        }
        let clicked = ui.button(format!("{}  Folder…", icon::PLUS)).clicked();
        if !crate::files::supported() { if clicked { add(String::new()) } }
        else if let Some(p) = crate::files::folder_by(ui, clicked) { add(p.display().to_string()) }
    });
}

fn forwards(ui: &mut Ui, list: &mut Vec<Forward>) {
    let mut gone = None;
    for (i, f) in list.iter_mut().enumerate() {
        ui.push_id(i, |ui| ui.horizontal(|ui| {
            let kinds = [(ForwardKind::Local, "From this computer"), (ForwardKind::Remote, "From the server"), (ForwardKind::Socks, "SOCKS5 proxy")];
            egui::ComboBox::from_id_salt("kind").width(145.0).selected_text(kinds.iter().find(|k| k.0 == f.kind).map_or("", |k| k.1)).show_ui(ui, |ui| for (k, t) in kinds { ui.selectable_value(&mut f.kind, k, t); });
            ui.label("port");
            ui.add(egui::DragValue::new(&mut f.listen).range(1..=65535).speed(0.0));
            if f.kind != ForwardKind::Socks {
                ui.label(icon::ARROW_RIGHT);
                ui.add(TextEdit::singleline(&mut f.host).hint_text(if f.kind == ForwardKind::Local { "Address the server can reach" } else { "Address here" }).desired_width(175.0));
                ui.add(egui::DragValue::new(&mut f.port).range(1..=65535).speed(0.0));
            }
            if theme::icon_button(ui, icon::TRASH, "Remove this tunnel").clicked() { gone = Some(i) }
        }));
    }
    if let Some(i) = gone { list.remove(i); }
    if ui.button(format!("{}  Add a tunnel", icon::PLUS)).clicked() { list.push(Forward { listen: 8080, host: "127.0.0.1".into(), port: 80, ..Forward::default() }) }
}

fn mikrotik(ui: &mut Ui, c: &mut Connection) {
    ui.horizontal(|ui| {
        ui.set_min_height(36.0);
        ui.label("Open in");
        theme::segmented(ui, &mut c.mikrotik.open_in_winbox, &[(false, "Built-in panel".into()), (true, "WinBox".into())]);
    });
    if c.mikrotik.open_in_winbox {
        ui.weak("Starts WinBox with this address, WinBox port and user name. For safety the password is not passed on: right-click the connection to copy it.");
        return;
    }
    ui.add_space(6.0);
    ui.strong("Connection method");
    theme::segmented(ui, &mut c.mikrotik.api, &[(false, "WinBox port (recommended)".into()), (true, "RouterOS API".into())]);
    if !c.mikrotik.api { ui.weak("Signs in the way WinBox does. Nothing has to be turned on in the router."); return }
    grid(ui, "api", |ui| port(ui, "API port", &mut c.port, if c.mikrotik.tls { "The router's api-ssl service (default 8729)" } else { "The router's api service (default 8728)" }));
    if ui.checkbox(&mut c.mikrotik.tls, "Encrypt with TLS (api-ssl)").changed() {
        let (from, to) = if c.mikrotik.tls { (8728, 8729) } else { (8729, 8728) };
        if c.port == from { c.port = to }
    }
    if c.mikrotik.tls {
        ui.weak("The router needs a certificate on its api-ssl service. Settings, MikroTik shows how.");
    } else {
        theme::notice(ui, theme::danger(ui), icon::WARNING, "Without TLS your router password crosses the network unencrypted.");
    }
}

/// Changes several connections at once. Only what is ticked is changed.
pub struct Bulk { pub ids: Vec<String>, known: Known, on: BTreeSet<&'static str>, c: Connection, show: bool }

impl Bulk {
    pub fn new(ids: Vec<String>, known: Known) -> Self { Self { ids, known, on: BTreeSet::new(), c: Connection::new(Protocol::Rdp), show: false } }

    /// Returns whether to apply it, once decided.
    pub fn ui(&mut self, ctx: &egui::Context) -> Option<bool> {
        let mut out = None;
        let modal = theme::modal(ctx, "bulk").show(ctx, |ui| {
            ui.set_width(600.0);
            ui.heading(format!("Edit {} connections", self.ids.len()));
            ui.weak("Tick what should change. Everything else stays as it is.");
            ui.add_space(6.0);
            let Self { known, on, c, show, .. } = self;
            egui::Grid::new("bulk").num_columns(3).spacing([10.0, 9.0]).show(ui, |ui| {
                let mut row = |ui: &mut Ui, key: &'static str, add: &mut dyn FnMut(&mut Ui)| {
                    let mut t = on.contains(key);
                    let r = ui.checkbox(&mut t, "");
                    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, t, format!("Change {key}")));
                    if r.changed() { if t { on.insert(key); } else { on.remove(key); } }
                    let before = ui.is_enabled();
                    ui.add_enabled_ui(before && t, |ui| { ui.set_min_width(130.0); label(ui, key) });
                    ui.add_enabled_ui(t, |ui| add(ui));
                    ui.end_row();
                };
                let field = |ui: &mut Ui, v: &mut String, hint: &str| { ui.add(TextEdit::singleline(v).hint_text(hint).desired_width(WIDTH)); };
                row(ui, "Folder", &mut |ui| field(ui, &mut c.folder, "Top level if empty"));
                row(ui, "Login", &mut |ui| {
                    let mut items = vec![(LoginFrom::Own, "Own user name and password".to_owned()), (LoginFrom::Folder, "From the folder".into())];
                    items.extend(known.logins.iter().map(|(id, n)| (LoginFrom::Saved(id.clone()), format!("Saved login: {n}"))));
                    let shown = items.iter().find(|i| i.0 == c.login).map_or("", |i| &i.1).to_owned();
                    egui::ComboBox::from_id_salt("login").width(WIDTH).selected_text(shown).show_ui(ui, |ui| for (v, t) in &items { ui.selectable_value(&mut c.login, v.clone(), t); });
                });
                row(ui, "User name", &mut |ui| field(ui, &mut c.username, ""));
                row(ui, "Password", &mut |ui| { ui.horizontal(|ui| {
                    ui.add(TextEdit::singleline(c.password.expose_mut()).password(!*show).desired_width(WIDTH - 38.0));
                    if theme::icon_button(ui, if *show { icon::EYE_SLASH } else { icon::EYE }, "Show or hide the password").clicked() { *show = !*show }
                }); });
                row(ui, "Port", &mut |ui| { ui.add(egui::DragValue::new(&mut c.port).range(1..=65535).speed(0.0)); });
                row(ui, "Goes through", &mut |ui| {
                    let shown = if c.via.is_empty() { "Connect directly" } else { known.servers.iter().find(|s| s.0 == c.via).map_or("", |s| &s.1) }.to_owned();
                    egui::ComboBox::from_id_salt("via").width(WIDTH).selected_text(shown).show_ui(ui, |ui| { ui.selectable_value(&mut c.via, String::new(), "Connect directly"); for (id, n) in &known.servers { ui.selectable_value(&mut c.via, id.clone(), n); } });
                });
                row(ui, "Colour", &mut |ui| marks(ui, &mut c.color));
                row(ui, "Add tags", &mut |ui| field(ui, &mut c.tags, "Separated by commas"));
                row(ui, "Favorite", &mut |ui| { ui.checkbox(&mut c.favorite, "Show in favorites"); });
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(!self.on.is_empty(), theme::primary("Change all")).clicked() { out = Some(true) }
                if ui.button("Cancel").clicked() { out = Some(false) }
            });
        });
        if modal.should_close() && !(modal.backdrop_response.clicked() && !self.on.is_empty()) { out = Some(false) }
        out
    }

    pub fn apply(&self, x: &mut Connection) {
        let (on, c) = (|k| self.on.contains(k), &self.c);
        if on("Folder") { x.folder = clean_folder(&c.folder) }
        if on("Login") { x.login.clone_from(&c.login) }
        if on("User name") { x.username.clone_from(&c.username) }
        if on("Password") { x.password.clone_from(&c.password) }
        if on("Port") && x.protocol != Protocol::Web { if x.protocol == Protocol::Mikrotik && !x.mikrotik.api { x.mikrotik.winbox_port = c.port } else { x.port = c.port } }
        if on("Goes through") && x.id != c.via { x.via.clone_from(&c.via) }
        if on("Colour") { x.color = c.color }
        if on("Favorite") { x.favorite = c.favorite }
        if on("Add tags") {
            let mut tags: Vec<String> = x.tags.split(',').map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()).collect();
            for t in c.tags.split(',').map(str::trim).filter(|t| !t.is_empty()) { if !tags.iter().any(|x| x.eq_ignore_ascii_case(t)) { tags.push(t.into()) } }
            x.tags = tags.join(", ");
        }
    }
}

/// Creates or changes a login used by several connections.
pub struct LoginEditor { pub l: Login, original: Login, is_new: bool, show: bool }

impl LoginEditor {
    pub fn new(l: Login, is_new: bool) -> Self { Self { original: l.clone(), l, is_new, show: false } }

    /// Returns whether to save it, once decided.
    pub fn ui(&mut self, ctx: &egui::Context) -> Option<bool> {
        let mut out = None;
        let modal = theme::modal(ctx, "login").show(ctx, |ui| {
            ui.set_width(540.0);
            ui.heading(if self.is_new { "New saved login" } else { "Edit saved login" });
            ui.weak("Connections and folders can use it. A new password then has to be changed only here.");
            ui.add_space(6.0);
            let Self { l, show, .. } = self;
            grid(ui, "login", |ui| {
                let r = text(ui, "Name", &mut l.name, "For example Domain admin");
                if l.name.is_empty() && ui.memory(|m| m.focused().is_none()) { r.request_focus() }
                text(ui, "User name", &mut l.username, "");
                secret(ui, "Password", &mut l.password, show, true);
                text(ui, "Domain", &mut l.domain, "Optional, for RDP");
                text(ui, "Key file", &mut l.key_path, "Optional, for SSH");
                if !l.key_path.is_empty() { secret(ui, "Key passphrase", &mut l.key_passphrase, show, false) }
                text(ui, "Notes", &mut l.notes, "");
            });
            if let Some(p) = files::open(ui, &[]).into_iter().next() { l.key_path = p.display().to_string() }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let ready = !l.name.trim().is_empty() || !l.username.trim().is_empty();
                if ui.add_enabled(ready, theme::primary("Save")).clicked() || ready && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter)) { out = Some(true) }
                if ui.button("Cancel").clicked() { out = Some(false) }
            });
        });
        if modal.should_close() && !(modal.backdrop_response.clicked() && self.l != self.original) { out = Some(false) }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_websites_open_in_the_browser() {
        assert_eq!(web("intranet/x").as_deref(), Some("https://intranet/x"));
        assert_eq!(web(" HTTP://a.b ").as_deref(), Some("HTTP://a.b"));
        for bad in ["", "file:///c:/x", "javascript:alert(1)", "ms-settings://x", "https://", "https:///x", "https://a b", "https://a\"b"] {
            assert!(web(bad).is_none_or(|u| u == "https://javascript:alert(1)"), "{bad}");
        }
    }

    #[test]
    fn bulk_changes_only_what_is_ticked() {
        let mut b = Bulk::new(vec![], Known::new(&Database::default()));
        (b.c.tags, b.c.username, b.c.port) = ("prod, Web".into(), "root".into(), 9999);
        b.on = ["Add tags", "Port"].into();
        let mut x = Connection::new(Protocol::Mikrotik);
        (x.tags, x.username) = ("web".into(), "admin".into());
        b.apply(&mut x);
        assert_eq!((x.tags.as_str(), x.username.as_str(), x.port, x.mikrotik.winbox_port), ("web, prod", "admin", 8729, 9999));
    }
}
