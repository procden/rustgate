//! A text editor for files and commands: line numbers, colours, finding and replacing.
//!
//! It keeps to what everybody knows from other editors, so nothing has to be learned.

use std::ops::Range;

use egui::{Color32, FontId, Id, Key, Modifiers, RichText, TextFormat, Ui, text::{CCursor, CCursorRange, LayoutJob}, text_edit::TextEditState, vec2};

use crate::{bidi, theme::{self, icon}};

/// How a kind of file is written.
pub struct Lang { pub name: &'static str, files: &'static [&'static str], comment: &'static [&'static str], block: Option<(&'static str, &'static str)>, quotes: &'static str, /** Strings may go over several lines. */ long: bool, /** `$name` is a variable. */ vars: bool, /** What comes after a name at the start of a line. */ key: Option<char>, words: &'static [&'static str] }

const NONE: Lang = Lang { name: "Text", files: &[], comment: &[], block: None, quotes: "", long: false, vars: false, key: None, words: &[] };

pub const SHELL: Lang = Lang { name: "Shell", files: &["sh", "bash", "zsh", "fish", "ksh", ".bashrc", ".zshrc", ".profile", ".bash_profile", ".bash_aliases"], comment: &["#"], quotes: "\"'", long: true, vars: true, words: &["if", "then", "else", "elif", "fi", "for", "in", "do", "done", "while", "until", "case", "esac", "function", "return", "exit", "export", "local", "sudo", "set", "unset", "source", "echo", "cd"], ..NONE };

const LANGS: [Lang; 14] = [
    SHELL,
    Lang { name: "YAML", files: &["yml", "yaml"], comment: &["#"], quotes: "\"'", key: Some(':'), words: &["true", "false", "null", "yes", "no", "on", "off"], ..NONE },
    Lang { name: "JSON", files: &["json", "jsonc", "webmanifest"], comment: &["//"], quotes: "\"", words: &["true", "false", "null"], ..NONE },
    Lang { name: "Settings", files: &["ini", "cfg", "cnf", "toml", "properties", "env", ".env", "service", "timer", "socket", "desktop", "repo", ".gitconfig", ".editorconfig"], comment: &["#", ";"], quotes: "\"", key: Some('='), words: &["true", "false", "yes", "no", "on", "off"], ..NONE },
    Lang { name: "Configuration", files: &["conf", "htaccess", ".htaccess", "vhost", "hosts", "fstab", "sshd_config", "ssh_config", "nginx", "haproxy", "rules", "crontab", "sudoers"], comment: &["#"], quotes: "\"'", vars: true, words: &["server", "location", "listen", "upstream", "include", "proxy_pass", "root", "return", "allow", "deny", "on", "off", "yes", "no"], ..NONE },
    Lang { name: "Python", files: &["py", "pyw"], comment: &["#"], quotes: "\"'", words: &["def", "class", "if", "elif", "else", "for", "while", "in", "not", "and", "or", "is", "return", "import", "from", "as", "with", "try", "except", "finally", "raise", "pass", "break", "continue", "lambda", "yield", "async", "await", "global", "None", "True", "False", "self"], ..NONE },
    Lang { name: "JavaScript", files: &["js", "mjs", "cjs", "jsx", "ts", "tsx", "vue", "svelte"], comment: &["//"], block: Some(("/*", "*/")), quotes: "\"'`", words: &["const", "let", "var", "function", "return", "if", "else", "for", "while", "of", "in", "new", "class", "extends", "import", "export", "from", "default", "async", "await", "try", "catch", "finally", "throw", "switch", "case", "break", "continue", "typeof", "this", "null", "undefined", "true", "false", "interface", "type"], ..NONE },
    Lang { name: "PHP", files: &["php", "phtml"], comment: &["//", "#"], block: Some(("/*", "*/")), quotes: "\"'", vars: true, words: &["function", "return", "if", "else", "elseif", "foreach", "for", "while", "as", "new", "class", "extends", "public", "private", "protected", "static", "use", "namespace", "echo", "require", "include", "require_once", "include_once", "try", "catch", "throw", "null", "true", "false", "define"], ..NONE },
    Lang { name: "Program", files: &["rs", "go", "c", "h", "cpp", "hpp", "cs", "java", "kt", "swift", "scala", "dart"], comment: &["//"], block: Some(("/*", "*/")), quotes: "\"", words: &["fn", "func", "let", "mut", "const", "var", "val", "pub", "public", "private", "protected", "static", "struct", "enum", "impl", "trait", "interface", "class", "type", "use", "import", "package", "mod", "namespace", "using", "if", "else", "for", "while", "loop", "match", "switch", "case", "return", "break", "continue", "new", "self", "this", "true", "false", "null", "nil", "void", "int", "bool", "string", "async", "await", "defer", "go"], ..NONE },
    Lang { name: "HTML", files: &["html", "htm", "xml", "svg", "xhtml", "plist"], block: Some(("<!--", "-->")), quotes: "\"", ..NONE },
    Lang { name: "CSS", files: &["css", "scss", "less"], block: Some(("/*", "*/")), quotes: "\"'", key: Some(':'), ..NONE },
    Lang { name: "SQL", files: &["sql"], comment: &["--"], block: Some(("/*", "*/")), quotes: "'", words: &["select", "from", "where", "insert", "into", "values", "update", "set", "delete", "create", "table", "alter", "drop", "index", "join", "left", "right", "inner", "on", "group", "order", "by", "having", "limit", "and", "or", "not", "null", "as", "primary", "key", "SELECT", "FROM", "WHERE", "INSERT", "INTO", "VALUES", "UPDATE", "SET", "DELETE", "CREATE", "TABLE", "ALTER", "DROP", "INDEX", "JOIN", "LEFT", "RIGHT", "INNER", "ON", "GROUP", "ORDER", "BY", "HAVING", "LIMIT", "AND", "OR", "NOT", "NULL", "AS", "PRIMARY", "KEY"], ..NONE },
    Lang { name: "Dockerfile", files: &["dockerfile", "containerfile"], comment: &["#"], quotes: "\"'", vars: true, words: &["FROM", "RUN", "CMD", "COPY", "ADD", "ENV", "ARG", "WORKDIR", "EXPOSE", "ENTRYPOINT", "VOLUME", "USER", "LABEL", "HEALTHCHECK", "AS"], ..NONE },
    Lang { name: "Makefile", files: &["makefile", "mk"], comment: &["#"], quotes: "\"'", vars: true, key: Some(':'), words: &["ifeq", "ifneq", "ifdef", "ifndef", "else", "endif", "include"], ..NONE },
];

/// What a file is, by its name or its first line.
pub fn lang(path: &str, text: &str) -> &'static Lang {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_lowercase();
    let end = name.rsplit_once('.').map_or("", |n| n.1);
    if let Some(l) = LANGS.iter().find(|l| l.files.contains(&name.as_str()) || !end.is_empty() && l.files.contains(&end)) { return l }
    let first = text.lines().next().unwrap_or_default();
    if let Some(p) = first.strip_prefix("#!") { return if p.contains("python") { &LANGS[5] } else if p.contains("node") { &LANGS[6] } else if p.contains("php") { &LANGS[7] } else { &LANGS[0] } }
    if path.starts_with("/etc/") { return &LANGS[4] }
    &NONE
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind { Plain, Comment, Text, Number, Word, Key, Var }

fn color(ui: &Ui, k: Kind) -> Color32 {
    let (dark, light) = match k {
        Kind::Plain => return ui.visuals().text_color(),
        Kind::Comment => (0x7F8896, 0x6A7280),
        Kind::Text => (0x8FCB8B, 0x2B7A2F),
        Kind::Number => (0xD9A05B, 0x9A5A00),
        Kind::Word => (0xC792EA, 0x8A35B0),
        Kind::Key => (0x7FB4F0, 0x1F5FAE),
        Kind::Var => (0x6FD3CE, 0x0F7078),
    };
    crate::term::rgb(if ui.visuals().dark_mode { dark } else { light })
}

/// Splits a text into parts of one colour. They cover all of it, in order.
fn parts(s: &str, l: &Lang) -> Vec<(Range<usize>, Kind)> {
    let mut out: Vec<(Range<usize>, Kind)> = vec![];
    let mut add = |r: Range<usize>, k| if !r.is_empty() { match out.last_mut() { Some((last, x)) if *x == k => last.end = r.end, _ => out.push((r, k)) } };
    let is_word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    let (mut i, mut fresh, mut before) = (0, true, '\n');
    while let Some(c) = s[i..].chars().next() {
        let rest = &s[i..];
        let line = rest.find('\n').unwrap_or(rest.len());
        // `#` and `;` also stand inside words and addresses.
        let comment = l.comment.iter().any(|m| rest.starts_with(m)) && (before.is_whitespace() || rest.starts_with("//") && before != ':');
        let (n, kind) = if comment { (line, Kind::Comment) }
            else if let Some((a, b)) = l.block && rest.starts_with(a) { (rest[a.len()..].find(b).map_or(rest.len(), |n| n + a.len() + b.len()), Kind::Comment) }
            else if l.quotes.contains(c) && !(before.is_alphanumeric() && c == '\'') {
                let (mut n, mut escaped, mut closed) = (1, false, false);
                for x in rest[1..].chars() {
                    if x == '\n' && !l.long && c != '`' { break }
                    n += x.len_utf8();
                    if escaped { escaped = false } else if x == '\\' { escaped = true } else if x == c { closed = true; break }
                }
                if closed { (n, if fresh && l.name == "JSON" && rest[n..].trim_start_matches(' ').starts_with(':') { Kind::Key } else { Kind::Text }) } else { (1, Kind::Plain) }
            }
            else if l.vars && c == '$' {
                let n = 1 + if let Some(inner) = rest[1..].strip_prefix('{') { inner.find(['}', '\n']).map_or(0, |n| n + 2) } else { rest[1..].find(|x: char| !(x.is_alphanumeric() || x == '_')).unwrap_or(rest.len() - 1) };
                (n, if n > 1 { Kind::Var } else { Kind::Plain })
            }
            else if is_word(c) && c != '-' {
                let n = rest.find(|x: char| !is_word(x) && !(x == '.' && c.is_ascii_digit())).unwrap_or(rest.len());
                let w = &rest[..n];
                let key = fresh && l.key.is_some_and(|k| { let t = rest[..line].trim_start_matches(|x: char| is_word(x) || matches!(x, '.' | ' ' | '/')); t.starts_with(k) });
                (n, if key { Kind::Key } else if l.words.contains(&w) { Kind::Word } else if c.is_ascii_digit() && !l.name.is_empty() && l.name != "Text" { Kind::Number } else { Kind::Plain })
            }
            else { (c.len_utf8(), Kind::Plain) };
        add(i..i + n, kind);
        before = s[i..i + n].chars().next_back().unwrap_or(c);
        fresh = if before == '\n' { true } else { fresh && (before.is_whitespace() || kind == Kind::Key && l.name != "JSON" || matches!(c, '-' | '{' | ',')) };
        i += n;
    }
    out
}

/// Letters that count as the same when looking for a text.
fn fold(c: char) -> char { match c { 'ي' | 'ى' => 'ی', 'ك' => 'ک', c => c.to_lowercase().next().unwrap_or(c) } }

/// Where `what` stands in `s`, in bytes.
fn matches(s: &str, what: &str) -> Vec<Range<usize>> {
    let want: Vec<char> = what.chars().map(fold).collect();
    let Some(first) = want.first() else { return vec![] };
    let (mut out, mut end) = (vec![], 0);
    for (i, c) in s.char_indices() {
        if i < end || fold(c) != *first { continue }
        let mut it = s[i..].chars();
        if want.iter().all(|w| it.next().is_some_and(|c| fold(c) == *w)) { end = s.len() - it.as_str().len(); out.push(i..end) }
    }
    out
}

fn byte(s: &str, char: usize) -> usize { s.char_indices().nth(char).map_or(s.len(), |c| c.0) }
fn chars(s: &str, byte: usize) -> usize { s[..byte].chars().count() }

/// What one more step to the right is in this text.
fn step(s: &str, l: &Lang) -> String {
    if l.name == "Makefile" { return "\t".into() }
    let mut least = 0;
    for x in s.lines().take(2000) {
        if x.starts_with('\t') { return "\t".into() }
        let n = x.len() - x.trim_start_matches(' ').len();
        if n > 1 && n < x.len() && (least == 0 || n < least) { least = n }
    }
    " ".repeat(match least { 0 | 9.. => if l.name == "YAML" || l.name == "JSON" { 2 } else { 4 }, n => n })
}

/// Changes the lines that a selection touches. Returns the new selection, in bytes.
fn change_lines(s: &mut String, sel: Range<usize>, change: impl Fn(&str) -> String) -> Range<usize> {
    let from = s[..sel.start].rfind('\n').map_or(0, |i| i + 1);
    // A selection that ends at the beginning of a line does not mean that line.
    let last = if sel.end > sel.start && s[..sel.end].ends_with('\n') { sel.end - 1 } else { sel.end };
    let to = s[last..].find('\n').map_or(s.len(), |i| i + last);
    let new = s[from..to].split('\n').map(change).collect::<Vec<_>>().join("\n");
    s.replace_range(from..to, &new);
    from..from + new.len()
}

fn toggle_comment(s: &mut String, sel: Range<usize>, mark: &str) -> Range<usize> {
    let from = s[..sel.start].rfind('\n').map_or(0, |i| i + 1);
    let to = s[sel.end..].find('\n').map_or(s.len(), |i| i + sel.end);
    let all = s[from..to].lines().filter(|l| !l.trim().is_empty()).all(|l| l.trim_start().starts_with(mark));
    change_lines(s, sel, |l| {
        if l.trim().is_empty() { return l.into() }
        let (space, text) = l.split_at(l.len() - l.trim_start().len());
        if all { let t = &text[mark.len()..]; format!("{space}{}", t.strip_prefix(' ').unwrap_or(t)) } else { format!("{space}{mark} {text}") }
    })
}

#[derive(Default)]
struct Find { text: String, new: String, replace: bool, at: usize, focus: bool }

/// `real` has the colours of a text that is drawn here and not by the text field, because letters in it run from right to left.
struct Drawn { real: Option<LayoutJob>, text: String, find: String, at: usize, dark: bool, size: f32, wrap: bool, width: f32, job: LayoutJob }

pub struct Code {
    pub text: String,
    pub lang: &'static Lang,
    pub wrap: bool,
    /// Line numbers, and the bar with place and kind.
    pub full: bool,
    pub focus: bool,
    find: Option<Find>,
    line: Option<String>,
    /// To be selected in the next frame, in characters, and whether to go there.
    select: Option<Range<usize>>,
    drawn: Option<Box<Drawn>>,
    place: (usize, usize),
}

impl Code {
    pub fn new(text: String, lang: &'static Lang) -> Self { Self { text, lang, wrap: false, full: true, focus: true, find: None, line: None, select: Some(0..0), drawn: None, place: (1, 1) } }

    pub fn search(&mut self, replace: bool) { let f = self.find.get_or_insert_default(); (f.focus, f.replace) = (true, f.replace || replace); self.line = None }

    pub fn go_to_line(&mut self) { (self.line, self.find) = (Some(String::new()), None) }

    /// Escape belongs to the bar at the top while it is open.
    pub fn takes_escape(&self) -> bool { self.find.is_some() || self.line.is_some() }

    pub fn cursor_to_end(&mut self) { let n = self.text.chars().count(); self.select = Some(n..n) }

    /// The editor in the given space.
    pub fn ui(&mut self, ui: &mut Ui, id: Id, size: f32, height: f32) {
        let end = ui.cursor().top() + height;
        let focused = ui.memory(|m| m.has_focus(id));
        if self.full { self.keys(ui, id, focused) }
        let was = self.takes_escape();
        self.find_bar(ui);
        self.line_bar(ui);
        if was && !self.takes_escape() { self.focus = true }
        if focused { self.typing(ui, id) }

        let bar = if self.full { 26.0 } else { 0.0 };
        let room = (end - ui.cursor().top() - bar).max(60.0);
        let font = FontId::monospace(size);
        let digits = self.text.bytes().filter(|b| *b == b'\n').count().max(9).to_string().len().max(2);
        let gutter = if self.full { (ui.ctx().fonts_mut(|f| f.glyph_width(&font, '0')) * digits as f32 + 22.0).min(120.0) } else { 8.0 };
        let wrap = self.wrap || !self.full;
        let (text, back) = (ui.visuals().weak_text_color(), ui.visuals().extreme_bg_color);
        let go = self.select.take();
        if let Some(r) = &go {
            let mut s = TextEditState::load(ui.ctx(), id).unwrap_or_default();
            s.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(r.start), CCursor::new(r.end))));
            s.store(ui.ctx(), id);
        }
        let edge = ui.visuals().widgets.noninteractive.bg_stroke;
        egui::Frame::new().fill(back).stroke(edge).corner_radius(6).show(ui, |ui| {
            egui::ScrollArea::new([!wrap, true]).id_salt(id.with("area")).max_height(room).min_scrolled_height(room).auto_shrink(false).show(ui, |ui| {
                let view = ui.clip_rect();
                let (space, lang) = (ui.available_size(), self.lang);
                let found = self.find.as_ref().map(|f| (f.text.clone(), f.at)).unwrap_or_default();
                let drawn = &mut self.drawn;
                let mut layout = |ui: &Ui, b: &dyn egui::TextBuffer, width: f32| {
                    let (s, dark) = (b.as_str(), ui.visuals().dark_mode);
                    let width = if wrap { width } else { f32::INFINITY };
                    if drawn.as_ref().is_none_or(|d| d.text != s || d.find != found.0 || d.at != found.1 || d.dark != dark || d.size != size || d.wrap != wrap || d.width != width) {
                        let (mut job, real) = hide_rtl(job(ui, s, lang, &font, &found), &font);
                        job.wrap.max_width = width;
                        *drawn = Some(Box::new(Drawn { real, text: s.into(), find: found.0.clone(), at: found.1, dark, size, wrap, width, job }));
                    }
                    ui.ctx().fonts_mut(|f| f.layout_job(drawn.as_ref().expect("made above").job.clone()))
                };
                // Its own cursor and selection would be in the wrong place there.
                let mixed = self.text.chars().any(bidi::is_rtl);
                let chosen = ui.visuals().selection.bg_fill;
                if mixed { let v = ui.visuals_mut(); (v.text_cursor.stroke.color, v.selection.bg_fill, v.selection.stroke.color) = (Color32::TRANSPARENT, Color32::TRANSPARENT, Color32::TRANSPARENT) }
                let out = egui::TextEdit::multiline(&mut self.text).id(id).code_editor().frame(egui::Frame::new().inner_margin(egui::Margin { left: gutter as i8, right: 8, top: 6, bottom: 6 }))
                    .desired_width(if wrap { space.x } else { f32::INFINITY }).min_size(vec2(space.x, room - 2.0)).layouter(&mut layout).show(ui);
                if std::mem::take(&mut self.focus) { out.response.request_focus() }
                let at = out.galley_pos.to_vec2();
                let mut range = out.cursor_range;
                if mixed && let Some(real) = self.drawn.as_ref().and_then(|d| d.real.as_ref()) {
                    let rows = Rows { text: &self.text, real, galley: &out.galley, at };
                    if let Some(r) = rows.mouse(ui, &out.response, range) {
                        range = Some(r);
                        let mut s = TextEditState::load(ui.ctx(), id).unwrap_or_default();
                        s.cursor.set_char_range(range);
                        s.store(ui.ctx(), id);
                    }
                    rows.paint(ui, view, range.filter(|_| out.response.has_focus()), chosen);
                }
                let cursor = range.map(|r| r.primary);
                if let Some(c) = cursor {
                    let i = byte(&self.text, c.index.into());
                    let start = self.text[..i].rfind('\n').map_or(0, |n| n + 1);
                    self.place = (self.text[..i].matches('\n').count() + 1, self.text[start..i].chars().count() + 1);
                }
                if go.is_some() && let Some(c) = cursor { ui.scroll_to_rect(out.galley.pos_from_cursor(c).translate(at).expand2(vec2(30.0, 60.0)), None) }
                if !self.full { return }
                // Stays in place when long lines are scrolled sideways.
                let p = ui.painter_at(view);
                let left = egui::Rect::from_min_max(view.min, egui::pos2(view.left() + gutter - 8.0, view.bottom()));
                p.rect_filled(left, 0.0, back);
                let small = FontId::monospace(size * 0.9);
                let (mut n, mut first) = (1, true);
                for r in &out.galley.rows {
                    let y = r.rect().translate(at).y_range();
                    if y.min > view.bottom() { break }
                    if first && y.max >= view.top() {
                        let here = n == self.place.0 && out.response.has_focus();
                        p.text(egui::pos2(left.right() - 6.0, y.center()), egui::Align2::RIGHT_CENTER, n.to_string(), small.clone(), if here { theme::ACCENT } else { text });
                    }
                    first = r.ends_with_newline;
                    n += usize::from(first);
                }
            });
        });
        if self.full {
            ui.horizontal(|ui| {
                ui.weak(format!("Line {}, column {}", self.place.0, self.place.1));
                ui.weak("·");
                ui.weak(theme::count(self.text.matches('\n').count() + 1, "line", "lines"));
                ui.weak("·");
                ui.weak(self.lang.name);
            });
        }
    }

    fn keys(&mut self, ui: &Ui, id: Id, focused: bool) {
        let hit = |m, k| ui.input_mut(|i| i.consume_key(m, k));
        if hit(Modifiers::COMMAND, Key::F) {
            // What is selected is probably what is looked for.
            let chosen = TextEditState::load(ui.ctx(), id).and_then(|s| s.cursor.char_range()).map(|r| { let r = r.as_sorted_char_range(); self.text[byte(&self.text, r.start.into())..byte(&self.text, r.end.into())].to_owned() }).filter(|t| focused && !t.is_empty() && !t.contains('\n') && t.len() < 200);
            self.search(false);
            if let (Some(t), Some(f)) = (chosen, &mut self.find) { f.text = t }
        }
        if hit(Modifiers::COMMAND, Key::H) { self.search(true) }
        if hit(Modifiers::COMMAND, Key::G) { self.go_to_line() }
        if hit(Modifiers::NONE, Key::F3) { self.step(false) }
        if hit(Modifiers::SHIFT, Key::F3) { self.step(true) }
    }

    /// Keys that work with whole lines.
    fn typing(&mut self, ui: &Ui, id: Id) {
        // In a Persian line the arrow to the left goes forward.
        if let Some(c) = TextEditState::load(ui.ctx(), id).and_then(|s| s.cursor.char_range()) {
            if bidi::is_from_right(self.line_at(c.primary.index.into())) {
                ui.input_mut(|i| for e in &mut i.events { if let egui::Event::Key { key, .. } = e { match key { Key::ArrowLeft => *key = Key::ArrowRight, Key::ArrowRight => *key = Key::ArrowLeft, _ => {} } } });
            }
        }
        let Some(sel) = TextEditState::load(ui.ctx(), id).and_then(|s| s.cursor.char_range()).map(|r| { let r = r.as_sorted_char_range(); byte(&self.text, r.start.into())..byte(&self.text, r.end.into()) }) else { return };
        let lines = self.text[sel.clone()].contains('\n');
        let mut new = None;
        if let Some(mark) = self.lang.comment.first() && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Slash)) {
            let (before, len) = (sel.start, self.text.len());
            let r = toggle_comment(&mut self.text, sel.clone(), mark);
            // Without a selection the cursor stays at its letter.
            new = Some(if sel.is_empty() { let i = (before + self.text.len()).saturating_sub(len).clamp(r.start, r.end); let i = (i..=r.end).find(|i| self.text.is_char_boundary(*i)).unwrap_or(r.end); i..i } else { r });
        }
        else if lines && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab)) {
            let by = step(&self.text, self.lang);
            new = Some(change_lines(&mut self.text, sel.clone(), |l| if l.is_empty() { String::new() } else { format!("{by}{l}") }));
        } else if ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Tab)) {
            let by = step(&self.text, self.lang);
            let r = change_lines(&mut self.text, sel.clone(), |l| l.strip_prefix(by.as_str()).unwrap_or_else(|| if by == "\t" { l } else { let n = l.len() - l.trim_start_matches(' ').len(); &l[n.min(by.len())..] }).into());
            new = Some(if lines { r } else { r.end..r.end });
        } else {
            let start = self.text[..sel.start].rfind('\n').map_or(0, |i| i + 1);
            let before = &self.text[start..sel.start];
            let space = &before[..before.len() - before.trim_start_matches([' ', '\t']).len()];
            let by = step(&self.text, self.lang);
            // A new line begins below the one before.
            ui.input_mut(|i| for e in &mut i.events {
                if let egui::Event::Key { key, pressed: true, modifiers, .. } = e && modifiers.is_none() {
                    match key { Key::Enter if !space.is_empty() => *e = egui::Event::Text(format!("\n{space}")), Key::Tab => *e = egui::Event::Text(by.clone()), _ => {} }
                }
            });
        }
        if let Some(r) = new { self.select = Some(chars(&self.text, r.start)..chars(&self.text, r.end)) }
    }

    fn line_at(&self, char: usize) -> &str {
        let i = byte(&self.text, char);
        let start = self.text[..i].rfind('\n').map_or(0, |n| n + 1);
        &self.text[start..self.text[i..].find('\n').map_or(self.text.len(), |n| n + i)]
    }

    fn step(&mut self, back: bool) {
        let Some(f) = &mut self.find else { return };
        let all = matches(&self.text, &f.text);
        if all.is_empty() { return }
        f.at = (f.at.min(all.len() - 1) + if back { all.len() - 1 } else { 1 }) % all.len();
        let m = all[f.at].clone();
        self.show(&m);
    }

    fn show(&mut self, r: &Range<usize>) { self.select = Some(chars(&self.text, r.start)..chars(&self.text, r.end)) }

    fn find_bar(&mut self, ui: &mut Ui) {
        let Some(mut f) = self.find.take() else { return };
        let (mut keep, mut to) = (true, None);
        let mut all = matches(&self.text, &f.text);
        ui.horizontal(|ui| {
            if theme::icon_button(ui, if f.replace { icon::CARET_DOWN } else { icon::CARET_RIGHT }, "Replace (Ctrl+H)").clicked() { f.replace = !f.replace }
            let r = ui.add(egui::TextEdit::singleline(&mut f.text).hint_text("Find").desired_width(230.0));
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Find"));
            if std::mem::take(&mut f.focus) { r.request_focus() }
            if r.changed() {
                all = matches(&self.text, &f.text);
                // Goes on from where the user is.
                let line = self.text.split_inclusive('\n').take(self.place.0 - 1).map(str::len).sum::<usize>();
                f.at = all.iter().position(|m| m.start >= line).unwrap_or(0);
                to = all.get(f.at).cloned();
            }
            let n = all.len();
            f.at = f.at.min(n.saturating_sub(1));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let back = enter && ui.input(|i| i.modifiers.shift) | theme::icon_button(ui, icon::CARET_UP, "Previous (Shift+Enter)").clicked();
            let next = enter && !back | theme::icon_button(ui, icon::CARET_DOWN, "Next (Enter)").clicked();
            if enter { r.request_focus() }
            if n > 0 && (back || next) { f.at = (f.at + if back { n - 1 } else { 1 }) % n; to = all.get(f.at).cloned() }
            if n > 0 { ui.weak(format!("{} of {n}", f.at + 1)); } else if !f.text.is_empty() { ui.colored_label(theme::warn(ui), "Not found"); }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| if theme::icon_button(ui, icon::X, "Close (Esc)").clicked() { keep = false });
        });
        if f.replace {
            ui.horizontal(|ui| {
                ui.add_space(34.0);
                let r = ui.add(egui::TextEdit::singleline(&mut f.new).hint_text("Replace with").desired_width(230.0));
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Replace with"));
                let some = !all.is_empty();
                if ui.add_enabled(some, egui::Button::new("Replace")).clicked() && let Some(m) = all.get(f.at) {
                    let next = m.start + f.new.len();
                    self.text.replace_range(m.clone(), &f.new);
                    all = matches(&self.text, &f.text);
                    f.at = all.iter().position(|m| m.start >= next).unwrap_or(0);
                    to = all.get(f.at).cloned();
                }
                if ui.add_enabled(some, egui::Button::new(format!("Replace all ({})", all.len()))).clicked() { for m in all.iter().rev() { self.text.replace_range(m.clone(), &f.new) } }
            });
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) { keep = false }
        ui.add_space(4.0);
        if let Some(m) = to { self.show(&m) }
        if keep { self.find = Some(f) }
    }

    fn line_bar(&mut self, ui: &mut Ui) {
        let Some(t) = &mut self.line else { return };
        let mut done = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        let mut go = false;
        ui.horizontal(|ui| {
            ui.label("Go to line");
            let r = ui.add(egui::TextEdit::singleline(t).desired_width(80.0));
            if t.is_empty() && !r.lost_focus() { r.request_focus() }
            go = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) | ui.button("Go").clicked();
            done |= r.lost_focus() && !go;
        });
        if go && let Ok(n) = t.trim().parse::<usize>() {
            let at = chars(&self.text, self.text.split_inclusive('\n').take(n.max(1) - 1).map(str::len).sum());
            self.select = Some(at..at);
        }
        if go || done { (self.line, self.focus) = (None, true) }
    }
}

