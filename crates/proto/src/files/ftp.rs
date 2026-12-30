//! Files over FTP (RFC 959, 2428, 3659) with or without TLS (RFC 4217). Always passive.

use std::{sync::atomic::{AtomicBool, Ordering::Relaxed}, time::{Duration, SystemTime, UNIX_EPOCH}};

use rustgate_core::{Connection, model::FtpSecurity, trust::TrustStore};
use tokio::{io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader}, time::timeout};

use super::{Entry, Kind, Problem, above, copy::{Feed, Sink, Split}, list};
use crate::{Events, net::{Boxed, Dialer}, tls::{Tls, other_version}};

/// Everything needed to open connections to one server.
pub(crate) struct Site { c: Connection, dialer: Dialer, tls: Option<Tls>, modern: AtomicBool }

impl Site {
    pub async fn new(c: Connection, trust: TrustStore, events: &Events) -> anyhow::Result<Self> {
        let dialer = Dialer::new(&c, &trust, events).await?;
        let tls = if c.files.security == FtpSecurity::Plain { None } else { Some(Tls::new(&c.host, TrustStore::key("ftp", &c.host, c.port), trust)?) };
        Ok(Self { c, dialer, tls, modern: AtomicBool::new(false) })
    }

    pub async fn sign_in(&self, events: &Events) -> anyhow::Result<Ftp> {
        let stream = self.dialer.connect(&self.c.host, self.c.port, events).await?;
        events.status("Signing in");
        self.either(stream).await
    }

    /// Another connection for copying or after a break.
    pub async fn quietly(&self) -> Result<Ftp, Problem> {
        let lost = |e: anyhow::Error| Problem::Lost(format!("{e:#}"));
        self.either(self.dialer.quietly(&self.c.host, self.c.port).await.map_err(lost)?).await.map_err(lost)
    }

    /// Signs in with the version of TLS the server speaks.
    async fn either(&self, stream: Boxed) -> anyhow::Result<Ftp> {
        match self.greet(stream).await {
            Err(e) if other_version(&e) && !self.modern.swap(true, Relaxed) => self.greet(self.dialer.quietly(&self.c.host, self.c.port).await?).await,
            r => r,
        }
    }

    async fn greet(&self, mut stream: Boxed) -> anyhow::Result<Ftp> {
        let said = |p: Problem| anyhow::anyhow!("{p}");
        let tls = self.tls.as_ref().map(|t| t.fresh(self.modern.load(Relaxed))).transpose()?;
        if let (Some(tls), FtpSecurity::Implicit) = (&tls, self.c.files.security) { stream = Box::new(tls.connect(stream).await?) }
        let mut f = Ftp { s: BufReader::new(stream), host: self.c.host.clone(), dialer: self.dialer.clone(), tls: tls.clone(), mlsd: false, mfmt: false, rest: false, unix: false, epsv: true };
        let (code, text) = f.reply(30).await.map_err(said)?;
        if code != 220 { anyhow::bail!("the server refused the connection: {text}") }
        if let (Some(tls), FtpSecurity::Explicit) = (&tls, self.c.files.security) {
            let (code, _) = f.command("AUTH", "TLS").await.map_err(said)?;
            if code != 234 { anyhow::bail!("this server does not offer encryption. To send your password unprotected anyway, choose \"None\" for Encryption in the connection") }
            // Anything sent before the encryption started could come from someone in between.
            if !f.s.buffer().is_empty() { anyhow::bail!("the server sent data before the encryption started") }
            let stream = std::mem::replace(f.s.get_mut(), Box::new(tokio::io::duplex(1).0));
            f.s = BufReader::new(Box::new(tls.connect(stream).await?));
        }
        let anonymous = self.c.username.is_empty();
        let (mut code, mut text) = f.command("USER", if anonymous { "anonymous" } else { &self.c.username }).await.map_err(said)?;
        if code == 331 { (code, text) = f.command("PASS", if anonymous { "anonymous@" } else { self.c.password.expose() }).await.map_err(said)? }
        if !(200..300).contains(&code) { anyhow::bail!("the server rejected the user name or password: {text}") }
        if f.tls.is_some() {
            f.command("PBSZ", "0").await.map_err(said)?;
            let (code, text) = f.command("PROT", "P").await.map_err(said)?;
            if code != 200 { anyhow::bail!("the server does not encrypt files: {text}") }
        }
        let (code, features) = f.command("FEAT", "").await.map_err(said)?;
        if code == 211 {
            let has = |w: &str| features.lines().any(|l| l.trim().to_ascii_uppercase().starts_with(w));
            (f.mlsd, f.mfmt, f.rest) = (has("MLST") || has("MLSD"), has("MFMT"), has("REST STREAM"));
            if has("UTF8") { f.command("OPTS", "UTF8 ON").await.map_err(said)?; }
        }
        f.unix = f.command("SYST", "").await.map_err(said)?.1.to_ascii_uppercase().contains("UNIX");
        f.command("TYPE", "I").await.map_err(said)?;
        Ok(f)
    }
}

