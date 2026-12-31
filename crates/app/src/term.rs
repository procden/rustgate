//! Terminal widget.

use std::collections::BTreeSet;

use alacritty_terminal::{
    grid::{Dimensions as _, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{Term, TermMode, cell::Flags},
    vte::ansi::{Color, CursorShape, NamedColor},
};
use egui::{Align2, Color32, Event, FontId, Key, Pos2, Rect, Sense, Ui, Vec2, vec2};
use rustgate_core::model::{Cursor, TerminalSettings};
use rustgate_proto::terminal::{Replies, Shell, Size};

use crate::{picture::Picture, bidi::{self, Order}, compose::{self, Compose, Done, Prompt}, fonts, keys, scrollbar::{self, Bar, Marks, Range, Went}, sidebar::item, theme::{self, icon}};

/// Background, text, and the sixteen colours programs choose from.
pub struct Scheme { pub name: &'static str, pub bg: u32, pub fg: u32, select: u32, base: [u32; 16] }

pub const SCHEMES: [Scheme; 7] = [
    Scheme { name: "RustGate", bg: 0x121417, fg: 0xD8DBE0, select: 0x3A4D66, base: [0x2A2E35, 0xE0565B, 0x5BB974, 0xD9A441, 0x5A96E8, 0xB57EDC, 0x46B5B0, 0xC8CCD4, 0x6B7280, 0xF27B7F, 0x7FD694, 0xF0C36A, 0x82B1F5, 0xCDA0EE, 0x6FD3CE, 0xF2F4F7] },
    Scheme { name: "Dracula", bg: 0x282A36, fg: 0xF8F8F2, select: 0x44475A, base: [0x21222C, 0xFF5555, 0x50FA7B, 0xF1FA8C, 0xBD93F9, 0xFF79C6, 0x8BE9FD, 0xF8F8F2, 0x6272A4, 0xFF6E6E, 0x69FF94, 0xFFFFA5, 0xD6ACFF, 0xFF92DF, 0xA4FFFF, 0xFFFFFF] },
    Scheme { name: "Nord", bg: 0x2E3440, fg: 0xD8DEE9, select: 0x4C566A, base: [0x3B4252, 0xBF616A, 0xA3BE8C, 0xEBCB8B, 0x81A1C1, 0xB48EAD, 0x88C0D0, 0xE5E9F0, 0x616E88, 0xBF616A, 0xA3BE8C, 0xEBCB8B, 0x81A1C1, 0xB48EAD, 0x8FBCBB, 0xECEFF4] },
    Scheme { name: "Gruvbox", bg: 0x282828, fg: 0xEBDBB2, select: 0x504945, base: [0x282828, 0xCC241D, 0x98971A, 0xD79921, 0x458588, 0xB16286, 0x689D6A, 0xA89984, 0x928374, 0xFB4934, 0xB8BB26, 0xFABD2F, 0x83A598, 0xD3869B, 0x8EC07C, 0xEBDBB2] },
    Scheme { name: "Solarized dark", bg: 0x002B36, fg: 0x93A1A1, select: 0x0F4B5A, base: [0x073642, 0xDC322F, 0x859900, 0xB58900, 0x268BD2, 0xD33682, 0x2AA198, 0xEEE8D5, 0x586E75, 0xCB4B16, 0x859900, 0xB58900, 0x6C71C4, 0xD33682, 0x93A1A1, 0xFDF6E3] },
    Scheme { name: "Solarized light", bg: 0xFDF6E3, fg: 0x586E75, select: 0xDDD6C1, base: [0x073642, 0xDC322F, 0x859900, 0xB58900, 0x268BD2, 0xD33682, 0x2AA198, 0xA8A28F, 0x586E75, 0xCB4B16, 0x6A7A00, 0x946F00, 0x6C71C4, 0xD33682, 0x1F8078, 0x002B36] },
    Scheme { name: "Paper", bg: 0xFAFAFA, fg: 0x2B303B, select: 0xC8D9F2, base: [0x2B303B, 0xC4312B, 0x2B7F3E, 0x966A00, 0x2A62C4, 0x8A3FB5, 0x0F7C80, 0x9AA2AF, 0x5B6472, 0xD6423B, 0x349049, 0xA87A0A, 0x3B76DB, 0x9C52C7, 0x178C90, 0x1A1D23] },
];

impl Scheme { pub fn color(&self, i: usize) -> u32 { self.base[i] } }

/// Unknown names, as from a newer version, give the first scheme.
pub fn scheme(name: &str) -> &'static Scheme { SCHEMES.iter().find(|s| s.name == name).unwrap_or(&SCHEMES[0]) }

pub fn rgb(v: u32) -> Color32 { Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8) }

fn color(s: &Scheme, c: Color, default: Color32) -> Color32 {
    match c {
        Color::Spec(c) => Color32::from_rgb(c.r, c.g, c.b),
        Color::Indexed(i) => indexed(s, i),
        Color::Named(n) => match n as usize {
            i @ 0..16 => rgb(s.base[i]),
            _ if n == NamedColor::Background => rgb(s.bg),
            _ if n == NamedColor::Foreground || n == NamedColor::BrightForeground => rgb(s.fg),
            _ => default,
        },
    }
}

fn indexed(s: &Scheme, i: u8) -> Color32 {
    let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
    match i {
        0..16 => rgb(s.base[usize::from(i)]),
        16..232 => { let i = i - 16; Color32::from_rgb(level(i / 36), level(i / 6 % 6), level(i % 6)) }
        _ => Color32::from_gray(8 + 10 * (i - 232)),
    }
}

/// Text being looked for, and where it is.
#[derive(Default)]
struct Find { text: String, hits: Vec<Vec<Point>>, at: usize, focus: bool, seen: Option<(u64, String)>, jump: bool }

impl Find {
    /// Looks again if the text or the terminal changed.
    fn update(&mut self, s: &Shell) {
        let t = s.terminal.lock().expect("lock");
        if self.seen.as_ref().is_some_and(|(n, text)| *n == t.changes && *text == self.text) { return }
        let typed = self.seen.as_ref().is_none_or(|(_, text)| *text != self.text);
        self.seen = Some((t.changes, self.text.clone()));
        self.hits = find(&t.lines(), &self.text);
        // The newest match is the closest one above the prompt.
        if typed { (self.at, self.jump) = (self.hits.len().saturating_sub(1), true) }
        self.at = self.at.min(self.hits.len().saturating_sub(1));
    }

    fn step(&mut self, back: bool) {
        let n = self.hits.len();
        if n > 0 { (self.at, self.jump) = ((self.at + if back { n - 1 } else { 1 }) % n, true) }
    }
}

fn find(lines: &[Vec<(char, Point)>], text: &str) -> Vec<Vec<Point>> {
    // Compared letter by letter, so that places stay right even if a letter's lower case is longer.
    // Arabic keyboards type other forms of two Persian letters.
    let lower = |c: char| match c { 'ي' | 'ى' => 'ی', 'ك' => 'ک', c => c.to_lowercase().next().unwrap_or(c) };
    // Marks and joiners have no cell of their own.
    let want: Vec<char> = text.chars().filter(|c| !matches!(c, '\u{64B}'..='\u{65F}' | '\u{670}' | '\u{200B}'..='\u{200F}')).map(lower).collect();
    if want.is_empty() { return vec![] }
    let mut out = vec![];
    for l in lines {
        let mut i = 0;
        while i + want.len() <= l.len() {
            if l[i..i + want.len()].iter().zip(&want).all(|((c, _), w)| lower(*c) == *w) { out.push(l[i..i + want.len()].iter().map(|p| p.1).collect()); i += want.len() } else { i += 1 }
        }
    }
    out
}

/// A change of the text size.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Zoom { Step(i32), Reset }

pub struct TermView {
    /// What Ctrl with the wheel, plus, minus or zero asked for.
    pub zoom: Option<Zoom>,
    pinch: f32,
    size: Size,
    wheel: f32,
    button: Option<u8>,
    find: Option<Find>,
    /// Text waiting for a yes, because it has several lines.
    paste: Option<String>,
    pub picture: Picture,
    options: Option<TerminalSettings>,
    focus: bool,
    had_focus: bool,
    /// Show right-to-left text in reading order, and begin it at the right edge.
    rtl: bool,
    align: bool,
    /// The mouse button is down and selects text.
    selecting: bool,
    /// And has been moved since.
    moved: bool,
    /// When and where the button went down last, and how often in a row.
    click: (f64, Pos2, u8),
    /// Rows that are still to be scrolled while the mouse is above or below the text.
    pull: f32,
    /// Where a program last heard of the mouse.
    told: Point,
    /// Until when to say that Shift selects text.
    hint: f64,
    bar: Bar,
    /// The button that leads to the newest line, while it is there.
    down: Rect,
    /// What stood before the cursor when the user began to type.
    prompt: Option<Prompt>,
    compose: Option<Compose>,
    /// Files of this server can be opened in the editor, and one that shall be. It is empty if the user has yet to choose.
    pub files: bool,
    pub open: Option<String>,
}

impl TermView {
    pub fn new() -> Self {
        Self { zoom: None, pinch: 0.0, size: Size { cols: 80, rows: 24 }, wheel: 0.0, button: None, find: None, paste: None, picture: Picture::default(), options: None, focus: true, had_focus: false, rtl: true, align: false, selecting: false, moved: false, click: (0.0, Pos2::ZERO, 0), pull: 0.0, told: Point::default(), hint: 0.0, bar: Bar::default(), down: Rect::NOTHING, prompt: None, compose: None, files: false, open: None }
    }

    /// Opens a text editor for what is typed and not sent yet.
    pub fn compose(&mut self, s: &Shell) {
        match &mut self.compose { Some(c) => c.focus(), None => self.compose = Some(Compose::new(s, self.prompt.as_ref())) }
    }

    /// The folder that the prompt names.
    pub fn folder(&self, s: &Shell) -> Option<String> { compose::folder(&compose::line(&s.terminal.lock().expect("lock").term)) }

    /// Remembers where the typed text begins. Enter ends it.
    fn typing(&mut self, t: &Term<Replies>, bytes: &[u8]) {
        if matches!(bytes, [b'\r' | b'\n' | 3 | 4]) { self.prompt = None } else if self.prompt.is_none() { self.prompt = Some(compose::prompt(t)) }
    }

    /// Opens the search bar, or goes back to it.
    pub fn search(&mut self) { self.find.get_or_insert_default().focus = true }

    pub fn focus(&mut self) { self.focus = true }

    pub fn ui(&mut self, ui: &mut Ui, s: &Shell, o: &TerminalSettings, font_size: f32) {
        if self.options.as_ref() != Some(o) {
            let shape = match o.cursor { Cursor::Block => CursorShape::Block, Cursor::Bar => CursorShape::Beam, Cursor::Underline => CursorShape::Underline };
            s.terminal.lock().expect("lock").configure(o.scrollback.clamp(100, 200_000) as usize, shape);
            self.options = Some(o.clone());
        }
        (self.rtl, self.align) = (o.rtl, o.rtl_align);
        let colors = scheme(&o.scheme);
        if self.find.is_some() { self.find_bar(ui, s) }
        let font = FontId::new(font_size, fonts::family(ui.ctx(), &o.font, false));
        let cell = ui.ctx().fonts_mut(|f| vec2(f.glyph_width(&font, 'M'), f.row_height(&font)));
        let (all, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        // The bar always has its place, or lines would break anew when it comes and goes.
        let (rect, side) = all.split_left_right_at_x((all.right() - scrollbar::WIDTH).max(all.left()));
        let response = ui.interact(rect, ui.scope_id().with("text"), Sense::click_and_drag());
        let origin = rect.min + vec2(6.0, 4.0);
        let inner = (rect.size() - vec2(8.0, 8.0)).max(cell);
        let size = Size { cols: ((inner.x / cell.x) as usize).clamp(2, 1000), rows: ((inner.y / cell.y) as usize).clamp(1, 500) };
        if size != self.size {
            self.size = size;
            s.resize(size);
        }
        if response.is_pointer_button_down_on() || std::mem::take(&mut self.focus) || self.compose.is_none() && theme::is_front(ui.ctx()) && ui.memory(|m| m.focused().is_none() && m.top_modal_layer().is_none()) {
            response.request_focus();
        }
        let focused = response.has_focus();
        if focused {
            theme::set_typing(ui.ctx());
            ui.memory_mut(|m| m.set_focus_lock_filter(response.id, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true }));
            self.keyboard(ui, s, o);
        }
        self.had_focus = focused;
        self.mouse(ui, s, o, &response, origin, cell);
        self.menu(s, o, &response);
        if !self.selecting { s.terminal.lock().expect("lock").release() }
        self.paint(ui, s, colors, rect, origin, cell, &font, &o.rtl_font, focused);
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        self.scroll(ui, s, colors, rect, side);
        self.paste_dialog(ui, s);
        if self.picture.ui(ui.ctx()) { self.focus = true }
        if let Some(c) = &mut self.compose && let Some(done) = c.ui(ui, all, font_size.clamp(13.0, 22.0), s, self.prompt.as_ref()) {
            if let Done::Send(bytes, run) = done {
                // What is put back begins where the old text did.
                if self.prompt.is_none() && !run { self.prompt = Some(compose::prompt(&s.terminal.lock().expect("lock").term)) }
                if run { self.prompt = None }
                Self::send(s, bytes);
            }
            (self.compose, self.focus) = (None, true);
            ui.ctx().request_repaint();
        }
    }

    /// The bar beside the text, and the way back to the newest line.
    fn scroll(&mut self, ui: &mut Ui, s: &Shell, colors: &Scheme, text: Rect, side: Rect) {
        let (back, front) = (rgb(colors.bg), rgb(colors.fg));
        ui.painter().rect_filled(side, 0.0, back);
        self.down = Rect::NOTHING;
        let range = {
            let t = s.terminal.lock().expect("lock");
            let g = t.term.grid();
            Range { history: g.history_size(), rows: g.screen_lines(), back: g.display_offset() }
        };
        // Programs that fill the screen keep no history, so there is nothing to scroll.
        if range.history == 0 { return }
        let marks = self.find.as_ref().map(|f| Marks { rows: f.hits.iter().filter_map(|h| usize::try_from(h.first()?.line.0 + range.history as i32).ok()).collect(), current: f.at }).unwrap_or_default();
        let mut to = match self.bar.ui(ui, side, range, &marks, &scrollbar::Look { back, front }) {
            Some(Went::To(n)) => Some(n),
            Some(Went::Match(i)) => { if let Some(f) = &mut self.find { (f.at, f.jump) = (i, true) } ui.ctx().request_repaint(); None }
            None => None,
        };
        if ui.rect_contains_pointer(side) {
            self.wheel += ui.input(|i| i.smooth_scroll_delta().y) / 16.0;
            let lines = self.wheel.trunc();
            self.wheel -= lines;
            if lines != 0.0 { to = Some((range.back as f32 + lines).clamp(0.0, range.history as f32) as usize) }
        }
        if range.back > 0 {
            let font = FontId::proportional(12.5);
            let g = ui.painter().layout_no_wrap(format!("{}  {} below", icon::ARROW_DOWN, theme::count(range.back, "line", "lines")), font, front);
            self.down = Rect::from_min_size(text.right_bottom() - g.size() - vec2(26.0, 20.0), g.size() + vec2(20.0, 10.0));
            let r = ui.interact(self.down, ui.scope_id().with("newest"), Sense::click()).on_hover_text("Go to the newest line").on_hover_cursor(egui::CursorIcon::PointingHand);
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Go to the newest line"));
            let p = ui.painter();
            p.rect(self.down, 8.0, rgb(colors.select), egui::Stroke::new(1.0, front.gamma_multiply(if r.hovered() { 0.6 } else { 0.2 })), egui::StrokeKind::Inside);
            p.galley(self.down.min + vec2(10.0, 5.0), g, front);
            if r.clicked() { (to, self.focus) = (Some(0), true) }
        }
        if let Some(n) = to {
            s.terminal.lock().expect("lock").term.scroll_display(Scroll::Delta(n as i32 - range.back as i32));
            ui.ctx().request_repaint();
        }
    }

    fn find_bar(&mut self, ui: &mut Ui, s: &Shell) {
        let Some(f) = &mut self.find else { return };
        let mut close = false;
        egui::Panel::top(ui.scope_id().with("find")).show(ui, |ui| ui.horizontal(|ui| {
            ui.label(icon::MAGNIFYING_GLASS);
            let r = ui.add(egui::TextEdit::singleline(&mut f.text).hint_text("Find in this terminal").desired_width(260.0));
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Find in this terminal"));
            if std::mem::take(&mut f.focus) { r.request_focus() }
            f.update(s);
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) { f.step(!ui.input(|i| i.modifiers.shift)); r.request_focus() }
            close = (r.has_focus() || r.lost_focus()) && ui.input(|i| i.key_pressed(Key::Escape));
            if theme::icon_button(ui, icon::CARET_UP, "Older match (Enter)").clicked() { f.step(true) }
            if theme::icon_button(ui, icon::CARET_DOWN, "Newer match (Shift+Enter)").clicked() { f.step(false) }
            if f.hits.is_empty() { if !f.text.is_empty() { ui.colored_label(theme::warn(ui), "Not found"); } } else { ui.weak(format!("{} of {}", f.at + 1, f.hits.len())); }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| close |= theme::icon_button(ui, icon::X, "Close (Esc)").clicked());
        }));
        if std::mem::take(&mut f.jump) && let Some(p) = f.hits.get(f.at).and_then(|h| h.first()) {
            let mut t = s.terminal.lock().expect("lock");
            let (offset, rows) = (t.term.grid().display_offset() as i32, t.term.screen_lines() as i32);
            if !(0..rows).contains(&(p.line.0 + offset)) { t.term.scroll_display(Scroll::Delta(rows / 2 - p.line.0 - offset)) }
        }
        if close { (self.find, self.focus) = (None, true) }
    }

    pub fn clear(&mut self, s: &Shell) {
        s.terminal.lock().expect("lock").term.grid_mut().clear_history();
        self.focus = true;
        // Asks the shell to draw its prompt again on an empty screen.
        Self::send(s, vec![0x0C]);
    }

    /// Puts a terminal in order again that shows line noise, as after a binary file.
    pub fn reset(&mut self, s: &Shell) {
        s.terminal.lock().expect("lock").say("\x1bc");
        self.options = None;
        self.focus = true;
        Self::send(s, vec![0x0C]);
    }

    fn send(s: &Shell, bytes: Vec<u8>) {
        let mut t = s.terminal.lock().expect("lock");
        t.term.selection = None;
        t.term.scroll_display(Scroll::Bottom);
        drop(t);
        s.send(bytes);
    }

    fn insert(s: &Shell, text: &str) {
        let bracketed = s.terminal.lock().expect("lock").term.mode().contains(TermMode::BRACKETED_PASTE);
        Self::send(s, keys::paste(text, bracketed));
    }

    /// Types where a file is, for a program that reads it.
    pub fn insert_path(&mut self, s: &Shell, path: &str) {
        let plain = path.chars().all(|c| c.is_alphanumeric() || "/._-".contains(c));
        let text = if plain { format!("{path} ") } else { format!("'{}' ", path.replace('\'', r"'\''")) };
        self.typing(&s.terminal.lock().expect("lock").term, text.as_bytes());
        Self::insert(s, &text);
        self.focus = true;
    }

    fn paste_dialog(&mut self, ui: &Ui, s: &Shell) {
        let Some(text) = &self.paste else { return };
        let (mut yes, mut no) = (false, false);
        let modal = theme::modal(ui.ctx(), "paste").show(ui.ctx(), |ui| {
            ui.set_width(480.0);
            ui.heading(format!("Paste {} lines?", text.trim_end().lines().count()));
            ui.label("Each line may run as a command right away.");
            egui::Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(6).inner_margin(8).show(ui, |ui| egui::ScrollArea::both().max_height(200.0).show(ui, |ui| {
                ui.add(egui::Label::new(egui::RichText::new(text.chars().take(4000).collect::<String>()).monospace()).extend());
            }));
            ui.horizontal(|ui| {
                let r = ui.add(theme::primary("Paste"));
                no = ui.button("Cancel").clicked();
                if ui.memory(|m| m.focused().is_none()) { r.request_focus() }
                yes = r.clicked();
            });
        });
        if yes { let text = text.clone(); self.typing(&s.terminal.lock().expect("lock").term, text.as_bytes()); Self::insert(s, &text) }
        if yes || no || modal.should_close() { (self.paste, self.focus) = (None, true) }
    }

    fn menu(&mut self, s: &Shell, o: &TerminalSettings, r: &egui::Response) {
        if o.right_click_paste || self.reports(s, o, false) { return }
        r.context_menu(|ui| {
            ui.set_width(200.0);
            let selected = s.terminal.lock().expect("lock").term.selection_to_string().filter(|t| !t.is_empty());
            ui.add_enabled_ui(selected.is_some(), |ui| if item(ui, icon::COPY, "Copy") && let Some(t) = &selected { ui.ctx().copy_text(t.clone()) });
            if item(ui, icon::CLIPBOARD_TEXT, "Paste") {
                self.focus = true;
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            }
            if item(ui, icon::SELECTION_ALL, "Select all") {
                let mut t = s.terminal.lock().expect("lock");
                let (top, bottom, last) = (t.term.topmost_line(), t.term.bottommost_line(), t.term.last_column());
                let mut sel = Selection::new(SelectionType::Simple, Point::new(top, Column(0)), Side::Left);
                sel.update(Point::new(bottom, last), Side::Right);
                t.term.selection = Some(sel);
            }
            if item(ui, icon::MAGNIFYING_GLASS, "Find…") { self.search() }
            ui.separator();
            if item(ui, icon::PENCIL_SIMPLE, "Edit what I am typing…") { self.compose(s) }
            if self.files {
                // Whoever selected a name probably means that file.
                let name = selected.as_deref().map(str::trim).filter(|t| t.len() < 300 && !t.contains(['\n', '\r'])).map(|t| t.trim_matches(['\'', '"', ',', ';', ':', '(', ')']).to_owned()).filter(|t| !t.is_empty());
                let label = name.as_ref().map_or("Edit a file…".into(), |n| format!("Edit {}", n.chars().take(22).collect::<String>()));
                if item(ui, icon::FILE_TEXT, &label) { self.open = Some(name.unwrap_or_default()) }
            }
            ui.separator();
            if item(ui, icon::BROOM, "Clear") { self.clear(s) }
            if cfg!(windows) && item(ui, icon::FLOPPY_DISK, "Save output…") {
                let text = all_text(s);
                if let Some(p) = crate::files::target("terminal.txt", "") && let Err(e) = std::fs::write(&p, text) { log(s, &format!("Could not save: {e}")) }
            }
        });
    }

    fn keyboard(&mut self, ui: &Ui, s: &Shell, o: &TerminalSettings) {
        let (events, modifiers) = ui.input(|i| (i.events.clone(), i.modifiers));
        for e in events {
            if !self.had_focus && theme::brings_focus(&e) { continue }
            let mut t = s.terminal.lock().expect("lock");
            let mode = *t.term.mode();
            let bytes = match e {
                // Ctrl+C copies when text is selected and interrupts otherwise, like Windows Terminal.
                Event::Copy => match t.term.selection_to_string().filter(|t| !t.is_empty()) {
                    Some(text) => {
                        ui.ctx().copy_text(text);
                        t.term.selection = None;
                        continue;
                    }
                    None if modifiers.shift => continue,
                    None => vec![3],
                },
                Event::Cut => vec![0x18],
                // Only where it can be put on the server.
                Event::PasteImage(p) if self.files => { self.picture.pasted(p); continue }
                Event::Paste(text) => {
                    if o.warn_multiline_paste && text.trim_end().contains(['\n', '\r']) { self.paste = Some(text); continue }
                    keys::paste(&text, mode.contains(TermMode::BRACKETED_PASTE))
                }
                Event::Text(text) if !modifiers.alt || modifiers.ctrl => text.into_bytes(),
                Event::Key { key, pressed: true, modifiers: m, .. } => {
                    if m.ctrl && !m.alt && let Some(z) = match key { Key::Plus | Key::Equals => Some(Zoom::Step(1)), Key::Minus if !m.shift => Some(Zoom::Step(-1)), Key::Num0 => Some(Zoom::Reset), _ => None } { self.zoom = Some(z); continue }
                    // As in the terminals of Linux and Windows. Without this, V would tell the shell to take the next key as it is.
                    if m.ctrl && m.shift && !m.alt && matches!(key, Key::C | Key::V) {
                        if key == Key::V { ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste) }
                        else if let Some(text) = t.term.selection_to_string().filter(|t| !t.is_empty()) { ui.ctx().copy_text(text) }
                        continue;
                    }
                    if m.shift && matches!(key, Key::PageUp | Key::PageDown) {
                        t.term.scroll_display(if key == Key::PageUp { Scroll::PageUp } else { Scroll::PageDown });
                        continue;
                    }
                    match keys::terminal(key, m, mode.contains(TermMode::APP_CURSOR)) { Some(b) => b, None => continue }
                }
                _ => continue,
            };
            self.typing(&t.term, &bytes);
            drop(t);
            Self::send(s, bytes);
        }
    }

    /// Whether the program on the server handles the mouse itself.
    fn reports(&self, s: &Shell, o: &TerminalSettings, shift: bool) -> bool {
        let mode = *s.terminal.lock().expect("lock").term.mode();
        o.mouse && mode.intersects(TermMode::MOUSE_MODE) && mode.contains(TermMode::SGR_MOUSE) && !shift
    }

    /// The cell shown at a place, and which half of it. Places outside belong to the closest cell.
    fn cell_at(&self, t: &Term<Replies>, rel: Vec2) -> (Point, Side) {
        let row = (rel.y.max(0.0) as usize).min(self.size.rows - 1);
        let (cell, end) = match orders(t, self.align).get(row) {
            Some(Some(o)) if self.rtl => o.pointed(rel.x),
            _ => { let column = (rel.x.max(0.0) as usize).min(self.size.cols - 1); (column, rel.x - column as f32 >= 0.5) }
        };
        (Point::new(Line(row as i32 - t.grid().display_offset() as i32), Column(cell)), if end { Side::Right } else { Side::Left })
    }

    fn mouse(&mut self, ui: &Ui, s: &Shell, o: &TerminalSettings, r: &egui::Response, origin: Pos2, cell: Vec2) {
        // Two clicks can come within one frame.
        let presses = ui.input(|i| i.events.iter().filter(|e| matches!(e, Event::PointerButton { button: egui::PointerButton::Primary, pressed: true, .. })).count());
        let (held, now, dt, modifiers) = ui.input(|i| ( i.pointer.primary_down(), i.time, i.stable_dt.min(0.1), i.modifiers));
        let Some(pos) = ui.input(|i| i.pointer.interact_pos()).filter(|_| self.selecting || r.contains_pointer() || r.is_pointer_button_down_on() || self.button.is_some()) else {
            // The mouse left the window, or the button was released elsewhere.
            if !held { self.selecting = false }
            return;
        };
        // This press is for the button on top of the text.
        if self.down.contains(pos) && !self.selecting && self.button.is_none() { return }
        let report = self.reports(s, o, modifiers.shift) && !self.selecting;
        let mut t = s.terminal.lock().expect("lock");
        let rel = (pos - origin) / cell;
        let mode = *t.term.mode();
        let mut out = String::new();

        if r.hovered() {
            self.pinch += ui.input(|i| i.zoom_delta()).ln() * 8.0;
            if self.pinch.abs() >= 1.0 { self.zoom = Some(Zoom::Step(self.pinch.signum() as i32)); self.pinch = 0.0 }
            self.wheel += ui.input(|i| i.smooth_scroll_delta().y) / cell.y;
            let lines = self.wheel.trunc();
            self.wheel -= lines;
            if lines != 0.0 {
                if report {
                    let p = self.cell_at(&t.term, rel).0;
                    for _ in 0..lines.abs() as usize { out += &sgr(&t.term, p, if lines > 0.0 { 64 } else { 65 }, true) }
                } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
                    for _ in 0..lines.abs() as usize { out += if lines > 0.0 { "\x1bOA" } else { "\x1bOB" } }
                } else {
                    t.term.scroll_display(Scroll::Delta(lines as i32));
                }
            }
        }

        if report {
            let down = ui.input(|i| [i.pointer.primary_down(), i.pointer.middle_down(), i.pointer.secondary_down()]).iter().position(|d| *d).map(|b| b as u8);
            let p = if down.is_some() || self.button.is_some() { self.cell_at(&t.term, rel).0 } else { self.told };
            if down != self.button && (r.hovered() || down.is_none()) {
                if let Some(b) = self.button { out += &sgr(&t.term, p, b, false) }
                if let Some(b) = down { out += &sgr(&t.term, p, b, true) }
                (self.button, self.told) = (down, p);
            } else if let Some(b) = self.button && p != self.told {
                // Programs that want to know mark text themselves. For others there is a hint.
                if mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) { out += &sgr(&t.term, p, 32 + b, true) }
                if b == 0 { self.hint = now + 4.0 }
                self.told = p;
            }
        } else {
            self.button = None;
            if presses > 0 && (r.is_pointer_button_down_on() || r.clicked() || r.contains_pointer() && !held) {
                // Handled when the button goes down, so that text is marked from the very first movement.
                let at = ui.input(|i| i.pointer.press_origin()).unwrap_or(pos);
                let (point, side) = self.cell_at(&t.term, (at - origin) / cell);
                let again = now - self.click.0 < 0.4 && at.distance(self.click.1) < 5.0;
                self.click = (now, at, (if again { self.click.2 + presses as u8 - 1 } else { presses as u8 - 1 }) % 3 + 1);
                let started = match self.click.2 {
                    2 if t.select_address(point) => true,
                    1 if modifiers.shift && !mode.intersects(TermMode::MOUSE_MODE) && t.term.selection.is_some() => { if let Some(sel) = &mut t.term.selection { sel.update(point, side) } true }
                    _ => false,
                };
                if !started {
                    let kind = match self.click.2 { 2 => SelectionType::Semantic, 3 => SelectionType::Lines, _ if modifiers.alt => SelectionType::Block, _ => SelectionType::Simple };
                    t.term.selection = Some(Selection::new(kind, point, side));
                }
                (self.selecting, self.told, self.moved) = (true, point, false);
            }
            if self.selecting {
                self.moved |= pos.distance(self.click.1) > 3.0;
                // Above or below the text it scrolls on, faster the further away the mouse is.
                let beyond = if pos.y <= r.rect.top() + 1.0 { (r.rect.top() - pos.y).max(1.0) } else if pos.y >= r.rect.bottom() - 2.0 { (r.rect.bottom() - pos.y).min(-1.0) } else { 0.0 } / cell.y;
                if held {
                    t.hold();
                    self.pull = if beyond == 0.0 { 0.0 } else { self.pull + beyond.signum() * (5.0 + beyond.abs() * 8.0).min(200.0) * dt };
                    let lines = self.pull.trunc();
                    self.pull -= lines;
                    if lines != 0.0 { t.term.scroll_display(Scroll::Delta(lines as i32)) }
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(if beyond == 0.0 { 300 } else { 16 }));
                }
                // A click with a hand that is not quite still marks nothing, and a double click has already marked what it means.
                let (point, side) = self.cell_at(&t.term, rel);
                if self.moved && let Some(sel) = &mut t.term.selection { sel.update(point, side) }
                if !held {
                    // A plain click selects nothing, but is where Shift and a click go on from.
                    self.selecting = false;
                    if o.copy_on_select && let Some(text) = t.term.selection_to_string().filter(|t| !t.trim().is_empty()) { ui.ctx().copy_text(text) }
                }
            } else if r.secondary_clicked() && o.right_click_paste {
                match t.term.selection_to_string().filter(|t| !t.is_empty()) {
                    Some(text) => { ui.ctx().copy_text(text); t.term.selection = None }
                    None => { self.focus = true; ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste) }
                }
            }
        }
        drop(t);
        if !out.is_empty() {
            s.send(out);
        }
    }

    #[expect(clippy::too_many_arguments)]
    fn paint(&self, ui: &Ui, s: &Shell, colors: &Scheme, rect: Rect, origin: Pos2, cell: Vec2, font: &FontId, rtl_font: &str, focused: bool) {
        let (back, front) = (rgb(colors.bg), rgb(colors.fg));
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 0.0, back);
        let t = s.terminal.lock().expect("lock");
        let content = t.term.renderable_content();
        let offset = content.display_offset as i32;
        let selection = content.selection;
        let cursor = content.cursor;
        let (mut found, mut current) = (BTreeSet::new(), BTreeSet::new());
        if let Some(f) = &self.find {
            let shown = -offset..self.size.rows as i32 - offset;
            for (i, h) in f.hits.iter().enumerate() { for p in h.iter().filter(|p| shown.contains(&p.line.0)) { if i == f.at { current.insert(*p) } else { found.insert(*p) }; } }
        }
        let orders = if self.rtl { orders(&t.term, self.align) } else { vec![] };
        // Letters of a font for terminals become exactly as wide as the cells.
        let family = fonts::family(ui.ctx(), rtl_font, true);
        let widths = |size: f32| ui.ctx().fonts_mut(|f| ['ا', 'س', 'م'].map(|c| f.glyph_width(&FontId::new(size, family.clone()), c)));
        let w = widths(font.size);
        let even = w[0] > 0.0 && w.iter().all(|x| (x - w[0]).abs() < 0.01);
        let rtl_font = FontId::new(if even { font.size * cell.x / w[0] } else { font.size }, family);
        let mut rows = Rows { p: &p, origin, cell, font, rtl_font: &rtl_font, even, orders: &orders, back, row: vec![], line: 0 };
        for c in content.display_iter {
            let line = c.point.line.0 + offset;
            if line != rows.line { rows.paint(); rows.line = line }
            if c.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                let ch = rows.row.last().map_or(' ', |c| c.ch);
                rows.row.push(Cell { ch, skip: true, bg: back, ..Cell::default() });
                continue;
            }
            let (mut fg, mut bg) = (color(colors, c.fg, front), color(colors, c.bg, back));
            if c.flags.contains(Flags::BOLD) && let Color::Named(n) = c.fg && (n as usize) < 8 { fg = rgb(colors.base[n as usize + 8]) }
            if c.flags.contains(Flags::DIM) { fg = fg.gamma_multiply(0.65) }
            if c.flags.contains(Flags::INVERSE) { std::mem::swap(&mut fg, &mut bg) }
            if selection.is_some_and(|s| s.contains(c.point)) { bg = rgb(colors.select) }
            if current.contains(&c.point) { (fg, bg) = (Color32::BLACK, rgb(0xF2A03D)) } else if found.contains(&c.point) { (fg, bg) = (Color32::BLACK, rgb(0xE8D27A)) }
            let mut at = 0;
            if c.point == cursor.point {
                at = match cursor.shape { CursorShape::Hidden => 0, _ if !focused => 1, CursorShape::Beam => 2, CursorShape::Underline => 3, _ => 4 };
                if at == 4 { (fg, bg) = (back, front) }
            }
            let hidden = c.flags.contains(Flags::HIDDEN) || c.c.is_control();
            rows.row.push(Cell {
                ch: if hidden { ' ' } else { c.c }, marks: c.zerowidth().filter(|_| !hidden).map(|m| m.iter().collect()), fg, bg, cursor: at, front,
                line: c.flags.intersects(Flags::ALL_UNDERLINES), wide: c.flags.contains(Flags::WIDE_CHAR), skip: false,
            });
        }
        rows.paint();
        if self.hint > ui.input(|i| i.time) {
            let g = p.layout_no_wrap("This program uses the mouse. Hold Shift to select text.".into(), FontId::proportional(13.0), front);
            let r = Rect::from_center_size(egui::pos2(rect.center().x, rect.bottom() - 24.0), g.size() + vec2(20.0, 10.0));
            p.rect_filled(r, 6.0, rgb(colors.select));
            p.galley(r.min + vec2(10.0, 5.0), g, front);
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
        }
    }
}