fn job(ui: &Ui, s: &str, l: &Lang, font: &FontId, (find, at): &(String, usize)) -> LayoutJob {
    // Colours would make very large files slow.
    let all = if s.len() < 400_000 { parts(s, l) } else { vec![(0..s.len(), Kind::Plain)] };
    let found = matches(s, find);
    let mut cuts = found.iter().enumerate().peekable();
    let mut job = LayoutJob { text: s.into(), ..LayoutJob::default() };
    let mut add = |r: Range<usize>, k: Kind, hit: Option<usize>| if !r.is_empty() {
        let mut format = TextFormat::simple(font.clone(), color(ui, k));
        if let Some(i) = hit { (format.color, format.background) = (Color32::BLACK, crate::term::rgb(if i == *at { 0xF2A03D } else { 0xE8D27A })) }
        job.sections.push(egui::text::LayoutSection { leading_space: 0.0, wrap_indent: Default::default(), byte_range: egui::text::ByteIndex(r.start)..egui::text::ByteIndex(r.end), format });
    };
    for (r, k) in all {
        let mut from = r.start;
        while from < r.end {
            while cuts.next_if(|(_, m)| m.end <= from).is_some() {}
            let Some((i, m)) = cuts.peek().filter(|(_, m)| m.start < r.end) else { add(from..r.end, k, None); break };
            if m.start > from { add(from..m.start, k, None) }
            let end = m.end.min(r.end);
            add(m.start.max(from)..end, k, Some(*i));
            from = end;
        }
    }
    job
}

