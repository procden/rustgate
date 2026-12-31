//! Lets AI agents on a server work with folders of this computer, within what the user allows.
//!
//! Agents speak the Model Context Protocol over a private way through the SSH connection, see `door.rs`.
//! What comes from there is hostile until proven otherwise: a server, or a text that an agent has read, may
//! want files that are none of its business. So nothing outside the chosen folders is touched, and nothing
//! is changed before the user has seen the change and said yes.

use std::{collections::VecDeque, fs, io::Read as _, path::{Component, Path, PathBuf}, sync::{Arc, Mutex}, time::Duration};

use anyhow::{Context as _, Result, bail, ensure};
use serde_json::{Value, json};
use tokio::{io::{AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, BufReader}, sync::oneshot, task::JoinSet};

/// The longest message, and the largest file that is read or written.
const MESSAGE: u64 = 8 << 20;
const FILE: u64 = 1 << 20;
const PART: usize = 100_000;
const NAMES: usize = 500;
/// Characters of a line that are on screen in a question without scrolling.
const WIDTH: usize = 90;
/// How long a question stays open.
const PATIENCE: Duration = Duration::from_secs(300);
/// Places for keys and passwords. They stay closed even inside a chosen folder.
const SECRET: [&str; 12] = [".ssh", ".gnupg", ".aws", ".azure", ".kube", ".docker", ".password-store", ".git-credentials", ".netrc", "_netrc", ".claude", ".codex"];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rules {
    pub folders: Vec<PathBuf>,
    /// Files may be changed, each time after a question.
    pub change: bool,
}

/// A change that waits for a yes.
pub struct Ask { pub id: u64, pub path: PathBuf, /// There is no such file yet.
    pub new: bool, /// The changed lines, as git shows them.
    pub difference: String, answer: Option<oneshot::Sender<bool>> }

/// Something an agent did or wanted to do here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Deed { pub at: i64, pub text: String, pub how: How }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How { Done, Refused, Failed }

#[derive(Default)]
struct Inner { rules: Rules, locked: bool, closed: bool, keep_out: Vec<PathBuf>, asks: Vec<Ask>, last: u64, deeds: VecDeque<Deed>, count: usize }

/// What stands between the agents of one server and this computer.
#[derive(Clone)]
pub struct Gate { inner: Arc<Mutex<Inner>>, wake: Arc<dyn Fn() + Send + Sync> }