/// One place on screen, with what is written there.
#[derive(Clone, Default)]
struct Cell { ch: char, marks: Option<String>, fg: Color32, bg: Color32, front: Color32, line: bool, wide: bool, skip: bool, cursor: u8 }

/// Draws row by row.
struct Rows<'a> { p: &'a egui::Painter, origin: Pos2, cell: Vec2, font: &'a FontId, rtl_font: &'a FontId, even: bool, orders: &'a [Option<Order>], back: Color32, row: Vec<Cell>, line: i32 }

impl Rows<'_> {
    fn at(&self, col: usize, cols: usize) -> Rect { Rect::from_min_size(self.origin + vec2(col as f32 * self.cell.x, self.line as f32 * self.cell.y), vec2(cols as f32 * self.cell.x, self.cell.y)) }

    fn paint(&mut self) {
        let row = std::mem::take(&mut self.row);
        let order = usize::try_from(self.line).ok().and_then(|n| self.orders.get(n)).and_then(|o| o.as_ref()).filter(|o| o.cell.len() == row.len());
        let place = |col: usize| order.map_or(col, |o| o.cell[col]);
        let is_rtl = |i: usize| order.is_some_and(|o| o.rtl[i]);

        // Backgrounds first, as letters may reach a little into the next cell.
        let mut col = 0;
        while col < row.len() {
            let (bg, start) = (row[place(col)].bg, col);
            while col < row.len() && (row[place(col)].bg == bg || row[place(col)].skip) { col += 1 }
            if bg != self.back { self.p.rect_filled(self.at(start, col - start), 0.0, bg); }
        }

        col = 0;
        while col < row.len() {
            let c = &row[place(col)];
            if c.skip { col += 1; continue }
            let start = col;
            if is_rtl(place(col)) {
                // A word is drawn as a whole, because its letters are joined. Other signs have cells of their own.
                let letter = bidi::is_rtl(c.ch);
                col += 1;
                while letter && col < row.len() && is_rtl(place(col)) && bidi::is_rtl(row[place(col)].ch) && !row[place(col)].skip { col += 1 }
                if letter { self.word(&row, place(col - 1)..place(start) + 1, start) } else if c.ch != ' ' {
                    // The second cell of a wide sign is on its left here.
                    let area = self.at(if c.wide { start.saturating_sub(1) } else { start }, 1);
                    self.p.text(area.min, Align2::LEFT_TOP, bidi::mirrored(c.ch), self.font.clone(), c.fg);
                }
            } else if bidi::is_rtl(c.ch) {
                // Digits, and letters of programs that reverse the text themselves.
                col += 1;
                self.word(&row, place(start)..place(start) + 1, start);
            } else {
                // Only ASCII is merged: glyphs from other fonts may not be exactly one cell wide.
                let plain = |c: &Cell| c.ch.is_ascii() && c.marks.is_none() && !c.skip;
                col += 1;
                while plain(c) && col < row.len() && !is_rtl(place(col)) && plain(&row[place(col)]) && row[place(col)].fg == c.fg { col += 1 }
                let mut text = String::with_capacity(col - start);
                for i in start..col { let c = &row[place(i)]; text.push(c.ch); text += c.marks.as_deref().unwrap_or_default() }
                if !text.trim().is_empty() { self.p.text(self.at(start, 1).min, Align2::LEFT_TOP, text, self.font.clone(), c.fg); }
            }
        }

        for (i, c) in row.iter().enumerate().filter(|(_, c)| c.line || c.cursor > 0) {
            let area = self.at(order.map_or(i, |o| o.column[i]), 1 + usize::from(c.wide));
            if c.line { self.p.hline(area.x_range(), area.max.y - 1.0, (1.0, c.fg)); }
            // Text goes on to the left of a cursor in right-to-left text.
            let bar = if is_rtl(i) { area.right() - 2.0 } else { area.left() };
            match c.cursor {
                1 => { self.p.rect_stroke(area, 0.0, (1.0, c.front), egui::StrokeKind::Inside); }
                2 => { self.p.rect_filled(Rect::from_min_size(egui::pos2(bar, area.top()), vec2(2.0, area.height())), 0.0, c.front); }
                3 => { self.p.rect_filled(Rect::from_min_max(area.left_bottom() - vec2(0.0, 2.0), area.max), 0.0, c.front); }
                _ => {}
            }
        }
        self.row = row;
        self.row.clear();
    }

    /// Draws right-to-left text, given in reading order, over its cells.
    fn word(&self, row: &[Cell], cells: std::ops::Range<usize>, col: usize) {
        let area = self.at(col, cells.len());
        let ctx = self.p.ctx();
        let mut text = String::new();
        for c in &row[cells.clone()] { text.push(c.ch); text.extend(c.marks.iter().flat_map(|m| m.chars()).filter(|m| !bidi::is_control(*m))) }
        let layout = |size: f32| ctx.fonts_mut(|f| f.layout_no_wrap(text.clone(), FontId::new(size, self.rtl_font.family.clone()), Color32::PLACEHOLDER));
        let mut g = layout(self.rtl_font.size);
        let width = g.size().x;
        // Most fonts are narrower than the cells. A wider one has to shrink.
        if width > area.width() + 0.5 { g = layout(self.rtl_font.size * area.width() / width) }
        let baseline = |g: &egui::Galley| g.rows.first().and_then(|r| Some(r.pos.y + r.row.glyphs.first()?.pos.y)).unwrap_or_default();
        let line = baseline(&ctx.fonts_mut(|f| f.layout_no_wrap("M".into(), self.font.clone(), self.back)));
        // Digits stand in their cell, words of a narrow font at its beginning.
        let x = if self.even || cells.len() > 1 { area.right() - g.size().x } else { area.center().x - g.size().x / 2.0 };
        let at = egui::pos2(x, area.top() + line - baseline(&g));
        let main = row[cells.start].fg;
        if row[cells.clone()].iter().all(|c| c.fg == main) { self.p.galley(at, g, main); return }
        // Several colours: the word stays whole, so that its letters stay joined, and each cell shows its part.
        for (n, i) in cells.clone().enumerate() {
            let own = self.at(col + cells.len() - 1 - n, 1).expand2(vec2(0.0, self.cell.y));
            self.p.with_clip_rect(own.intersect(self.p.clip_rect())).galley(at, g.clone(), row[i].fg);
        }
    }
}