/// For a text with right-to-left letters: something invisible to work with, and how it should look.
///
/// The interface library loses count of joined letters, and then puts the cursor in the wrong place or
/// even outside of the text. So it gets a text with as many letters that do not join.
fn hide_rtl(job: LayoutJob, font: &FontId) -> (LayoutJob, Option<LayoutJob>) {
    if !job.text.chars().any(bidi::is_rtl) { return (job, None) }
    let plain = |c: char| if bidi::is_rtl(c) || bidi::is_control(c) || matches!(c, '\u{200B}'..='\u{200D}') { 'x' } else { c };
    (LayoutJob::simple(job.text.chars().map(plain).collect(), font.clone(), Color32::TRANSPARENT, f32::INFINITY), Some(job))
}

/// The rows of a text field in which some letters run from right to left.
struct Rows<'a> { text: &'a str, real: &'a LayoutJob, galley: &'a egui::Galley, at: egui::Vec2 }

/// A row: its letters, and where it is in the text.
struct Line<'a> { row: usize, chars: Range<usize>, bytes: Range<usize>, line: &'a str, y: egui::Rangef }

/// Letters that are drawn together, and the places before each of them and behind the last one.
struct Piece { chars: Range<usize>, galley: std::sync::Arc<egui::Galley>, x: f32, edges: Vec<f32> }

