//! What the two sides say to each other, over any connection.
//!
//! The sender lists everything. The receiver asks for each file it wants and from where on, so that after a
//! break only the rest is sent. Every file is compared by its hash before it gets its final name.

use std::{collections::HashSet, fs::File, io::{self, Read as _, Seek as _, SeekFrom, Write as _}, path::{Path, PathBuf}, sync::{Arc, Mutex}, time::{Duration, SystemTime, UNIX_EPOCH}};

use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use tokio::{io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _}, sync::mpsc};

use crate::{Existing, Phase, Status, VERSION};

const PIECE: usize = 256 * 1024;
const LONGEST: usize = 1024 * 1024;
/// Ends the name of a file that is not complete.
pub const PART: &str = ".rgpart";

#[derive(Debug, Serialize, Deserialize)]
enum Msg {
    Hello { version: u32, token: String },
    Entry(Entry),
    Listed { files: usize, total: u64, left_out: usize },
    /// Asks for a file from `at` on. The hash is that of everything before.
    Want { index: usize, at: u64, hash: Option<String> },
    /// The file follows from here on.
    Begin { index: usize, at: u64 },
    /// All of a file was sent.
    End { hash: String },
    Cannot { index: usize, why: String },
    /// The receiver has everything it wanted.
    Finished,
    /// This side gives up for good.
    Failed { why: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Entry { index: usize, path: Vec<String>, folder: bool, size: u64, modified: Option<i64>, mode: Option<u32> }

/// What went wrong for good. Everything else is a broken connection, after which it goes on.
#[derive(Debug)]
pub struct Final(pub String);
impl std::fmt::Display for Final { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.0) } }
impl std::error::Error for Final {}

fn lasting(e: impl std::fmt::Display) -> anyhow::Error { Final(e.to_string()).into() }

/// The state of a copy, which outlives connections and is shown to the user.
#[derive(Clone, Default)]
pub struct Shared {
    status: Arc<Mutex<Status>>,
    /// The incomplete file being written, which goes when the user stops the copy.
    open: Arc<Mutex<Option<PathBuf>>>,
}

impl Shared {
    pub fn with<R>(&self, f: impl FnOnce(&mut Status) -> R) -> R { f(&mut self.status.lock().expect("lock")) }
    pub fn clean(&self) { if let Some(p) = self.open.lock().expect("lock").take() { let _ = std::fs::remove_file(p); } }
}

async fn send(w: &mut (impl AsyncWrite + Unpin), m: &Msg) -> Result<()> {
    let d = serde_json::to_vec(m)?;
    w.write_u8(b'm').await?;
    w.write_u32(d.len() as u32).await?;
    w.write_all(&d).await?;
    Ok(())
}

async fn send_data(w: &mut (impl AsyncWrite + Unpin), d: &[u8]) -> Result<()> {
    w.write_u8(b'd').await?;
    w.write_u32(d.len() as u32).await?;
    w.write_all(d).await?;
    Ok(())
}

enum Frame { Msg(Msg), Data }

/// Reads the next message; data ends up in `buffer`.
async fn next(r: &mut (impl AsyncRead + Unpin), buffer: &mut Vec<u8>) -> Result<Frame> {
    let kind = r.read_u8().await?;
    let n = r.read_u32().await? as usize;
    ensure!(n <= LONGEST, "the other side sent something else than expected");
    buffer.resize(n, 0);
    r.read_exact(buffer).await?;
    Ok(match kind { b'm' => Frame::Msg(serde_json::from_slice(buffer)?), b'd' => Frame::Data, _ => bail!("the other side sent something else than expected") })
}

async fn greet(r: &mut (impl AsyncRead + Unpin), w: &mut (impl AsyncWrite + Unpin), token: &str) -> Result<()> {
    send(w, &Msg::Hello { version: VERSION, token: token.into() }).await?;
    w.flush().await?;
    let mut b = vec![];
    match tokio::time::timeout(Duration::from_secs(30), next(r, &mut b)).await.context("the other side does not answer")?? {
        // Hashes take the same time to compare wherever they differ.
        Frame::Msg(Msg::Hello { version, token: theirs }) if version == VERSION && blake3::hash(theirs.as_bytes()) == blake3::hash(token.as_bytes()) => Ok(()),
        _ => Err(lasting("the other side is not the one it should be")),
    }
}

fn seconds(t: io::Result<SystemTime>) -> Option<i64> { t.ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs() as i64) }

