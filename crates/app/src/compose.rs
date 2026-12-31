//! Edits what is typed in a terminal, before it is sent, with everything a text field can do.
//!
//! A server does not tell what somebody has typed. It is read from the screen: it begins where the
//! cursor stood when the user began to type, which is remembered together with the prompt before it.

use egui::{Key, Modifiers, Rect, RichText, Ui, vec2};
use alacritty_terminal::{Term, event::EventListener, grid::Dimensions, index::{Column, Line}, term::{TermMode, cell::Flags}, vte::ansi::{Color, NamedColor}};
use rustgate_proto::terminal::Shell;

use crate::{code::{Code, SHELL}, keys, theme::{self, icon}};

/// One cell: what is in it, and whether it is only a suggestion of the shell.
#[derive(Clone, Default)]
struct Cell { text: String, ghost: bool, spacer: bool }

struct Row { cells: Vec<Cell>, wrapped: bool }

impl Row {
    fn blank(&self, i: usize) -> bool { self.cells.get(i).is_none_or(|c| c.text.trim().is_empty()) }
    /// Behind the last letter.
    fn end(&self) -> usize { (0..self.cells.len()).rev().find(|i| !self.blank(*i)).map_or(0, |i| i + 1) }
    fn text(&self, to: usize) -> String { self.cells.iter().take(to).filter(|c| !c.spacer).map(|c| c.text.replace('\u{a0}', " ")).collect() }
    /// Goes on in the next row. Some programs wrap without saying so.
    fn full(&self) -> bool { self.wrapped || self.cells.last().is_some_and(|c| !c.text.trim().is_empty() && !is_frame(&c.text)) }
}

/// What stood before the cursor when typing began.
#[derive(Clone, Debug, PartialEq)]
pub struct Prompt { text: String, column: usize }

#[derive(Debug, PartialEq, Default)]
pub struct Typed { pub text: String, /** Steps from the cursor to the end. */ after: usize }

fn is_frame(s: &str) -> bool { s.chars().next().is_some_and(|c| matches!(c, '\u{2500}'..='\u{259F}')) }

fn is_sign(c: char) -> bool { matches!(c, '$' | '#' | '%' | '>' | '❯' | '›') }

/// The rows down to the end of the screen, and where the cursor is in them.
fn rows<T: EventListener>(t: &Term<T>) -> (Vec<Row>, (usize, usize)) {
    let g = t.grid();
    let at = g.cursor.point;
    let first = (at.line.0 - 300).max(-(g.history_size() as i32));
    let rows = (first..g.screen_lines() as i32).map(|r| {
        let line = &g[Line(r)];
        let cells = (0..g.columns()).map(|c| {
            let c = &line[Column(c)];
            let mut text = c.c.to_string();
            text.extend(c.zerowidth().unwrap_or_default());
            Cell { text, ghost: c.flags.contains(Flags::DIM) || matches!(c.fg, Color::Named(NamedColor::BrightBlack) | Color::Indexed(8 | 232..=247)), spacer: c.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) }
        }).collect();
        Row { cells, wrapped: line[Column(g.columns() - 1)].flags.contains(Flags::WRAPLINE) }
    }).collect();
    // At the end of a full row the cursor waits before it goes on.
    (rows, ((at.line.0 - first) as usize, at.column.0 + usize::from(g.cursor.input_needs_wrap)))
}

/// To be called before the first letter is sent.
pub fn prompt<T: EventListener>(t: &Term<T>) -> Prompt {
    let g = t.grid();
    let (line, column) = (g.cursor.point.line, g.cursor.point.column.0);
    let text = (0..column).map(|c| &g[line][Column(c)]).filter(|c| !c.flags.contains(Flags::WIDE_CHAR_SPACER)).map(|c| if c.c == '\u{a0}' { ' ' } else { c.c }).collect();
    Prompt { text, column }
}

/// The row with the cursor.
pub fn line<T: EventListener>(t: &Term<T>) -> String {
    let p = prompt(t);
    // Without what is typed, if there is a sign.
    p.text.char_indices().find(|(i, c)| is_sign(*c) && p.text[i + c.len_utf8()..].starts_with(' ')).map(|(i, _)| p.text[..i].to_owned()).unwrap_or(p.text)
}

