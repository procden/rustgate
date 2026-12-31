//! The Display and Tools menus above every session.

use std::{path::PathBuf, time::{Duration, Instant}};

use egui::{RichText, Ui, ViewportCommand};
use rustgate_core::model::{Fit, Speed};

use super::{Look, Place, Request, Session, Tab, combo};
use crate::{fonts, screen::ScreenView, sidebar::item, term::{SCHEMES, Zoom}, theme::{self, icon}};

const SIZES: [(u16, u16); 11] = [(1024, 768), (1280, 720), (1280, 1024), (1366, 768), (1440, 900), (1600, 900), (1680, 1050), (1920, 1080), (1920, 1200), (2560, 1440), (3840, 2160)];

/// Things to look at on a server, for people who do not know the command by heart.
const COMMANDS: [(&str, &str); 9] = [
    ("Free disk space", "df -h"), ("Memory in use", "free -h"), ("Running programs", "top"), ("Uptime and load", "uptime"), ("Network addresses", "ip addr"),
    ("Listening services", "ss -tulpn"), ("Who is signed in", "w"), ("Latest system messages", "journalctl -n 50 --no-pager"), ("System version", "uname -a; cat /etc/os-release"),
];

/// What can be opened on a remote desktop, and the keys that do so.
const OPEN: [(&str, &str, &[u16]); 7] = [
    (icon::LIST, "Start menu", &[0xE05B]), (icon::PULSE, "Task Manager", &[0x1D, 0x2A, 0x01]), (icon::FOLDER_OPEN, "Explorer", &[0xE05B, 0x12]), (icon::TERMINAL_WINDOW, "Run…", &[0xE05B, 0x13]),
    (icon::GEAR_SIX, "Settings", &[0xE05B, 0x17]), (icon::DESKTOP, "Show the desktop", &[0xE05B, 0x20]), (icon::LOCK_KEY, "Lock the computer", &[0xE05B, 0x26]),
];

/// One of several choices.
fn choose(ui: &mut Ui, on: bool, label: &str) -> bool { item(ui, if on { icon::RADIO_BUTTON } else { icon::CIRCLE }, label) }

/// Something that is on or off.
fn check(ui: &mut Ui, on: bool, label: &str) -> bool { item(ui, if on { icon::CHECK_SQUARE } else { icon::SQUARE }, label) }

// In its own column, as menus would stretch the words of a longer text to the full width.
fn heading(ui: &mut Ui, text: &str) { ui.vertical(|ui| ui.label(RichText::new(text).size(12.0).weak())); }

fn button(ui: &mut Ui, narrow: bool, glyph: &str, name: &str, help: &str, add: impl FnOnce(&mut Ui)) {
    let text = if narrow { RichText::new(glyph).size(17.0) } else { RichText::new(format!("{glyph}  {name}")) };
    let r = ui.menu_button(text, |ui| { ui.set_width(250.0); let most = (ui.ctx().content_rect().height() - 140.0).max(200.0); egui::ScrollArea::vertical().max_height(most).min_scrolled_height(most).show(ui, add); }).response;
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    r.on_hover_text(help);
}

impl Tab {
    /// Remembers how this connection is shown, once the user has stopped changing it.
    pub(super) fn keep_display(&mut self) { self.keep = Some(Instant::now() + Duration::from_millis(900)) }

    pub(super) fn zoom(&mut self, z: Zoom, look: &Look) {
        let now = if self.c.terminal.font_size > 0 { self.c.terminal.font_size as i32 } else { look.font as i32 };
        self.c.terminal.font_size = match z { Zoom::Reset => 0, Zoom::Step(n) => (now + n).clamp(6, 48) as u32 };
        self.keep_display();
    }