#[cfg(unix)]
fn mode(m: &std::fs::Metadata) -> Option<u32> { Some(std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o777) }
#[cfg(not(unix))]
fn mode(_: &std::fs::Metadata) -> Option<u32> { None }

/// Everything below these paths, folders before what is in them. Links to files count as files, links to folders are left out.
fn list(paths: &[PathBuf]) -> Result<(Vec<(PathBuf, Entry)>, usize)> {
    let (mut out, mut left_out): (Vec<(PathBuf, Entry)>, _) = (vec![], 0);
    let mut waiting: Vec<(PathBuf, Vec<String>)> = paths.iter().rev().map(|p| (p.clone(), vec![])).collect();
    while let Some((path, above)) = waiting.pop() {
        let top = above.is_empty();
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(e) if top => return Err(lasting(format!("{} cannot be read: {e}", path.display()))),
            Err(_) => { left_out += 1; continue }
        };
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { left_out += 1; continue };
        if !meta.is_dir() && !meta.is_file() || meta.is_dir() && !top && path.is_symlink() { left_out += 1; continue }
        let mut here = above;
        here.push(name.to_owned());
        if meta.is_dir() {
            let mut inner: Vec<PathBuf> = std::fs::read_dir(&path).and_then(|d| d.map(|e| e.map(|e| e.path())).collect()).map_err(|e| lasting(format!("{} cannot be read: {e}", path.display())))?;
            inner.sort();
            waiting.extend(inner.into_iter().rev().map(|p| (p, here.clone())));
        }
        out.push((path, Entry { index: out.len(), path: here, folder: meta.is_dir(), size: if meta.is_dir() { 0 } else { meta.len() }, modified: seconds(meta.modified()), mode: mode(&meta) }));
    }
    Ok((out, left_out))
}

/// `report.pdf`, or `report.pdf and 2 more`.
pub fn label(paths: &[PathBuf]) -> String {
    let first = paths.first().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if paths.len() > 1 { format!("{first} and {} more", paths.len() - 1) } else { first }
}

/// Sends files until the receiver has all it wants.
pub async fn give(mut r: impl AsyncRead + Unpin + Send + 'static, mut w: impl AsyncWrite + Unpin, token: &str, paths: &[PathBuf], s: &Shared) -> Result<()> {
    greet(&mut r, &mut w, token).await?;
    let from = paths.to_vec();
    let (all, left_out) = match tokio::task::spawn_blocking(move || list(&from)).await? {
        Ok(l) => l,
        Err(e) => { send(&mut w, &Msg::Failed { why: e.to_string() }).await?; w.flush().await?; return Err(e) }
    };
    let files = all.iter().filter(|e| !e.1.folder).count();
    let total = all.iter().map(|e| e.1.size).sum();
    s.with(|s| (s.phase, s.files, s.total, s.done, s.left_out) = (Phase::Copying, (0, files), total, 0, left_out));
    // Wishes arrive while the list is still being sent.
    let (tx, mut wishes) = mpsc::unbounded_channel();
    let reader = tokio::spawn(async move {
        let mut b = vec![];
        loop { let m = next(&mut r, &mut b).await; let end = m.is_err(); if tx.send(m).is_err() || end { return } }
    });
    let sent = async {
        for (_, e) in &all { send(&mut w, &Msg::Entry(e.clone())).await? }
        send(&mut w, &Msg::Listed { files, total, left_out }).await?;
        w.flush().await?;
        loop {
            match wishes.recv().await.context("the connection broke")?? {
                Frame::Msg(Msg::Want { index, at, hash }) => {
                    let (path, e) = all.get(index).filter(|e| !e.1.folder).context("the other side asks for something else")?;
                    if let Err(why) = one(&mut w, path, index, at, hash.as_deref()).await? { send(&mut w, &Msg::Cannot { index, why }).await? }
                    else { s.with(|s| { s.done = (s.done + e.size).min(s.total); s.files.0 += 1 }) }
                    if wishes.is_empty() { w.flush().await? }
                }
                Frame::Msg(Msg::Finished) => return Ok(()),
                Frame::Msg(Msg::Failed { why }) => return Err(lasting(why)),
                _ => bail!("the other side sent something else than expected"),
            }
        }
    }.await;
    reader.abort();
    sent
}

