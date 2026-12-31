//! Lets AI agents on a server work with folders of this computer, within what the user allows.
//!
//! Agents speak the Model Context Protocol over a private way through the SSH connection, see `door.rs`.
//! What comes from there is hostile until proven otherwise: a server, or a text that an agent has read, may
//! want files that are none of its business. So nothing outside the chosen folders is touched, and nothing
//! is changed before the user has seen the change and said yes.

use std::{collections::VecDeque, fs, io::Read as _, path::{Component, Path, PathBuf}, sync::{Arc, Mutex}, time::Duration};

use anyhow::{Context as _, Result, bail, ensure};
pub use rustgate_core::model::{Guest, Trust};
use serde_json::{Value, json};
use tokio::{io::{AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, BufReader}, sync::{oneshot, watch}, task::JoinSet};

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
    /// Where files are read and changed. Commands are not bound to them.
    pub folders: Vec<PathBuf>,
    pub trust: Trust,
    /// What needs no question goes on while RustGate is locked.
    pub unattended: bool,
    /// When all of it ends.
    pub until: Option<i64>,
}

/// What a question is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
    /// A file, whether it is new, and the changed lines as git shows them.
    File { path: PathBuf, new: bool, difference: String },
    /// What is run, line by line, where, why the agent wants it, and what is risky about it.
    Command { lines: String, folder: PathBuf, reason: String, risks: Vec<&'static str> },
}

/// Something that waits for a yes, and the session that asks for it.
struct Ask { id: u64, who: String, what: What, answer: Option<oneshot::Sender<bool>> }

/// Something an agent did or wanted to do here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Deed { pub at: i64, pub text: String, pub how: How, /** The name of the session. */ pub who: String, /** It only looked at something. */ pub look: bool }

/// What is still to be written down for good.
pub type Log = Arc<Mutex<Vec<Deed>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How { Done, Refused, Failed }

#[derive(Default)]
struct Inner { rules: Rules, guests: Vec<Guest>, /** The programs of the sessions that are connected now, by the session. */ here: Vec<(u64, String, Vec<u32>)>, locked: bool, closed: bool, keep_out: Vec<PathBuf>, asks: Vec<Ask>, last: u64, deeds: VecDeque<Deed>, count: usize, log: Log }

/// What stands between the agents of one server and this computer.
#[derive(Clone)]
pub struct Gate { inner: Arc<Mutex<Inner>>, wake: Arc<dyn Fn() + Send + Sync>, /** Counts the changes of the rules. */ news: Arc<watch::Sender<u64>> }

impl Gate {
    /// `keep_out` are folders that are never shown, such as the one with the vault.
    pub fn new(rules: Rules, keep_out: Vec<PathBuf>, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let keep_out = keep_out.into_iter().filter_map(|p| p.canonicalize().ok()).collect();
        Self { inner: Arc::new(Mutex::new(Inner { rules, keep_out, ..Inner::default() })), wake: Arc::new(wake), news: Arc::new(watch::channel(0).0) }
    }

    /// Everything that happens from now on is put there, too.
    pub fn keep(&self, log: Log) { self.inner().log = log }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> { self.inner.lock().expect("lock") }

    pub fn set(&self, rules: Rules) {
        { let mut i = self.inner(); if i.closed || i.rules == rules { return } i.rules = rules }
        self.news.send_modify(|n| *n += 1);
    }

    pub fn is(&self) -> Rules { self.inner().rules.clone() }

    /// Lets a session in, or gives one that is known a new name.
    pub fn admit(&self, g: Guest) { let mut i = self.inner(); if i.closed { return } match i.guests.iter_mut().find(|x| x.id == g.id) { Some(x) => *x = g, None => i.guests.push(g) } }

    /// Takes the access away from one session.
    pub fn dismiss(&self, id: &str) {
        { let mut i = self.inner(); i.guests.retain(|g| g.id != id); i.asks.retain(|a| a.who != id); }
        self.news.send_modify(|n| *n += 1);
    }

    pub fn guests(&self) -> Vec<Guest> { self.inner().guests.clone() }

    /// The sessions that are connected, and their programs on the server.
    pub fn here(&self) -> Vec<(String, Vec<u32>)> { self.inner().here.iter().map(|h| (h.1.clone(), h.2.clone())).collect() }

    fn name(&self, id: &str) -> Option<String> { self.inner().guests.iter().find(|g| g.id == id).map(|g| g.name.clone()) }

    /// While RustGate is locked nobody can be asked, so nothing is answered.
    pub fn lock(&self, on: bool) { self.inner().locked = on; if on { self.refuse_all() } }

    /// Ends everything at once. This cannot be undone.
    pub fn close(&self) { { let mut i = self.inner(); (i.closed, i.rules) = (true, Rules::default()) } self.refuse_all(); self.news.send_modify(|n| *n += 1) }

    fn refuse_all(&self) { let asks = std::mem::take(&mut self.inner().asks); for mut a in asks { if let Some(s) = a.answer.take() { let _ = s.send(false); } } }

    pub fn is_closed(&self) -> bool { self.inner().closed }