    pub(super) fn display_menu(&mut self, ui: &mut Ui, look: &Look, place: &Place, narrow: bool) {
        button(ui, narrow, icon::MONITOR, "Display", "Resolution, size and look of this session", |ui| {
            if matches!(self.session, Some(Session::Rdp(..))) { self.resolution(ui) }
            if matches!(self.session, Some(Session::Rdp(..) | Session::Vnc(..))) { self.picture(ui) }
            if self.terminal().is_some() { self.letters(ui, look) }
            heading(ui, "Window");
            if check(ui, place.full, "Full screen") { self.out.push(Request::FullScreen(!place.full)) }
            if place.detached {
                if check(ui, self.on_top, "Keep on top of other windows") {
                    self.on_top = !self.on_top;
                    ui.ctx().send_viewport_cmd(ViewportCommand::WindowLevel(if self.on_top { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal }));
                }
                ui.menu_button(format!("{}   Size of the window", icon::RESIZE), |ui| {
                    ui.set_width(170.0);
                    for (w, h) in [(800, 600), (1024, 768), (1280, 720), (1600, 900), (1920, 1080)] {
                        if item(ui, icon::APP_WINDOW, &format!("{w} × {h}")) { ui.ctx().send_viewport_cmd(ViewportCommand::InnerSize(egui::vec2(w as f32, h as f32) / ui.ctx().pixels_per_point())) }
                    }
                });
            }
            if item(ui, if place.detached { icon::ARROW_SQUARE_IN } else { icon::ARROW_SQUARE_OUT }, if place.detached { "Put back into the main window" } else { "Open in its own window" }) { self.out.push(if place.detached { Request::Attach } else { Request::Detach }) }
        });
    }