pub(crate) struct Ftp { s: BufReader<Boxed>, host: String, dialer: Dialer, tls: Option<Tls>, mlsd: bool, mfmt: bool, pub rest: bool, unix: bool, epsv: bool }

fn refused<T>((_, text): (u16, String)) -> Result<T, Problem> { Err(Problem::Refused(text)) }

impl Ftp {
    /// Reads one reply, which may have several lines.
    async fn reply(&mut self, seconds: u64) -> Result<(u16, String), Problem> {
        let read = async {
            let (mut first, mut text) = (None, String::new());
            loop {
                let mut line = vec![];
                (&mut self.s).take(8192).read_until(b'\n', &mut line).await?;
                if !line.ends_with(b"\n") { return Err(Problem::Lost("the server closed the connection".into())) }
                let line = String::from_utf8_lossy(&line).trim_end().to_owned();
                let code = line.get(..3).and_then(|c| c.parse::<u16>().ok());
                let last = matches!(line.as_bytes().get(3), None | Some(b' '));
                match (first, code) {
                    (None, None) => return Err(Problem::Lost("this is not an FTP server".into())),
                    (None, Some(c)) => { text.push_str(line.get(4..).unwrap_or_default()); if last { return Ok((c, text)) } first = Some(c) }
                    (Some(f), Some(c)) if f == c && last => { text.push('\n'); text.push_str(line.get(4..).unwrap_or_default()); return Ok((c, text)) }
                    _ => { text.push('\n'); text.push_str(&line) }
                }
                if text.len() > 256 * 1024 { return Err(Problem::Lost("the server sent an oversized reply".into())) }
            }
        };
        let r = timeout(Duration::from_secs(seconds), read).await.map_err(|_| Problem::Lost("the server did not answer in time".into()))??;
        // "Service not available": the server is about to hang up.
        if r.0 == 421 { return Err(Problem::Lost(r.1)) }
        Ok(r)
    }

    async fn say(&mut self, verb: &str, arg: &str) -> Result<(), Problem> {
        // A line break in a file name would start another command.
        if arg.contains(['\r', '\n', '\0']) { return Err(Problem::Refused("this name cannot be used with FTP".into())) }
        let line = zeroize::Zeroizing::new(if arg.is_empty() { format!("{verb}\r\n") } else { format!("{verb} {arg}\r\n") });
        self.s.write_all(line.as_bytes()).await?;
        self.s.flush().await?;
        Ok(())
    }

    async fn command(&mut self, verb: &str, arg: &str) -> Result<(u16, String), Problem> {
        self.say(verb, arg).await?;
        self.reply(30).await
    }

    /// Runs a command that must succeed.
    async fn must(&mut self, verb: &str, arg: &str) -> Result<String, Problem> {
        match self.command(verb, arg).await? { (200..400, text) => Ok(text), r => refused(r) }
    }