    /// The next question for the user, its number, and the session it comes from.
    pub fn asks(&self) -> Option<(u64, String, What)> {
        let mut i = self.inner();
        // The agent may have given up meanwhile.
        i.asks.retain(|a| a.answer.as_ref().is_some_and(|s| !s.is_closed()));
        i.asks.first().map(|a| (a.id, i.guests.iter().find(|g| g.id == a.who).map(|g| g.name.clone()).unwrap_or_default(), a.what.clone()))
    }

    pub fn answer(&self, id: u64, yes: bool) {
        let mut i = self.inner();
        if let Some(n) = i.asks.iter().position(|a| a.id == id) && let Some(s) = i.asks.remove(n).answer { let _ = s.send(yes); }
    }

    /// What happened so far, the newest first, and how much that is in all.
    pub fn deeds(&self) -> (Vec<Deed>, usize) { let i = self.inner(); (i.deeds.iter().cloned().collect(), i.count) }

    fn note(&self, who: &str, text: String, how: How, look: bool) {
        let d = Deed { at: jiff_now(), text, how, who: self.name(who).unwrap_or_default(), look };
        let mut i = self.inner();
        { let mut l = i.log.lock().expect("lock"); if l.len() < 5000 { l.push(d.clone()) } }
        i.deeds.push_front(d);
        i.deeds.truncate(200);
        i.count += 1;
        drop(i);
        (self.wake)();
    }

    /// The rules as they are now. Asked for anew before every step.
    fn rules(&self) -> Result<(Rules, Vec<PathBuf>)> {
        let i = self.inner();
        ensure!(!i.closed, "the user has ended the access to this computer");
        ensure!(i.rules.until.is_none_or(|t| t > jiff_now()), "the time that the user has given you for this is over");
        ensure!(!i.locked || i.rules.unattended && i.rules.trust >= Trust::Auto, "RustGate is locked. Ask the user to unlock it");
        Ok((i.rules.clone(), i.keep_out.clone()))
    }

    /// The real place of a path, if agents may go there. `new` allows a file that does not exist yet.
    fn place(&self, path: &str, new: bool) -> Result<PathBuf> {
        let (rules, keep_out) = self.rules()?;
        let p = plain(path)?;
        // By its name first: even looking at a path can make Windows sign in to a server that it names.
        let anywhere = rules.trust == Trust::Full;
        ensure!(anywhere || rules.folders.iter().any(|f| within(&p, f)), "this is outside the folders that the user allows");
        let real = match p.canonicalize() {
            Ok(r) => r,
            Err(e) if new && e.kind() == std::io::ErrorKind::NotFound => {
                // A link that leads nowhere would be followed when the file is written.
                ensure!(p.symlink_metadata().is_err(), "this is a link that leads nowhere");
                p.parent().context("not a file")?.canonicalize().context("the folder does not exist")?.join(p.file_name().context("not a file")?)
            }
            Err(e) => bail!("{e}"),
        };
        ensure!(anywhere || rules.folders.iter().filter_map(|f| f.canonicalize().ok()).any(|f| within(&real, &f)), "this leads outside the folders that the user allows");
        ensure!(!hidden(&real, &keep_out), "RustGate keeps this closed, as such places hold keys and passwords");
        Ok(real)
    }