/// Where the typed text begins.
fn start(rows: &[Row], at: (usize, usize), p: Option<&Prompt>) -> Option<(usize, usize)> {
    let before = |r: usize, column: usize| (r, column) <= at;
    if let Some(p) = p {
        if !p.text.trim().is_empty() {
            let plain = |r: &Row| r.cells.iter().take(p.column).filter(|c| !c.spacer).map(|c| c.text.chars().next().map_or(' ', |c| if c == '\u{a0}' { ' ' } else { c })).collect::<String>();
            if let Some(r) = (0..=at.0).rev().take(200).find(|r| before(*r, p.column) && plain(&rows[*r]) == p.text) { return Some((r, p.column)) }
        } else if p.column > 0 && let Some(r) = (0..=at.0).rev().take(200).find(|r| (0..p.column).any(|c| !rows[*r].blank(c))) && rows[r].text(p.column).trim_end().ends_with(is_sign) {
            // A new line within a longer text, which began at the sign further up.
            return Some((r, p.column));
        }
    }
    // Typed by something else, or the screen has changed: the sign that prompts end with is the best guess.
    let mut r = at.0;
    while r > 0 && rows[r - 1].full() { r -= 1 }
    let cells = &rows[r].cells;
    let sign = (0..cells.len().saturating_sub(1)).find(|c| cells[*c].text.chars().next().is_some_and(is_sign) && rows[r].blank(c + 1))?;
    before(r, sign + 2).then_some((r, sign + 2))
}

/// What is typed at the prompt right now. `None` if that cannot be told.
fn read(rows: &[Row], at: (usize, usize), p: Option<&Prompt>) -> Option<Typed> {
    let (first, column) = start(rows, at, p)?;
    let (mut text, mut after) = (String::new(), 0);
    let mut r = first;
    let mut left = column;
    loop {
        let row = &rows[r];
        let mut end = if row.wrapped { row.cells.len() } else { row.end() };
        // The frame around an input field.
        if !row.wrapped && end > left && is_frame(&row.cells[end - 1].text) { end -= 1; while end > left && row.blank(end - 1) { end -= 1 } }
        // Some shells write the time and the like at the right edge.
        if !row.wrapped && end + 2 >= row.cells.len() && let Some(gap) = (left..end.saturating_sub(4)).find(|i| (*i..i + 4).all(|i| row.blank(i))) { end = gap }
        if r == at.0 { end = end.max(at.1.min(row.cells.len())) }
        let mut stop = false;
        for (i, c) in row.cells.iter().enumerate().take(end).skip(left) {
            let behind = (r, i) >= at;
            if behind && c.ghost && !c.text.trim().is_empty() { stop = true; break }
            if c.spacer { continue }
            if c.text == "\u{a0}" { text.push(' ') } else { text += &c.text }
            after += usize::from(behind);
        }
        let Some(next) = rows.get(r + 1).filter(|_| !stop) else { break };
        let indented = column > 0 && (0..column).all(|c| next.blank(c)) && next.end() > column;
        if r >= at.0 && !row.full() && !(indented && !next.blank(column) && !is_frame(&next.cells[column].text)) { break }
        if row.full() && !indented { left = 0 } else {
            // Programs that wrap by words begin a row early only if the next word does not fit.
            let word = (column..next.cells.len()).take_while(|c| !next.blank(*c)).count();
            let joined = indented && end + 1 + word + 4 > row.cells.len();
            text.push(if joined { ' ' } else { '\n' });
            after += usize::from(r >= at.0);
            left = if indented { column } else { 0 };
        }
        r += 1;
    }
    // Blanks at the end that the cursor has not reached were not typed.
    while after > 0 && text.ends_with([' ', '\n']) { text.pop(); after -= 1 }
    Some(Typed { text, after })
}

pub fn typed<T: EventListener>(t: &Term<T>, p: Option<&Prompt>) -> Option<Typed> { let (rows, at) = rows(t); read(&rows, at, p) }

/// The folder that a prompt names, such as `/etc` in `root@host:/etc# `.
pub fn folder(p: &str) -> Option<String> {
    let p = p.trim_end().trim_end_matches(is_sign).trim_end_matches([' ', ']', ')']);
    let from = p.char_indices().rev().map(|(i, _)| i).find(|i| (p[*i..].starts_with('/') || p[*i..].starts_with('~')) && (*i == 0 || p[..*i].ends_with([':', ' ', '[', '('])))?;
    let path = &p[from..];
    (!path.contains(' ')).then(|| path.to_owned())
}

