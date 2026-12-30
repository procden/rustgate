//! One encrypted WinBox connection carrying any number of terminals.

use std::{collections::HashMap, time::Duration};

use anyhow::{Context as _, bail};
use rustgate_core::Secret;
use tokio::{
    io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _},
    sync::{mpsc, oneshot},
    time::{Instant, timeout},
};

use super::{crypto::{Keys, Login, random}, message::{Incoming, Message}};
use crate::terminal::Size;

const TERMINAL: &[u32] = &[76];
pub const OPEN: u32 = 0xA_0065;
pub const CLOSE: u32 = 0xA_0066;
pub const DATA: u32 = 0xA_0067;
pub const RESIZE: u32 = 0xA_0068;
const NOT_PERMITTED: u32 = 0xFE_0009;
const PING: Duration = Duration::from_secs(20);

/// Splits a message into blocks of at most 255 bytes, each with its length and kind.
pub fn frame(data: &[u8]) -> Vec<u8> {
    data.chunks(255).enumerate().flat_map(|(i, c)| [&[c.len() as u8, if i == 0 { 6 } else { 0xFF }], c].concat()).collect()
}

pub struct Reader<R> { io: R, buf: Vec<u8> }

impl<R: AsyncRead + Unpin> Reader<R> {
    pub fn new(io: R) -> Self { Self { io, buf: Vec::new() } }

    /// May be cancelled: nothing is taken from the buffer before a unit is complete.
    async fn fill(&mut self) -> anyhow::Result<()> {
        if self.io.read_buf(&mut self.buf).await? == 0 { bail!("the router closed the connection") }
        Ok(())
    }

    /// One block of the sign-in.
    pub async fn block(&mut self) -> anyhow::Result<Vec<u8>> {
        loop {
            if self.buf.get(1).is_some_and(|k| *k != 6) { bail!("this is not a WinBox port. Use the port you type in WinBox; the default is 8291") }
            let end = self.buf.first().map_or(usize::MAX, |n| usize::from(*n) + 2);
            if self.buf.len() >= end { return Ok(self.buf.drain(..end).skip(2).collect()) }
            self.fill().await?;
        }
    }

    /// One encrypted message.
    pub async fn message(&mut self, keys: &Keys) -> anyhow::Result<Vec<u8>> {
        loop {
            if let Some((end, sealed)) = unframe(&self.buf)? {
                self.buf.drain(..end);
                return keys.open(&sealed).context("the connection was damaged or tampered with");
            }
            self.fill().await?;
        }
    }
}

/// The first complete message in `buf` and how many bytes it takes.
fn unframe(buf: &[u8]) -> anyhow::Result<Option<(usize, Vec<u8>)>> {
    let (mut at, mut out) = (0, Vec::new());
    loop {
        let Some([n, kind]) = buf.get(at..at + 2) else { return Ok(None) };
        if *kind != if at == 0 { 6 } else { 0xFF } || at == 0 && *n < 2 { bail!("the router sent a malformed message") }
        let Some(part) = buf.get(at + 2..at + 2 + usize::from(*n)) else { return Ok(None) };
        out.extend_from_slice(part);
        at += 2 + part.len();
        // The length counts the ciphertext only.
        let total = usize::from(u16::from_be_bytes([out[0], out[1]])) + 18;
        if out.len() > total || part.is_empty() { bail!("the router sent a malformed message") }
        if out.len() == total { return Ok(Some((at, out.split_off(2)))) }
    }
}

pub fn sealed(keys: &Keys, message: &[u8]) -> anyhow::Result<Vec<u8>> {
    let b = keys.seal(message, random()?);
    Ok(frame(&[&((b.len() - 16) as u16).to_be_bytes()[..], &b].concat()))
}

enum Command {
    Open(Size, oneshot::Sender<Result<Channel, String>>),
    Write(u32, u32, Vec<u8>),
    Resize(u32, Size),
    Close(u32),
}

/// Opens terminals on a running [`Link`].
#[derive(Clone)]
pub struct Opener(mpsc::UnboundedSender<Command>);

impl Opener {
    pub async fn open(&self, size: Size) -> anyhow::Result<Channel> {
        let (tx, rx) = oneshot::channel();
        let _ = self.0.send(Command::Open(size, tx));
        match timeout(Duration::from_secs(15), rx).await {
            Ok(Ok(Ok(c))) => Ok(c),
            Ok(Ok(Err(e))) => bail!(e),
            Ok(Err(_)) => bail!("the connection ended"),
            Err(_) => bail!("the router did not open a terminal"),
        }
    }
}

