//! Terminal widget.

use std::collections::BTreeSet;

use alacritty_terminal::{
    grid::{Dimensions as _, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{TermMode, cell::Flags},
    vte::ansi::{Color, CursorShape, NamedColor},
};
use egui::{text::{LayoutJob, TextFormat}, Align2, Color32, Event, FontId, Key, Pos2, Rect, Sense, Ui, Vec2, vec2};
use rustgate_core::model::{Cursor, TerminalSettings};
use rustgate_proto::terminal::{Shell, Size};

use crate::{bidi, fonts, keys, sidebar::item, theme::{self, icon}};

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
    options: Option<TerminalSettings>,
    focus: bool,
    had_focus: bool,
    /// Show right-to-left text in reading order.
    rtl: bool,
}

impl TermView {
    pub fn new() -> Self {
        Self { zoom: None, pinch: 0.0, size: Size { cols: 80, rows: 24 }, wheel: 0.0, button: None, find: None, paste: None, options: None, focus: true, had_focus: false, rtl: true }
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
        self.rtl = o.rtl;
        let colors = scheme(&o.scheme);
        if self.find.is_some() { self.find_bar(ui, s) }
        let font = FontId::new(font_size, fonts::family(ui.ctx(), &o.font, false));
        let cell = ui.ctx().fonts_mut(|f| vec2(f.glyph_width(&font, 'M'), f.row_height(&font)));
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        let origin = rect.min + vec2(6.0, 4.0);
        let inner = (rect.size() - vec2(12.0, 8.0)).max(cell);
        let size = Size { cols: ((inner.x / cell.x) as usize).clamp(2, 1000), rows: ((inner.y / cell.y) as usize).clamp(1, 500) };
        if size != self.size {
            self.size = size;
            s.resize(size);
        }
        if response.clicked() || response.drag_started() || std::mem::take(&mut self.focus) || theme::is_front(ui.ctx()) && ui.memory(|m| m.focused().is_none() && m.top_modal_layer().is_none()) {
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
        self.paint(ui, s, colors, rect, origin, cell, &font, &o.rtl_font, focused);
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        self.paste_dialog(ui, s);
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
        if yes { Self::insert(s, text) }
        if yes || no || modal.should_close() { (self.paste, self.focus) = (None, true) }
    }

    fn menu(&mut self, s: &Shell, o: &TerminalSettings, r: &egui::Response) {
        if o.right_click_paste || self.reports(s, false) { return }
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
            if item(ui, icon::BROOM, "Clear") { self.clear(s) }
            if crate::files::SUPPORTED && item(ui, icon::FLOPPY_DISK, "Save output…") {
                let text = all_text(s);
                if let Some(p) = crate::files::save_as("terminal.txt") && let Err(e) = std::fs::write(&p, text) { log(s, &format!("Could not save: {e}")) }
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
                Event::Paste(text) => {
                    if o.warn_multiline_paste && text.trim_end().contains(['\n', '\r']) { self.paste = Some(text); continue }
                    keys::paste(&text, mode.contains(TermMode::BRACKETED_PASTE))
                }
                Event::Text(text) if !modifiers.alt || modifiers.ctrl => text.into_bytes(),
                Event::Key { key, pressed: true, modifiers: m, .. } => {
                    if m.ctrl && !m.alt && let Some(z) = match key { Key::Plus | Key::Equals => Some(Zoom::Step(1)), Key::Minus if !m.shift => Some(Zoom::Step(-1)), Key::Num0 => Some(Zoom::Reset), _ => None } { self.zoom = Some(z); continue }
                    if m.shift && matches!(key, Key::PageUp | Key::PageDown) {
                        t.term.scroll_display(if key == Key::PageUp { Scroll::PageUp } else { Scroll::PageDown });
                        continue;
                    }
                    match keys::terminal(key, m, mode.contains(TermMode::APP_CURSOR)) { Some(b) => b, None => continue }
                }
                _ => continue,
            };
            drop(t);
            Self::send(s, bytes);
        }
    }

    /// Whether the program on the server handles the mouse itself.
    fn reports(&self, s: &Shell, shift: bool) -> bool {
        let mode = *s.terminal.lock().expect("lock").term.mode();
        mode.intersects(TermMode::MOUSE_MODE) && mode.contains(TermMode::SGR_MOUSE) && !shift
    }