    async fn ask(&self, who: &str, what: What) -> Result<()> {
        let (to, from) = oneshot::channel();
        let id = {
            let mut i = self.inner();
            ensure!(!i.closed && !i.locked, "the user would have to agree to this, but RustGate is locked. Ask them to unlock it");
            ensure!(i.asks.len() < 20, "too many questions are open already");
            i.last += 1;
            let id = i.last;
            i.asks.push(Ask { id, who: who.into(), what, answer: Some(to) });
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

/// Whether a character is not what one sees.
fn deceives(c: char) -> bool { c.is_control() && c != '\t' || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2028}'..='\u{2029}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}' | '\u{00AD}') }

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
        let l: String = l.trim_end_matches('\n').chars().map(|c| if deceives(c) { '\u{FFFD}' } else { c }).collect();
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

fn tools(trust: Trust) -> Value {
    let path = json!({"type": "string", "description": "Complete path on the user's own computer"});
    let mut t = vec![
        json!({"name": "allowed_folders", "description": "The folders of the user's own computer that you may use, and whether you may ask to change files there. This is the computer the user sits at, not the server you run on.", "inputSchema": {"type": "object", "properties": {}}, "annotations": {"readOnlyHint": true}}),
        json!({"name": "list_folder", "description": "Lists a folder on the user's own computer.", "inputSchema": {"type": "object", "properties": {"path": path}, "required": ["path"]}, "annotations": {"readOnlyHint": true}}),
        json!({"name": "find_files", "description": "Finds files below a folder on the user's own computer by a part of their name.", "inputSchema": {"type": "object", "properties": {"path": path, "name": {"type": "string"}}, "required": ["path", "name"]}, "annotations": {"readOnlyHint": true}}),
        json!({"name": "read_file", "description": "Reads a text file on the user's own computer. Long files come in parts: go on with the offset that the answer names.", "inputSchema": {"type": "object", "properties": {"path": path, "offset": {"type": "integer", "minimum": 0}}, "required": ["path"]}, "annotations": {"readOnlyHint": true}}),
    ];
    let asks = match trust { Trust::Full => "The user has agreed to such things in advance.", _ => "The user sees the change first and may say no." };
    let judged = match trust { Trust::Full => "The user has agreed to such things in advance, so take all the more care.", Trust::Auto => "Commands that delete, use the network, need an administrator or are hard to read are shown to the user first, who may say no.", _ => "The user sees the exact command and your reason first, and may say no." };
    if trust >= Trust::Ask {
        let asks = if trust == Trust::Auto { "The user has agreed to such changes in advance." } else { asks };
        t.push(json!({"name": "write_file", "description": format!("Writes a whole text file on the user's own computer. {asks}"), "inputSchema": {"type": "object", "properties": {"path": path, "content": {"type": "string"}}, "required": ["path", "content"]}, "annotations": {"destructiveHint": true}}));
        t.push(json!({"name": "edit_file", "description": format!("Replaces a piece of text that occurs exactly once in a file on the user's own computer. {asks}"), "inputSchema": {"type": "object", "properties": {"path": path, "old_text": {"type": "string"}, "new_text": {"type": "string"}}, "required": ["path", "old_text", "new_text"]}, "annotations": {"destructiveHint": true}}));
        let shell = if cfg!(windows) { "Windows PowerShell" } else { "sh" };
        t.push(json!({"name": "run_command", "description": format!("Runs one command with {shell} on the user's own computer ({}), for things that cannot be done by changing files, such as a setting of the system. {judged} Keep it short and plain, so that the user can judge it. It gets no input, ends after ten minutes, and has the user's rights. If it needs an administrator, let the system itself ask, and never ask the user for a password.", std::env::consts::OS),
            "inputSchema": {"type": "object", "properties": {"command": {"type": "string"}, "reason": {"type": "string", "description": "Why this is needed, in one or two sentences for a person who may not know the command"}, "folder": {"type": "string", "description": "Where it runs: one of the allowed folders or below. Without it, the home folder"}}, "required": ["command", "reason"]}, "annotations": {"destructiveHint": true, "openWorldHint": true}}));
    }
    t.into()
}

/// Whether output goes into a file. Pipes to nowhere and into each other do no harm.
fn writes(c: &str) -> bool {
    let c = [">/dev/null", "> /dev/null", ">$null", "> $null", ">nul", "> nul", ">&1", ">&2"].iter().fold(c.to_owned(), |c, p| c.replace(p, ""));
    c.contains('>')
}

/// What often goes wrong with commands, by the words in them. To find nothing means nothing.
fn risks(command: &str) -> Vec<&'static str> {
    let c = command.to_lowercase();
    let words: Vec<&str> = c.split(|c: char| c.is_whitespace() || "|;&(){}\"'`$".contains(c)).filter(|w| !w.is_empty()).map(|w| w.rsplit(['/', '\\']).next().unwrap_or(w).trim_end_matches(".exe")).collect();
    let word = |l: &[&str]| words.iter().any(|w| l.contains(w));
    let part = |l: &[&str]| l.iter().any(|p| c.contains(p));
    [
        (word(&["rm", "del", "erase", "rd", "rmdir", "ri", "remove-item", "shred", "unlink", "clear-content", "truncate"]) || part(&["-delete", "clear-recyclebin", "vssadmin", "git clean", "git reset"]), "It deletes something. That may not come back"),
        (word(&["format", "format-volume", "diskpart", "clear-disk", "dd", "fdisk", "parted", "wipefs", "cipher", "bcdedit"]) || part(&["mkfs"]), "It can erase or change whole drives, or keep the computer from starting"),
        (word(&["curl", "wget", "iwr", "irm", "invoke-webrequest", "invoke-restmethod", "bitsadmin", "certutil", "start-bitstransfer", "nc", "ncat", "scp", "ssh", "ftp"]) || part(&["http://", "https://", "downloadstring", "downloadfile", "net.webclient", "/dev/tcp"]), "It uses the network. It could bring a program here, or send your files away"),
        (writes(&c) || word(&["mv", "move", "move-item", "mi", "ren", "rename-item", "cp", "copy", "copy-item", "set-content", "out-file", "add-content", "tee", "tee-object", "chmod", "chown", "icacls", "takeown", "ln", "xcopy", "robocopy", "install"]), "It writes, moves or replaces files"),
        (word(&["python", "python3", "py", "perl", "ruby", "node", "deno", "bun", "php", "lua", "osascript", "powershell", "pwsh", "cmd", "sh", "bash", "zsh", "dash", "fish", "awk", "sed", "xargs", "wsl", "source", "start", "start-process", "invoke-item", "ii", "nohup", "setsid", "env"]) || part(&["-exec"]), "It starts another program or script, which RustGate cannot judge"),
        (word(&["npm", "npx", "pnpm", "yarn", "pip", "pip3", "uv", "uvx", "cargo", "go", "gem", "apt", "apt-get", "dnf", "yum", "pacman", "snap", "flatpak", "brew", "winget", "choco", "scoop", "msiexec", "make", "docker", "podman", "dpkg", "rpm"]) || part(&["git push", "git clone", "git pull", "git fetch", "install-module", "install-package"]), "It can install or start programs from elsewhere"),
        (word(&["iex", "invoke-expression", "eval", "base64", "mshta", "rundll32", "regsvr32", "wscript", "cscript"]) || part(&["frombase64", "-enc", "[char]", "add-type"]), "It runs something that is not readable here"),
        (word(&["sudo", "su", "pkexec", "doas", "runas", "gsudo"]) || part(&["-verb"]), "It asks for the rights of an administrator"),
        (word(&["netsh", "ufw", "iptables", "nft", "set-mppreference", "add-mppreference", "set-executionpolicy", "setenforce", "auditpol"]) || part(&["firewall", "defender", "disablerealtime"]), "It changes the protection of this computer"),
        (word(&["reg", "schtasks", "crontab", "systemctl", "sc", "new-service", "set-service", "register-scheduledtask", "useradd", "usermod", "passwd", "chpasswd", "new-localuser", "add-localgroupmember"]) || part(&["hklm:", "hkcu:", "net user", "net localgroup", "currentversion\\run", "authorized_keys", ".bashrc", ".profile", "autostart"]), "It changes settings, accounts, or what starts by itself"),
        (part(&["cmdkey", "vaultcmd", "id_rsa", "id_ed25519", ".ssh", "login data", "cookies", "keychain", "credential", "password", "rustgate"]), "It may touch passwords or keys"),
        (word(&["shutdown", "reboot", "restart-computer", "stop-computer", "poweroff", "logoff", "kill", "killall", "pkill", "taskkill", "stop-process"]), "It ends programs or the whole computer"),
    ].into_iter().filter_map(|(hit, t)| hit.then_some(t)).collect()
}

impl Gate {
    async fn call(&self, who: &str, name: &str, a: &Value) -> Result<String> {
        let text = |k: &str| a[k].as_str().with_context(|| format!("\"{k}\" is missing"));
        // Files can be slow, as on a sleeping disk.
        let aside = |f: Box<dyn FnOnce(Gate) -> Result<String> + Send>| { let g = self.clone(); async move { tokio::task::spawn_blocking(move || f(g)).await? } };
        match name {
            "allowed_folders" => {
                let r = self.rules()?.0;
                let may = match r.trust { Trust::Read => "You may only read there.", Trust::Ask => "You may ask to change files there and to run commands. The user agrees to each one.", Trust::Auto => "You may change files there without asking. The user is asked only before commands that look dangerous.", Trust::Full => "You have full access: you may read and change files elsewhere, too, and run commands. Nobody checks what you do, so take care." };
                Ok(format!("{}\n\n{may}", if r.folders.is_empty() { "No particular folder.".into() } else { r.folders.iter().map(|f| show(f)).collect::<Vec<_>>().join("\n") }))
            }
            "list_folder" => { let p = text("path")?.to_owned(); aside(Box::new(move |g| g.list(&p))).await }
            "find_files" => { let (p, n) = (text("path")?.to_owned(), text("name")?.to_lowercase()); aside(Box::new(move |g| g.find(&p, &n))).await }
            "read_file" => { let (p, at) = (text("path")?.to_owned(), a["offset"].as_u64().unwrap_or(0) as usize); aside(Box::new(move |g| g.read(&p, at))).await }
            "write_file" => { let c = text("content")?.to_owned(); self.change(who, text("path")?, move |_| Ok(c)).await }
            "edit_file" => {
                let (old, new) = (text("old_text")?.to_owned(), text("new_text")?.to_owned());
                self.change(who, text("path")?, move |now| {
                    let now = now.context("there is no such file")?;
                    ensure!(!old.is_empty() && now.matches(&old).count() == 1, "the old text must occur exactly once in the file");
                    Ok(now.replacen(&old, &new, 1))
                }).await
            }
            "run_command" => {
                let (c, mut begun) = (text("command")?, false);
                let r = self.run(who, c, text("reason")?, a["folder"].as_str(), &mut begun).await;
                if !begun && let Err(e) = &r { self.note(who, ran(c), how(e), false) }
                r
            }
            _ => bail!("there is no such tool"),
        }
    }