/// The keys that replace what is typed. Taking letters away one by one works in every shell and program.
fn change(old: &Typed, new: &str, bracketed: bool, app_keys: bool, run: bool) -> Vec<u8> {
    let new = new.trim_end_matches('\n');
    let mut out = vec![];
    if old.text != new {
        for _ in 0..old.after { out.extend_from_slice(if app_keys { b"\x1bOC" } else { b"\x1b[C" }) }
        out.resize(out.len() + old.text.chars().count(), 0x7F);
        // A tab would ask the shell to complete something.
        if !new.is_empty() { out.extend(keys::paste(&if bracketed { new.to_owned() } else { new.replace('\t', "    ") }, bracketed)) }
    }
    if run { out.push(b'\r') }
    out
}

/// The editor over the lower part of a terminal.
pub struct Compose { code: Code, known: bool, bracketed: bool }

pub enum Done { /** Leaves everything as it is. */ Cancel, Send(Vec<u8>, bool) }

impl Compose {
    pub fn new(s: &Shell, p: Option<&Prompt>) -> Self {
        let t = s.terminal.lock().expect("lock");
        let old = typed(&t.term, p);
        let mut code = Code::new(old.as_ref().map(|t| t.text.clone()).unwrap_or_default(), &SHELL);
        code.full = false;
        code.cursor_to_end();
        Self { code, known: old.is_some(), bracketed: t.term.mode().contains(TermMode::BRACKETED_PASTE) }
    }