/// One terminal. Dropping it closes the terminal on the router.
pub struct Channel { id: u32, received: u32, output: mpsc::UnboundedReceiver<Vec<u8>>, commands: mpsc::UnboundedSender<Command> }

impl Channel {
    /// The next output, or `None` once the terminal has ended.
    pub async fn read(&mut self) -> Option<Vec<u8>> {
        let d = self.output.recv().await?;
        self.received = self.received.wrapping_add(d.len() as u32);
        // The router sends only a few kilobytes beyond what was confirmed.
        self.write(&[]);
        Some(d)
    }

    pub fn write(&self, data: &[u8]) {
        let send = |d: &[u8]| { let _ = self.commands.send(Command::Write(self.id, self.received, d.to_vec())); };
        if data.is_empty() { send(data) } else { data.chunks(1000).for_each(send) }
    }

    pub fn resize(&self, size: Size) { let _ = self.commands.send(Command::Resize(self.id, size)); }
}

impl Drop for Channel {
    fn drop(&mut self) { let _ = self.commands.send(Command::Close(self.id)); }
}

pub struct Link<S> {
    reader: Reader<tokio::io::ReadHalf<S>>,
    writer: tokio::io::WriteHalf<S>,
    send: Keys,
    receive: Keys,
    password: Secret,
    commands: mpsc::UnboundedReceiver<Command>,
    /// Handed to every channel.
    own: mpsc::UnboundedSender<Command>,
    channels: HashMap<u32, mpsc::UnboundedSender<Vec<u8>>>,
    /// Terminals the router has been asked for.
    opening: HashMap<u32, oneshot::Sender<Result<Channel, String>>>,
    /// Output that came before the router said which terminal it belongs to.
    early: Vec<(u32, Vec<u8>)>,
    requests: u32,
}

impl<S: AsyncRead + AsyncWrite> Link<S> {
    pub async fn sign_in(stream: S, user: &str, password: &Secret) -> anyhow::Result<(Self, Opener)> {
        timeout(Duration::from_secs(20), Self::exchange(stream, user, password)).await
            .map_err(|_| anyhow::anyhow!("the router did not answer the sign-in. Check that this is its WinBox port and that it runs RouterOS 6.45 or newer"))?
    }

    async fn exchange(stream: S, user: &str, password: &Secret) -> anyhow::Result<(Self, Opener)> {
        let (read, mut writer) = tokio::io::split(stream);
        let mut reader = Reader::new(read);
        if user.is_empty() || user.len() > 200 || user.contains('\0') { bail!("this user name cannot be used") }
        let login = Login::new(random()?).context("no usable key")?;
        writer.write_all(&frame(&[user.as_bytes(), &[0], &login.public].concat())).await?;
        let reply = reader.block().await?;
        // Anything but a key is the router's reason for refusing.
        let Ok(reply) = <[u8; 49]>::try_from(reply.as_slice()) else { bail!(refusal(&reply)) };
        let agreed = login.agree(&reply, user, password.expose()).context("the router sent an unusable key")?;
        writer.write_all(&frame(&agreed.client)).await?;
        let proof = reader.block().await?;
        if proof.len() != 32 { bail!(refusal(&proof)) }
        if !agreed.accepts_server(&proof) { bail!("the router could not prove that it knows your password. Something may be intercepting this connection") }
        let (send, receive) = agreed.client_keys();
        let (own, commands) = mpsc::unbounded_channel();
        let opener = Opener(own.clone());
        Ok((Self { reader, writer, send, receive, password: password.clone(), commands, own, channels: HashMap::new(), opening: HashMap::new(), early: vec![], requests: 0 }, opener))
    }

    /// Carries traffic until the connection breaks.
    pub async fn run(mut self) -> anyhow::Result<()> {
        let mut heard = Instant::now();
        let mut tick = tokio::time::interval(PING);
        loop {
            tokio::select! {
                m = self.reader.message(&self.receive) => {
                    heard = Instant::now();
                    self.incoming(Incoming::parse(&m?).context("the router sent a malformed message")?);
                }
                Some(c) = self.commands.recv() => self.command(c).await?,
                _ = tick.tick() => {
                    if heard.elapsed() > PING * 3 { bail!("the router stopped answering") }
                    let request = self.request();
                    self.send(Message::new(&[13, 4], 7).expect_reply(request)).await?;
                }
            }
        }
    }