/// Sends one file. The inner error is about the file, the outer one about the connection.
async fn one(w: &mut (impl AsyncWrite + Unpin), path: &Path, index: usize, at: u64, before: Option<&str>) -> Result<Result<(), String>> {
    let mut f = match File::open(path) { Ok(f) => f, Err(e) => return Ok(Err(e.to_string())) };
    let (mut hash, mut b, mut start) = (blake3::Hasher::new(), vec![0; PIECE], 0);
    if at > 0 && let Some(before) = before {
        match tokio::task::block_in_place(|| hash_until(&mut f, at)) {
            // What is there is no part of this file, so it starts over.
            Ok(h) if h.finalize().to_hex().as_str() == before => (hash, start) = (h, at),
            Ok(_) => {}
            Err(e) => return Ok(Err(e.to_string())),
        }
    }
    if let Err(e) = f.seek(SeekFrom::Start(start)) { return Ok(Err(e.to_string())) }
    send(w, &Msg::Begin { index, at: start }).await?;
    loop {
        match tokio::task::block_in_place(|| f.read(&mut b)) {
            Ok(0) => break,
            Ok(n) => { hash.update(&b[..n]); send_data(w, &b[..n]).await? }
            Err(e) => return Ok(Err(e.to_string())),
        }
    }
    send(w, &Msg::End { hash: hash.finalize().to_hex().to_string() }).await?;
    Ok(Ok(()))
}

/// The hash of the first `n` bytes, or of all if there are fewer.
fn hash_until(f: &mut File, n: u64) -> io::Result<blake3::Hasher> {
    f.seek(SeekFrom::Start(0))?;
    let mut h = blake3::Hasher::new();
    h.update_reader(f.take(n))?;
    Ok(h)
}

/// A name this system accepts. `None` if it could lead anywhere else.
fn safe(name: &str, windows: bool) -> Option<String> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) { return None }
    if !windows { return Some(name.into()) }
    let mut n: String = name.chars().map(|c| if c.is_control() || r#"<>:"\|?*"#.contains(c) { '_' } else { c }).collect();
    // Windows drops these at the end, which could make two names one.
    if n.ends_with(['.', ' ']) { n.pop(); n.push('_') }
    let stem = n.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit());
    Some(if device { format!("_{n}") } else { n })
}

fn numbered(p: &Path, n: usize) -> PathBuf {
    let name = p.file_name().unwrap_or_default().to_string_lossy();
    let (stem, end) = match name.rfind('.').filter(|i| *i > 0) { Some(i) => name.split_at(i), None => (&*name, "") };
    p.with_file_name(format!("{stem} ({n}){end}"))
}

fn part(p: &Path) -> PathBuf { let mut n = p.file_name().unwrap_or_default().to_owned(); n.push(PART); p.with_file_name(n) }

/// Asks what to do with a file that exists.
pub trait Ask: Send { fn ask(&mut self, path: &str) -> impl Future<Output = Result<Existing>> + Send; }

/// The receiving side. It keeps what it knows from one connection to the next.
pub struct Taker<A> {
    pub folder: PathBuf,
    pub existing: Option<Existing>,
    pub ask: A,
    /// Remembers what is complete, also for another process that goes on.
    pub log: PathBuf,
    pub shared: Shared,
}

struct Wanted { entry: Entry, to: PathBuf, tries: u8 }

fn key(e: &Entry) -> String { blake3::hash(format!("{:?} {} {:?}", e.path, e.size, e.modified).as_bytes()).to_hex().to_string() }

impl<A: Ask> Taker<A> {
    /// Takes files until all are there.
    pub async fn take(&mut self, mut r: impl AsyncRead + Unpin, mut w: impl AsyncWrite + Unpin + Send + 'static, token: &str) -> Result<()> {
        greet(&mut r, &mut w, token).await?;
        if !self.folder.is_dir() { std::fs::create_dir_all(&self.folder).map_err(|e| lasting(format!("{} cannot be used: {e}", self.folder.display())))? }
        self.shared.with(|s| (s.phase, s.files, s.done, s.total, s.skipped) = (Phase::Copying, (0, 0), 0, 0, 0));
        // Wishes go out while files come in, so neither side ever waits for the other.
        let (wish, mut wishes) = mpsc::unbounded_channel::<Msg>();
        let writer = tokio::spawn(async move {
            while let Some(m) = wishes.recv().await { send(&mut w, &m).await?; if wishes.is_empty() { w.flush().await? } }
            w.flush().await?;
            // Tells the other side that nothing more comes.
            let _ = w.shutdown().await;
            anyhow::Ok(())
        });
        let end = self.receive(&mut r, &wish).await;
        match &end {
            Ok(()) => { let _ = wish.send(Msg::Finished); }
            Err(e) => if let Some(f) = e.downcast_ref::<Final>() { let _ = wish.send(Msg::Failed { why: f.0.clone() }); }
        }
        drop(wish);
        let _ = tokio::time::timeout(Duration::from_secs(10), writer).await;
        end
    }