impl<'a> Rows<'a> {
    fn lines(&self) -> Vec<Line<'a>> {
        let (mut out, mut char, mut from, mut start) = (vec![], 0, 0, 0);
        for (row, r) in self.galley.rows.iter().enumerate() {
            let n = r.glyphs.len();
            let to = from + byte(&self.text[from..], n);
            let end = self.text[start..].find('\n').map_or(self.text.len(), |i| i + start);
            let line = &self.text[start..end];
            out.push(Line { row, chars: char..char + n, bytes: from..to, line, y: r.rect().translate(self.at).y_range() });
            (char, from) = (char + n, to);
            if r.ends_with_newline && self.text[from..].starts_with('\n') { char += 1; from += 1; start = from }
        }
        out
    }

    fn pieces(&self, ui: &Ui, l: &Line) -> Vec<Piece> {
        let row = &self.text[l.bytes.clone()];
        let mut x = self.at.x;
        bidi::visual(l.line, row).into_iter().map(|(r, rtl)| {
            let bytes = l.bytes.start + byte(row, r.start)..l.bytes.start + byte(row, r.end);
            let mut job = LayoutJob::default();
            job.wrap.max_width = f32::INFINITY;
            let first = self.real.sections.partition_point(|s| s.byte_range.end.0 <= bytes.start);
            for s in self.real.sections[first..].iter().take_while(|s| s.byte_range.start.0 < bytes.end) {
                let part = &self.text[s.byte_range.start.0.max(bytes.start)..s.byte_range.end.0.min(bytes.end)];
                // Brackets open to the other side.
                let turned: String = if rtl && r.len() == 1 { part.chars().map(bidi::mirrored).collect() } else { part.into() };
                job.append(&turned, 0.0, s.format.clone());
            }
            let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
            let width = galley.size().x;
            let glyphs = galley.rows.first().map(|r| &r.glyphs[..]).unwrap_or_default();
            let n = r.len();
            let edges = (0..=n).map(|i| x + if rtl { if i == n { 0.0 } else { glyphs.get(n - 1 - i).map_or(0.0, |g| g.max_x()) } } else { glyphs.get(i).map_or(width, |g| g.pos.x) }).collect();
            let p = Piece { chars: l.chars.start + r.start..l.chars.start + r.end, galley, x, edges };
            x += width;
            p
        }).collect()
    }

    /// The letter closest to a place.
    fn hit(&self, ui: &Ui, p: egui::Pos2) -> usize {
        let lines = self.lines();
        let Some(l) = lines.iter().find(|l| p.y < l.y.max).or(lines.last()) else { return 0 };
        self.pieces(ui, l).iter().flat_map(|q| q.edges.iter().enumerate().map(|(i, x)| ((x - p.x).abs(), q.chars.start + i))).min_by(|a, b| a.0.total_cmp(&b.0)).map_or(l.chars.start, |m| m.1)
    }

    /// The selection that the mouse makes.
    fn mouse(&self, ui: &Ui, r: &egui::Response, old: Option<CCursorRange>) -> Option<CCursorRange> {
        let p = r.interact_pointer_pos()?;
        let (pressed, shift) = ui.input(|i| (i.pointer.primary_pressed(), i.modifiers.shift));
        let key = r.id.with("anchor");
        if r.triple_clicked() { return None }
        let i = self.hit(ui, p);
        if r.double_clicked() {
            let all: Vec<char> = self.text.chars().collect();
            let word = |c: &char| c.is_alphanumeric() || matches!(c, '_' | '\u{200c}') || !c.is_whitespace() && !c.is_ascii_punctuation() && bidi::is_rtl(*c);
            let i = i.min(all.len());
            let a = i - all[..i].iter().rev().take_while(|c| word(c)).count();
            let b = i + all[i..].iter().take_while(|c| word(c)).count();
            return Some(CCursorRange::two(CCursor::new(a), CCursor::new(b)));
        }
        if !r.is_pointer_button_down_on() { return None }
        if pressed { let from = old.filter(|_| shift).map_or(i, |o| o.secondary.index.into()); ui.data_mut(|d| { d.insert_temp(key, from); }) }
        // Between two clicks on a word nothing has to change.
        let from = ui.data(|d| d.get_temp::<usize>(key))?;
        Some(CCursorRange::two(CCursor::new(from), CCursor::new(i)))
    }

    fn paint(&self, ui: &Ui, view: egui::Rect, range: Option<CCursorRange>, chosen: Color32) {
        let p = ui.painter_at(view);
        let sel = range.map(|r| { let r = r.as_sorted_char_range(); r.start.into()..r.end.into() }).unwrap_or(0..0);
        let cursor: Option<usize> = range.map(|r| r.primary.index.into());
        for l in self.lines() {
            if l.y.max < view.top() { continue }
            if l.y.min > view.bottom() { break }
            let r = sel.start.max(l.chars.start)..sel.end.min(l.chars.end);
            let bar = |a: f32, b: f32, c| { p.rect_filled(egui::Rect::from_x_y_ranges(a.min(b)..=a.max(b), l.y), 0.0, c); };
            let mut x = self.at.x;
            let pieces = self.pieces(ui, &l);
            for q in &pieces {
                let r = r.start.max(q.chars.start)..r.end.min(q.chars.end);
                if r.start < r.end { bar(q.edges[r.start - q.chars.start], q.edges[r.end - q.chars.start], chosen) }
                p.galley(egui::pos2(q.x, l.y.min), q.galley.clone(), Color32::PLACEHOLDER);
            }
            // Behind the letter that was typed last.
            if let Some(c) = cursor {
                let before = pieces.iter().find(|q| c > q.chars.start && c <= q.chars.end).or(pieces.iter().find(|q| q.chars.contains(&c)));
                if let Some(q) = before { x = q.edges[c - q.chars.start] }
            }
            let here = cursor.is_some_and(|c| l.chars.contains(&c) || c == l.chars.end && (self.galley.rows[l.row].ends_with_newline || l.row + 1 == self.galley.rows.len()));
            if here { p.vline(x, l.y, (2.0, ui.visuals().strong_text_color())); }
        }
    }
}