    pub fn ui(&mut self, ui: &Ui, area: Rect, size: f32, s: &Shell, p: Option<&Prompt>) -> Option<Done> {
        let hit = |m, k| ui.input_mut(|i| i.consume_key(m, k));
        let (mut run, mut put, mut cancel) = (hit(Modifiers::COMMAND, Key::Enter), false, hit(Modifiers::NONE, Key::Escape));
        let width = area.width() - 24.0;
        let lines = self.code.text.matches('\n').count() + 1 + self.code.text.chars().count() / ((width / (size * 0.62)) as usize).max(20);
        let height = (lines.clamp(3, 14) as f32 * size * 1.4 + 16.0).min(area.height() * 0.6 - 60.0).max(60.0);
        let id = ui.scope_id().with("compose");
        egui::Area::new(id).order(egui::Order::Middle).pivot(egui::Align2::LEFT_BOTTOM).fixed_pos(area.left_bottom() + vec2(0.0, 0.0)).constrain_to(area).show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).corner_radius(egui::CornerRadius { nw: 10, ne: 10, sw: 0, se: 0 }).stroke((1.5, theme::ACCENT)).inner_margin(12).show(ui, |ui| {
                ui.set_width(width - 3.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::PENCIL_SIMPLE).size(17.0).color(theme::ACCENT));
                    ui.strong("Edit before sending");
                    if area.width() > 620.0 { ui.weak("Click anywhere, select, copy, undo. Enter begins a new line."); }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| cancel |= theme::icon_button(ui, icon::X, "Cancel (Esc)").clicked());
                });
                self.code.ui(ui, id.with("text"), size, height);
                ui.add_space(4.0);
                if !self.known { theme::notice(ui, theme::warn(ui), icon::INFO, "What is typed in the terminal could not be read. It stays there, before this text.") }
                ui.horizontal_wrapped(|ui| {
                    let some = !self.code.text.trim().is_empty();
                    run |= ui.add_enabled(some, theme::primary("Send")).on_hover_text("Runs it, like Enter in the terminal (Ctrl+Enter)").clicked();
                    put = ui.button("Put back, don't send yet").on_hover_text("The text appears in the terminal, and you press Enter there").clicked();
                    cancel |= ui.button("Cancel").clicked();
                    if !self.bracketed && self.code.text.trim_end().contains('\n') { ui.colored_label(theme::warn(ui), "Each line runs on its own right away."); }
                    else if area.width() > 700.0 { ui.weak("Ctrl+Enter sends, Esc cancels"); }
                });
            });
        });
        if cancel { return Some(Done::Cancel) }
        run &= !self.code.text.trim().is_empty();
        if !run && !put { return None }
        // Read again, as something may have been typed in the terminal since.
        let t = s.terminal.lock().expect("lock");
        let old = if self.known { typed(&t.term, p).unwrap_or_default() } else { Typed::default() };
        let mode = t.term.mode();
        Some(Done::Send(change(&old, &self.code.text, mode.contains(TermMode::BRACKETED_PASTE), mode.contains(TermMode::APP_CURSOR), run), run))
    }

    pub fn focus(&mut self) { self.code.focus = true }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgate_proto::terminal::Size;

    /// Shows a prompt, types something, and reads it back.
    fn after(cols: usize, prompt_text: &str, shown: &str) -> Option<Typed> {
        let (s, _rx) = Shell::new(Size { cols, rows: 12 }, "");
        let mut t = s.terminal.lock().unwrap();
        t.feed(prompt_text.as_bytes());
        let p = prompt(&t.term);
        t.feed(shown.as_bytes());
        typed(&t.term, Some(&p))
    }

    fn all(text: &str) -> Option<Typed> { Some(Typed { text: text.into(), after: 0 }) }

    #[test]
    fn reads_what_is_typed() {
        assert_eq!(after(40, "old\r\nroot@h:~# ", ""), all(""));
        assert_eq!(after(40, "old\r\nroot@h:~# ", "ls -la "), all("ls -la "));
        assert_eq!(after(40, "$ ", "echo می\u{200c}شود"), all("echo می\u{200c}شود"));
        // The cursor went back by three.
        assert_eq!(after(40, "$ ", "ls -la\x1b[3D"), Some(Typed { text: "ls -la".into(), after: 3 }));
        // Wrapped, also where a blank ends the row, and after the screen was redrawn.
        assert_eq!(after(10, "$ ", "echo aa bbbbbbbbbb cc"), all("echo aa bbbbbbbbbb cc"));
        assert_eq!(after(40, "x\r\n$ ", "ls\x1b[H\x1b[2J$ ls"), all("ls"));
        // Several lines, as after pasting.
        assert_eq!(after(40, "$ ", "for i in 1; do\r\necho $i\r\ndone"), all("for i in 1; do\necho $i\ndone"));
        // A suggestion of the shell and the clock at the right edge were not typed.
        assert_eq!(after(40, "$ ", "git\x1b[90m status\x1b[0m\x1b[7D"), all("git"));
        assert_eq!(after(40, "$ ", "ls\x1b[1;36H12:30\x1b[1;5H"), all("ls"));
    }

    #[test]
    fn reads_input_fields_of_programs() {
        let line = "─".repeat(40);
        // Wrapped by words below the sign, with a frame underneath.
        let p = format!("{line}\r\n❯\u{a0}");
        let rest = format!("please look at the file and tell me\r\n  what is wrong\r\n\r\n{line}\r\n  ? help\x1b[3;16H");
        assert_eq!(after(40, &p, &rest), all("please look at the file and tell me what is wrong"));
        let (s, _rx) = Shell::new(Size { cols: 40, rows: 8 }, "");
        let mut t = s.terminal.lock().unwrap();
        // The second line began anew.
        t.feed("> one\r\n  ".as_bytes());
        let p = prompt(&t.term);
        t.feed("two".as_bytes());
        assert_eq!(typed(&t.term, Some(&p)), all("one\ntwo"));
        // Nothing is known, but there is a prompt.
        t.feed("\r\nme@h:/etc$ cat a > b".as_bytes());
        assert_eq!(typed(&t.term, None), all("cat a > b"));
        t.feed("\r\nPassword: ".as_bytes());
        assert_eq!(typed(&t.term, None), None);
    }

    #[test]
    fn replaces_what_is_typed() {
        let old = |text: &str, after| Typed { text: text.into(), after };
        assert_eq!(change(&old("abc", 1), "x\ny\n", true, false, true), b"\x1b[C\x7f\x7f\x7f\x1b[200~x\ry\x1b[201~\r");
        assert_eq!(change(&old("ls", 0), "ls", true, false, true), b"\r");
        assert_eq!(change(&old("ls", 0), "ls", true, false, false), b"");
        assert_eq!(change(&old("ls", 0), "", true, false, false), b"\x7f\x7f");
        assert_eq!((folder("root@h:/etc/nginx# "), folder("me@h:~$ "), folder("[root@h etc]# "), folder("$ ")), (Some("/etc/nginx".into()), Some("~".into()), None, None));
    }
}