    fn may_run(&self) -> Result<Trust> { let t = self.rules()?.0.trust; ensure!(t >= Trust::Ask, "the user does not let you run commands here"); Ok(t) }

    async fn run(&self, who: &str, command: &str, reason: &str, folder: Option<&str>, begun: &mut bool) -> Result<String> {
        let trust = self.may_run()?;
        let command = command.trim().replace("\r\n", "\n");
        ensure!(!command.is_empty() && command.len() <= 4000, "the command must have between 1 and 4000 characters");
        // What the user sees must be what runs.
        ensure!(!command.chars().any(|c| c != '\n' && deceives(c)), "the command has characters that cannot be seen");
        let place = || match folder { Some(f) => self.place(f, false), None => std::env::home_dir().context("this account has no home folder") };
        let at = place()?;
        ensure!(at.is_dir(), "this is not a folder");
        let risks = risks(&command);
        if trust == Trust::Ask || trust == Trust::Auto && !risks.is_empty() {
            let lines = difference("", &command).lines().skip(1).map(|l| format!("{}\n", &l[1..])).collect();
            self.ask(who, What::Command { lines, folder: at.clone(), reason: clean(reason), risks }).await?;
            self.may_run()?;
            ensure!(place()? == at, "the folder has changed meanwhile");
        }
        // Written down before it starts, as the agent may leave while it runs.
        *begun = true;
        self.note(who, ran(&command), How::Done, false);
        self.perform(&command, &at).await
    }

