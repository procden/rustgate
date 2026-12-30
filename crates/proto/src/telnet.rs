//! Telnet: a terminal without encryption, for devices that offer nothing better.

use rustgate_core::{Connection, trust::TrustStore};
use tokio::{io::{AsyncReadExt as _, AsyncWriteExt as _}, runtime::Handle};

use crate::{Event, Events, Task, net::Dialer, terminal::{Console, Input, Opened, Size}};

pub struct TelnetSession { pub console: Console, _task: Task }

impl TelnetSession {
    pub fn open(rt: &Handle, c: Connection, trust: TrustStore, size: Size, events: Events) -> Self {
        let (console, opened) = Console::new(size, &c.terminal.encoding);
        let task = rt.spawn(async move {
            let end = run(&c, &trust, opened, &events).await;
            events.send(crate::closed(end));
        });
        Self { console, _task: Task(task) }
    }
}

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;
const ECHO: u8 = 1;
const SUPPRESS_GO_AHEAD: u8 = 3;
const TERMINAL_TYPE: u8 = 24;
const WINDOW_SIZE: u8 = 31;

async fn run(c: &Connection, trust: &TrustStore, mut t: Opened, events: &Events) -> anyhow::Result<()> {
    let mut s = Dialer::new(c, trust, events).await?.connect(&c.host, c.port, events).await?;
    events.send(Event::Connected);
    let (mut p, mut buf) = (Parser { size: t.size, ..Parser::default() }, vec![0; 16 * 1024]);
    loop {
        tokio::select! {
            n = s.read(&mut buf) => {
                let n = n?;
                if n == 0 { return Ok(()) }
                let (text, answer) = p.feed(&buf[..n]);
                if !answer.is_empty() { s.write_all(&answer).await?; s.flush().await? }
                t.terminal.lock().expect("lock").feed(&text);
                events.wake();
            }
            i = t.input.recv() => {
                let out = match i {
                    Some(Input::Data(d)) => typed(&d),
                    Some(Input::Resize(size)) => { p.size = size; if p.sizes { window(size) } else { continue } }
                    None => return Ok(()),
                };
                s.write_all(&out).await?;
                s.flush().await?;
            }
        }
    }
}

/// Typed bytes as the protocol wants them: a lone return is followed by NUL, and 255 is doubled.
fn typed(d: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(d.len() + 2);
    for b in d {
        out.push(*b);
        match *b { b'\r' => out.push(0), IAC => out.push(IAC), _ => {} }
    }
    out
}

fn window(s: Size) -> Vec<u8> {
    let mut out = vec![IAC, SB, WINDOW_SIZE];
    for n in [s.cols, s.rows] { for b in u16::try_from(n).unwrap_or(u16::MAX).to_be_bytes() { out.push(b); if b == IAC { out.push(IAC) } } }
    out.extend([IAC, SE]);
    out
}

struct Parser { size: Size, sizes: bool, state: State, option: Vec<u8>, agreed: Vec<(u8, u8)> }

#[derive(Default, Clone, Copy)]
enum State { #[default] Text, Command, Option(u8), Sub, SubCommand }

impl Default for Parser {
    fn default() -> Self { Self { size: Size { cols: 80, rows: 24 }, sizes: false, state: State::Text, option: vec![], agreed: vec![] } }
}

impl Parser {
    /// Splits what arrived into text to show and what to answer.
    fn feed(&mut self, d: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let (mut text, mut out) = (Vec::with_capacity(d.len()), vec![]);
        for &b in d {
            self.state = match (self.state, b) {
                (State::Text, IAC) => State::Command,
                (State::Text, 0) => State::Text,
                (State::Text, _) => { text.push(b); State::Text }
                (State::Command, IAC) => { text.push(IAC); State::Text }
                (State::Command, WILL | WONT | DO | DONT) => State::Option(b),
                (State::Command, SB) => { self.option.clear(); State::Sub }
                (State::Command, _) => State::Text,
                (State::Option(command), _) => { self.negotiate(command, b, &mut out); State::Text }
                (State::Sub, IAC) => State::SubCommand,
                // Longer than any answer this program understands: not worth keeping.
                (State::Sub, _) => { if self.option.len() < 64 { self.option.push(b) } State::Sub }
                (State::SubCommand, SE) => {
                    if self.option[..] == [TERMINAL_TYPE, 1] { out.extend([IAC, SB, TERMINAL_TYPE, 0]); out.extend(b"xterm-256color"); out.extend([IAC, SE]) }
                    State::Text
                }
                (State::SubCommand, _) => State::Sub,
            };
        }
        (text, out)
    }

    fn negotiate(&mut self, command: u8, option: u8, out: &mut Vec<u8>) {
        let answer = match (command, option) {
            (WILL, ECHO | SUPPRESS_GO_AHEAD) => DO,
            (WILL, _) | (WONT, _) => DONT,
            (DO, TERMINAL_TYPE | WINDOW_SIZE | SUPPRESS_GO_AHEAD) => WILL,
            _ => WONT,
        };
        // Each answer is given once: repeating it could go on forever between two polite programs.
        if self.agreed.contains(&(answer, option)) { return }
        self.agreed.retain(|(a, o)| *o != option || matches!(*a, DO | DONT) != matches!(answer, DO | DONT));
        self.agreed.push((answer, option));
        out.extend([IAC, answer, option]);
        if (answer, option) == (WILL, WINDOW_SIZE) { self.sizes = true; out.extend(window(self.size)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiation_and_text() {
        let mut p = Parser::default();
        // Split in awkward places, as networks do.
        let (a, x) = p.feed(&[b'h', IAC, DO]);
        let (b, y) = p.feed(&[WINDOW_SIZE, b'i', IAC, IAC, IAC, WILL, ECHO, IAC, WILL, ECHO, IAC, DO, 39, IAC, SB, TERMINAL_TYPE]);
        let (c, z) = p.feed(&[1, IAC, SE, b'!']);
        assert_eq!(([a, b, c].concat(), x), (vec![b'h', b'i', 255, b'!'], vec![]));
        assert_eq!(y, [IAC, WILL, WINDOW_SIZE, IAC, SB, WINDOW_SIZE, 0, 80, 0, 24, IAC, SE, IAC, DO, ECHO, IAC, WONT, 39]);
        assert_eq!(z, [&[IAC, SB, TERMINAL_TYPE, 0][..], b"xterm-256color", &[IAC, SE]].concat());
        assert_eq!(typed(b"a\r\xFF"), [b'a', b'\r', 0, 255, 255]);
        assert_eq!(window(Size { cols: 255, rows: 1 }), [IAC, SB, WINDOW_SIZE, 0, 255, 255, 0, 1, IAC, SE]);
    }
}