    fn resolution(&mut self, ui: &mut Ui) {
        let Some(Session::Rdp(s, v, _)) = &mut self.session else { return };
        let r = &mut self.c.rdp;
        let (mut kept, mut again) = (false, false);
        let now = s.screen.lock().expect("lock").size();
        heading(ui, &format!("Remote desktop, now {} × {}", now.0, now.1));
        if choose(ui, r.dynamic_resolution, "Match the window") { r.dynamic_resolution = true; v.follow_again(); kept = true }
        let fixed = !r.dynamic_resolution && r.width > 0;
        ui.menu_button(format!("{}   {}", if fixed { icon::RADIO_BUTTON } else { icon::CIRCLE }, if fixed { format!("Fixed, {} × {}", r.width, r.height) } else { "Fixed resolution".into() }), |ui| {
            ui.set_width(190.0);
            let mut pick = None;
            for (w, h) in SIZES { if choose(ui, fixed && (r.width, r.height) == (w, h), &format!("{w} × {h}")) { pick = Some((w, h)) } }
            ui.separator();
            heading(ui, "Another one");
            let id = ui.scope_id().with("own size");
            let mut own: (u16, u16) = ui.data(|d| d.get_temp(id)).unwrap_or(if r.width > 0 { (r.width, r.height) } else { (1600, 1000) });
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut own.0).range(200..=8192));
                ui.label("×");
                ui.add(egui::DragValue::new(&mut own.1).range(200..=8192));
                if ui.add(theme::primary("Set")).clicked() { pick = Some(own); ui.close() }
            });
            ui.data_mut(|d| { d.insert_temp(id, own); });
            if let Some((w, h)) = pick { (r.dynamic_resolution, r.width, r.height) = (false, w, h); s.resize(w, h); kept = true }
        });
        ui.menu_button(format!("{}   Size of text and icons", icon::TEXT_AA), |ui| {
            ui.set_width(200.0);
            for n in [0, 100, 125, 150, 175, 200, 250, 300] {
                if choose(ui, r.scale == n, &if n == 0 { "Like this screen".into() } else { format!("{n} %") }) {
                    r.scale = n;
                    s.scale = scale(ui.ctx(), n);
                    let (w, h) = if r.dynamic_resolution || r.width == 0 { (now.0 as u16, now.1 as u16) } else { (r.width, r.height) };
                    s.resize(w, h);
                    kept = true;
                }
            }
        });
        ui.menu_button(format!("{}   Quality and speed", icon::GAUGE), |ui| {
            ui.set_width(250.0);
            for (speed, name) in SPEEDS { if choose(ui, r.speed == speed, name) { (r.speed, kept, again) = (speed, true, true) } }
            ui.separator();
            for (n, name) in COLORS { if choose(ui, r.colors == n, name) { (r.colors, kept, again) = (n, true, true) } }
            heading(ui, "Changing this connects again. Programs on the server keep running.");
        });
        ui.separator();
        if kept { self.keep_display() }
        if again { self.out.push(Request::Reconnect) }
    }

    fn picture(&mut self, ui: &mut Ui) {
        heading(ui, "Picture");
        let s = &mut self.c.screen;
        let before = s.clone();
        for (fit, name) in FITS { if choose(ui, s.fit == fit, name) { s.fit = fit } }
        ui.menu_button(format!("{}   {}", if s.fit == Fit::Zoom { icon::RADIO_BUTTON } else { icon::CIRCLE }, if s.fit == Fit::Zoom { format!("Zoom, {} %", s.zoom) } else { "Zoom".into() }), |ui| {
            ui.set_width(170.0);
            for n in [50, 75, 100, 125, 150, 200, 300] { if choose(ui, s.fit == Fit::Zoom && s.zoom == n, &if n == 100 { "100 %, exact pixels".into() } else { format!("{n} %") }) { (s.fit, s.zoom) = (Fit::Zoom, n) } }
            heading(ui, "A picture larger than the window follows the mouse.");
        });
        let changed = *s != before;
        ui.separator();
        if changed { self.keep_display() }
    }

    fn letters(&mut self, ui: &mut Ui, look: &Look) {
        heading(ui, "Terminal");
        let mut zoom = None;
        ui.horizontal(|ui| {
            ui.label(format!("{}   Text size", icon::TEXT_AA));
            if theme::icon_button(ui, icon::MINUS, "Smaller (Ctrl+-)").clicked() { zoom = Some(Zoom::Step(-1)) }
            ui.monospace(format!("{:>2}", if self.c.terminal.font_size > 0 { self.c.terminal.font_size } else { look.font as u32 }));
            if theme::icon_button(ui, icon::PLUS, "Larger (Ctrl++)").clicked() { zoom = Some(Zoom::Step(1)) }
            if self.c.terminal.font_size > 0 && theme::icon_button(ui, icon::ARROW_COUNTER_CLOCKWISE, "As in the settings (Ctrl+0)").clicked() { zoom = Some(Zoom::Reset) }
        });
        if let Some(z) = zoom { self.zoom(z, look) }
        let before = self.c.terminal.clone();
        let t = &mut self.c.terminal;
        ui.menu_button(format!("{}   Font", icon::TEXT_T), |ui| {
            ui.set_width(240.0);
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                if choose(ui, t.font.is_empty(), "As in the settings") { t.font.clear() }
                match fonts::lists(ui.ctx()) { Some(l) => for n in &l.mono { if choose(ui, t.font == *n, n) { t.font.clone_from(n) } }, None => { ui.spinner(); } }
            });
        });
        ui.menu_button(format!("{}   Colours", icon::PALETTE), |ui| {
            ui.set_width(200.0);
            if choose(ui, t.scheme.is_empty(), "As in the settings") { t.scheme.clear() }
            for s in &SCHEMES { if choose(ui, t.scheme == s.name, s.name) { t.scheme = s.name.into() } }
        });
        if !matches!(self.session, Some(Session::Router(..))) {
            ui.menu_button(format!("{}   Text encoding", icon::TRANSLATE), |ui| {
                ui.set_width(270.0);
                for (id, name) in rustgate_proto::terminal::ENCODINGS { if choose(ui, t.encoding == id, name) { t.encoding = id.into() } }
            });
        }
        if before != self.c.terminal {
            let encoding = self.c.terminal.encoding.clone();
            if before.encoding != encoding && let Some((s, _)) = self.terminal() { s.set_encoding(&encoding) }
            self.keep_display();
        }
        ui.separator();
    }

    pub(super) fn tools_menu(&mut self, ui: &mut Ui, look: &Look, narrow: bool) {
        button(ui, narrow, icon::WRENCH, "Tools", "Everything else you can do with this session", |ui| {
            if matches!(self.session, Some(Session::Rdp(..) | Session::Vnc(..))) { self.screen_tools(ui) }
            else if self.terminal().is_some() { self.terminal_tools(ui) }
            if let Some(Session::Router(..)) = &self.session { if item(ui, icon::ARROW_SQUARE_OUT, "Open in WinBox") { self.out.push(Request::Winbox) } ui.separator(); }
            if let Some(Session::Ssh(x)) = &self.session && item(ui, icon::FOLDERS, if x.files_on && x.terminal_on { "Hide the files" } else { "Show the files" }) { self.toggle_files(look) }
            heading(ui, "Connection");
            if item(ui, icon::COPY_SIMPLE, "Duplicate") { self.out.push(Request::Duplicate) }
            if item(ui, icon::ARROW_CLOCKWISE, "Reconnect") { self.out.push(Request::Reconnect) }
            if item(ui, icon::COPY, "Copy address") { ui.ctx().copy_text(self.c.address()); self.say("Address copied") }
            if item(ui, icon::PULSE, "Ping, route and open ports…") { self.out.push(Request::Check) }
            if item(ui, icon::PENCIL_SIMPLE, "Edit connection…") { self.out.push(Request::Edit) }
        });
    }

    fn say(&mut self, text: impl Into<String>) { self.out.push(Request::Say(false, text.into())) }

    fn screen_tools(&mut self, ui: &mut Ui) {
        let screen = match &self.session { Some(Session::Rdp(s, ..)) => s.screen.clone(), Some(Session::Vnc(s, _)) => s.screen.clone(), _ => return };
        if item(ui, icon::CAMERA, "Copy a picture of the screen") { ScreenView::copy_picture(ui.ctx(), &screen); self.say("Picture copied") }
        if item(ui, icon::FLOPPY_DISK, "Save a picture of the screen…") && let Some(p) = target(self.c.display_name(), "png", &self.downloads_dir) {
            match ScreenView::save_picture(&p, &screen) { Ok(()) => self.say(format!("Saved as {}", p.display())), Err(e) => self.out.push(Request::Say(true, format!("The picture was not saved: {e}"))) }
        }
        let view_only = self.view_only();
        if !view_only && item(ui, icon::KEYBOARD, "Type the copied text") {
            // For sign-in screens and programs that do not let anything be pasted.
            match arboard::Clipboard::new().and_then(|mut c| c.get_text()) { Ok(t) if t.chars().count() <= 5000 => self.type_text(&t, false), Ok(_) => self.out.push(Request::Say(true, "This text is too long to type".into())), Err(_) => self.out.push(Request::Say(true, "There is no text to type".into())) }
        }
        if check(ui, view_only, "Only watch, send no keys or clicks") { self.set_view_only(!view_only) }
        if let Some(Session::Rdp(s, ..)) = &mut self.session && !view_only {
            if s.offers.is_some() && crate::files::supported() && item(ui, icon::PAPER_PLANE_TILT, "Send files to this desktop…") { self.choosing = Some(crate::files::Dialog::open(ui.ctx(), crate::files::Ask::Files(&[]))) }
            ui.menu_button(format!("{}   Open on the server", icon::APP_WINDOW), |ui| {
                ui.set_width(200.0);
                for (glyph, name, keys) in OPEN { if item(ui, glyph, name) { combo(s, keys) } }
            });
        }
        ui.separator();
    }

    fn terminal_tools(&mut self, ui: &mut Ui) {
        let (ssh, dir, name) = (self.c.protocol.is_ssh(), self.downloads_dir.clone(), self.c.display_name().to_owned());
        let mut said = vec![];
        let Some((s, v)) = self.terminal() else { return };
        if item(ui, icon::PENCIL_SIMPLE, "Edit what I am typing…") { v.compose(s) }
        if v.files && item(ui, icon::FILE_TEXT, "Edit a file…") { v.open = Some(String::new()) }
        if item(ui, icon::MAGNIFYING_GLASS, "Find…") { v.search() }
        if item(ui, icon::COPY, "Copy everything") { ui.ctx().copy_text(crate::term::all_text(s)); said.push((false, "Copied".to_owned())) }
        if item(ui, icon::FLOPPY_DISK, "Save everything…") && let Some(p) = target(&name, "txt", &dir) {
            said.push(match std::fs::write(&p, crate::term::all_text(s)) { Ok(()) => (false, format!("Saved as {}", p.display())), Err(e) => (true, format!("The text was not saved: {e}")) });
        }
        let on = s.terminal.lock().expect("lock").is_recording();
        if item(ui, if on { icon::STOP_CIRCLE } else { icon::RECORD }, if on { "Stop recording" } else { "Record to a file…" }) {
            if on { s.terminal.lock().expect("lock").record(None); said.push((false, "Recording saved".into())) }
            else if let Some(p) = target(&name, "log", &dir) {
                match std::fs::File::create(&p) { Ok(f) => { s.terminal.lock().expect("lock").record(Some(f)); said.push((false, format!("Recording to {}", p.display()))) } Err(e) => said.push((true, format!("Cannot record: {e}"))) }
            }
        }
        ui.separator();
        if item(ui, icon::BROOM, "Clear") { v.clear(s) }
        if item(ui, icon::ARROW_COUNTER_CLOCKWISE, "Reset a garbled terminal") { v.reset(s) }
        if ssh {
            ui.menu_button(format!("{}   Look at the server", icon::GAUGE), |ui| {
                ui.set_width(250.0);
                for (name, command) in COMMANDS { if item(ui, icon::CARET_RIGHT, name) { s.send(format!("{command}\r")); v.focus() } }
                heading(ui, "Types the command into the terminal.");
            });
        }
        ui.separator();
        self.out.extend(said.into_iter().map(|(bad, t)| Request::Say(bad, t)));
    }

    pub(super) fn view_only(&self) -> bool { match &self.session { Some(Session::Rdp(_, v, _) | Session::Vnc(_, v)) => v.view_only, _ => false } }

    fn set_view_only(&mut self, on: bool) { if let Some(Session::Rdp(_, v, _) | Session::Vnc(_, v)) = &mut self.session { v.view_only = on } }
}

/// Where to save something, with the time in its name.
fn target(name: &str, ending: &str, dir: &str) -> Option<PathBuf> {
    let name = format!("{} {}.{ending}", rustgate_proto::files::list::local_name(name), theme::date(theme::now() as i64, "%Y-%m-%d %H-%M-%S"));
    crate::files::target(&name, dir)
}

/// Windows' own scaling of the remote desktop. `0` takes that of the screen the window is on.
pub fn scale(ctx: &egui::Context, wanted: u32) -> u32 {
    if wanted > 0 { return wanted.clamp(100, 500) }
    ((ctx.native_pixels_per_point().unwrap_or(1.0) * 4.0).round() as u32 * 25).clamp(100, 300)
}

pub const SPEEDS: [(Speed, &str); 4] = [(Speed::Auto, "Automatic"), (Speed::Best, "Best look"), (Speed::Balanced, "Balanced"), (Speed::Fast, "Fastest, for slow connections")];
pub const COLORS: [(u32, &str); 2] = [(32, "All colours (32 bit)"), (16, "Fewer colours (16 bit)")];
pub const FITS: [(Fit, &str); 3] = [(Fit::Fit, "Shrink to fit"), (Fit::Fill, "Fill the window"), (Fit::Stretch, "Stretch")];