/// What Ctrl+F and the others do, for whoever shows the editor.
pub fn help(ui: &mut Ui) {
    ui.label(RichText::new("Ctrl+F find    Ctrl+H replace    Ctrl+G line    Ctrl+Z undo    Ctrl+/ comment").size(12.0).weak());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(s: &str, l: &Lang) -> Vec<(String, Kind)> {
        let p = parts(s, l);
        assert_eq!(p.iter().map(|p| &s[p.0.clone()]).collect::<String>(), s, "nothing is lost");
        p.into_iter().filter(|p| p.1 != Kind::Plain).map(|p| (s[p.0].to_owned(), p.1)).collect()
    }

    #[test]
    fn colours_what_people_edit() {
        let k = |s: &str, k| (s.to_owned(), k);
        assert_eq!(seen("if [ -f \"$X\" ]; then # yes\n  echo ${HOME}#no 'a\nb'\nfi", &SHELL), [k("if", Kind::Word), k("\"$X\"", Kind::Text), k("then", Kind::Word), k("# yes", Kind::Comment), k("echo", Kind::Word), k("${HOME}", Kind::Var), k("'a\nb'", Kind::Text), k("fi", Kind::Word)]);
        assert_eq!(seen("  my-key: true # گزارش\n- port: 80", lang("a.yml", "")), [k("my-key", Kind::Key), k("true", Kind::Word), k("# گزارش", Kind::Comment), k("port", Kind::Key), k("80", Kind::Number)]);
        assert_eq!(seen("{ \"a\": \"b\" }", lang("x.json", "")), [k("\"a\"", Kind::Key), k("\"b\"", Kind::Text)]);
        // Something open at the end, and a lonely sign, must not break it.
        for s in ["\"", "$", "${", "/* x", "'\\", "it's 5"] { for l in LANGS.iter().chain([&NONE]) { seen(s, l); } }
        assert_eq!([lang("/etc/nginx/nginx.conf", "").name, lang("/root/.bashrc", "").name, lang("run", "#!/usr/bin/env python3\n").name, lang("/etc/hosts", "").name, lang("Dockerfile", "").name, lang("notes", "").name], ["Configuration", "Shell", "Python", "Configuration", "Dockerfile", "Text"]);
    }

    /// Draws the editor with some texts and moves the cursor through them.
    #[test]
    fn shows_text_in_both_directions() {
        for text in ["", "سلام", "# تنظیمات برای example.com است\nserver {\n\tlisten 80; # می\u{200c}شود\n}\n", "لا\u{64e} إله ۱۲۳\n\nab", "plain\n"] {
            let ctx = egui::Context::default();
            let mut code = Code::new(text.into(), &SHELL);
            for n in 0..text.chars().count() + 3 {
                let mut input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0))), ..Default::default() };
                let at = egui::pos2(60.0 + n as f32 * 7.0, 20.0);
                input.events.push(egui::Event::PointerMoved(at));
                if n > 1 { input.events.push(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: n % 2 == 0, modifiers: Modifiers::NONE }) }
                let mut out = ctx.run_ui(input, |ui| {
                    code.ui(ui, Id::unique("code"), 14.0, 250.0);
                    if let Some(r) = code.drawn.as_ref().and_then(|d| d.real.as_ref()).map(|real| {
                        let galley = ui.ctx().fonts_mut(|f| f.layout_job(code.drawn.as_ref().expect("drawn").job.clone()));
                        let rows = Rows { text: &code.text, real, galley: &galley, at: egui::Vec2::ZERO };
                        let lines = rows.lines();
                        assert_eq!(lines.last().map(|l| l.chars.end), Some(text.chars().count()), "all letters of {text:?}");
                        lines.iter().map(|l| rows.pieces(ui, l).iter().map(|p| p.chars.len()).sum::<usize>()).sum::<usize>()
                    }) { assert_eq!(r, text.chars().filter(|c| *c != '\n').count(), "each letter is drawn once") }
                });
                out.textures_delta.clear();
            }
            assert_eq!(code.text, text);
        }
    }

    #[test]
    fn finds_and_changes_lines() {
        assert_eq!(matches("Port port پورت ك", "PORT"), [0..4, 5..9]);
        assert_eq!(matches("كتاب", "کتاب").len(), 1);
        assert_eq!(matches("aaaa", "aa"), [0..2, 2..4]);
        let mut s = "a:\n  b: 1\n\n  c: 2\n".to_owned();
        assert_eq!(step(&s, &NONE), "  ");
        let r = toggle_comment(&mut s, 3..17, "#");
        assert_eq!(s, "a:\n  # b: 1\n\n  # c: 2\n");
        toggle_comment(&mut s, r, "#");
        assert_eq!(s, "a:\n  b: 1\n\n  c: 2\n");
        // The line after the selection stays as it is.
        assert_eq!(change_lines(&mut s, 0..3, |l| format!("  {l}")), 0..4);
        assert_eq!(s, "  a:\n  b: 1\n\n  c: 2\n");
    }
}