    fn request(&mut self) -> u32 {
        self.requests = self.requests.wrapping_add(1);
        self.requests
    }

    async fn send(&mut self, m: Message) -> anyhow::Result<()> {
        self.writer.write_all(&sealed(&self.send, &m.finish())?).await?;
        self.writer.flush().await?;
        Ok(())
    }

    async fn command(&mut self, c: Command) -> anyhow::Result<()> {
        let size = |m: Message, s: Size| m.number(5, s.cols as u32).number(6, s.rows as u32);
        let m = match c {
            Command::Open(s, reply) => {
                let request = self.request();
                self.opening.insert(request, reply);
                // As WinBox does, the password is given again, now inside the encrypted connection.
                size(Message::new(TERMINAL, OPEN).text(1, self.password.expose()).text(7, "vt102").number(8, 0), s).expect_reply(request)
            }
            Command::Write(id, received, d) if self.channels.contains_key(&id) => {
                let m = Message::new(TERMINAL, DATA).object(id).number(3, received);
                if d.is_empty() { m } else { m.data(&d) }
            }
            Command::Resize(id, s) if self.channels.contains_key(&id) => size(Message::new(TERMINAL, RESIZE).object(id), s),
            Command::Close(id) if self.channels.remove(&id).is_some() => Message::new(TERMINAL, CLOSE).object(id),
            _ => return Ok(()),
        };
        self.send(m).await
    }

    fn incoming(&mut self, m: Incoming) {
        if let Some(reply) = m.request.and_then(|r| self.opening.remove(&r)) {
            if let Some(code) = m.error {
                let _ = reply.send(Err(match code {
                    NOT_PERMITTED => "this account may not open a terminal, which the built-in panel works through. Add the \"telnet\" policy to its user group, or use the API instead (Edit, Connection method)".into(),
                    _ if m.error_text.is_empty() => format!("the router refused to open a terminal (error {code:#x})"),
                    _ => format!("the router refused to open a terminal: {}", m.error_text),
                }));
                return;
            }
            let id = m.object.unwrap_or(0);
            let (tx, output) = mpsc::unbounded_channel();
            for (_, d) in self.early.extract_if(.., |(i, _)| *i == id) { let _ = tx.send(d); }
            self.channels.insert(id, tx);
            let _ = reply.send(Ok(Channel { id, received: 0, output, commands: self.own.clone() }));
        }
        let id = m.object.unwrap_or(0);
        match m.command {
            Some(DATA) if !m.data.is_empty() => match self.channels.get(&id) {
                Some(c) => { let _ = c.send(m.data); }
                None if !self.opening.is_empty() && self.early.len() < 100 => self.early.push((id, m.data)),
                None => {}
            },
            Some(CLOSE) => { self.channels.remove(&id); }
            _ => {}
        }
    }
}

fn refusal(m: &[u8]) -> String {
    let text = String::from_utf8_lossy(m);
    let text = text.split(" (").next().unwrap_or_default();
    match text {
        _ if text.is_empty() || text.contains(|c: char| c.is_control() || c == '\u{FFFD}') => "the router answered the sign-in in an unknown way. It may run a RouterOS version older than 6.45".into(),
        "std failure: not allowed" => "sign-in failed: this account may not use WinBox. Its user group needs the \"winbox\" policy".into(),
        _ => format!("sign-in failed: {text}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_and_bad_ones_are_refused() {
        for n in [16_usize, 224, 240, 256, 65_520] {
            let data = [&(n as u16).to_be_bytes()[..], &vec![7; n + 16]].concat();
            let f = frame(&data);
            assert_eq!(unframe(&f).unwrap(), Some((f.len(), data[2..].to_vec())), "{n}");
            for cut in [0, 1, 2, f.len() / 2, f.len() - 1] { assert_eq!(unframe(&f[..cut]).unwrap(), None, "{n} {cut}"); }
        }
        for bad in [&b"HTTP/1.1"[..], &[1, 6, 0], &[2, 6, 0, 16, 0, 0xFF], &[2, 6, 0, 16, 3, 6, 1, 1, 1]] { assert!(unframe(bad).is_err(), "{bad:?}"); }
    }

    #[test]
    fn refusals_are_explained() {
        assert_eq!(refusal(b"invalid user name or password (6)"), "sign-in failed: invalid user name or password");
        assert!(refusal(b"std failure: not allowed (9)").contains("winbox"));
        assert!(refusal(&[0xFF, 0, 1]).contains("6.45"));
    }
}
