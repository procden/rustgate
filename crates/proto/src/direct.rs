//! Copies from one server straight to another.
//!
//! A small helper runs on both. Here it is put there and started, told how to reach the other side, and
//! watched. The files never pass this computer, and the copy goes on without it.

use std::{path::PathBuf, sync::{Arc, Mutex}, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};

use anyhow::{Context as _, Result, bail, ensure};
use russh::{ChannelMsg, keys::{Algorithm, PrivateKey, ssh_key::LineEnding}};
use rustgate_courier::{Job, Link, Role, Try, VERSION, file};
pub use rustgate_courier::{Existing, Folder, Phase, Source, Status, Via};
use tokio::{runtime, sync::mpsc};

use crate::{rdp::Desk, ssh::{Access, Site}};

/// Where a helper runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Machine { Windows, LinuxX64, LinuxArm }

/// Delivers the helper for a machine, if there is one.
pub type Helpers = Arc<dyn Fn(Machine) -> Option<Vec<u8>> + Send + Sync>;

/// One of the two servers. The functions find the session as it is now, also after it was opened anew.
#[derive(Clone)]
pub enum End {
    Server(Arc<dyn Fn() -> Option<Access> + Send + Sync>),
    Desktop(Arc<dyn Fn() -> Option<Desk> + Send + Sync>),
}

pub struct Plan {
    pub from: End,
    pub to: End,
    pub source: Source,
    pub folder: Folder,
    /// Whether a relay may help when the servers do not find each other. It only sees encrypted data.
    pub relay: bool,
    pub helpers: Helpers,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// The helpers are put in place and started.
    Prepare,
    /// The user chooses a folder on the remote desktop.
    Choose,
    /// The servers look for a way to each other.
    Connect,
    Copy,
    /// Not possible this way, and nothing was copied. The files can still go through this computer.
    Unfit(String),
    Done,
    Failed(String),
    Stopped,
}

impl Step { pub fn over(&self) -> bool { matches!(self, Step::Unfit(_) | Step::Done | Step::Failed(_) | Step::Stopped) } }

#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub step: Step,
    /// How far the receiving side is, and which way the data goes.
    pub status: Status,
    /// Whether the servers go on without being seen from here.
    pub unseen: bool,
}

enum Tell { Existing(Existing), Stop }

/// A copy under way. When this is dropped, the servers go on by themselves.
pub struct Direct { view: Arc<Mutex<View>>, tell: mpsc::UnboundedSender<Tell> }

impl Direct {
    pub fn start(rt: &runtime::Handle, plan: Plan, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let view = Arc::new(Mutex::new(View { step: Step::Prepare, status: Status::default(), unseen: false }));
        let (tell, told) = mpsc::unbounded_channel();
        let show = Show { view: view.clone(), wake: Arc::new(wake) };
        rt.spawn(async move {
            let step = match Work::new(plan, show.clone(), told).run().await { Ok(s) => s, Err(e) => Step::Unfit(format!("{e:#}")) };
            show.with(|v| (v.step, v.unseen) = (step, false));
        });
        Self { view, tell }
    }

    pub fn view(&self) -> View { self.view.lock().expect("lock").clone() }
    pub fn answer(&self, e: Existing) { let _ = self.tell.send(Tell::Existing(e)); }
    pub fn stop(&self) { let _ = self.tell.send(Tell::Stop); }
}

#[derive(Clone)]
struct Show { view: Arc<Mutex<View>>, wake: Arc<dyn Fn() + Send + Sync> }
impl Show {
    fn with(&self, f: impl FnOnce(&mut View)) {
        let mut v = self.view.lock().expect("lock");
        let old = v.clone();
        f(&mut v);
        if *v != old { drop(v); (self.wake)() }
    }
}

/// `text` as one word for a shell.
pub(crate) fn quoted(text: &str) -> String { format!("'{}'", text.replace('\'', r"'\''")) }