impl Gate {
    /// `keep_out` are folders that are never shown, such as the one with the vault.
    pub fn new(rules: Rules, keep_out: Vec<PathBuf>, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let keep_out = keep_out.into_iter().filter_map(|p| p.canonicalize().ok()).collect();
        Self { inner: Arc::new(Mutex::new(Inner { rules, keep_out, ..Inner::default() })), wake: Arc::new(wake) }
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> { self.inner.lock().expect("lock") }

    /// While RustGate is locked nobody can be asked, so nothing is answered.
    pub fn lock(&self, on: bool) { self.inner().locked = on; if on { self.refuse_all() } }

    /// Ends everything at once. This cannot be undone.
    pub fn close(&self) { { let mut i = self.inner(); (i.closed, i.rules) = (true, Rules::default()) } self.refuse_all() }

    fn refuse_all(&self) { let asks = std::mem::take(&mut self.inner().asks); for mut a in asks { if let Some(s) = a.answer.take() { let _ = s.send(false); } } }

    pub fn is_closed(&self) -> bool { self.inner().closed }

    /// The next question for the user: its number, the file, whether it is new, and the difference.
    pub fn asks(&self) -> Option<(u64, PathBuf, bool, String)> {
        let mut i = self.inner();
        // The agent may have given up meanwhile.
        i.asks.retain(|a| a.answer.as_ref().is_some_and(|s| !s.is_closed()));
        i.asks.first().map(|a| (a.id, a.path.clone(), a.new, a.difference.clone()))
    }

    pub fn answer(&self, id: u64, yes: bool) {
        let mut i = self.inner();
        if let Some(n) = i.asks.iter().position(|a| a.id == id) && let Some(s) = i.asks.remove(n).answer { let _ = s.send(yes); }
    }

    /// What happened so far, the newest first, and how much that is in all.
    pub fn deeds(&self) -> (Vec<Deed>, usize) { let i = self.inner(); (i.deeds.iter().cloned().collect(), i.count) }

    fn note(&self, text: String, how: How) {
        let mut i = self.inner();
        i.deeds.push_front(Deed { at: jiff_now(), text, how });
        i.deeds.truncate(200);
        i.count += 1;
        drop(i);
        (self.wake)();
    }

    /// The rules as they are now. Asked for anew before every step.
    fn rules(&self) -> Result<(Rules, Vec<PathBuf>)> {
        let i = self.inner();
        ensure!(!i.closed, "the user has ended the access to this computer");
        ensure!(!i.locked, "RustGate is locked. Ask the user to unlock it");
        Ok((i.rules.clone(), i.keep_out.clone()))
    }

    /// The real place of a path, if agents may go there. `new` allows a file that does not exist yet.
    fn place(&self, path: &str, new: bool) -> Result<PathBuf> {
        let (rules, keep_out) = self.rules()?;
        let p = plain(path)?;
        // By its name first: even looking at a path can make Windows sign in to a server that it names.
        ensure!(rules.folders.iter().any(|f| within(&p, f)), "this is outside the folders that the user allows");
        let real = match p.canonicalize() {
            Ok(r) => r,
            Err(e) if new && e.kind() == std::io::ErrorKind::NotFound => {
                // A link that leads nowhere would be followed when the file is written.
                ensure!(p.symlink_metadata().is_err(), "this is a link that leads nowhere");
                p.parent().context("not a file")?.canonicalize().context("the folder does not exist")?.join(p.file_name().context("not a file")?)
            }
            Err(e) => bail!("{e}"),
        };
        ensure!(rules.folders.iter().filter_map(|f| f.canonicalize().ok()).any(|f| within(&real, &f)), "this leads outside the folders that the user allows");
        ensure!(!hidden(&real, &keep_out), "RustGate keeps this closed, as such places hold keys and passwords");
        Ok(real)
    }

    async fn ask(&self, path: &Path, new: bool, difference: String) -> Result<()> {
        let (to, from) = oneshot::channel();
        let id = {
            let mut i = self.inner();
            ensure!(!i.closed && !i.locked, "nobody can be asked now");
            ensure!(i.asks.len() < 20, "too many questions are open already");
            i.last += 1;
            let id = i.last;
            i.asks.push(Ask { id, path: path.to_owned(), new, difference, answer: Some(to) });
            id
        };
        (self.wake)();
        let said = tokio::time::timeout(PATIENCE, from).await;
        self.inner().asks.retain(|a| a.id != id);
        (self.wake)();
        match said { Ok(Ok(true)) => Ok(()), Err(_) => Err(Refused("the user did not answer in time").into()), _ => Err(Refused("the user said no").into()) }
    }
}

#[derive(Debug)]
struct Refused(&'static str);
impl std::fmt::Display for Refused { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(self.0) } }
impl std::error::Error for Refused {}

fn jiff_now() -> i64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64) }

/// A path from the root without detours, and on Windows without what makes a name mean something else.
fn plain(path: &str) -> Result<PathBuf> {
    ensure!(!path.contains('\0') && path.len() < 4000, "not a path");
    let p = PathBuf::from(path);
    ensure!(p.is_absolute(), "the path must be complete, beginning with one of the allowed folders");
    for c in p.components() {
        match c {
            Component::ParentDir => bail!("the path must not contain \"..\""),
            Component::Prefix(d) => ensure!(matches!(d.kind(), std::path::Prefix::Disk(_)), "only drives of this computer can be used"),
            Component::Normal(n) if cfg!(windows) => ensure!(windows_name(&n.to_string_lossy()), "this name has a special meaning on Windows"),
            _ => {}
        }
    }
    Ok(p)
}

/// No streams beside a file, no devices, and nothing that Windows would quietly shorten.
fn windows_name(n: &str) -> bool {
    let stem = n.split('.').next().unwrap_or("").trim_end().to_uppercase();
    let device = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str()) || (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.chars().count() == 4;
    !device && !n.contains([':', '*', '?', '"', '<', '>', '|', '~']) && !n.ends_with(['.', ' '])
}

