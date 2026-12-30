//! Terminal emulation on top of `alacritty_terminal`.

use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};

use alacritty_terminal::{
    Term,
    event::{Event as TermEvent, EventListener},
    grid::Dimensions,
    index::{Column, Line, Point},
    term::{Config, cell::Flags},
    vte::ansi::{CursorShape, CursorStyle, Processor, StdSyncHandler},
};
use encoding_rs::{Decoder, Encoding, UTF_8};
use tokio::sync::mpsc;

/// Encodings of old servers to choose from, by name. Empty means UTF-8.
pub const ENCODINGS: [(&str, &str); 11] = [
    ("", "UTF-8 (all languages)"), ("windows-1256", "Windows-1256 (Persian, Arabic)"), ("iso-8859-6", "ISO 8859-6 (Arabic)"), ("windows-1252", "Windows-1252 (Western Europe)"),
    ("windows-1251", "Windows-1251 (Cyrillic)"), ("koi8-r", "KOI8-R (Russian)"), ("windows-1254", "Windows-1254 (Turkish)"), ("windows-1255", "Windows-1255 (Hebrew)"),
    ("gb18030", "GB18030 (Chinese)"), ("shift_jis", "Shift JIS (Japanese)"), ("euc-kr", "EUC-KR (Korean)"),
];

fn named(name: &str) -> &'static Encoding { Encoding::for_label(name.as_bytes()).unwrap_or(UTF_8) }

/// What was typed, in the server's encoding. Letters it does not have become the closest ones.
fn encode(e: &'static Encoding, bytes: Vec<u8>) -> Vec<u8> {
    if e == UTF_8 || bytes.is_ascii() { return bytes }
    let Ok(text) = std::str::from_utf8(&bytes) else { return bytes };
    let mut out = Vec::with_capacity(text.len());
    let mut buf = [0; 4];
    for c in text.chars() {
        let close = match c { 'ی' => 'ي', 'ک' => 'ك', '۰'..='۹' => char::from(b'0' + (c as u32 - '۰' as u32) as u8), _ => '?' };
        let done = [c, close].into_iter().find_map(|c| { let (b, _, bad) = e.encode(c.encode_utf8(&mut buf)); (!bad).then(|| b.into_owned()) });
        out.extend(done.unwrap_or_else(|| b"?".to_vec()));
    }
    out
}

pub(crate) fn typed(encoding: &str, text: String) -> Vec<u8> { encode(named(encoding), text.into_bytes()) }