    fn mouse(&mut self, ui: &Ui, s: &Shell, o: &TerminalSettings, r: &egui::Response, origin: Pos2, cell: Vec2) {
        let Some(pos) = r.interact_pointer_pos().or(r.hover_pos()) else { return };
        // A selection starts where the button went down; by now a quick mouse is somewhere else.
        let pos = if r.drag_started() { ui.input(|i| i.pointer.press_origin()).unwrap_or(pos) } else { pos };
        let rel = (pos - origin) / cell;
        let mut col = (rel.x.max(0.0) as usize).min(self.size.cols - 1);
        let row = (rel.y.max(0.0) as usize).min(self.size.rows - 1);
        let mut side = if rel.x.fract() < 0.5 { Side::Left } else { Side::Right };
        let report = self.reports(s, ui.input(|i| i.modifiers.shift));
        let mut t = s.terminal.lock().expect("lock");
        // The cell shown there may be another one.
        let cells = &t.term.grid()[Line(row as i32 - t.term.grid().display_offset() as i32)];
        if self.rtl && col < cells.len() && let Some(o) = bidi::order(&cells[..].iter().map(|c| c.c).collect::<Vec<_>>()) {
            col = o.cell[col];
            if o.rtl[col] { side = if side == Side::Left { Side::Right } else { Side::Left } }
        }
        let mode = *t.term.mode();
        let sgr = |b: u8, down: bool| format!("\x1b[<{b};{};{}{}", col + 1, row + 1, if down { 'M' } else { 'm' });
        let mut out = String::new();

        if r.hovered() {
            self.pinch += ui.input(|i| i.zoom_delta()).ln() * 8.0;
            if self.pinch.abs() >= 1.0 { self.zoom = Some(Zoom::Step(self.pinch.signum() as i32)); self.pinch = 0.0 }
            self.wheel += ui.input(|i| i.smooth_scroll_delta().y) / cell.y;
            let lines = self.wheel.trunc();
            self.wheel -= lines;
            for _ in 0..lines.abs() as usize {
                if report {
                    out += &sgr(if lines > 0.0 { 64 } else { 65 }, true);
                } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
                    out += if lines > 0.0 { "\x1bOA" } else { "\x1bOB" };
                }
            }
            if out.is_empty() && lines != 0.0 {
                t.term.scroll_display(Scroll::Delta(lines as i32));
            }
        }

        if report {
            let down = ui.input(|i| [i.pointer.primary_down(), i.pointer.middle_down(), i.pointer.secondary_down()]).iter().position(|d| *d).map(|b| b as u8);
            if down != self.button && (r.hovered() || down.is_none()) {
                if let Some(b) = self.button { out += &sgr(b, false) }
                if let Some(b) = down { out += &sgr(b, true) }
                self.button = down;
            }
        } else {
            let point = Point::new(Line(row as i32 - t.term.grid().display_offset() as i32), Column(col));
            let mut done = false;
            if r.triple_clicked() {
                t.term.selection = Some(Selection::new(SelectionType::Lines, point, side));
                done = true;
            } else if r.double_clicked() {
                t.term.selection = Some(Selection::new(SelectionType::Semantic, point, side));
                done = true;
            } else if r.drag_started_by(egui::PointerButton::Primary) {
                t.term.selection = Some(Selection::new(SelectionType::Simple, point, side));
            } else if r.dragged_by(egui::PointerButton::Primary) {
                if let Some(sel) = &mut t.term.selection { sel.update(point, side) }
            } else if r.drag_stopped_by(egui::PointerButton::Primary) {
                done = true;
            } else if r.clicked() {
                t.term.selection = None;
            } else if r.secondary_clicked() && o.right_click_paste {
                match t.term.selection_to_string().filter(|t| !t.is_empty()) {
                    Some(text) => { ui.ctx().copy_text(text); t.term.selection = None }
                    None => { self.focus = true; ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste) }
                }
            }
            if done && o.copy_on_select && let Some(text) = t.term.selection_to_string().filter(|t| !t.trim().is_empty()) { ui.ctx().copy_text(text) }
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
        let mut rows = Rows { p: &p, origin, cell, font, rtl_font, rtl: self.rtl, back, row: vec![], line: 0 };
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
        if offset > 0 {
            let total = t.term.grid().history_size().max(1);
            let g = p.layout_no_wrap(format!("{offset} / {total} lines back"), FontId::proportional(12.0), front);
            let r = Rect::from_min_size(rect.right_top() + vec2(-22.0 - g.size().x, 6.0), g.size() + vec2(14.0, 6.0));
            p.rect_filled(r, 6.0, rgb(colors.select));
            p.galley(r.min + vec2(7.0, 3.0), g, front);
        }
    }
}