/// How the rows on screen are ordered. Empty if there is no right-to-left text.
fn orders(t: &Term<Replies>, align: bool) -> Vec<Option<Order>> {
    const FAR: i32 = 60;
    let (grid, cols) = (t.grid(), t.columns());
    let has = |row: i32| grid[Line(row)][..].iter().any(|c| bidi::is_rtl(c.c));
    let wrapped = |row: i32| grid[Line(row)][Column(cols - 1)].flags.contains(Flags::WRAPLINE);
    let (top, rows) = (-(grid.display_offset() as i32), grid.screen_lines() as i32);
    if !(top..top + rows).any(has) { return vec![] }
    // The direction may depend on what is above the screen.
    let mut row = top;
    while row > t.topmost_line().0 && top - row < FAR && (wrapped(row - 1) || has(row - 1)) { row -= 1 }
    let mut out: Vec<Option<Order>> = (0..rows).map(|_| None).collect();
    let mut before = None;
    while row < top + rows {
        let mut end = row;
        while end < t.bottommost_line().0 && end - row < 2 * FAR && wrapped(end) { end += 1 }
        let mut cells: Vec<bidi::Cell> = Vec::with_capacity(cols * (end - row + 1) as usize);
        for r in row..=end {
            for c in &grid[Line(r)][..] {
                // The second cell of a wide letter goes with the first.
                let ch = if c.flags.contains(Flags::WIDE_CHAR_SPACER) { cells.last().map_or(' ', |c| c.ch) } else { c.c };
                cells.push(bidi::Cell { ch, marks: c.zerowidth().map(<[char]>::to_vec).unwrap_or_default() });
            }
        }
        let (list, next) = bidi::line(&cells, cols, before, align);
        before = next;
        for (n, o) in list.into_iter().enumerate() {
            if let Some(place) = usize::try_from(row + n as i32 - top).ok().and_then(|i| out.get_mut(i)) { *place = Some(o) }
        }
        row = end + 1;
    }
    out
}

