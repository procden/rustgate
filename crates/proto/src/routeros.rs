//! MikroTik sessions, and the client for the documented RouterOS API (ports 8728 and 8729).
//!
//! The WinBox port is used unless the connection asks for the API. Commands are written the same
//! way for both, as API sentences.

use std::collections::VecDeque;

use anyhow::{Context as _, bail};
use rustgate_core::{Connection, trust::TrustStore};
use tokio::{
    io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _},
    runtime::Handle,
    sync::mpsc,
};

use crate::{Event, Events, Task, net::Dialer, terminal::{Console, Opened, Size}, tls::Tls, winbox};

/// One `!re` reply: attribute names and values in the router's order.
pub type Row = Vec<(String, String)>;
const MAX_WORD: usize = 16 * 1024 * 1024;

pub fn get<'a>(row: &'a Row, key: &str) -> Option<&'a str> {
    row.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

#[derive(Debug)]
pub struct Reply {
    pub id: u64,
    /// The full length of the list, if it was too long to be read completely.
    pub total: Option<usize>,
    /// `Err` holds the router's own message.
    pub result: Result<Vec<Row>, String>,
}

pub(crate) enum Request {
    Call(u64, Vec<String>),
    Terminal(Opened),
}

pub struct RouterSession {
    requests: mpsc::UnboundedSender<Request>,
    pub replies: std::sync::mpsc::Receiver<Reply>,
    next: u64,
    _task: Task,
}

impl RouterSession {
    pub fn open(rt: &Handle, c: Connection, trust: TrustStore, events: Events) -> Self {
        let (requests, rx) = mpsc::unbounded_channel();
        let (tx, replies) = std::sync::mpsc::channel();
        let task = rt.spawn(async move {
            let end = run(&c, trust, rx, &tx, &events).await;
            events.send(crate::closed(end));
        });
        Self { requests, replies, next: 0, _task: Task(task) }
    }

    /// Queues a command such as `["/interface/print"]` and returns the id its reply will carry.
    pub fn send(&mut self, words: Vec<String>) -> u64 {
        self.next += 1;
        let _ = self.requests.send(Request::Call(self.next, words));
        self.next
    }

    /// Opens a console. Only the WinBox port offers one.
    pub fn terminal(&self, size: Size) -> Console {
        let (console, opened) = Console::new(size, "");
        let _ = self.requests.send(Request::Terminal(opened));
        console
    }
}

async fn run(
    c: &Connection, trust: TrustStore, rx: mpsc::UnboundedReceiver<Request>,
    tx: &std::sync::mpsc::Sender<Reply>, events: &Events,
) -> anyhow::Result<()> {
    if !c.mikrotik.api {
        return winbox::run(c, &trust, rx, tx, events).await;
    }
    let tcp = Dialer::new(c, &trust, events).await?.connect(&c.host, c.port, events).await?;
    if !c.mikrotik.tls {
        return serve(tcp, c, rx, tx, events).await;
    }
    let tls = Tls::new(&c.host, TrustStore::key("mikrotik", &c.host, c.port), trust)?.connect(tcp).await.context(
        "the router did not complete a TLS handshake. Check that a certificate is assigned to it: /ip service set api-ssl certificate=<name> disabled=no",
    )?;
    serve(tls, c, rx, tx, events).await
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    mut s: S, c: &Connection, mut rx: mpsc::UnboundedReceiver<Request>,
    tx: &std::sync::mpsc::Sender<Reply>, events: &Events,
) -> anyhow::Result<()> {
    events.status("Signing in");
    let login = ["/login".into(), format!("=name={}", c.username), format!("=password={}", c.password.expose())];
    match call(&mut s, &login).await? {
        Err(message) => bail!("sign-in failed: {message}"),
        Ok(rows) if rows.iter().any(|r| get(r, "ret").is_some()) => bail!("RouterOS older than 6.43 is not supported because its API login is insecure"),
        Ok(_) => events.send(Event::Connected),
    }
    while let Some(request) = rx.recv().await {
        let Request::Call(id, words) = request else { continue };
        let result = call(&mut s, &words).await?;
        if tx.send(Reply { id, total: None, result }).is_err() {
            break;
        }
        events.wake();
    }
    Ok(())
}