    async fn receive(&mut self, r: &mut (impl AsyncRead + Unpin), wish: &mpsc::UnboundedSender<Msg>) -> Result<()> {
        let complete: HashSet<String> = std::fs::read_to_string(&self.log).unwrap_or_default().lines().map(Into::into).collect();
        let mut wanted: std::collections::VecDeque<Wanted> = Default::default();
        let (mut b, mut listed, mut failed) = (vec![], false, vec![]);
        let mut folders = vec![];
        loop {
            if listed && wanted.is_empty() { break }
            match next(r, &mut b).await? {
                Frame::Msg(Msg::Entry(e)) => {
                    let mut to = self.folder.clone();
                    for n in &e.path { to.push(safe(n, cfg!(windows)).ok_or_else(|| lasting("the other side sent a name that is not allowed"))?) }
                    ensure!(!e.path.is_empty(), lasting("the other side sent a name that is not allowed"));
                    if e.folder {
                        std::fs::create_dir_all(&to).map_err(|x| lasting(format!("{} cannot be made: {x}", to.display())))?;
                        folders.push((to, e));
                        continue;
                    }
                    self.shared.with(|s| { s.files.1 += 1; s.total += e.size });
                    if complete.contains(&key(&e)) { self.count(e.size); continue }
                    let Some(to) = self.place(to).await? else { self.shared.with(|s| s.skipped += 1); self.count(e.size); continue };
                    self.want(wish, &e, &to)?;
                    wanted.push_back(Wanted { entry: e, to, tries: 0 });
                }
                Frame::Msg(Msg::Listed { left_out, .. }) => { listed = true; self.shared.with(|s| s.left_out = left_out) }
                Frame::Msg(Msg::Begin { index, at }) => {
                    let mut x = wanted.pop_front().filter(|x| x.entry.index == index).context("the other side sent another file")?;
                    if self.file(r, &mut b, &x, at).await? { self.count(0) }
                    // It changed meanwhile, or the disk is not to be trusted. Once more, from the start.
                    else if x.tries < 1 { x.tries += 1; let _ = std::fs::remove_file(part(&x.to)); self.want(wish, &x.entry, &x.to)?; wanted.push_back(x) }
                    else { failed.push(format!("{} changes while it is copied", x.entry.path.join("/"))) }
                }
                Frame::Msg(Msg::Cannot { index, why }) => {
                    let x = wanted.pop_front().filter(|x| x.entry.index == index).context("the other side sent another file")?;
                    failed.push(format!("{} cannot be read: {why}", x.entry.path.join("/")));
                }
                Frame::Msg(Msg::Failed { why }) => return Err(lasting(why)),
                _ => bail!("the other side sent something else than expected"),
            }
        }
        // Dates of folders change with everything put into them, so they come last.
        for (to, e) in folders.iter().rev() { finish(to, e) }
        match failed.len() { 0 => Ok(()), 1 => Err(lasting(&failed[0])), n => Err(lasting(format!("{n} files were not copied. The first: {}", failed[0]))) }
    }

    fn count(&self, bytes: u64) { self.shared.with(|s| { s.files.0 += 1; s.done += bytes }) }

    fn want(&self, wish: &mpsc::UnboundedSender<Msg>, e: &Entry, to: &Path) -> Result<()> {
        let mut m = Msg::Want { index: e.index, at: 0, hash: None };
        if let Ok(mut f) = File::open(part(to)) && let Ok(n) = f.metadata().map(|m| m.len()) && n > 0 && n <= e.size {
            let h = tokio::task::block_in_place(|| hash_until(&mut f, n))?;
            m = Msg::Want { index: e.index, at: n, hash: Some(h.finalize().to_hex().to_string()) };
        }
        let _ = wish.send(m);
        Ok(())
    }

    /// Where a file goes, or `None` to leave it out.
    async fn place(&mut self, to: PathBuf) -> Result<Option<PathBuf>> {
        if to.symlink_metadata().is_err() { return Ok(Some(to)) }
        self.shared.with(|s| s.met = true);
        let what = match self.existing { Some(e) => e, None => { let e = self.ask.ask(&to.display().to_string()).await?; self.existing = Some(e); e } };
        self.shared.with(|s| s.phase = Phase::Copying);
        Ok(match what {
            Existing::Skip => None,
            Existing::Replace if to.is_dir() => return Err(lasting(format!("{} is a folder, so a file cannot replace it", to.display()))),
            Existing::Replace => Some(to),
            Existing::KeepBoth => (2..10_000).map(|n| numbered(&to, n)).find(|p| p.symlink_metadata().is_err()),
        })
    }