    /// Asks where to connect for data. The address in the answer is ignored: behind address
    /// translation it is wrong, and it could point this program at someone else.
    async fn port(&mut self) -> Result<u16, Problem> {
        let odd = || Problem::Refused("the server's passive mode could not be used".into());
        if self.epsv {
            let (code, text) = self.command("EPSV", "").await?;
            if code == 229 { return text.split('|').nth(3).and_then(|p| p.parse().ok()).ok_or_else(odd) }
            self.epsv = false;
        }
        let text = self.must("PASV", "").await?;
        let start = text.find(|c: char| c.is_ascii_digit()).ok_or_else(odd)?;
        let n: Vec<u16> = text[start..].split(|c: char| !c.is_ascii_digit()).map_while(|p| p.parse().ok()).take(6).collect();
        match n[..] { [_, _, _, _, a @ 0..256, b @ 0..256] => Ok(a << 8 | b), _ => Err(odd()) }
    }

    /// Starts a transfer. `None` means the server had nothing to send.
    async fn data(&mut self, verb: &str, arg: &str, offset: u64) -> Result<Option<Boxed>, Problem> {
        let port = self.port().await?;
        let stream = self.dialer.quietly(&self.host, port).await.map_err(|e| Problem::Refused(format!("the server's data connection failed: {e:#}. A firewall may block it")))?;
        if offset > 0 { self.must("REST", &offset.to_string()).await?; }
        match self.command(verb, arg).await? {
            (125 | 150, _) => {}
            (226 | 250, _) => return Ok(None),
            r => return refused(r),
        }
        Ok(Some(match &self.tls {
            Some(t) => Box::new(t.connect(stream).await.map_err(|e| Problem::Lost(format!("{e:#}")))?),
            None => stream,
        }))
    }

    async fn finish(&mut self) -> Result<(), Problem> { match self.reply(120).await? { (200..300, _) => Ok(()), r => refused(r) } }

    pub async fn home(&mut self) -> Result<String, Problem> {
        let text = self.must("PWD", "").await?;
        // A quote inside the path is doubled.
        let path = text.split_once('"').and_then(|(_, r)| r.rsplit_once('"')).map(|(p, _)| p.replace("\"\"", "\""));
        Ok(path.filter(|p| p.starts_with('/')).unwrap_or_else(|| "/".into()))
    }

    pub async fn list(&mut self, path: &str) -> Result<Vec<Entry>, Problem> {
        // Entering the folder first avoids questions about blanks and dashes in its name.
        self.must("CWD", path).await?;
        let stream = match (self.mlsd, self.unix) { (true, _) => self.data("MLSD", "", 0).await, (_, true) => self.data("LIST", "-a", 0).await, _ => self.data("LIST", "", 0).await };
        let mut stream = match stream {
            Ok(Some(s)) => s,
            Ok(None) => return Ok(vec![]),
            // How some servers say that a folder is empty.
            Err(Problem::Refused(m)) if m.to_lowercase().contains("no files") => return Ok(vec![]),
            Err(e) => return Err(e),
        };
        let mut raw = vec![];
        loop {
            let mut buf = [0; 16 * 1024];
            let n = receive(&mut stream, &mut buf).await?;
            if n == 0 { break }
            raw.extend_from_slice(&buf[..n]);
            if raw.len() > 64 * 1024 * 1024 { return Err(Problem::Lost("the folder's list is too long".into())) }
        }
        drop(stream);
        self.finish().await?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        Ok(String::from_utf8_lossy(&raw).lines().filter_map(|l| if self.mlsd { list::mlsd(l) } else { list::list(l, now) }).collect())
    }

    pub async fn stat(&mut self, path: &str) -> Result<Entry, Problem> {
        let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
        if name.is_empty() { return Ok(Entry { kind: Kind::Folder, ..Entry::default() }) }
        let mut e = self.list(above(path)).await?.into_iter().find(|e| e.name == name).ok_or(Problem::Refused("there is no such file or folder".into()))?;
        if e.kind == Kind::Link {
            e.kind = if self.command("CWD", path).await?.0 / 100 == 2 { Kind::Folder } else { Kind::File };
            if let (213, n) = self.command("SIZE", path).await? { e.size = n.trim().parse().unwrap_or(0) }
        }
        Ok(e)
    }