/// Runs a script and returns what it writes. `None` if the session broke.
pub(crate) async fn sh(site: &Site, script: &str, input: &[u8]) -> Result<Option<String>> {
    let work = async {
        let Ok(mut ch) = site.main.channel_open_session().await else { return if site.main.is_closed() { Ok(None) } else { bail!("the server does not let programs be started") } };
        // Whatever shell the account has, this one is known.
        ch.exec(true, format!("exec sh -c {}", quoted(script))).await?;
        if !input.is_empty() { ch.data(input).await? }
        ch.eof().await?;
        let (mut out, mut code) = (vec![], None);
        while let Some(m) = ch.wait().await {
            match m {
                ChannelMsg::Data { data } if out.len() < 1 << 20 => out.extend_from_slice(&data),
                ChannelMsg::ExitStatus { exit_status } => code = Some(exit_status),
                ChannelMsg::Failure => bail!("the server does not let programs be started"),
                _ => {}
            }
        }
        match code { Some(0) => Ok(Some(String::from_utf8_lossy(&out).into_owned())), None if site.main.is_closed() => Ok(None), c => bail!("a command failed on the server ({})", c.map_or("no result".into(), |c| c.to_string())) }
    };
    tokio::time::timeout(Duration::from_secs(120), work).await.unwrap_or(Ok(None))
}

/// What is known about one side once its helper is in place.
struct Side { end: End, id: String, box_: Mailbox, share: Option<crate::rdp::DeskShare> }

enum Mailbox { None, Server { dir: String, helper: String }, Desktop(PathBuf) }

impl Side {
    async fn site(&self) -> Option<Arc<Site>> {
        let End::Server(f) = &self.end else { return None };
        tokio::time::timeout(Duration::from_secs(20), f()?.0).await.ok()?.ok()
    }