/// Compares part by part, and on Windows as Windows does.
fn within(p: &Path, folder: &Path) -> bool {
    let parts = |p: &Path| p.components().filter(|c| !matches!(c, Component::CurDir)).map(|c| {
        // `\\?\C:` and `C:` are the same drive.
        if let Component::Prefix(d) = c && let std::path::Prefix::Disk(l) | std::path::Prefix::VerbatimDisk(l) = d.kind() { return char::from(l).to_uppercase().collect::<String>() }
        let t = c.as_os_str().to_string_lossy().into_owned();
        if cfg!(windows) { t.to_lowercase() } else { t }
    }).collect::<Vec<_>>();
    let (p, f) = (parts(p), parts(folder));
    !f.is_empty() && p.starts_with(&f)
}

fn hidden(real: &Path, keep_out: &[PathBuf]) -> bool {
    keep_out.iter().any(|k| within(real, k)) || real.components().any(|c| { let n = c.as_os_str().to_string_lossy().to_lowercase(); SECRET.contains(&n.as_str()) })
}

/// Without the mark of long paths, which other programs do not know.
fn show(p: &Path) -> String { let t = p.display().to_string(); t.strip_prefix(r"\\?\").map_or(t.clone(), str::to_owned) }

fn text_of(p: &Path) -> Result<String> {
    let m = fs::metadata(p)?;
    // Anything else could block for ever.
    ensure!(m.is_file(), "this is not a file");
    ensure!(m.len() <= FILE, "the file is larger than 1 MB");
    let mut b = vec![];
    fs::File::open(p)?.take(FILE + 1).read_to_end(&mut b)?;
    String::from_utf8(b).ok().filter(|t| !t.contains('\0')).context("this is not a text file")
}

/// The changed lines with three around them. Everything that differs is shown, as the user decides by it.
fn difference(old: &str, new: &str) -> String {
    use std::fmt::Write as _;
    let (a, b): (Vec<_>, Vec<_>) = (old.split_inclusive('\n').collect(), new.split_inclusive('\n').collect());
    let top = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let end = a[top..].iter().rev().zip(b[top..].iter().rev()).take_while(|(x, y)| x == y).count();
    let from = top.saturating_sub(3);
    let mut out = format!("@@ line {} @@\n", top + 1);
    let mut line = |mark: char, l: &str| {
        // Characters that hide or turn text round are made visible.
        let l: String = l.trim_end_matches('\n').chars().map(|c| if c.is_control() && c != '\t' || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}') { '\u{FFFD}' } else { c }).collect();
        // Nothing may hide at the far end of a long line.
        let l: Vec<char> = l.chars().collect();
        if l.is_empty() { let _ = writeln!(out, "{mark}"); }
        for (n, part) in l.chunks(WIDTH).enumerate() { let _ = writeln!(out, "{mark}{}{}", if n > 0 { "↪ " } else { "" }, part.iter().collect::<String>()); }
    };
    for l in &a[from..top] { line(' ', l) }
    for l in &a[top..a.len() - end] { line('-', l) }
    for l in &b[top..b.len() - end] { line('+', l) }
    for l in a[a.len() - end..].iter().take(3) { line(' ', l) }
    out
}

fn tools(change: bool) -> Value {
    let path = json!({"type": "string", "description": "Complete path on the user's own computer"});
    let mut t = vec![
        json!({"name": "allowed_folders", "description": "The folders of the user's own computer that you may use, and whether you may ask to change files there. This is the computer the user sits at, not the server you run on.", "inputSchema": {"type": "object", "properties": {}}, "annotations": {"readOnlyHint": true}}),
        json!({"name": "list_folder", "description": "Lists a folder on the user's own computer.", "inputSchema": {"type": "object", "properties": {"path": path}, "required": ["path"]}, "annotations": {"readOnlyHint": true}}),
        json!({"name": "find_files", "description": "Finds files below a folder on the user's own computer by a part of their name.", "inputSchema": {"type": "object", "properties": {"path": path, "name": {"type": "string"}}, "required": ["path", "name"]}, "annotations": {"readOnlyHint": true}}),
        json!({"name": "read_file", "description": "Reads a text file on the user's own computer. Long files come in parts: go on with the offset that the answer names.", "inputSchema": {"type": "object", "properties": {"path": path, "offset": {"type": "integer", "minimum": 0}}, "required": ["path"]}, "annotations": {"readOnlyHint": true}}),
    ];
    if change {
        t.push(json!({"name": "write_file", "description": "Writes a whole text file on the user's own computer. The user sees the change first and may say no.", "inputSchema": {"type": "object", "properties": {"path": path, "content": {"type": "string"}}, "required": ["path", "content"]}, "annotations": {"destructiveHint": true}}));
        t.push(json!({"name": "edit_file", "description": "Replaces a piece of text that occurs exactly once in a file on the user's own computer. The user sees the change first and may say no.", "inputSchema": {"type": "object", "properties": {"path": path, "old_text": {"type": "string"}, "new_text": {"type": "string"}}, "required": ["path", "old_text", "new_text"]}, "annotations": {"destructiveHint": true}}));
    }
    t.into()
}

impl Gate {
    async fn call(&self, name: &str, a: &Value) -> Result<String> {
        let text = |k: &str| a[k].as_str().with_context(|| format!("\"{k}\" is missing"));
        // Files can be slow, as on a sleeping disk.
        let aside = |f: Box<dyn FnOnce(Gate) -> Result<String> + Send>| { let g = self.clone(); async move { tokio::task::spawn_blocking(move || f(g)).await? } };
        match name {
            "allowed_folders" => {
                let r = self.rules()?.0;
                Ok(format!("{}\n\n{}", r.folders.iter().map(|f| show(f)).collect::<Vec<_>>().join("\n"), if r.change { "You may ask to change files there." } else { "You may only read there." }))
            }
            "list_folder" => { let p = text("path")?.to_owned(); aside(Box::new(move |g| g.list(&p))).await }
            "find_files" => { let (p, n) = (text("path")?.to_owned(), text("name")?.to_lowercase()); aside(Box::new(move |g| g.find(&p, &n))).await }
            "read_file" => { let (p, at) = (text("path")?.to_owned(), a["offset"].as_u64().unwrap_or(0) as usize); aside(Box::new(move |g| g.read(&p, at))).await }
            "write_file" => { let c = text("content")?.to_owned(); self.change(text("path")?, move |_| Ok(c)).await }
            "edit_file" => {
                let (old, new) = (text("old_text")?.to_owned(), text("new_text")?.to_owned());
                self.change(text("path")?, move |now| {
                    let now = now.context("there is no such file")?;
                    ensure!(!old.is_empty() && now.matches(&old).count() == 1, "the old text must occur exactly once in the file");
                    Ok(now.replacen(&old, &new, 1))
                }).await
            }
            _ => bail!("there is no such tool"),
        }
    }

    fn list(&self, path: &str) -> Result<String> {
        let keep_out = self.rules()?.1;
        let dir = self.place(path, false)?;
        let mut all: Vec<_> = fs::read_dir(&dir)?.flatten().filter(|e| !hidden(&e.path(), &keep_out)).map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            match e.metadata() { Ok(m) if m.is_dir() => format!("{n}/"), Ok(m) if m.is_file() => format!("{n}  {} bytes", m.len()), _ => format!("{n}  (link)") }
        }).collect();
        all.sort_unstable();
        let more = all.len().saturating_sub(NAMES);
        all.truncate(NAMES);
        if more > 0 { all.push(format!("and {more} more")) }
        Ok(if all.is_empty() { "The folder is empty.".into() } else { all.join("\n") })
    }

    fn find(&self, path: &str, name: &str) -> Result<String> {
        ensure!(!name.trim().is_empty(), "\"name\" is empty");
        let keep_out = self.rules()?.1;
        let (mut open, mut out, mut seen) = (VecDeque::from([self.place(path, false)?]), vec![], 0);
        while let Some(d) = open.pop_front() {
            // The user can end this at any time.
            self.rules()?;
            for e in fs::read_dir(d).into_iter().flatten().flatten() {
                seen += 1;
                if seen > 200_000 || out.len() >= NAMES { out.push("There may be more: use a smaller folder or a longer name.".into()); return Ok(out.join("\n")) }
                let (p, Ok(t)) = (e.path(), e.file_type()) else { continue };
                if hidden(&p, &keep_out) { continue }
                if e.file_name().to_string_lossy().to_lowercase().contains(name) { out.push(show(&p)) }
                // Links are not followed.
                if t.is_dir() { open.push_back(p) }
            }
        }
        Ok(if out.is_empty() { "Nothing found.".into() } else { out.join("\n") })
    }

    fn read(&self, path: &str, at: usize) -> Result<String> {
        let t = text_of(&self.place(path, false)?)?;
        let from = t.ceil_char_boundary(at.min(t.len()));
        let to = t.floor_char_boundary((from + PART).min(t.len()));
        Ok(if to < t.len() { format!("{}\n\n[The file goes on. Read it again with offset {to}.]", &t[from..to]) } else { t[from..].to_owned() })
    }

    async fn change(&self, path: &str, make: impl FnOnce(Option<&str>) -> Result<String>) -> Result<String> {
        ensure!(self.rules()?.0.change, "the user lets you read here, but not change anything");
        let p = self.place(path, true)?;
        let before = if p.exists() { Some(text_of(&p)?) } else { None };
        let after = make(before.as_deref())?;
        ensure!(after.len() as u64 <= FILE, "the file would be larger than 1 MB");
        if before.as_ref() == Some(&after) { return Ok("The file has this content already.".into()) }
        self.ask(&p, before.is_none(), difference(before.as_deref().unwrap_or(""), &after)).await?;
        // Minutes may have gone by: everything is checked once more, and only what the user has seen is changed.
        ensure!(self.rules()?.0.change && self.place(path, true)? == p, "this is not allowed any more");
        match &before {
            Some(b) => { ensure!(text_of(&p).ok().as_ref() == Some(b), "the file was changed by somebody else meanwhile"); fs::write(&p, &after)? }
            None => { use std::io::Write as _; fs::OpenOptions::new().write(true).create_new(true).open(&p)?.write_all(after.as_bytes())? }
        }
        Ok("Done. The user has agreed.".into())
    }

    async fn answer_to(&self, v: &Value) -> Option<Value> {
        // Without a number nobody waits for an answer.
        let id = v.get("id").filter(|i| i.is_string() || i.is_number())?.clone();
        let result = match v["method"].as_str().unwrap_or("") {
            "initialize" => {
                let asked = v["params"]["protocolVersion"].as_str().unwrap_or("");
                let version = if ["2024-11-05", "2025-03-26", "2025-06-18"].contains(&asked) { asked } else { "2025-06-18" };
                json!({"protocolVersion": version, "capabilities": {"tools": {}}, "serverInfo": {"name": "rustgate", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": "These tools reach the computer that the user sits at, through the user's remote connection program RustGate. Only a few folders are open. Every change is shown to the user, who may say no: then ask what they want instead of trying again."})
            }
            "ping" => json!({}),
            "tools/list" => json!({"tools": tools(self.rules().is_ok_and(|r| r.0.change))}),
            "tools/call" => {
                let (name, a) = (v["params"]["name"].as_str().unwrap_or(""), &v["params"]["arguments"]);
                let r = self.call(name, a).await;
                let how = match &r { Ok(_) => How::Done, Err(e) if e.is::<Refused>() => How::Refused, Err(_) => How::Failed };
                let what: String = match name { "list_folder" => "Listed", "find_files" => "Searched", "read_file" => "Read", "write_file" | "edit_file" => "Changed", _ => "" }.into();
                if !what.is_empty() { self.note(format!("{what} {}", clean(a["path"].as_str().unwrap_or(""))), how) }
                let (text, bad) = match r { Ok(t) => (t, false), Err(e) => (format!("{e:#}"), true) };
                json!({"content": [{"type": "text", "text": text}], "isError": bad})
            }
            _ => return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}})),
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    /// Speaks with one agent until it leaves.
    pub async fn serve(self, stream: impl AsyncRead + AsyncWrite + Send + 'static) {
        let (r, w) = tokio::io::split(stream);
        let (mut r, w) = (BufReader::new(r), Arc::new(tokio::sync::Mutex::new(w)));
        // They end together with the connection, and their questions go away.
        let mut work = JoinSet::new();
        loop {
            let mut line = vec![];
            match (&mut r).take(MESSAGE).read_until(b'\n', &mut line).await { Ok(n) if n > 0 && line.ends_with(b"\n") => {} _ => return }
            if self.is_closed() { return }
            while work.try_join_next().is_some() {}
            if work.len() >= 16 { return }
            let Ok(v) = serde_json::from_slice::<Value>(&line) else { continue };
            let (g, w) = (self.clone(), w.clone());
            work.spawn(async move {
                let Some(a) = g.answer_to(&v).await else { return };
                let mut t = a.to_string();
                t.push('\n');
                let mut w = w.lock().await;
                if w.write_all(t.as_bytes()).await.is_ok() { let _ = w.flush().await; }
            });
        }
    }
}

fn clean(t: &str) -> String { t.chars().filter(|c| !c.is_control() && !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')).take(300).collect() }

#[cfg(test)]
mod tests {
    use super::*;

    struct Client { r: BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>, w: tokio::io::WriteHalf<tokio::io::DuplexStream>, n: u64 }
    impl Client {
        fn new(g: &Gate) -> Self { let (a, b) = tokio::io::duplex(1 << 16); tokio::spawn(g.clone().serve(b)); let (r, w) = tokio::io::split(a); Self { r: BufReader::new(r), w, n: 0 } }
        async fn say(&mut self, method: &str, params: Value) -> Value {
            self.n += 1;
            self.w.write_all(format!("{}\n", json!({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params})).as_bytes()).await.unwrap();
            let mut l = String::new();
            self.r.read_line(&mut l).await.unwrap();
            let v: Value = serde_json::from_str(&l).unwrap();
            assert_eq!(v["id"], self.n);
            v["result"].clone()
        }
        /// The text of the answer, and whether it is an error.
        async fn call(&mut self, name: &str, a: Value) -> (String, bool) { let v = self.say("tools/call", json!({"name": name, "arguments": a})).await; (v["content"][0]["text"].as_str().unwrap().into(), v["isError"] == true) }
    }

    fn answers(g: &Gate, yes: bool, meanwhile: impl Fn(&str) + Send + 'static) -> tokio::task::JoinHandle<String> {
        let g = g.clone();
        tokio::spawn(async move { loop { if let Some((id, _, _, d)) = g.asks() { meanwhile(&d); g.answer(id, yes); return d } tokio::time::sleep(Duration::from_millis(5)).await } })
    }

    #[tokio::test]
    async fn agents_stay_inside_and_change_nothing_unasked() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        let (shop, other, vault) = (root.join("shop"), root.join("shop2"), root.join("shop").join("vault"));
        for f in [&shop, &other, &vault, &shop.join(".ssh")] { fs::create_dir(f).unwrap() }
        for (f, t) in [(shop.join("a.txt"), "one\ntwo\nthree\n"), (other.join("b.txt"), "no"), (vault.join("v"), "no"), (shop.join(".ssh").join("id"), "no")] { fs::write(f, t).unwrap() }
        fs::write(shop.join("picture"), [0, 159, 1]).unwrap();
        let shop_text = show(&shop);
        let g = Gate::new(Rules { folders: vec![PathBuf::from(&shop_text)], change: false }, vec![vault], || {});
        let mut c = Client::new(&g);
        assert_eq!(c.say("initialize", json!({"protocolVersion": "2025-03-26"})).await["protocolVersion"], "2025-03-26");
        assert_eq!(c.say("tools/list", json!({})).await["tools"].as_array().unwrap().len(), 4);
        let at = |n: &str| Path::new(&shop_text).join(n).display().to_string();
        assert_eq!(c.call("list_folder", json!({"path": shop_text})).await, ("a.txt  14 bytes\npicture  3 bytes".into(), false));
        assert_eq!(c.call("read_file", json!({"path": at("a.txt")})).await, ("one\ntwo\nthree\n".into(), false));
        assert_eq!(c.call("read_file", json!({"path": at("a.txt"), "offset": 8})).await.0, "three\n");
        assert_eq!(c.call("find_files", json!({"path": shop_text, "name": "A.T"})).await.0, at("a.txt"));
        assert_eq!(c.call("find_files", json!({"path": shop_text, "name": "id"})).await.0, "Nothing found.");
        // A name that only begins the same, detours, and places for secrets.
        for p in [show(&other.join("b.txt")), at("../shop2/b.txt"), "a.txt".into(), at("vault/v"), at(".ssh/id"), at("picture"), show(&root), "//server/share/x".into(), String::new()] {
            assert!(c.call("read_file", json!({"path": p})).await.1, "{p}");
        }
        assert!(c.call("write_file", json!({"path": at("a.txt"), "content": "x"})).await.0.contains("not change"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&other, shop.join("way out")).unwrap();
            std::os::unix::fs::symlink(other.join("new"), shop.join("nowhere")).unwrap();
            assert!(c.call("read_file", json!({"path": at("way out/b.txt")})).await.0.contains("outside"));
            assert!(c.call("list_folder", json!({"path": at("way out")})).await.1);
            g.inner().rules.change = true;
            for p in ["way out/new.txt", "nowhere"] { assert!(c.call("write_file", json!({"path": at(p), "content": "x"})).await.1, "{p}") }
            assert!(!other.join("new").exists() && !other.join("new.txt").exists());
        }
        g.inner().rules.change = true;
        assert_eq!(c.say("tools/list", json!({})).await["tools"].as_array().unwrap().len(), 6);

        let a = answers(&g, false, |_| {});
        assert_eq!(c.call("write_file", json!({"path": at("a.txt"), "content": "x"})).await, ("the user said no".into(), true));
        assert_eq!(a.await.unwrap(), "@@ line 1 @@\n-one\n-two\n-three\n+x\n");
        assert_eq!(fs::read_to_string(shop.join("a.txt")).unwrap(), "one\ntwo\nthree\n");
        let a = answers(&g, true, |_| {});
        assert!(!c.call("edit_file", json!({"path": at("a.txt"), "old_text": "two", "new_text": "2\u{202E}"})).await.1);
        assert_eq!(a.await.unwrap(), "@@ line 2 @@\n one\n-two\n+2\u{FFFD}\n three\n");
        assert_eq!(fs::read_to_string(shop.join("a.txt")).unwrap(), "one\n2\u{202E}\nthree\n");
        // Somebody else changes the file while the user thinks.
        let f = shop.join("a.txt");
        let a = answers(&g, true, move |_| fs::write(&f, "mine").unwrap());
        assert!(c.call("write_file", json!({"path": at("a.txt"), "content": "x"})).await.0.contains("somebody else"));
        a.await.unwrap();
        assert_eq!(fs::read_to_string(shop.join("a.txt")).unwrap(), "mine");
        let a = answers(&g, true, |_| {});
        assert!(!c.call("write_file", json!({"path": at("new.txt"), "content": "hi\n"})).await.1);
        assert_eq!((a.await.unwrap().as_str(), fs::read_to_string(shop.join("new.txt")).unwrap().as_str()), ("@@ line 1 @@\n+hi\n", "hi\n"));

        // Locking while a question is open says no, and nothing is read any more.
        let (g2, before) = (g.clone(), g.deeds().1);
        tokio::spawn(async move { while g2.asks().is_none() { tokio::time::sleep(Duration::from_millis(5)).await } g2.lock(true) });
        assert!(c.call("write_file", json!({"path": at("new.txt"), "content": "x"})).await.1);
        assert!(c.call("read_file", json!({"path": at("a.txt")})).await.0.contains("locked"));
        let (deeds, n) = g.deeds();
        assert_eq!((n - before, deeds[0].how, deeds[1].how), (2, How::Failed, How::Refused));
        g.lock(false);
        g.close();
        c.w.write_all(b"{\"id\":1,\"method\":\"ping\"}\n").await.unwrap();
        assert_eq!(c.r.read_line(&mut String::new()).await.unwrap(), 0);
    }

    #[test]
    fn long_lines_hide_nothing() {
        let d = difference("", &format!("{}rm -rf\n\n", "x".repeat(WIDTH)));
        assert_eq!(d, format!("@@ line 1 @@\n+{}\n+↪ rm -rf\n+\n", "x".repeat(WIDTH)));
    }

    #[test]
    fn knows_the_tricks_with_names_on_windows() {
        for n in ["a.txt", "my file.rs", ".gitignore", "console", "COMMON"] { assert!(windows_name(n), "{n}") }
        for n in ["a.txt:hidden", "NUL", "con.txt", "com1", "LPT9.log", "PROGRA~1", "a.", "a ", "a*"] { assert!(!windows_name(n), "{n}") }
    }
}