    /// Writes what comes in. Returns whether the file is what it should be.
    async fn file(&self, r: &mut (impl AsyncRead + Unpin), b: &mut Vec<u8>, x: &Wanted, at: u64) -> Result<bool> {
        let temp = part(&x.to);
        let bad = |e: io::Error| lasting(format!("{} cannot be written: {e}", x.to.display()));
        let mut f = File::options().read(true).write(true).create(true).truncate(false).open(&temp).map_err(bad)?;
        *self.shared.open.lock().expect("lock") = Some(temp.clone());
        let mut hash = if at > 0 { tokio::task::block_in_place(|| hash_until(&mut f, at)).map_err(bad)? } else { blake3::Hasher::new() };
        f.set_len(at).map_err(bad)?;
        f.seek(SeekFrom::Start(at)).map_err(bad)?;
        let before = self.shared.with(|s| { let d = s.done; s.done += at; d });
        loop {
            match next(r, b).await? {
                Frame::Data => {
                    hash.update(b);
                    tokio::task::block_in_place(|| f.write_all(b)).map_err(bad)?;
                    self.shared.with(|s| s.done += b.len() as u64);
                }
                Frame::Msg(Msg::End { hash: theirs }) => {
                    if hash.finalize().to_hex().as_str() != theirs { self.shared.with(|s| s.done = before); return Ok(false) }
                    // Small files are quickly sent again, and waiting for the disk after each would take much longer.
                    if x.entry.size > 16 << 20 { tokio::task::block_in_place(|| f.sync_data()).map_err(bad)? }
                    drop(f);
                    self.shared.with(|s| s.done = before + x.entry.size);
                    // Something else may have taken the name since.
                    let to = if x.to.symlink_metadata().is_ok() && self.existing != Some(Existing::Replace) { (2..10_000).map(|n| numbered(&x.to, n)).find(|p| p.symlink_metadata().is_err()).unwrap_or(x.to.clone()) } else { x.to.clone() };
                    std::fs::rename(&temp, &to).map_err(bad)?;
                    *self.shared.open.lock().expect("lock") = None;
                    finish(&to, &x.entry);
                    let mut log = File::options().append(true).create(true).open(&self.log).map_err(bad)?;
                    writeln!(log, "{}", key(&x.entry)).map_err(bad)?;
                    return Ok(true);
                }
                Frame::Msg(Msg::Cannot { .. }) => { self.shared.with(|s| s.done = before); return Ok(false) }
                _ => bail!("the other side sent something else than expected"),
            }
        }
    }
}

/// Date and permissions, where possible. The date comes first, as a file may become read-only.
fn finish(to: &Path, e: &Entry) {
    if let Some(t) = e.modified.and_then(|t| UNIX_EPOCH.checked_add(Duration::from_secs(t.try_into().ok()?))) {
        let mut o = File::options();
        // Windows opens folders only when asked to (FILE_FLAG_BACKUP_SEMANTICS), and changes dates only with the right to write.
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::custom_flags(o.write(true), 0x0200_0000);
        #[cfg(not(windows))]
        if e.folder { o.read(true) } else { o.write(true) };
        let f = o.open(to);
        if let Ok(f) = f { let _ = f.set_modified(t); }
    }
    #[cfg(unix)]
    if let Some(m) = e.mode { let m = if e.folder { m | 0o700 } else { m }; let _ = std::fs::set_permissions(to, std::os::unix::fs::PermissionsExt::from_mode(m & 0o777)); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_lead_elsewhere() {
        for bad in ["", ".", "..", "a/b", "../x", "a\0"] { assert_eq!((safe(bad, false), safe(bad, true)), (None, None), "{bad:?}") }
        assert_eq!(safe(r"..\x", true).unwrap(), ".._x");
        for (n, w) in [("a:b", "a_b"), ("con.txt", "_con.txt"), ("LPT1", "_LPT1"), ("end. ", "end._"), ("سلام.txt", "سلام.txt"), ("common", "common")] { assert_eq!(safe(n, true).unwrap(), w) }
        assert_eq!(safe("a:b", false).unwrap(), "a:b");
        assert_eq!([numbered(Path::new("/a/b.txt"), 2), numbered(Path::new("/a/.rc"), 3)], [Path::new("/a/b (2).txt"), Path::new("/a/.rc (3)")]);
    }
}