/// Runs one command to completion. The outer error is a broken connection, the inner one a `!trap`.
async fn call<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S, words: &[String]) -> anyhow::Result<Result<Vec<Row>, String>> {
    s.write_all(&encode(words)).await?;
    s.flush().await?;
    let (mut rows, mut trap) = (Vec::new(), None);
    loop {
        let mut sentence = read_sentence(s).await?;
        let Some(kind) = sentence.pop_front() else { continue };
        let row: Row = sentence.iter().filter_map(|w| {
            let (k, v) = w.strip_prefix('=')?.split_once('=')?;
            Some((k.to_owned(), v.to_owned()))
        }).collect();
        match kind.as_str() {
            "!re" => rows.push(row),
            "!trap" => { trap.get_or_insert_with(|| get(&row, "message").unwrap_or("unknown error").to_owned()); }
            "!done" => {
                if !row.is_empty() { rows.push(row) }
                return Ok(trap.map_or(Ok(rows), Err));
            }
            "!fatal" => bail!("the router closed the session: {}", sentence.iter().map(String::as_str).collect::<Vec<_>>().join(" ")),
            _ => {}
        }
    }
}

fn encode(words: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    // An empty word ends a sentence, so one inside a command would split it in two.
    for w in words.iter().filter(|w| !w.is_empty()) {
        encode_len(w.len() as u32, &mut out);
        out.extend_from_slice(w.as_bytes());
    }
    out.push(0);
    out
}

fn encode_len(n: u32, out: &mut Vec<u8>) {
    let b = |v: u32, k: usize| v.to_be_bytes()[4 - k..].to_vec();
    out.extend(match n {
        0..0x80 => b(n, 1),
        0x80..0x4000 => b(n | 0x8000, 2),
        0x4000..0x20_0000 => b(n | 0xC0_0000, 3),
        0x20_0000..0x1000_0000 => b(n | 0xE000_0000, 4),
        _ => [vec![0xF0], b(n, 4)].concat(),
    });
}

async fn read_len<S: AsyncRead + Unpin>(s: &mut S) -> anyhow::Result<usize> {
    let first = s.read_u8().await?;
    let (mut n, more) = match first {
        0..=0x7F => (u32::from(first), 0),
        0x80..=0xBF => (u32::from(first & 0x3F), 1),
        0xC0..=0xDF => (u32::from(first & 0x1F), 2),
        0xE0..=0xEF => (u32::from(first & 0x0F), 3),
        0xF0 => (0, 4),
        _ => bail!("the server does not speak the RouterOS API"),
    };
    for _ in 0..more {
        n = n << 8 | u32::from(s.read_u8().await?);
    }
    Ok(n as usize)
}

async fn read_sentence<S: AsyncRead + Unpin>(s: &mut S) -> anyhow::Result<VecDeque<String>> {
    let mut words = VecDeque::new();
    let mut total = 0;
    loop {
        let n = read_len(s).await?;
        if n == 0 {
            return Ok(words);
        }
        total += n;
        if total > MAX_WORD {
            bail!("the router sent an oversized reply");
        }
        let mut w = vec![0; n];
        s.read_exact(&mut w).await?;
        words.push_back(String::from_utf8_lossy(&w).into_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lengths_round_trip_at_every_boundary() {
        for n in [0, 1, 0x7F, 0x80, 0x3FFF, 0x4000, 0x1F_FFFF, 0x20_0000, 0xFFF_FFFF, 0x1000_0000, u32::MAX] {
            let mut b = Vec::new();
            encode_len(n, &mut b);
            assert_eq!(read_len(&mut &b[..]).await.unwrap(), n as usize, "{n:#x}");
        }
        assert!(read_len(&mut &[0xFFu8][..]).await.is_err());
    }

    #[tokio::test]
    async fn oversized_reply_is_refused_without_allocating() {
        assert!(read_sentence(&mut &[0xF0, 0xFF, 0xFF, 0xFF, 0xFF][..]).await.is_err());
    }
}
