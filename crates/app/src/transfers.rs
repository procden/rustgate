//! Files on their way from one open connection to another.
//!
//! If possible, a helper on both servers copies straight from one to the other. Otherwise everything passes
//! through a private folder on this computer. That way both halves use the same engines as other copies,
//! with their pausing and going on after a break.

use std::{fs::File, path::{Path, PathBuf}, sync::{Arc, Mutex, Weak, atomic::{AtomicBool, Ordering}}, time::Duration};

use egui::{Align, Layout, RichText, TextEdit, Ui, ViewportId, vec2};
use rustgate_core::{Protocol, model::new_id};
use rustgate_proto::{direct::{self, Direct, Existing, Folder, Phase, Plan, Source, Via, View}, files::{Job, JobState, Policy}, rdp::Offered};

use crate::{explorer::{JobDo, conflict, exists, job_buttons, job_state}, helpers, session::{End, Look, Tab}, theme::{self, icon}, toast::Toasts};

/// Files to take from a session.
#[derive(Clone)]
pub enum What {
    /// Paths on the server, and whether each is a folder.
    Files(Vec<(String, bool)>),
    /// What was copied on a remote desktop with Ctrl+C.
    Copied,
}

impl What {
    fn label(&self) -> String {
        match self {
            What::Copied => "Copied files".into(),
            What::Files(f) => { let first = f.first().map(|f| f.0.trim_end_matches('/').rsplit('/').next().unwrap_or_default()).unwrap_or_default(); if f.len() > 1 { format!("{first} and {} more", f.len() - 1) } else { first.into() } }
        }
    }
}

/// Holds files on their way. Only this user can open it.
pub fn root() -> PathBuf {
    let var = |n| std::env::var_os(n).map(PathBuf::from).filter(|p| p.is_absolute());
    let base = if cfg!(windows) { var("LOCALAPPDATA").map(|d| d.join("RustGate")) } else { var("XDG_CACHE_HOME").or_else(|| Some(var("HOME")?.join(".cache"))).map(|d| d.join("rustgate")) };
    base.unwrap_or_else(|| std::env::temp_dir().join("rustgate")).join("transfers")
}

/// Whether a file of this computer is only on its way.
pub fn staged(p: &Path) -> bool { p.starts_with(root()) }

/// A folder for one transfer. It is gone with this value; a crash leaves it to the next start.
struct Stage { dir: PathBuf, lock: PathBuf, _held: File }

impl Stage {
    fn new(root: &Path) -> std::io::Result<Self> {
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b.create(root)?;
        let name = new_id();
        let (dir, lock) = (root.join(&name), root.join(format!("{name}.lock")));
        let held = File::create_new(&lock)?;
        held.try_lock()?;
        b.create(&dir)?;
        Ok(Self { dir, lock, _held: held })
    }