    /// Puts the helper there, with its orders.
    async fn prepare(&mut self, role: Role, token: &str, until: i64, helpers: &Helpers) -> Result<()> {
        let job = serde_json::to_vec(&Job { version: VERSION, id: self.id.clone(), token: token.into(), role, until })?;
        match &self.end {
            End::Server(_) => {
                let site = self.site().await.context("the connection is not open")?;
                // Notes of copies that ended long ago go away as well.
                let found = sh(&site, &format!(r#"umask 077; d="${{XDG_CACHE_HOME:-$HOME/.cache}}/rustgate-copy"; mkdir -p "$d/{id}" && cd "$d" || exit 1; find . -mindepth 1 -maxdepth 1 -type d -mtime +3 -exec rm -rf {{}} + 2>/dev/null; echo "RG-DIR=$(pwd)"; echo "RG-SYSTEM=$(uname -s) $(uname -m)"; ls | sed "s/^/RG-HAS=/""#, id = self.id), &[]).await?.context("the connection broke")?;
                let line = |k: &str| found.lines().find_map(|l| l.strip_prefix(k)).map(str::to_owned);
                let (dir, system) = (line("RG-DIR=").context("the server answers with something else")?, line("RG-SYSTEM=").unwrap_or_default());
                // Known from here on, so that it is cleared away whatever happens.
                self.box_ = Mailbox::Server { dir: format!("{dir}/{}", self.id), helper: format!("{dir}/none") };
                let machine = match system.as_str() { "Linux x86_64" => Machine::LinuxX64, "Linux aarch64" => Machine::LinuxArm, s => bail!("there is no helper for its system ({s})") };
                let program = helpers(machine).context("this build of RustGate has no helper for that server")?;
                let name = format!("courier-{}", short(&program));
                let helper = format!("{dir}/{name}");
                if !found.lines().any(|l| l == format!("RG-HAS={name}")) {
                    sh(&site, &format!(r#"umask 077; f={h}; cat > "$f.{id}" && chmod 700 "$f.{id}" && mv -f "$f.{id}" "$f""#, h = quoted(&helper), id = self.id), &program).await?.context("the connection broke")?;
                }
                let says = sh(&site, &format!("{} version", quoted(&helper)), &[]).await.ok().flatten();
                ensure!(says.is_some_and(|s| s.lines().last() == Some(&VERSION.to_string())), "the server does not allow the helper to run");
                self.box_ = Mailbox::Server { dir: format!("{dir}/{}", self.id), helper };
                ensure!(self.put(file::JOB, &job).await, "the connection broke");
                self.start().await
            }
            End::Desktop(f) => {
                let desk = f().context("the remote desktop is not connected")?;
                ensure!(desk.available(), "folders cannot be shared with that remote desktop");
                let program = helpers(Machine::Windows).context("this build of RustGate has no helper for Windows")?;
                let dir = desk.dir().join(&self.id);
                std::fs::create_dir(&dir)?;
                self.box_ = Mailbox::Desktop(dir.clone());
                std::fs::write(dir.join(file::JOB), &job)?;
                lay(&dir, &program, "run")?;
                self.share = Some(desk.share());
                // Windows needs a moment to show the new drive.
                tokio::time::sleep(Duration::from_secs(3)).await;
                self.start().await
            }
        }
    }

    async fn start(&self) -> Result<()> {
        match (&self.box_, &self.end) {
            (Mailbox::Server { dir, helper }, _) => { sh(&*self.site().await.context("the connection is not open")?, &format!("{} start {}", quoted(helper), quoted(dir)), &[]).await?.context("the connection broke")?; }
            (Mailbox::Desktop(_), End::Desktop(f)) => f().context("the remote desktop is not connected")?.start(&command(&self.id)).await,
            _ => {}
        }
        Ok(())
    }

    /// Tells the helper something for which it only has to be running.
    async fn call(&self, what: &str) -> Result<()> {
        if let Mailbox::Server { dir, helper } = &self.box_ { sh(&*self.site().await.context("the connection is not open")?, &format!("{} {what} {}", quoted(helper), quoted(dir)), &[]).await?.context("the connection broke")?; }
        Ok(())
    }

    /// Writes one file of the mailbox in one step.
    async fn put(&self, name: &str, data: &[u8]) -> bool {
        match &self.box_ {
            Mailbox::Server { dir, .. } => {
                let Some(site) = self.site().await else { return false };
                sh(&site, &format!("umask 077; cd {} && cat > {name}.new && mv -f {name}.new {name}", quoted(dir)), data).await.is_ok_and(|r| r.is_some())
            }
            Mailbox::Desktop(dir) => std::fs::write(dir.join(format!("{name}.new")), data).and_then(|()| std::fs::rename(dir.join(format!("{name}.new")), dir.join(name))).is_ok(),
            Mailbox::None => false,
        }
    }

    async fn status(&self) -> Option<Status> {
        match &self.box_ {
            Mailbox::Server { dir, .. } => {
                let t = sh(&*self.site().await?, &format!("cat {}", quoted(&format!("{dir}/{}", file::STATUS))), &[]).await.ok()??;
                // The account may greet first.
                serde_json::from_str(t.get(t.find("{\"phase\"")?..)?).ok()
            }
            // It comes from the server, so it is not trusted to be small.
            Mailbox::Desktop(dir) => { let f = dir.join(file::STATUS); if f.metadata().ok()?.len() > 1 << 20 { return None } serde_json::from_slice(&std::fs::read(f).ok()?).ok() }
            Mailbox::None => None,
        }
    }

    async fn clear(&mut self) {
        match std::mem::replace(&mut self.box_, Mailbox::None) {
            Mailbox::Server { dir, helper } => if let Some(site) = self.site().await { let _ = sh(&site, &format!("{} forget {d} 2>/dev/null; rm -rf {d} {}", quoted(&helper), quoted(&format!("{helper}.{}", self.id)), d = quoted(&dir)), &[]).await; },
            Mailbox::Desktop(dir) => { let _ = std::fs::remove_dir_all(dir); }
            Mailbox::None => {}
        }
        self.share = None;
    }
}

/// Puts the helper into a folder that a desktop shares, with a script that starts it there.
pub(crate) fn lay(dir: &std::path::Path, program: &[u8], what: &str) -> std::io::Result<()> {
    // Copied there first: a program that runs from this computer would stop when the connection breaks.
    let name = format!("courier-{}.exe", short(program));
    let script = ["@echo off", r#"set "d=%LOCALAPPDATA%\RustGate""#, r#"md "%d%" 2>nul"#, &format!(r#"if not exist "%d%\{name}" copy /y "%~dp0courier.exe" "%d%\{name}.new" >nul && move /y "%d%\{name}.new" "%d%\{name}" >nul"#), &format!(r#"start "" "%d%\{name}" {what} "%~dp0.""#), ""].join("\r\n");
    std::fs::write(dir.join("courier.exe"), program)?;
    std::fs::write(dir.join("go.cmd"), script)
}

/// What starts it, for the Run window.
pub(crate) fn command(id: &str) -> String { format!(r"cmd /c \\tsclient\{}\{id}\go.cmd", crate::rdp::DESK_NAME) }

pub(crate) fn short(program: &[u8]) -> String { use sha2::Digest as _; sha2::Sha256::digest(program).iter().take(6).map(|b| format!("{b:02x}")).collect() }

struct Work { from: Side, to: Side, plan: Plan, show: Show, told: mpsc::UnboundedReceiver<Tell>, number: u32 }

/// What came of waiting.
enum Seen { Go, Over(Step) }

impl Work {
    fn new(plan: Plan, show: Show, told: mpsc::UnboundedReceiver<Tell>) -> Self {
        let mut n = [0; 8];
        getrandom::fill(&mut n).expect("random numbers");
        let id = format!("{:016x}", u64::from_ne_bytes(n));
        // Both sides may be the same server.
        let side = |end: &End, x| Side { end: end.clone(), id: format!("{id}{x}"), box_: Mailbox::None, share: None };
        Self { from: side(&plan.from, "a"), to: side(&plan.to, "b"), plan, show, told, number: 0 }
    }

    async fn run(mut self) -> Result<Step> {
        let end = self.all().await;
        // Whatever still runs there has no use any more. An error means that nothing was copied yet.
        let (a, b) = (&mut self.from, &mut self.to);
        let over = |s: Option<Status>| s.is_none_or(|s| s.phase.over());
        for _ in 0..12 { if matches!(end, Ok(Step::Done)) && !over(a.status().await) { tokio::time::sleep(Duration::from_millis(400)).await } else { break } }
        tokio::join!(async { if !over(a.status().await) { a.put(file::STOP, b"1").await; } }, async { if !over(b.status().await) { b.put(file::STOP, b"1").await; } });
        for _ in 0..10 { if over(a.status().await) && over(b.status().await) { break } tokio::time::sleep(Duration::from_millis(300)).await }
        tokio::join!(a.clear(), b.clear());
        end
    }

    async fn all(&mut self) -> Result<Step> {
        let mut token = [0; 32];
        getrandom::fill(&mut token).map_err(|e| anyhow::anyhow!("{e}"))?;
        let token: String = token.iter().map(|b| format!("{b:02x}")).collect();
        let until = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64 + 24 * 3600;
        let (give, take) = (Role::Send(self.plan.source.clone()), Role::Receive { folder: self.plan.folder.clone(), existing: None });
        let h = self.plan.helpers.clone();
        tokio::select! {
            r = async { let (a, b) = tokio::join!(self.from.prepare(give, &token, until, &h), self.to.prepare(take, &token, until, &h)); a.and(b) } => r?,
            true = stopped(&mut self.told) => return Ok(Step::Stopped),
        }
        if let Seen::Over(s) = self.ready().await? { return Ok(s) }
        self.show.with(|v| v.step = Step::Connect);
        let mut why = vec![];
        for way in self.ways().await {
            self.number += 1;
            match self.attempt(&way).await {
                Ok(Seen::Go) => return Ok(self.follow(matches!(way, Way::Ssh { active: Which::From, .. } | Way::Meet)).await),
                Ok(Seen::Over(s)) => return Ok(s),
                Err(e) => why.push(format!("{e:#}")),
            }
        }
        bail!("the two servers do not reach each other ({})", why.last().map_or("no way to try", String::as_str))
    }

    /// Waits until both helpers run and know what to do.
    async fn ready(&mut self) -> Result<Seen> {
        let (mut start, mut again) = (Instant::now(), false);
        loop {
            let (a, b) = tokio::join!(self.from.status(), self.to.status());
            for s in [&a, &b].into_iter().flatten() {
                match &s.phase { Phase::Failed(w) => return Ok(Seen::Over(Step::Failed(w.clone()))), Phase::Stopped => return Ok(Seen::Over(Step::Stopped)), _ => {} }
            }
            if let (Some(a), Some(b)) = (&a, &b) && a.phase == Phase::Ready && b.phase == Phase::Ready && !a.name.is_empty() && !b.folder.is_empty() {
                self.show.with(|v| (v.status.name, v.status.folder) = (a.name.clone(), b.folder.clone()));
                return Ok(Seen::Go)
            }
            let asks = b.as_ref().is_some_and(|b| b.phase == Phase::Asking);
            self.show.with(|v| v.step = if asks { Step::Choose } else { Step::Prepare });
            if asks { start = Instant::now() }
            if start.elapsed() > Duration::from_secs(20) && !again {
                // The Run window may have lost its first letters, or another window was in front.
                again = true;
                for (s, x) in [(&self.from, &a), (&self.to, &b)] { if x.is_none() && matches!(s.end, End::Desktop(_)) { s.start().await? } }
            }
            ensure!(start.elapsed() < Duration::from_secs(45), "the helper did not start on {}", if a.is_none() { "the first server" } else { "the second server" });
            tokio::select! { () = tokio::time::sleep(Duration::from_millis(500)) => {} true = stopped(&mut self.told) => return Ok(Seen::Over(Step::Stopped)) }
        }
    }

    /// Every way worth trying, best first.
    async fn ways(&self) -> Vec<Way> {
        let mut out = vec![];
        for active in [Which::From, Which::To] {
            let (near, far) = match active { Which::From => (&self.from, &self.to), Which::To => (&self.to, &self.from) };
            let (Some(site), Some(s)) = (far.site().await, near.status().await) else { continue };
            if s.ssh && !site.host_key.is_empty() { out.push(Way::Ssh { active, host: site.c.host.clone(), port: site.c.port, user: site.c.username.clone(), key: site.host_key.clone() }) }
        }
        out.push(Way::Meet);
        out
    }

    async fn link(&self, s: &Side, link: Link) -> Result<()> { ensure!(s.put(file::LINK, &serde_json::to_vec(&Try { number: self.number, link })?).await, "the connection broke"); Ok(()) }

    async fn attempt(&mut self, way: &Way) -> Result<Seen> {
        let mut dials = None;
        match way {
            Way::Ssh { active, host, port, user, key } => {
                let (near, far) = match active { Which::From => (&self.from, &self.to), Which::To => (&self.to, &self.from) };
                // Made for this copy, and gone with it.
                let pair = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)?;
                ensure!(near.put(file::KEY, pair.to_openssh(LineEnding::LF)?.as_bytes()).await && near.put(file::HOSTS, format!("rustgate-peer {key}\n").as_bytes()).await && far.put(file::ALLOW, pair.public_key().to_openssh()?.as_bytes()).await, "the connection broke");
                far.call("allow").await?;
                self.link(near, Link::Ssh { host: host.clone(), port: *port, user: user.clone() }).await?;
            }
            Way::Meet => {
                // A server is easier to reach than a desktop.
                let to_waits = matches!(self.to.end, End::Server(_)) || matches!(self.from.end, End::Desktop(_));
                let waits = if to_waits { &self.to } else { &self.from };
                self.link(waits, Link::Listen { relay: self.plan.relay }).await?;
                dials = Some(to_waits);
            }
        }
        let start = Instant::now();
        loop {
            let (a, b) = tokio::join!(self.from.status(), self.to.status());
            if let Some(to_waits) = dials && let Some(address) = (if to_waits { &b } else { &a }).as_ref().and_then(|s| s.address.clone()) {
                self.link(if to_waits { &self.from } else { &self.to }, Link::Dial { address, relay: self.plan.relay }).await?;
                dials = None;
            }
            let mut why = None;
            for s in [&b, &a].into_iter().flatten() {
                match &s.phase {
                    Phase::Copying | Phase::Conflict(_) | Phase::Done => return Ok(Seen::Go),
                    Phase::Failed(w) => return Ok(Seen::Over(Step::Failed(w.clone()))),
                    Phase::Stopped => return Ok(Seen::Over(Step::Stopped)),
                    Phase::Unreachable(w) => why = Some(w.clone()),
                    _ => {}
                }
            }
            // The answer may still be about the way before.
            if why.is_none() && start.elapsed() > Duration::from_secs(75) { why = Some("no answer".into()) }
            if let Some(w) = why && start.elapsed() > Duration::from_secs(2) {
                if let Way::Ssh { active, .. } = way { let _ = match active { Which::From => &self.to, Which::To => &self.from }.call("forget").await; }
                bail!("{w}")
            }
            tokio::select! { () = tokio::time::sleep(Duration::from_millis(500)) => {} true = stopped(&mut self.told) => return Ok(Seen::Over(Step::Stopped)) }
        }
    }

    /// Watches until the end, through any break of the connections to here.
    async fn follow(&mut self, from_runs: bool) -> Step {
        self.show.with(|v| v.step = Step::Copy);
        let (mut stop, mut answer, mut beat) = (false, None, (0, Instant::now()));
        loop {
            let (a, b) = tokio::join!(self.from.status(), self.to.status());
            self.show.with(|v| {
                v.unseen = b.is_none();
                if let Some(b) = &b { let via = v.status.via; v.status = b.clone(); if b.via == Via::None { v.status.via = via } }
                // What the receiver cannot know.
                if let Some(a) = &a { v.status.name = a.name.clone(); v.status.left_out = v.status.left_out.max(a.left_out) }
            });
            if let Some(b) = &b {
                match &b.phase {
                    Phase::Done => return Step::Done,
                    Phase::Failed(w) => return Step::Failed(w.clone()),
                    Phase::Stopped => return Step::Stopped,
                    _ => {}
                }
            }
            if let Some(Phase::Failed(w)) = a.as_ref().map(|a| &a.phase) && b.is_some() { return Step::Failed(w.clone()) }
            // The helper that keeps the connection may be gone, for example after a restart of the server. A new one goes on.
            let (runs, seen) = if from_runs { (&self.from, &a) } else { (&self.to, &b) };
            if let Some(s) = seen { if s.beat != beat.0 { beat = (s.beat, Instant::now()) } } else { beat.1 = Instant::now() }
            if beat.1.elapsed() > Duration::from_secs(45) && matches!(runs.end, End::Server(_)) { let _ = runs.start().await; beat.1 = Instant::now() }
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(800)) => {}
                Some(t) = self.told.recv() => match t { Tell::Stop => stop = true, Tell::Existing(e) => answer = Some(e) },
            }
            if let Some(e) = answer && let Ok(d) = serde_json::to_vec(&e) && self.to.put(file::ANSWER, &d).await { answer = None }
            // Without a connection to the servers this has to wait.
            // How it ended is told by the receiver: the last file may just have arrived.
            if stop && self.to.put(file::STOP, b"1").await { self.from.put(file::STOP, b"1").await; stop = false }
        }
    }
}

/// Ends with `true` once the user wants to stop. Never ends otherwise.
async fn stopped(told: &mut mpsc::UnboundedReceiver<Tell>) -> bool {
    loop { match told.recv().await { Some(Tell::Stop) => return true, Some(Tell::Existing(_)) => {} None => std::future::pending().await } }
}

#[derive(Clone, Copy, Debug)]
enum Which { From, To }

enum Way { Ssh { active: Which, host: String, port: u16, user: String, key: String }, Meet }