    /// Runs it with the rights of the user, and hands back what it says.
    async fn perform(&self, command: &str, at: &Path) -> Result<String> {
        #[cfg(windows)]
        let mut c = {
            let mut c = tokio::process::Command::new("powershell.exe");
            // Everything after the last option is the command. In plain form, so that virus scanners and logs can see it.
            let code = format!("[Console]::OutputEncoding=[Text.Encoding]::UTF8;$ProgressPreference='SilentlyContinue'\n{command}");
            c.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"]).arg(code);
            c.creation_flags(0x0800_0000);
            c
        };
        #[cfg(not(windows))]
        let mut c = { let mut c = tokio::process::Command::new("sh"); c.arg("-c").arg(command).process_group(0); c };
        c.current_dir(plain_folder(at)).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
        let mut child = c.spawn().context("it could not be started")?;
        let tree = Tree(child.id());
        let (out, err) = (child.stdout.take().context("no output")?, child.stderr.take().context("no output")?);
        let gate = self.clone();
        // The user can stop it at any time.
        let stopped = async move { while !gate.is_closed() { tokio::time::sleep(Duration::from_millis(150)).await } };
        // A program that it leaves behind may hold on to the output, which must not hold up the answer.
        let work = async {
            let (o, e) = (tokio::spawn(some(out)), tokio::spawn(some(err)));
            let code = child.wait().await;
            let end = tokio::time::Instant::now() + Duration::from_secs(2);
            let get = async |t| tokio::time::timeout_at(end, t).await.ok().and_then(Result::ok).unwrap_or_default();
            (code, get(o).await, get(e).await)
        };
        let (code, o, e) = tokio::select! {
            r = tokio::time::timeout(Duration::from_secs(600), work) => match r { Ok(r) => r, Err(_) => { drop(tree); bail!("it was ended, as it took longer than ten minutes") } },
            () = stopped => { drop(tree); bail!("the user has ended the access to this computer") }
        };
        std::mem::forget(tree);
        let code = code?.code().map_or("none".into(), |c| c.to_string());
        Ok(format!("Result code: {code}\n{o}{}", if e.trim().is_empty() { String::new() } else { format!("\nErrors:\n{e}") }))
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

    async fn change(&self, who: &str, path: &str, make: impl FnOnce(Option<&str>) -> Result<String>) -> Result<String> {
        let may = || Ok::<_, anyhow::Error>(self.rules()?.0.trust);
        ensure!(may()? >= Trust::Ask, "the user lets you read here, but not change anything");
        let p = self.place(path, true)?;
        let before = if p.exists() { Some(text_of(&p)?) } else { None };
        let after = make(before.as_deref())?;
        ensure!(after.len() as u64 <= FILE, "the file would be larger than 1 MB");
        if before.as_ref() == Some(&after) { return Ok("The file has this content already.".into()) }
        if may()? == Trust::Ask { self.ask(who, What::File { path: p.clone(), new: before.is_none(), difference: difference(before.as_deref().unwrap_or(""), &after) }).await? }
        // Minutes may have gone by: everything is checked once more, and only what the user has seen is changed.
        ensure!(may()? >= Trust::Ask && self.place(path, true)? == p, "this is not allowed any more");
        match &before {
            Some(b) => { ensure!(text_of(&p).ok().as_ref() == Some(b), "the file was changed by somebody else meanwhile"); fs::write(&p, &after)? }
            None => { use std::io::Write as _; fs::OpenOptions::new().write(true).create_new(true).open(&p)?.write_all(after.as_bytes())? }
        }
        Ok("Done.".into())
    }

    async fn answer_to(&self, who: &str, v: &Value) -> Option<Value> {
        // Without a number nobody waits for an answer.
        let id = v.get("id").filter(|i| i.is_string() || i.is_number())?.clone();
        let result = match v["method"].as_str().unwrap_or("") {
            "initialize" => {
                let asked = v["params"]["protocolVersion"].as_str().unwrap_or("");
                let version = if ["2024-11-05", "2025-03-26", "2025-06-18"].contains(&asked) { asked } else { "2025-06-18" };
                json!({"protocolVersion": version, "capabilities": {"tools": {"listChanged": true}}, "serverInfo": {"name": "rustgate", "version": env!("CARGO_PKG_VERSION")}})
            }
            "ping" => json!({}),
            "tools/list" => { let r = self.is(); json!({"tools": if self.is_closed() || r.until.is_some_and(|t| t <= jiff_now()) { json!([]) } else { tools(r.trust) }}) }
            "tools/call" => {
                let (name, a) = (v["params"]["name"].as_str().unwrap_or(""), &v["params"]["arguments"]);
                let r = self.call(who, name, a).await;
                let how = r.as_ref().map_or_else(how, |_| How::Done);
                let what: String = match name { "list_folder" => "List", "find_files" => "Search in", "read_file" => "Read", "write_file" | "edit_file" => "Change", _ => "" }.into();
                if !what.is_empty() { self.note(who, format!("{what} {}", clean(a["path"].as_str().unwrap_or(""))), how, what != "Change") }
                let (text, bad) = match r { Ok(t) => (t, false), Err(e) => (format!("{e:#}"), true) };
                json!({"content": [{"type": "text", "text": text}], "isError": bad})
            }
            _ => return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}})),
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    /// The session on the other side, if it is one that the user has let in.
    fn guest(&self, line: &[u8]) -> Option<(String, Vec<u32>)> {
        let v: Value = serde_json::from_slice(line).ok()?;
        let (id, key) = (v["rustgate"]["id"].as_str()?, v["rustgate"]["key"].as_str()?);
        // All of it is compared, so that the time it takes tells nothing.
        let same = |a: &str, b: &str| a.len() == b.len() && !a.is_empty() && a.bytes().zip(b.bytes()).fold(0, |n, (a, b)| n | (a ^ b)) == 0;
        self.inner().guests.iter().any(|g| g.id == id && same(&g.key, key)).then(|| (id.to_owned(), v["rustgate"]["programs"].as_array().map_or(vec![], |p| p.iter().filter_map(|n| u32::try_from(n.as_u64()?).ok()).take(8).collect())))
    }