/// What programs are told about the mouse.
fn sgr(t: &Term<Replies>, p: Point, button: u8, down: bool) -> String {
    format!("\x1b[<{button};{};{}{}", p.column.0 + 1, p.line.0 + t.grid().display_offset() as i32 + 1, if down { 'M' } else { 'm' })
}

/// Draws the first lines of a terminal, without a keyboard or mouse.
pub fn preview(ui: &mut Ui, s: &Shell, o: &TerminalSettings, font_size: f32) {
    let font = FontId::new(font_size, fonts::family(ui.ctx(), &o.font, false));
    let cell = ui.ctx().fonts_mut(|f| vec2(f.glyph_width(&font, 'M'), f.row_height(&font)));
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), cell.y * 2.0 + 20.0), Sense::hover());
    let ui = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    TermView { rtl: o.rtl, align: o.rtl_align, ..TermView::new() }.paint(&ui, s, scheme(&o.scheme), rect, rect.min + vec2(12.0, 10.0), cell, &font, &o.rtl_font, false);
}

/// Everything that can be scrolled to.
pub fn all_text(s: &Shell) -> String {
    let t = s.terminal.lock().expect("lock");
    t.term.bounds_to_string(Point::new(t.term.topmost_line(), Column(0)), Point::new(t.term.bottommost_line(), t.term.last_column())).trim_end().to_owned() + "\n"
}

/// Shows a message in the terminal itself.
fn log(s: &Shell, text: &str) { s.terminal.lock().expect("lock").say(&format!("\r\n{text}\r\n")) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_text_in_wrapped_lines() {
        let (s, _rx) = Shell::new(Size { cols: 10, rows: 3 }, "");
        s.terminal.lock().unwrap().feed("first error\r\nx ERROR\r\nÇa va".as_bytes());
        let lines = s.terminal.lock().unwrap().lines();
        let hits = find(&lines, "Error");
        assert_eq!(hits.len(), 2);
        // The first one begins at the end of a row and goes on in the next.
        assert_eq!((hits[0][0].column.0, hits[0][4].column.0, hits[0][4].line.0 - hits[0][0].line.0), (6, 0, 1));
        assert_eq!((find(&lines, "ça").len(), find(&lines, "").len(), find(&lines, "nothing").len()), (1, 0, 0));
        // Written with a joiner and searched without, and the other way round.
        s.terminal.lock().unwrap().feed("\r\nمی\u{200c}شود".as_bytes());
        let lines = s.terminal.lock().unwrap().lines();
        assert_eq!((find(&lines, "می\u{200c}شود").len(), find(&lines, "ميشود").len()), (1, 1));
    }
}