    /// What arrived, and the name each gets at the target.
    fn entries(&self, what: &What) -> std::io::Result<Vec<(PathBuf, String)>> {
        let mut places: Vec<(usize, PathBuf)> = std::fs::read_dir(&self.dir)?.filter_map(|e| { let e = e.ok()?; Some((e.file_name().to_str()?.parse().ok()?, e.path())) }).collect();
        places.sort();
        let mut out = vec![];
        for (n, p) in places {
            for e in std::fs::read_dir(p)? {
                let e = e?;
                // The name may have been changed for this computer.
                let name = match what { What::Files(f) => f.get(n).and_then(|f| f.0.trim_end_matches('/').rsplit('/').next()).map(str::to_owned), What::Copied => None };
                out.push((e.path(), name.unwrap_or_else(|| e.file_name().to_string_lossy().into_owned())));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        // A copy that is just being stopped may still write.
        for _ in 0..5 { if std::fs::remove_dir_all(&self.dir).is_ok() || !self.dir.exists() { break } std::thread::sleep(Duration::from_millis(200)) }
        let _ = std::fs::remove_file(&self.lock);
    }
}

/// Removes what a crash left behind. Folders of a RustGate that is still running are locked.
pub fn tidy(root: &Path) {
    let Ok(all) = std::fs::read_dir(root) else { return };
    for p in all.filter_map(|e| Some(e.ok()?.path())) {
        let lock = if p.is_dir() { p.with_extension("lock") } else { p.clone() };
        if let Ok(f) = File::open(&lock) && f.try_lock().is_err() { continue }
        if p.is_dir() { let _ = std::fs::remove_dir_all(&p); } else if p.extension().is_some_and(|e| e == "lock") { let _ = std::fs::remove_dir_all(p.with_extension("")); let _ = std::fs::remove_file(&p); }
    }
}

/// One side of a transfer.
#[derive(Clone)]
pub struct Side { pub id: u64, pub name: String, pub tab: Weak<Mutex<Tab>> }

pub struct Order { pub what: What, pub from: Side, pub to: Side, pub desktop: bool, pub folder: String, pub remove: bool, pub look: Look, pub rt: tokio::runtime::Handle }

#[derive(Clone)]
enum Step {
    /// Straight from one server to the other, with how many bytes come in each second.
    Direct(View, f64),
    /// Coming here from the first server; the job is missing until the copy has begun.
    Fetch(Option<Job>),
    Store(Option<Job>),
    /// On the clipboard of a remote desktop.
    Paste(Offered),
    /// This session is not connected.
    Waiting(String),
    Done(String),
    Failed(String),
    Cancelled,
}

impl Step { fn over(&self) -> bool { matches!(self, Step::Done(_) | Step::Failed(_) | Step::Cancelled) } }

enum Act { Job(JobDo), Decide(Policy, bool), Paste, Again }

struct Shared { step: Mutex<Step>, acts: Mutex<Vec<Act>>, stop: AtomicBool, /** The program ends, but a copy between two servers goes on. */ leave: AtomicBool, /** Why it does not go straight. */ note: Mutex<Option<String>>, /** Its thread has ended and its files are gone. */ ended: AtomicBool }

struct Transfer { id: u64, label: String, from: Side, to: Side, desktop: bool, remove: bool, copied: bool, s: Arc<Shared>, told: bool, hidden: bool }

/// Why a transfer does not go on.
enum End_ { Cancelled, Failed(String) }

struct Worker { o: Order, s: Arc<Shared>, stage: Stage, ctx: egui::Context }

/// Several copies as one.
fn sum(v: &[Job]) -> Option<Job> {
    let mut j = v.first()?.clone();
    if let Some(c) = v.iter().find(|j| matches!(j.state, JobState::Conflict(_))) { (j.id, j.state) = (c.id, c.state.clone()) }
    for x in &v[1..] {
        (j.done, j.total, j.skipped, j.rate) = (j.done + x.done, j.total + x.total, j.skipped + x.skipped, j.rate + x.rate);
        j.files = (j.files.0 + x.files.0, j.files.1 + x.files.1);
        let rank = |s: &JobState| match s { JobState::Conflict(_) => 0, JobState::Running => 1, JobState::Waiting => 2, JobState::Paused(_) => 3, JobState::Failed(_) => 4, JobState::Cancelled => 5, JobState::Done => 6 };
        if rank(&x.state) < rank(&j.state) { j.state = x.state.clone() }
    }
    Some(j)
}

impl Worker {
    fn set(&self, s: Step) { *self.s.step.lock().expect("lock") = s; self.ctx.request_repaint_of(ViewportId::ROOT); }

    /// Waits a moment, unless the user stopped it.
    fn rest(&self) -> Result<(), End_> {
        std::thread::sleep(Duration::from_millis(200));
        if self.s.stop.load(Ordering::Relaxed) { Err(End_::Cancelled) } else { Ok(()) }
    }

    /// Does something with a session, if it is connected.
    fn at<R>(&self, side: &Side, f: impl FnOnce(&mut Tab) -> R) -> Result<Option<R>, End_> {
        let Some(t) = side.tab.upgrade() else { return Err(End_::Failed(format!("{} was closed before everything was copied", side.name))) };
        let mut t = t.lock().expect("lock");
        Ok(t.is_connected().then(|| f(&mut t)))
    }

    /// Runs the copies on one side until all are complete. `begin` returns whether it could start them.
    fn half(&self, side: &Side, show: fn(Option<Job>) -> Step, mut begin: impl FnMut(&mut Tab) -> Result<bool, String>) -> Result<Vec<Job>, End_> {
        let (mut begun, mut seen, mut missing) = (false, false, 0);
        loop {
            let acts = std::mem::take(&mut *self.s.acts.lock().expect("lock"));
            let now = self.at(side, |t| {
                if !begun { begun = begin(t)?; if !begun { return Ok(vec![]) } }
                let jobs = t.jobs_in(&self.stage.dir)?;
                for a in acts {
                    match a {
                        Act::Job(what) => for j in &jobs { if j.state != JobState::Done { t.steer(j.id, &what) } },
                        Act::Decide(p, all) => for j in &jobs { if all || matches!(j.state, JobState::Conflict(_)) { t.decide(j.id, p) } },
                        Act::Paste | Act::Again => {}
                    }
                }
                // Names that differ only in case can meet here on their way, which is nobody's decision to make.
                for j in &jobs { if !j.upload && matches!(j.state, JobState::Conflict(_)) { t.decide(j.id, Policy::KeepBoth) } }
                Ok::<_, String>(jobs)
            })?;
            match now {
                None => self.set(Step::Waiting(side.name.clone())),
                Some(Err(e)) => return Err(End_::Failed(e)),
                Some(Ok(jobs)) => {
                    if jobs.is_empty() { missing += usize::from(seen); if missing > 25 { return Err(End_::Failed("the copy was interrupted".into())) } }
                    else {
                        (seen, missing) = (true, 0);
                        if jobs.iter().any(|j| j.state == JobState::Cancelled) { return Err(End_::Cancelled) }
                        if jobs.iter().all(|j| j.state == JobState::Done) { return Ok(jobs) }
                    }
                    self.set(show(sum(&jobs)));
                }
            }
            self.rest()?;
        }
    }

    /// Lets the servers copy among themselves. Returns what was done, or why that is not possible.
    fn direct(&self) -> Result<Result<String, String>, End_> {
        let o = &self.o;
        let folder = if o.desktop { Folder::Ask } else {
            let shown = self.at(&o.to, |t| match t.end_of_transfer() { Some(End::Files(Some(f))) => f, _ => String::new() })?.unwrap_or_default();
            Folder::Path(if o.folder.is_empty() { shown } else { o.folder.clone() })
        };
        let source = match &o.what { What::Files(f) => Source::Paths(f.iter().map(|f| f.0.clone()).collect()), What::Copied => Source::Clipboard };
        let end = |s: &Side, desktop: bool| {
            let tab = s.tab.clone();
            if desktop { direct::End::Desktop(Arc::new(move || tab.upgrade()?.lock().expect("lock").desk())) } else { direct::End::Server(Arc::new(move || tab.upgrade()?.lock().expect("lock").access())) }
        };
        let ctx = self.ctx.clone();
        let d = Direct::start(&o.rt, Plan { from: end(&o.from, matches!(o.what, What::Copied)), to: end(&o.to, o.desktop), source, folder, relay: o.look.files.relay, helpers: Arc::new(helpers::get) }, move || ctx.request_repaint_of(ViewportId::ROOT));
        let (mut asked, mut rate, mut last) = (false, 0.0, (std::time::Instant::now(), 0u64));
        loop {
            let v = d.view();
            for a in std::mem::take(&mut *self.s.acts.lock().expect("lock")) {
                if let Act::Decide(p, _) = a { asked = true; d.answer(match p { Policy::Skip => Existing::Skip, Policy::KeepBoth => Existing::KeepBoth, Policy::Replace | Policy::Resume => Existing::Replace }) }
            }
            let past = last.0.elapsed().as_secs_f64();
            if past > 1.0 { let now = v.status.done.saturating_sub(last.1) as f64 / past; rate = if rate == 0.0 { now } else { rate * 0.6 + now * 0.4 }; last = (std::time::Instant::now(), v.status.done) }
            let mut shown = v.clone();
            // Already answered, though not yet heard there.
            if asked && matches!(shown.status.phase, Phase::Conflict(_)) { shown.status.phase = Phase::Copying }
            self.set(Step::Direct(shown, rate));
            let there = if v.status.folder.is_empty() { o.to.name.clone() } else { format!("{} on {}", v.status.folder, o.to.name) };
            match v.step {
                direct::Step::Done => return self.arrived(&v, &there).map(Ok),
                direct::Step::Failed(e) => return Err(End_::Failed(e)),
                direct::Step::Stopped => return Err(End_::Cancelled),
                direct::Step::Unfit(why) => return Ok(Err(why)),
                direct::Step::Copy if self.s.leave.load(Ordering::Relaxed) => return Ok(Ok("The servers go on by themselves".into())),
                direct::Step::Copy if v.unseen && [&o.from, &o.to].iter().any(|s| s.tab.upgrade().is_none()) => return Ok(Ok(format!("The servers go on by themselves, but how it ends is not shown here, because a connection was closed. The files go to {there}"))),
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(200));
            if self.s.stop.load(Ordering::Relaxed) || self.s.leave.load(Ordering::Relaxed) && v.step != direct::Step::Copy { d.stop() }
        }
    }

    /// What there is to say, and to remove, after a direct copy.
    fn arrived(&self, v: &View, there: &str) -> Result<String, End_> {
        let (o, s) = (&self.o, &v.status);
        if !o.desktop { self.at(&o.to, |t| t.show_changes(&self.ctx, &s.folder))?; }
        let mut said = String::new();
        if s.skipped > 0 { said += &format!(". {} skipped, because they were already there", theme::count(s.skipped, "file was", "files were")) }
        if s.left_out > 0 { said += &format!(". {} left out, because they are links or cannot be read", theme::count(s.left_out, "entry was", "entries were")) }
        let what = format!("straight to {there}{said}");
        if !o.remove { return Ok(format!("Copied {what}")) }
        let What::Files(items) = &o.what else { return Ok(format!("Copied {what}")) };
        let keep = |why: &str| Ok(format!("Copied {what}. The originals were kept, because {why}"));
        if s.skipped + s.left_out > 0 { return keep("not everything was copied") }
        if s.met { return keep("files with these names were already there") }
        match self.at(&o.from, |t| t.remove_copied(items.clone(), (s.files.1, s.total))) { Ok(Some(true)) => Ok(format!("Moved {what}")), _ => keep("the first connection is gone") }
    }

    fn go(&self, again: bool) -> Result<String, End_> {
        let o = &self.o;
        if o.look.files.direct {
            let able = |s: &Side| self.at(s, |t| t.direct()).map(|d| matches!(d, Some(Ok(()))));
            if able(&o.from)? && able(&o.to)? { match self.direct()? { Ok(done) => return Ok(done), Err(why) => *self.s.note.lock().expect("lock") = Some(why) } }
        }
        self.set(Step::Fetch(None));
        let got = self.half(&o.from, Step::Fetch, |t| t.fetch(&o.what, &self.stage.dir, again).map(|()| true))?;
        let got = sum(&got).ok_or(End_::Cancelled)?;
        let files = self.stage.entries(&o.what).map_err(|e| End_::Failed(format!("on this computer: {e}")))?;
        if files.is_empty() { return Err(End_::Failed("there was nothing to copy".into())) }
        let left_out = if got.skipped > 0 { format!(". {} left out, because they are links or no regular files", theme::count(got.skipped, "entry was", "entries were")) } else { String::new() };
        if o.desktop { return self.paste(files.into_iter().map(|f| f.0).collect()).map(|()| format!("Pasted on {}{left_out}", o.to.name)) }
        self.set(Step::Store(None));
        let mut folder = String::new();
        let put = self.half(&o.to, Step::Store, |t| Ok(match t.store(&files, &o.folder, again, &o.look)? { Some(f) => { folder = f; true } None => false }))?;
        self.at(&o.to, |t| t.show_changes(&self.ctx, &folder))?;
        let touched = put.iter().any(Job::met_existing);
        let put = sum(&put).ok_or(End_::Cancelled)?;
        let there = format!("{folder} on {}", o.to.name);
        if !o.remove { return Ok(format!("Copied to {there}{left_out}")) }
        let What::Files(items) = &o.what else { return Ok(format!("Copied to {there}")) };
        // Only what certainly arrived as a new file may be deleted. If something was replaced, both could even be the same place.
        let keep = |why: &str| Ok(format!("Copied to {there}. The originals were kept, because {why}"));
        if got.skipped + put.skipped > 0 { return keep("not everything was copied") }
        if touched { return keep("files with these names were already there, or the copy was interrupted") }
        if got.files.1 == 0 || (got.files.1, got.total) != (put.files.1, put.total) { return keep("it is not certain that everything arrived") }
        match self.at(&o.from, |t| t.remove_copied(items.clone(), (got.files.1, got.total))) { Ok(Some(true)) => Ok(format!("Moved to {there}")), _ => keep("the first connection is gone") }
    }

    /// Offers the files to a remote desktop until it has read all of them.
    fn paste(&self, files: Vec<PathBuf>) -> Result<(), End_> {
        let to = &self.o.to;
        let mut id = None;
        loop {
            let acts = std::mem::take(&mut *self.s.acts.lock().expect("lock"));
            let now = self.at(to, |t| {
                let known = id.and_then(|id| t.offered(id));
                // A new session knows nothing of it yet.
                if known.is_none() || acts.iter().any(|a| matches!(a, Act::Again)) { id = t.offer(files.clone()); if id.is_none() { return Err("the clipboard of this connection is turned off".to_owned()) } }
                if acts.iter().any(|a| matches!(a, Act::Paste)) { t.paste_there() }
                Ok(id.and_then(|id| t.offered(id)))
            })?;
            match now {
                None => self.set(Step::Waiting(to.name.clone())),
                Some(Err(e)) => return Err(End_::Failed(e)),
                Some(Ok(Some(o))) => {
                    if let Some(e) = o.error { return Err(End_::Failed(e)) }
                    if o.done { break }
                    self.set(Step::Paste(o));
                }
                Some(Ok(None)) => {}
            }
            if let Err(e) = self.rest() { let _ = self.at(to, |t| if let Some(id) = id { t.withdraw(id) }); return Err(e) }
        }
        Ok(())
    }

    fn run(self) {
        let mut again = false;
        loop {
            let end = self.go(again);
            let failed = matches!(end, Err(End_::Failed(_)));
            self.set(match end { Ok(t) => Step::Done(t), Err(End_::Cancelled) => Step::Cancelled, Err(End_::Failed(e)) => Step::Failed(e) });
            // Files on a clipboard can be pasted more than once, and what failed can be tried again.
            let more = loop {
                if self.rest().is_err() || !failed && !self.offered_still() { break false }
                if self.s.acts.lock().expect("lock").drain(..).any(|a| matches!(a, Act::Again)) && failed { break true }
            };
            for side in [&self.o.from, &self.o.to] { if let Some(t) = side.tab.upgrade() { t.lock().expect("lock").forget_copies(&self.stage.dir) } }
            if !more { break }
            again = true;
        }
        let s = self.s.clone();
        drop(self);
        s.ended.store(true, Ordering::Relaxed);
    }

    fn offered_still(&self) -> bool { self.o.desktop && self.o.to.tab.upgrade().is_some_and(|t| t.lock().expect("lock").offers_below(&self.stage.dir)) }
}

/// Asks where files should go.
pub struct Send { pub from: Side, pub what: What, to: Option<u64>, folder: String, remove: bool, focus: bool,
    /// Straight from server to server, once chosen here. Until then the settings decide.
    straight: Option<bool> }

/// A session as a target.
pub struct Target { pub side: Side, pub protocol: Protocol, pub end: End, /** Whether the helper for direct copies can run there, or why not. */ pub direct: Result<(), &'static str> }

impl Send {
    pub fn new(from: Side, what: What) -> Self { Self { from, what, to: None, folder: String::new(), remove: false, focus: true, straight: None } }

    /// Returns the order, or `None` in it if it was cancelled.
    pub fn ui(&mut self, ctx: &egui::Context, targets: &[Target], look: &Look, direct: Result<(), &'static str>, rt: &tokio::runtime::Handle) -> Option<Option<Order>> {
        let usable: Vec<&Target> = targets.iter().filter(|t| !matches!(t.end, End::Off(_))).collect();
        if !usable.iter().any(|t| Some(t.side.id) == self.to) { self.to = None; if let [only] = usable[..] { self.choose(only) } }
        let (mut go, mut no) = (false, false);
        let modal = theme::modal(ctx, "send files").show(ctx, |ui| {
            ui.set_width(440.0);
            ui.heading(match &self.what { What::Copied => "Send the copied files".into(), w => format!("Send {}", w.label()) });
            ui.weak(format!("from {}", self.from.name));
            ui.add_space(8.0);
            ui.label("To");
            if targets.is_empty() { theme::notice(ui, theme::warn(ui), icon::PLUGS, "Open the other connection first, then it appears here. Remote desktops, SSH, SFTP and FTP can take files.") }
            let mut chosen = None;
            egui::ScrollArea::vertical().max_height(230.0).show(ui, |ui| for t in targets {
                let (off, detail) = match &t.end { End::Off(why) => (true, *why), End::Desktop => (false, "you choose the folder there"), End::Files(_) => (false, "") };
                ui.add_enabled_ui(!off, |ui| if (theme::Row { icon: theme::protocol_icon(t.protocol), color: Some(theme::protocol(ui, t.protocol)), text: &t.side.name, detail, selected: self.to == Some(t.side.id), ..Default::default() }).show(ui).clicked() { chosen = Some(t) });
            });
            if let Some(t) = chosen { self.choose(t) }
            let target = usable.iter().find(|t| Some(t.side.id) == self.to);
            let straight = target.is_some_and(|t| self.goes_straight(t, direct, look));
            ui.add_space(8.0);
            match target.map(|t| &t.end) {
                Some(End::Files(_)) => {
                    let l = ui.label("Into the folder");
                    let r = ui.add(TextEdit::singleline(&mut self.folder).hint_text("The home folder").desired_width(f32::INFINITY)).labelled_by(l.id);
                    if std::mem::take(&mut self.focus) { r.request_focus() }
                    go |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if matches!(self.what, What::Files(_)) { ui.checkbox(&mut self.remove, "Move: delete the originals once everything has arrived"); }
                }
                Some(End::Desktop) if !straight => { ui.add(egui::Label::new(RichText::new("When the files are ready, open the folder on that desktop and press Ctrl+V there.").weak()).wrap()); }
                Some(End::Desktop) => { ui.add(egui::Label::new(RichText::new("A window on that desktop asks for the folder.").weak()).wrap()); }
                _ => {}
            }
            if let Some(t) = target {
                ui.add_space(8.0);
                ui.label("How");
                let able = direct.and(t.direct);
                let mut way = |ui: &mut Ui, value: bool, able: bool, glyph: &str, title: &str, help: &str| {
                    if ui.add_enabled(able, egui::RadioButton::new(straight == value, format!("{glyph}  {title}"))).clicked() { self.straight = Some(value) }
                    ui.indent(title, |ui| ui.add(egui::Label::new(RichText::new(help).weak()).wrap()));
                };
                way(ui, true, able.is_ok(), icon::ARROWS_LEFT_RIGHT, "Straight from server to server", able.err().unwrap_or("Usually faster, and goes on when RustGate is closed. If the servers do not reach each other, the files go through this computer."));
                way(ui, false, true, icon::DESKTOP, "Through this computer", "Nothing is started on the servers. RustGate must stay open until everything is copied.");
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                go |= ui.add_enabled(target.is_some(), theme::primary(format!("{}  {}", icon::PAPER_PLANE_TILT, if self.moves(&usable) { "Move" } else { "Send" }))).clicked();
                no = ui.button("Cancel").clicked();
            });
        });
        if go && let Some(t) = usable.iter().find(|t| Some(t.side.id) == self.to) {
            let mut look = look.clone();
            look.files.direct = self.goes_straight(t, direct, &look);
            return Some(Some(Order { what: self.what.clone(), from: self.from.clone(), to: t.side.clone(), desktop: matches!(t.end, End::Desktop), folder: self.folder.trim().into(), remove: self.moves(&usable), look, rt: rt.clone() }));
        }
        (no || modal.should_close()).then_some(None)
    }

    fn choose(&mut self, t: &Target) {
        (self.to, self.focus) = (Some(t.side.id), true);
        self.folder = match &t.end { End::Files(Some(f)) => f.clone(), _ => String::new() };
    }

    /// What was chosen here goes before the settings, and what is possible before both.
    fn goes_straight(&self, to: &Target, from: Result<(), &'static str>, look: &Look) -> bool { from.and(to.direct).is_ok() && self.straight.unwrap_or(look.files.direct) }

    fn moves(&self, usable: &[&Target]) -> bool { self.remove && usable.iter().any(|t| Some(t.side.id) == self.to && matches!(t.end, End::Files(_))) }
}

/// All transfers, and the card that shows them.
#[derive(Default)]
pub struct Transfers { list: Vec<Transfer>, last: u64, pub open: bool, all: bool,
    /// Its question about an existing file is on screen.
    pub asking: bool }

impl Transfers {
    pub fn start(&mut self, ctx: &egui::Context, o: Order) -> std::io::Result<()> {
        let stage = Stage::new(&root())?;
        self.last += 1;
        let s = Arc::new(Shared { step: Mutex::new(Step::Fetch(None)), acts: Mutex::default(), stop: AtomicBool::new(false), leave: AtomicBool::new(false), note: Mutex::default(), ended: AtomicBool::new(false) });
        self.list.push(Transfer { id: self.last, label: o.what.label(), from: o.from.clone(), to: o.to.clone(), desktop: o.desktop, remove: o.remove, copied: matches!(o.what, What::Copied), s: s.clone(), told: false, hidden: false });
        self.open = true;
        let w = Worker { o, s, stage, ctx: ctx.clone() };
        std::thread::Builder::new().name("transfer".into()).spawn(move || w.run())?;
        Ok(())
    }

    pub fn is_empty(&self) -> bool { self.list.iter().all(|t| t.hidden) }

    /// How many are under way.
    pub fn running(&self) -> usize { self.list.iter().filter(|t| !t.hidden && !t.s.step.lock().expect("lock").over()).count() }

    /// Says what has ended. Runs in every frame.
    pub fn tick(&mut self, toasts: &mut Toasts) {
        self.list.retain(|t| !(t.hidden && t.s.ended.load(Ordering::Relaxed)));
        let before = self.list.iter().any(|t| !t.told);
        for t in &mut self.list {
            let step = t.s.step.lock().expect("lock").clone();
            // Only the list from the server tells what was copied there.
            if t.copied && let Step::Fetch(Some(j)) = &step { t.label.clone_from(&j.name) }
            if t.copied && let Step::Direct(v, _) = &step && !v.status.name.is_empty() { t.label.clone_from(&v.status.name) }
            if !step.over() { t.told = false; continue }
            if std::mem::replace(&mut t.told, true) { continue }
            match step { Step::Done(m) => toasts.info(format!("{}: {m}", t.label)), Step::Failed(e) => toasts.error(format!("{} was not copied: {e}", t.label)), _ => {} }
        }
        // Nothing left to see or do, so it makes room.
        if before && self.list.iter().all(|t| t.told && !matches!(*t.s.step.lock().expect("lock"), Step::Failed(_))) { self.open = false }
    }

    /// Asks about an existing file. Must not run while another question is on screen.
    pub fn questions(&mut self, ctx: &egui::Context) {
        self.asking = false;
        for t in self.list.iter().filter(|t| !t.hidden) {
            let step = t.s.step.lock().expect("lock").clone();
            if let Step::Direct(v, _) = &step && let Phase::Conflict(path) = &v.status.phase && !v.step.over() && t.s.acts.lock().expect("lock").is_empty() {
                self.asking = true;
                match exists(ctx, path, &format!("on {}", t.to.name), None) {
                    Some(Some(p)) => t.s.acts.lock().expect("lock").push(Act::Decide(p, true)),
                    Some(None) => t.s.stop.store(true, Ordering::Relaxed),
                    None => {}
                }
                return;
            }
            let Step::Store(Some(j)) = &step else { continue };
            if !matches!(j.state, JobState::Conflict(_)) || !t.s.acts.lock().expect("lock").is_empty() { continue }
            self.asking = true;
            match conflict(ctx, j, &format!("on {}", t.to.name), &mut self.all) {
                Some(Some(p)) => t.s.acts.lock().expect("lock").push(Act::Decide(p, self.all)),
                Some(None) => t.s.stop.store(true, Ordering::Relaxed),
                None => {}
            }
            return;
        }
    }

    /// The card. `visible` are the sessions on screen. Returns the session to show, if asked to.
    pub fn ui(&mut self, ctx: &egui::Context, area: egui::Rect, visible: &[u64]) -> Option<u64> {
        // A desktop on screen says itself what can be pasted there.
        let there = |t: &Transfer| visible.contains(&t.to.id) && matches!(&*t.s.step.lock().expect("lock"), Step::Paste(o) if o.alive);
        if !self.open || self.list.iter().all(|t| t.hidden || there(t)) { return None }
        let width = (area.width() - 24.0).min(430.0);
        let mut go = None;
        egui::Area::new(egui::Id::unique("transfers")).order(egui::Order::Middle).pivot(egui::Align2::RIGHT_TOP).fixed_pos(area.right_top() + vec2(-12.0, 12.0)).constrain_to(area).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).corner_radius(12).inner_margin(12).show(ui, |ui| {
                ui.set_width(width);
                ui.horizontal(|ui| {
                    ui.strong("Between connections");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if theme::icon_button(ui, icon::MINUS, "Hide. It goes on, and its button is at the top").clicked() { self.open = false }
                        if self.list.iter().any(|t| !t.hidden && t.s.step.lock().expect("lock").over()) && ui.button("Clear finished").clicked() {
                            for t in &mut self.list { let step = t.s.step.lock().expect("lock").clone(); if step.over() { t.hidden = true; if matches!(step, Step::Failed(_)) { t.s.stop.store(true, Ordering::Relaxed) } } }
                        }
                    });
                });
                egui::ScrollArea::vertical().max_height(300.0).min_scrolled_height(300.0).show(ui, |ui| for t in self.list.iter().rev().filter(|t| !t.hidden && !there(t)) {
                    ui.separator();
                    ui.push_id(t.id, |ui| if row(ui, t) { go = Some(t.to.id) });
                });
            });
        });
        go
    }

    /// Stops everything that passes through here and removes it, before the program ends.
    pub fn end(&mut self) {
        for t in &self.list { if matches!(*t.s.step.lock().expect("lock"), Step::Direct(..)) { &t.s.leave } else { &t.s.stop }.store(true, Ordering::Relaxed) }
        for _ in 0..30 { if self.list.iter().all(|t| t.s.ended.load(Ordering::Relaxed)) { break } std::thread::sleep(Duration::from_millis(50)) }
    }
}