pub(crate) fn is_utf8(encoding: &str) -> bool { named(encoding) == UTF_8 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size { pub cols: usize, pub rows: usize }

impl Dimensions for Size {
    fn total_lines(&self) -> usize { self.rows }
    fn screen_lines(&self) -> usize { self.rows }
    fn columns(&self) -> usize { self.cols }
}

/// Forwards the emulator's own replies (cursor reports and so on) to the server.
///
/// OSC 52 clipboard requests are dropped on purpose: otherwise any program on the server, or a
/// file shown with `cat`, could read or replace the local clipboard.
#[derive(Clone)]
pub struct Replies(mpsc::UnboundedSender<Input>);

impl EventListener for Replies {
    fn send_event(&self, event: TermEvent) {
        if let TermEvent::PtyWrite(text) = event {
            let _ = self.0.send(Input::Data(text.into_bytes()));
        }
    }
}

#[derive(Debug)]
pub enum Input {
    Data(Vec<u8>),
    Resize(Size),
}

/// A terminal on screen and the way to its remote end.
pub struct Shell { pub terminal: Arc<Mutex<Terminal>>, input: mpsc::UnboundedSender<Input>, encoding: Mutex<&'static Encoding> }

impl Shell {
    /// The receiver gets everything typed or answered.
    /// `encoding` is the name of the server's text encoding; empty for UTF-8.
    pub fn new(size: Size, encoding: &str) -> (Self, mpsc::UnboundedReceiver<Input>) {
        let (input, rx) = mpsc::unbounded_channel();
        let encoding = named(encoding);
        (Self { terminal: Arc::new(Mutex::new(Terminal::new(size, encoding, input.clone()))), input, encoding: Mutex::new(encoding) }, rx)
    }

    pub fn send(&self, bytes: impl Into<Vec<u8>>) {
        let _ = self.input.send(Input::Data(encode(*self.encoding.lock().expect("lock"), bytes.into())));
    }

    /// Changes the encoding of a running terminal. What is on screen stays as it is.
    pub fn set_encoding(&self, name: &str) {
        let e = named(name);
        *self.encoding.lock().expect("lock") = e;
        self.terminal.lock().expect("lock").decoder = decoder(e);
    }

    pub fn resize(&self, size: Size) {
        self.terminal.lock().expect("lock").term.resize(size);
        let _ = self.input.send(Input::Resize(size));
    }
}

/// A terminal inside a session that can also do other things, such as show files.
pub struct Console { pub shell: Shell, closed: Arc<AtomicBool> }

/// The engine's side of a [`Console`].
pub(crate) struct Opened {
    pub size: Size,
    pub terminal: Arc<Mutex<Terminal>>,
    pub closed: Arc<AtomicBool>,
    pub input: mpsc::UnboundedReceiver<Input>,
}

impl Console {
    pub(crate) fn new(size: Size, encoding: &str) -> (Self, Opened) {
        let (shell, input) = Shell::new(size, encoding);
        let closed = Arc::<AtomicBool>::default();
        let opened = Opened { size, terminal: shell.terminal.clone(), closed: closed.clone(), input };
        (Self { shell, closed }, opened)
    }

    /// Whether the remote side has ended it.
    pub fn is_closed(&self) -> bool { self.closed.load(Ordering::Relaxed) }
}

impl std::ops::Deref for Console {
    type Target = Shell;
    fn deref(&self) -> &Shell { &self.shell }
}

pub struct Terminal {
    /// Counts what was shown, so that a search knows when to look again.
    pub changes: u64,
    pub term: Term<Replies>,
    parser: Processor<StdSyncHandler>,
    /// Turns the server's encoding into UTF-8, where it is another one.
    decoder: Option<Decoder>,
    /// A file that gets everything shown, as plain text.
    record: Option<(std::fs::File, Plain)>,
}

fn decoder(e: &'static Encoding) -> Option<Decoder> { (e != UTF_8).then(|| e.new_decoder_without_bom_handling()) }

/// Where a text with control sequences is, to leave these out.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Plain { Text, Escape, Control, String, StringEscape, One }

fn record(to: &mut Option<(std::fs::File, Plain)>, bytes: &[u8]) {
    let Some((file, state)) = to else { return };
    let mut out = Vec::with_capacity(bytes.len());
    for b in bytes {
        *state = match (*state, b) {
            (Plain::String, 7) | (Plain::StringEscape, b'\\') | (Plain::One, _) => Plain::Text,
            (Plain::String, 0x1B) => Plain::StringEscape,
            (Plain::String | Plain::StringEscape, _) => Plain::String,
            (_, 0x1B) => Plain::Escape,
            (Plain::Escape, b'[') => Plain::Control,
            (Plain::Escape, b']' | b'P' | b'X' | b'^' | b'_') => Plain::String,
            (Plain::Escape, b'(' | b')' | b'*' | b'+' | b'#' | b'%' | b' ') => Plain::One,
            (Plain::Escape, _) | (Plain::Control, 0x40..=0x7E) => Plain::Text,
            (Plain::Control, _) => Plain::Control,
            (Plain::Text, _) => { if *b >= 0x20 && *b != 0x7F || matches!(b, b'\n' | b'\t') { out.push(*b) } Plain::Text }
        };
    }
    // A full disk must not end the session.
    if std::io::Write::write_all(file, &out).is_err() { *to = None }
}

impl Terminal {
    pub fn new(size: Size, encoding: &'static Encoding, replies: mpsc::UnboundedSender<Input>) -> Self {
        let config = Config { scrolling_history: 10_000, ..Config::default() };
        Self { term: Term::new(config, &size, Replies(replies)), changes: 0, parser: Processor::new(), decoder: decoder(encoding), record: None }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        match &mut self.decoder {
            None => { record(&mut self.record, bytes); self.parser.advance(&mut self.term, bytes) }
            Some(d) => {
                let mut text = String::with_capacity(d.max_utf8_buffer_length(bytes.len()).unwrap_or(bytes.len() * 3 + 16));
                let _ = d.decode_to_string(bytes, &mut text, false);
                record(&mut self.record, text.as_bytes());
                self.parser.advance(&mut self.term, text.as_bytes());
            }
        }
        self.changes += 1;
    }

    /// Starts to write what is shown to a file, or stops.
    pub fn record(&mut self, to: Option<std::fs::File>) { self.record = to.map(|f| (f, Plain::Text)) }

    pub fn is_recording(&self) -> bool { self.record.is_some() }

    /// Shows a message of this program.
    pub fn say(&mut self, text: &str) {
        self.parser.advance(&mut self.term, text.as_bytes());
        self.changes += 1;
    }

    /// Changes how many lines are kept above the screen, and the shape of the cursor.
    pub fn configure(&mut self, scrollback: usize, shape: CursorShape) {
        self.term.set_options(Config { scrolling_history: scrollback, default_cursor_style: CursorStyle { shape, blinking: false }, ..Config::default() });
    }

    /// Everything that can be scrolled to. Lines that were wrapped are joined again, and each
    /// character comes with its place, where line 0 is the first one on screen.
    pub fn lines(&self) -> Vec<Vec<(char, Point)>> {
        let grid = self.term.grid();
        let (mut out, mut line) = (vec![], vec![]);
        for row in -(grid.history_size() as i32)..grid.screen_lines() as i32 {
            let cells = &grid[Line(row)];
            let wrapped = cells[Column(grid.columns() - 1)].flags.contains(Flags::WRAPLINE);
            line.extend((0..grid.columns()).map(|c| (&cells[Column(c)], Point::new(Line(row), Column(c))))
                .filter(|(c, _)| !c.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)).map(|(c, p)| (c.c, p)));
            if !wrapped {
                while line.last().is_some_and(|(c, _)| *c == ' ') { line.pop(); }
                out.push(std::mem::take(&mut line));
            }
        }
        out
    }

    /// Visible text, one line per row, with trailing blanks removed.
    pub fn screen_text(&self) -> String {
        let mut lines = vec![String::new(); self.term.screen_lines()];
        let content = self.term.renderable_content();
        for cell in content.display_iter {
            let row = cell.point.line.0 + content.display_offset as i32;
            if let Some(line) = usize::try_from(row).ok().and_then(|r| lines.get_mut(r)) {
                line.push(cell.c);
            }
        }
        lines.iter().map(|l| l.trim_end()).collect::<Vec<_>>().join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_encodings_work_both_ways() {
        assert!(ENCODINGS.iter().skip(1).all(|(n, _)| Encoding::for_label(n.as_bytes()).is_some()));
        let (s, mut rx) = Shell::new(Size { cols: 20, rows: 2 }, "windows-1256");
        s.terminal.lock().unwrap().feed(b"\x1b[31m\xd3\xe1\xc7\xe3 \x81");
        assert_eq!(s.terminal.lock().unwrap().screen_text(), "سلام پ\n");
        // This encoding has no Persian form of the letter ye, and no Persian digits.
        s.send("سی۵\u{4e00}\r");
        assert!(matches!(rx.try_recv(), Ok(Input::Data(d)) if d == b"\xd3\xed5?\r"));
        s.set_encoding("");
        s.terminal.lock().unwrap().feed("\r\nپی".as_bytes());
        assert!(s.terminal.lock().unwrap().screen_text().ends_with("پی"));
        let (s, mut rx) = Shell::new(Size { cols: 20, rows: 2 }, "");
        s.send("سی");
        assert!(matches!(rx.try_recv(), Ok(Input::Data(d)) if d == "سی".as_bytes()));
    }

    #[test]
    fn recordings_are_plain_text() {
        let dir = tempfile::tempdir().unwrap();
        let (s, _rx) = Shell::new(Size { cols: 20, rows: 2 }, "");
        let mut t = s.terminal.lock().unwrap();
        t.record(Some(std::fs::File::create(dir.path().join("x")).unwrap()));
        // Sequences may be cut anywhere.
        for part in [&b"\x1b]0;title\x07a\x1b[3"[..], b"1mred\x1b[0m\r\n\x1b(B\x1b]8;;x\x1b", b"\\link\x07 \xd8\xb3"] { t.feed(part) }
        t.record(None);
        t.feed(b"later");
        assert_eq!(std::fs::read_to_string(dir.path().join("x")).unwrap(), "ared\nlink س");
    }

    #[test]
    fn answers_queries_but_not_clipboard_requests() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut t = Terminal::new(Size { cols: 20, rows: 3 }, UTF_8, tx);
        t.feed(b"hi\x1b[31m red\x1b[0m\r\nx");
        assert_eq!(t.screen_text(), "hi red\nx\n");
        t.feed(b"yz-0123456789-0123456789");
        let lines: Vec<String> = t.lines().iter().map(|l| l.iter().map(|(c, _)| c).collect()).collect();
        assert_eq!(lines, ["hi red", "xyz-0123456789-0123456789"]);
        t.feed(b"\x1b[2J\x1b[2;2H");
        t.feed(b"\x1b]52;c;?\x07\x1b]52;c;aGFjaw==\x07");
        assert!(rx.try_recv().is_err());
        t.feed(b"\x1b[6n");
        assert!(matches!(rx.try_recv(), Ok(Input::Data(d)) if d == b"\x1b[2;2R"));
    }
}