/// One place on screen, with what is written there.
#[derive(Clone, Default)]
struct Cell { ch: char, marks: Option<String>, fg: Color32, bg: Color32, front: Color32, line: bool, wide: bool, skip: bool, cursor: u8 }

/// Draws row by row.
struct Rows<'a> { p: &'a egui::Painter, origin: Pos2, cell: Vec2, font: &'a FontId, rtl_font: &'a str, rtl: bool, back: Color32, row: Vec<Cell>, line: i32 }

impl Rows<'_> {
    fn at(&self, col: usize, cols: usize) -> Rect { Rect::from_min_size(self.origin + vec2(col as f32 * self.cell.x, self.line as f32 * self.cell.y), vec2(cols as f32 * self.cell.x, self.cell.y)) }

    fn paint(&mut self) {
        let row = std::mem::take(&mut self.row);
        let order = if self.rtl && row.iter().any(|c| bidi::is_rtl(c.ch)) { bidi::order(&row.iter().map(|c| c.ch).collect::<Vec<_>>()) } else { None };
        let place = |col: usize| order.as_ref().map_or(col, |o| o.cell[col]);
        let is_rtl = |i: usize| order.as_ref().is_some_and(|o| o.rtl[i]);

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
                // A word is drawn as a whole, because its letters are joined. Blanks between words keep their width.
                while col < row.len() && is_rtl(place(col)) && (row[place(col)].ch == ' ') == (c.ch == ' ') { col += 1 }
                if c.ch != ' ' { self.word(&row, place(col - 1)..place(start) + 1, start) }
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
            let area = self.at(order.as_ref().map_or(i, |o| o.column[i]), 1 + usize::from(c.wide));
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
        let strong = cells.clone().any(|i| bidi::is_rtl(row[i].ch));
        let font = fonts::family(ctx, self.rtl_font, true);
        let layout = |size: f32| {
            let mut job = LayoutJob::default();
            job.wrap.max_width = f32::INFINITY;
            for i in cells.clone() {
                let c = &row[i];
                // Punctuation alone does not tell the direction, so it is turned here.
                let mut text = String::from(if strong { c.ch } else { bidi::mirrored(c.ch) });
                text += c.marks.as_deref().unwrap_or_default();
                job.append(&text, 0.0, TextFormat::simple(FontId::new(size, font.clone()), c.fg));
            }
            ctx.fonts_mut(|f| f.layout_job(job))
        };
        let mut g = layout(self.font.size);
        let width = g.size().x;
        // Most fonts are narrower than the cells. A wider one has to shrink.
        if width > area.width() + 0.5 { g = layout(self.font.size * area.width() / width) }
        let baseline = |g: &egui::Galley| g.rows.first().and_then(|r| Some(r.pos.y + r.row.glyphs.first()?.pos.y)).unwrap_or_default();
        let line = baseline(&ctx.fonts_mut(|f| f.layout_no_wrap("M".into(), self.font.clone(), self.back)));
        self.p.galley(egui::pos2(area.right() - g.size().x, area.top() + line - baseline(&g)), g, self.back);
    }
}

/// Draws the first lines of a terminal, without a keyboard or mouse.
pub fn preview(ui: &mut Ui, s: &Shell, o: &TerminalSettings, font_size: f32) {
    let font = FontId::new(font_size, fonts::family(ui.ctx(), &o.font, false));
    let cell = ui.ctx().fonts_mut(|f| vec2(f.glyph_width(&font, 'M'), f.row_height(&font)));
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), cell.y * 2.0 + 20.0), Sense::hover());
    let ui = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    TermView { rtl: o.rtl, ..TermView::new() }.paint(&ui, s, scheme(&o.scheme), rect, rect.min + vec2(12.0, 10.0), cell, &font, &o.rtl_font, false);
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