/// One transfer. Returns whether its target should be shown.
fn row(ui: &mut Ui, t: &Transfer) -> bool {
    let step = t.s.step.lock().expect("lock").clone();
    let (glyph, color) = match &step {
        Step::Done(_) => (icon::CHECK_CIRCLE, theme::ok(ui)),
        Step::Failed(_) => (icon::WARNING_CIRCLE, theme::danger(ui)),
        Step::Cancelled => (icon::X_CIRCLE, ui.visuals().weak_text_color()),
        Step::Waiting(_) => (icon::PLUGS, theme::warn(ui)),
        _ => (icon::PAPER_PLANE_TILT, theme::ACCENT),
    };
    let act = |a| t.s.acts.lock().expect("lock").push(a);
    let cancel = || t.s.stop.store(true, Ordering::Relaxed);
    let mut show = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(glyph).size(17.0).color(color));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            match &step {
                Step::Fetch(Some(j)) | Step::Store(Some(j)) => match job_buttons(ui, j) { Some(JobDo::Cancel) => cancel(), Some(d) => act(Act::Job(d)), None => {} },
                Step::Failed(_) => if theme::icon_button(ui, icon::ARROW_CLOCKWISE, "Try again from where it stopped").clicked() { act(Act::Again) },
                s if s.over() => {}
                _ => if theme::icon_button(ui, icon::X, "Cancel").clicked() { cancel() },
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(theme::name(&t.label, 14.0, Some(ui.visuals().strong_text_color()))).truncate()));
        });
    });
    ui.horizontal(|ui| {
        ui.add_space(25.0);
        ui.add(egui::Label::new(RichText::new(format!("{}  {}  {}", t.from.name, icon::ARROW_RIGHT, t.to.name)).weak()).truncate());
    });
    let line = |ui: &mut Ui, text: String| { ui.horizontal(|ui| { ui.add_space(25.0); ui.add(egui::Label::new(text).wrap()); }); };
    let note = t.s.note.lock().expect("lock").clone();
    if let Some(why) = note && !step.over() && !matches!(step, Step::Direct(..)) {
        ui.horizontal(|ui| { ui.add_space(25.0); ui.add(egui::Label::new(RichText::new(format!("{}  Through this computer", icon::DESKTOP)).weak()).truncate()).on_hover_text(format!("Straight from server to server was not possible: {why}")); });
    }
    match &step {
        Step::Direct(v, rate) => {
            let s = &v.status;
            line(ui, match v.step {
                direct::Step::Prepare if t.desktop || t.copied => "Preparing both servers. Please do not type on the remote desktop for a moment.".into(),
                direct::Step::Prepare => "Preparing both servers".into(),
                direct::Step::Choose => format!("Choose the folder in the window on {}.", t.to.name),
                direct::Step::Connect => "Looking for the best way from server to server".into(),
                _ if v.unseen => "The servers go on by themselves. Reconnect to see how far they are.".into(),
                _ if s.phase == Phase::Connecting => "The way between the servers was interrupted. They try again.".into(),
                _ => match s.via { Via::Relay => "From server to server, through an encrypted relay".into(), Via::Ssh => "Straight from server to server, over SSH".into(), _ => "Straight from server to server".into() },
            });
            if v.step == direct::Step::Choose { ui.horizontal(|ui| { ui.add_space(25.0); show = ui.add(theme::primary("Show that desktop")).clicked(); }); }
            else if v.step == direct::Step::Copy && s.total > 0 {
                let many = if s.files.1 > 1 { format!("{} of {} files  ·  ", s.files.0, s.files.1) } else { String::new() };
                let speed = if *rate > 0.0 && !v.unseen { format!("  ·  {}/s", theme::bytes(*rate as u64)) } else { String::new() };
                ui.horizontal(|ui| {
                    ui.add_space(25.0);
                    ui.add(egui::ProgressBar::new(s.done as f32 / s.total as f32).desired_width(120.0).desired_height(6.0));
                    ui.add(egui::Label::new(RichText::new(format!("{many}{} of {}{speed}", theme::bytes(s.done), theme::bytes(s.total))).weak()).truncate());
                });
            } else { ui.horizontal(|ui| { ui.add_space(25.0); ui.spinner(); }); }
        }
        Step::Fetch(j) | Step::Store(j) => {
            let first = matches!(step, Step::Fetch(_));
            line(ui, format!("Step {} of 2: {} {}", if first { 1 } else { 2 }, if first { "reading from" } else { "writing to" }, if first { &t.from.name } else { &t.to.name }));
            ui.horizontal(|ui| { ui.add_space(25.0); match j { Some(j) => job_state(ui, j), None => { ui.spinner(); } } });
        }
        Step::Paste(o) if !o.alive => {
            line(ui, format!("Something else was copied before everything was pasted on {}.", t.to.name));
            ui.horizontal(|ui| { ui.add_space(25.0); if ui.add(theme::primary("Offer the files again")).clicked() { act(Act::Again) } });
        }
        Step::Paste(o) if o.sent > 0 => {
            line(ui, format!("Pasting on {}", t.to.name));
            ui.horizontal(|ui| { ui.add_space(25.0); ui.add(egui::ProgressBar::new(o.sent as f32 / o.total.max(1) as f32).desired_width(140.0).desired_height(6.0)); ui.weak(format!("{} of {}", theme::bytes(o.sent), theme::bytes(o.total))); });
        }
        Step::Paste(_) => {
            line(ui, format!("Ready. Open the folder on {} and press Ctrl+V there.", t.to.name));
            ui.horizontal(|ui| {
                ui.add_space(25.0);
                if ui.add(theme::primary("Paste now")).on_hover_text("Presses Ctrl+V on that desktop. The folder must be the window in front there").clicked() { act(Act::Paste) }
                show = ui.button("Show that desktop").clicked();
            });
        }
        Step::Waiting(who) => line(ui, format!("{who} is not connected. It goes on once you reconnect.")),
        Step::Done(m) => line(ui, format!("{m}.")),
        Step::Failed(e) => { ui.horizontal(|ui| { ui.add_space(25.0); ui.add(egui::Label::new(RichText::new(e).color(theme::danger(ui))).wrap()); }); }
        Step::Cancelled => line(ui, if t.desktop || !t.remove { "Cancelled.".into() } else { "Cancelled. The originals are untouched.".into() }),
    }
    show
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choice_goes_before_the_settings_but_not_before_what_is_possible() {
        let side = || Side { id: 1, name: "a".into(), tab: Weak::new() };
        let to = |direct| Target { side: side(), protocol: Protocol::Ssh, end: End::Files(None), direct };
        let mut look = Look::default();
        let mut s = Send::new(side(), What::Copied);
        for set in [true, false] {
            look.files.direct = set;
            for chosen in [None, Some(true), Some(false)] {
                s.straight = chosen;
                assert_eq!(s.goes_straight(&to(Ok(())), Ok(()), &look), chosen.unwrap_or(set));
                assert!(!s.goes_straight(&to(Err("no")), Ok(()), &look) && !s.goes_straight(&to(Ok(())), Err("no"), &look));
            }
        }
    }

    #[test]
    fn stages_are_private_and_vanish_even_after_a_crash() {
        let d = std::env::temp_dir().join(format!("rustgate-test-{}", new_id()));
        let a = Stage::new(&d).unwrap();
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&a.dir).unwrap().permissions()) & 0o777, 0o700);
        for (n, f) in [("1", "b_c"), ("0", "a")] { std::fs::create_dir(a.dir.join(n)).unwrap(); std::fs::write(a.dir.join(n).join(f), f).unwrap() }
        // The name on the server counts, not the one it needed here.
        let what = What::Files(vec![("/x/a".into(), false), ("/x/b:c".into(), false)]);
        assert_eq!(a.entries(&what).unwrap().into_iter().map(|e| e.1).collect::<Vec<_>>(), ["a", "b:c"]);
        assert_eq!(a.entries(&What::Copied).unwrap().into_iter().map(|e| e.1).collect::<Vec<_>>(), ["a", "b_c"]);

        // A crash: the lock is free, but the files are still there.
        std::fs::create_dir_all(d.join("old/0")).unwrap();
        std::fs::write(d.join("old.lock"), "").unwrap();
        std::fs::create_dir(d.join("older")).unwrap();
        tidy(&d);
        assert!(!d.join("old").exists() && !d.join("old.lock").exists() && !d.join("older").exists() && a.dir.join("0/a").exists());
        drop(a);
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
        std::fs::remove_dir(&d).unwrap();
    }

    #[test]
    fn labels() {
        assert_eq!(What::Files(vec![("/a/b/".into(), true)]).label(), "b");
        assert_eq!(What::Files(vec![("/a/b".into(), true), ("/c".into(), false)]).label(), "b and 1 more");
    }
}