    pub async fn make_folder(&mut self, path: &str) -> Result<(), Problem> { self.must("MKD", path).await.map(drop) }
    pub async fn rename(&mut self, from: &str, to: &str) -> Result<(), Problem> { self.must("RNFR", from).await?; self.must("RNTO", to).await.map(drop) }
    pub async fn remove_file(&mut self, path: &str) -> Result<(), Problem> { self.must("DELE", path).await.map(drop) }
    pub async fn remove_folder(&mut self, path: &str) -> Result<(), Problem> { self.must("RMD", path).await.map(drop) }
    pub async fn set_mode(&mut self, path: &str, mode: u32) -> Result<(), Problem> { self.must("SITE", &format!("CHMOD {mode:o} {path}")).await.map(drop) }
    pub async fn set_time(&mut self, path: &str, time: i64) -> Result<(), Problem> { if self.mfmt { self.must("MFMT", &format!("{} {path}", list::stamp(time))).await.map(drop) } else { Ok(()) } }
    pub async fn keep_alive(&mut self) -> Result<(), Problem> { self.command("NOOP", "").await.map(drop) }

    pub async fn download(&mut self, path: &str, offset: u64, sink: &mut Sink<'_>) -> Result<(), Problem> {
        if let Some(mut s) = self.data("RETR", path, offset).await? {
            let mut buf = vec![0; 128 * 1024];
            loop {
                let n = receive(&mut s, &mut buf).await?;
                if n == 0 { break }
                sink.put(&buf[..n]).await?;
            }
            drop(s);
            self.finish().await?;
        }
        Ok(())
    }

    pub async fn download_parts(&mut self, path: &str, split: &Split<'_>) -> Result<(), Problem> {
        let mut buf = vec![0; 128 * 1024];
        while let Some(part) = split.claim() {
            let Some(from) = split.position(&part) else { continue };
            let Some(mut s) = self.data("RETR", path, from).await? else { return Err(Problem::Refused("the server had nothing to send".into())) };
            // The server sends on to the end of the file; the connection is closed where the next part begins.
            let early = loop {
                let n = receive(&mut s, &mut buf).await?;
                if n == 0 { break false }
                let Some((at, n)) = split.piece(&part, n as u64) else { break true };
                split.put(at, &buf[..n as usize])?;
                if split.position(&part).is_none() { break true }
            };
            drop(s);
            if early { self.settle().await? } else { self.finish().await? }
            if !early && split.position(&part).is_some() { return Err(Problem::Lost("the file arrived incomplete".into())) }
        }
        Ok(())
    }

    /// Reads what the server says about a transfer that was cut short, up to the answer to a question that changes nothing.
    async fn settle(&mut self) -> Result<(), Problem> {
        self.say("NOOP", "").await?;
        for _ in 0..4 { if self.reply(20).await?.0 == 200 { return Ok(()) } }
        Err(Problem::Lost("the server gives unexpected answers".into()))
    }

    pub async fn upload(&mut self, path: &str, offset: u64, feed: &mut Feed<'_>) -> Result<(), Problem> {
        if let Some(mut s) = self.data("STOR", path, offset).await? {
            let mut end = Ok(());
            while let Some(piece) = feed.next().await? {
                end = s.write_all(&piece).await;
                if end.is_err() { break }
                feed.count(piece.len())?;
            }
            if end.is_ok() { end = async { s.flush().await?; s.shutdown().await }.await }
            // The server's session tickets are still unread, and the next connection needs one.
            if end.is_ok() && self.tls.is_some() { let _ = timeout(Duration::from_secs(10), s.read_to_end(&mut vec![])).await; }
            drop(s);
            // The server says why it stopped reading, such as a full disk.
            self.finish().await?;
            end?;
        }
        Ok(())
    }
}

/// Reads from a data connection. Many servers end TLS without saying goodbye; the reply on the
/// main connection then tells whether everything was sent.
async fn receive(s: &mut Boxed, buf: &mut [u8]) -> Result<usize, Problem> {
    match timeout(Duration::from_secs(60), s.read(buf)).await {
        Ok(Ok(n)) => Ok(n),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(0),
        Ok(Err(e)) => Err(e.into()),
        Err(_) => Err(Problem::Lost("the server stopped sending".into())),
    }
}