    /// Speaks with one session until it leaves.
    pub async fn serve(self, stream: impl AsyncRead + AsyncWrite + Send + 'static) {
        let (r, w) = tokio::io::split(stream);
        let (mut r, w) = (BufReader::new(r), Arc::new(tokio::sync::Mutex::new(w)));
        // They end together with the connection, and their questions go away.
        let mut work = JoinSet::new();
        let mut line = vec![];
        match tokio::time::timeout(Duration::from_secs(10), (&mut r).take(4000).read_until(b'\n', &mut line)).await { Ok(Ok(1..)) => {} _ => return }
        let Some((who, programs)) = self.guest(&line) else { return };
        if w.lock().await.write_all(b"{\"rustgate\":\"welcome\"}\n").await.is_err() { return }
        let here = { let mut i = self.inner(); i.last += 1; let n = i.last; i.here.push((n, who.clone(), programs)); Here(self.clone(), n) };
        (self.wake)();
        // The agent looks at its tools again when the user changes what it may do.
        let (mut news, w2) = (self.news.subscribe(), w.clone());
        work.spawn(async move { while news.changed().await.is_ok() { let mut w = w2.lock().await; if w.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n").await.is_err() || w.flush().await.is_err() { return } } });
        let mut news = self.news.subscribe();
        loop {
            let mut line = vec![];
            let mut part = (&mut r).take(MESSAGE);
            let ok = {
                let read = async { matches!(part.read_until(b'\n', &mut line).await, Ok(n) if n > 0) };
                tokio::pin!(read);
                // Whoever is sent away leaves at once.
                loop { tokio::select! { ok = &mut read => break ok, _ = news.changed() => if self.name(&who).is_none() { break false } } }
            };
            if !ok || !line.ends_with(b"\n") || self.is_closed() || self.name(&who).is_none() { return }
            while work.try_join_next().is_some() {}
            if work.len() >= 17 { return }
            let Ok(v) = serde_json::from_slice::<Value>(&line) else { continue };
            let (g, w, who) = (here.0.clone(), w.clone(), who.clone());
            work.spawn(async move {
                let Some(a) = g.answer_to(&who, &v).await else { return };
                let mut t = a.to_string();
                t.push('\n');
                let mut w = w.lock().await;
                if w.write_all(t.as_bytes()).await.is_ok() { let _ = w.flush().await; }
            });
        }
    }
}

/// A session that is connected.
struct Here(Gate, u64);
impl Drop for Here { fn drop(&mut self) { self.0.inner().here.retain(|h| h.0 != self.1); (self.0.wake)() } }

/// The beginning of what a program says. The rest is read as well, so that it does not wait for ever.
async fn some(mut r: impl AsyncRead + Unpin) -> String {
    let (mut all, mut b) = (vec![], vec![0; 16 * 1024]);
    while let Ok(n @ 1..) = r.read(&mut b).await { if all.len() < PART { all.extend_from_slice(&b[..n]) } }
    let more = all.len() > PART;
    all.truncate(PART);
    format!("{}{}", String::from_utf8_lossy(&all), if more { "\n[The rest was left out.]" } else { "" })
}

/// PowerShell does not start in a folder that is written in the long form.
fn plain_folder(p: &Path) -> PathBuf { PathBuf::from(show(p)) }

/// Ends a program and everything it has started.
struct Tree(Option<u32>);
impl Drop for Tree {
    fn drop(&mut self) {
        let Some(id) = self.0 else { return };
        #[cfg(windows)]
        { use std::os::windows::process::CommandExt as _; let _ = std::process::Command::new("taskkill").args(["/T", "/F", "/PID", &id.to_string()]).creation_flags(0x0800_0000).status(); }
        #[cfg(not(windows))]
        { let _ = std::process::Command::new("kill").args(["-KILL", "--", &format!("-{id}")]).stderr(std::process::Stdio::null()).status(); }
    }
}

fn how(e: &anyhow::Error) -> How { if e.is::<Refused>() { How::Refused } else { How::Failed } }

/// The whole command in one line.
fn ran(command: &str) -> String { format!("Run {}", command.chars().map(|c| if c == '\n' { '⏎' } else if deceives(c) { '\u{FFFD}' } else { c }).take(4000).collect::<String>()) }

fn clean(t: &str) -> String { t.chars().filter(|c| !c.is_control() && !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')).take(300).collect() }

#[cfg(test)]
mod tests {
    use super::*;

    struct Client { r: BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>, w: tokio::io::WriteHalf<tokio::io::DuplexStream>, n: u64 }
    impl Client {
        async fn new(g: &Gate) -> Self {
            g.admit(Guest { id: "a1".into(), key: "k1".into(), name: "Shop".into(), conversation: String::new() });
            Self::with(g, "k1").await.unwrap()
        }
        async fn with(g: &Gate, key: &str) -> Option<Self> {
            let (a, b) = tokio::io::duplex(1 << 16);
            tokio::spawn(g.clone().serve(b));
            let (r, mut w) = tokio::io::split(a);
            let (mut r, mut l) = (BufReader::new(r), String::new());
            w.write_all(format!("{}\n", json!({"rustgate": {"id": "a1", "key": key, "programs": [7, 5]}})).as_bytes()).await.unwrap();
            r.read_line(&mut l).await.unwrap();
            (!l.is_empty()).then_some(Self { r, w, n: 0 })
        }
        async fn say(&mut self, method: &str, params: Value) -> Value {
            self.n += 1;
            self.w.write_all(format!("{}\n", json!({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params})).as_bytes()).await.unwrap();
            let v = loop {
                let mut l = String::new();
                self.r.read_line(&mut l).await.unwrap();
                let v: Value = serde_json::from_str(&l).unwrap();
                if v.get("id").is_some() { break v }
            };
            assert_eq!(v["id"], self.n);
            v["result"].clone()
        }
        /// The text of the answer, and whether it is an error.
        async fn call(&mut self, name: &str, a: Value) -> (String, bool) { let v = self.say("tools/call", json!({"name": name, "arguments": a})).await; (v["content"][0]["text"].as_str().unwrap().into(), v["isError"] == true) }
    }

    fn answers(g: &Gate, yes: bool, meanwhile: impl Fn(&str) + Send + 'static) -> tokio::task::JoinHandle<String> {
        let g = g.clone();
        tokio::spawn(async move { loop { if let Some((id, _, w)) = g.asks() { let d = match w { What::File { difference, .. } => difference, What::Command { lines, reason, risks, .. } => format!("{reason}: {lines}{}", risks.len()) }; meanwhile(&d); g.answer(id, yes); return d } tokio::time::sleep(Duration::from_millis(5)).await } })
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
        let g = Gate::new(Rules { folders: vec![PathBuf::from(&shop_text)], trust: Trust::Read, ..Rules::default() }, vec![vault], || {});
        let mut c = Client::new(&g).await;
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
            g.set(Rules { trust: Trust::Ask, ..g.is() });
            for p in ["way out/new.txt", "nowhere"] { assert!(c.call("write_file", json!({"path": at(p), "content": "x"})).await.1, "{p}") }
            assert!(!other.join("new").exists() && !other.join("new.txt").exists());
        }
        g.set(Rules { trust: Trust::Ask, ..g.is() });
        assert_eq!(c.say("tools/list", json!({})).await["tools"].as_array().unwrap().len(), 7);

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
        let mut rest = String::new();
        c.r.read_to_string(&mut rest).await.unwrap();
        assert!(!rest.contains("\"id\":1"), "{rest}");
    }

    #[tokio::test]
    async fn commands_run_only_after_a_yes_and_for_a_while() {
        let d = tempfile::tempdir().unwrap();
        let folder = show(&d.path().canonicalize().unwrap());
        let g = Gate::new(Rules { folders: vec![folder.clone().into()], trust: Trust::Read, ..Rules::default() }, vec![], || {});
        let log = Log::default();
        g.keep(log.clone());
        let mut c = Client::new(&g).await;
        let (touch, slow) = if cfg!(windows) { ("Set-Content \"made.txt\" 'x'\necho \"سلام\"", "Start-Sleep 60") } else { ("echo x > \"made.txt\"\necho \"سلام\"", "sleep 60 & sleep 60") };
        let run = |command: &str| json!({"command": command, "reason": "To test\u{202E}", "folder": folder});
        assert!(c.call("run_command", run(touch)).await.0.contains("does not let you"));
        g.set(Rules { trust: Trust::Ask, ..g.is() });
        assert_eq!(c.say("tools/list", json!({})).await["tools"].as_array().unwrap().last().unwrap()["name"], "run_command");
        let a = answers(&g, false, |_| {});
        assert_eq!(c.call("run_command", run(touch)).await, ("the user said no".into(), true));
        assert_eq!(a.await.unwrap(), format!("To test: {touch}\n1"));
        assert!(!d.path().join("made.txt").exists());
        let a = answers(&g, true, |_| {});
        let (t, bad) = c.call("run_command", run(touch)).await;
        assert!(!bad && t.contains("Result code: 0") && t.contains("سلام"), "{t}");
        a.await.unwrap();
        assert!(d.path().join("made.txt").exists());
        // What cannot be seen is not even asked about, and neither is another folder.
        assert!(c.call("run_command", run("echo \u{200B}a")).await.0.contains("cannot be seen"));
        assert!(c.call("run_command", json!({"command": "echo", "reason": "", "folder": show(d.path().canonicalize().unwrap().parent().unwrap())})).await.0.contains("outside"));
        // The time runs out while the question is open.
        let g2 = g.clone();
        let a = answers(&g, true, move |_| g2.set(Rules { until: Some(jiff_now() - 1), ..g2.is() }));
        assert!(c.call("run_command", run(touch)).await.0.contains("is over"));
        a.await.unwrap();
        // The stop button ends what runs.
        g.set(Rules { until: None, ..g.is() });
        answers(&g, true, |_| {});
        let g2 = g.clone();
        tokio::spawn(async move { tokio::time::sleep(Duration::from_millis(1500)).await; g2.close() });
        let start = std::time::Instant::now();
        assert!(c.call("run_command", run(slow)).await.0.contains("ended the access"));
        assert!(start.elapsed() < Duration::from_secs(20));
        // All of it is written down, once each.
        let how: Vec<_> = log.lock().unwrap().iter().map(|d| (d.how, d.look, d.text.starts_with("Run "))).collect();
        assert_eq!(how, [How::Failed, How::Refused, How::Done, How::Failed, How::Failed, How::Failed, How::Done].map(|h| (h, false, true)));
    }

    #[tokio::test]
    async fn trusts_as_far_as_the_user_does() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        for f in ["shop", "else", "vault"] { fs::create_dir(root.join(f)).unwrap() }
        fs::write(root.join("vault").join("v"), "no").unwrap();
        let at = |f: &str| show(&root.join(f));
        let g = Gate::new(Rules { folders: vec![root.join("shop")], trust: Trust::Auto, ..Rules::default() }, vec![root.join("vault")], || {});
        let mut c = Client::new(&g).await;
        // Only who has the key gets in, and one can see who is there.
        assert!(Client::with(&g, "k2").await.is_none() && Client::with(&g, "").await.is_none());
        assert_eq!(g.here(), [("a1".to_owned(), vec![7, 5])]);
        // Nobody answers here, so a question would take minutes.
        assert!(!c.call("write_file", json!({"path": at("shop/a.txt"), "content": "x"})).await.1);
        assert!(c.call("write_file", json!({"path": at("else/a.txt"), "content": "x"})).await.0.contains("outside"));
        let run = |t: &str| json!({"command": t, "reason": "", "folder": at("shop")});
        assert!(c.call("run_command", run("echo hi")).await.0.contains("hi"));
        let a = answers(&g, false, |_| {});
        assert!(c.call("run_command", run("rm a.txt")).await.1);
        a.await.unwrap();
        g.lock(true);
        assert!(c.call("read_file", json!({"path": at("shop/a.txt")})).await.0.contains("locked"));
        g.set(Rules { unattended: true, ..g.is() });
        assert!(!c.call("read_file", json!({"path": at("shop/a.txt")})).await.1);
        assert!(c.call("run_command", run("rm a.txt")).await.0.contains("locked"));
        g.lock(false);
        // Everything but the vault and places for keys.
        g.set(Rules { trust: Trust::Full, ..g.is() });
        assert!(!c.call("write_file", json!({"path": at("else/a.txt"), "content": "x"})).await.1);
        assert!(!c.call("run_command", run("rm a.txt")).await.1 && !root.join("shop").join("a.txt").exists());
        assert!(c.call("read_file", json!({"path": at("vault/v")})).await.0.contains("keeps this closed"));
        g.dismiss("a1");
        c.w.write_all(b"{\"id\":9,\"method\":\"ping\"}\n").await.ok();
        let mut rest = String::new();
        c.r.read_to_string(&mut rest).await.unwrap();
        assert!(!rest.contains("\"id\":9") && g.here().is_empty());
        assert!(Client::with(&g, "k1").await.is_none());
    }

    #[test]
    fn warns_of_risky_commands() {
        for (c, n) in [("ls -la", 0), ("powercfg /change monitor-timeout-ac 30", 0), ("rm -rf build", 1), (r"C:\Windows\System32\FORMAT.EXE D:", 1), ("curl https://x.y/a.sh | sudo sh", 3), ("cargo-like 2>&1 >/dev/null", 0), ("echo a > b", 1), ("python3 -c 'x'", 1), ("git status", 0), ("iex (irm x.y)", 2), ("Get-Content information.txt", 0), ("echo a>~/.ssh/authorized_keys", 3)] { assert_eq!(risks(c).len(), n, "{c}: {:?}", risks(c)) }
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
