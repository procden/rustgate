//! Lets sessions of AI agents on a server use this computer: how far they are trusted, what they ask for, and what they did.
//!
//! The access belongs to a server, not to a tab: it goes on as long as one tab is connected to that server, and
//! one of them holds the way open. Only sessions that the user has let in find it.

use std::{collections::HashMap, path::{Path, PathBuf}, sync::{Arc, LazyLock, Mutex, atomic::{AtomicU64, Ordering}}, time::{Duration, Instant}};

use egui::{RichText, Ui, vec2};
use rustgate_core::model::{self, Deed, Guest, Trust, new_id};
use rustgate_proto::{agents::{Agent, Kind, Pass}, door::{self, Door, Reaching, Stage}, mcp::{Gate, How, Log, Rules, What}, work::{self, Keep}};
use tokio::runtime::Handle;

use crate::{agents::sentence, theme::{self, icon}};

/// What is started or gone on with so that it can use this computer.
#[derive(Clone)]
pub enum Launch { New { kind: Kind, folder: String, keep: Option<Keep>, session: String, name: String }, Go { agent: Box<Agent>, keep: Option<Keep> } }

impl Launch {
    fn name(&self) -> &str { match self { Self::New { name, .. } => name, Self::Go { agent, .. } => &agent.name } }

    fn command(&self, p: &Pass) -> Option<String> {
        match self {
            Self::New { kind, folder, keep, session, .. } => Some(work::start(*kind, folder, *keep, session, Some(p))),
            Self::Go { agent, keep } => agent.with(p, *keep, &format!("{}-{}", agent.name, theme::date(jiff::Timestamp::now().as_second(), "%H%M%S"))),
        }
    }
}

/// How long the access lasts.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Span { #[default] Connected, Minutes(i64), Always }

impl Span {
    const ALL: [Self; 5] = [Self::Connected, Self::Minutes(30), Self::Minutes(60), Self::Minutes(480), Self::Always];
    fn name(self) -> String {
        match self { Self::Connected => "Until I disconnect".into(), Self::Minutes(m) if m < 60 => format!("{m} minutes"), Self::Minutes(m) => theme::count(m as usize / 60, "hour", "hours"), Self::Always => "Always, on every connection".into() }
    }
}

/// What the agents of one server may do here.
struct Grant {
    gate: Gate,
    socket: String,
    span: Span,
    /// The folder with the helper on the server, once it is known.
    dir: Option<String>,
    /// The tabs that are connected to the server, and the one that holds the way open.
    live: Vec<u64>,
    holder: Option<u64>,
    /// The last question that was told of.
    told: u64,
}

static GRANTS: LazyLock<Mutex<HashMap<String, Grant>>> = LazyLock::new(Mutex::default);
static NEXT: AtomicU64 = AtomicU64::new(1);

/// Works on the access to the server with this id, if there is one.
fn with<T>(id: &str, f: impl FnOnce(&mut Grant) -> T) -> Option<T> { GRANTS.lock().expect("lock").get_mut(id).map(f) }

impl Grant {
    fn new(m: model::Reach, span: Span, until: Option<i64>, link: &Link, log: Log) -> Self {
        let gate = Gate::new(Rules { folders: m.folders, trust: m.trust, unattended: m.unattended, until }, link.keep_out.clone(), { let w = link.wake.clone(); move || w() });
        gate.keep(log);
        for g in m.guests { gate.admit(g) }
        Self { gate, socket: m.socket, span, dir: None, live: vec![], holder: None, told: 0 }
    }

    /// As it is written into the vault.
    fn model(&self) -> model::Reach { let r = self.gate.is(); model::Reach { socket: self.socket.clone(), folders: r.folders, trust: r.trust, unattended: r.unattended, guests: self.gate.guests() } }
}

/// The way of a tab to its server.
pub struct Link { pub rt: Handle, pub access: Reaching, pub keep_out: Vec<PathBuf>, pub wake: Arc<dyn Fn() + Send + Sync> }

/// What came of looking after the access.
#[derive(Default)]
pub struct News {
    /// An agent asks for something.
    pub asked: bool,
    /// Whether the vault should be asked for an access that is to come back.
    pub recall: bool,
    /// What to write into the vault, or that it is to be forgotten there.
    pub keep: Option<Option<model::Reach>>,
    /// New tabs: their names and what runs in them.
    pub run: Vec<(String, String)>,
    pub problem: Option<String>,
}

/// What is still to be written into the vault, by the connection. It outlives the tabs.
static LOGS: LazyLock<Mutex<HashMap<String, Log>>> = LazyLock::new(Mutex::default);
fn log(id: &str) -> Log { LOGS.lock().expect("lock").entry(id.into()).or_default().clone() }

type Ready = Arc<Mutex<Vec<Result<(String, String), String>>>>;

pub struct Reach {
    /// The connection, and this tab among those that have the same one.
    id: String,
    me: u64,
    link: Option<Link>,
    door: Option<Door>,
    failed: Option<String>,
    setup: Option<Setup>,
    /// Sessions that wait until the way is open, and those that can start now.
    waiting: Vec<Launch>,
    ready: Ready,
    recalled: bool,
    keep: Option<Option<model::Reach>>,
    /// The question on screen, and since when: a click that was meant for something else must not answer it.
    shown: Option<(u64, Instant)>,
    noted: Option<Instant>,
}

impl Default for Reach {
    fn default() -> Self { Self { id: String::new(), me: NEXT.fetch_add(1, Ordering::Relaxed), link: None, door: None, failed: None, setup: None, waiting: vec![], ready: Ready::default(), recalled: false, keep: None, shown: None, noted: None } }
}

impl Drop for Reach { fn drop(&mut self) { self.leave() } }

/// What the list of sessions has to know.
#[derive(Default)]
pub struct Guests { ids: Vec<String>, programs: Vec<u32> }

impl Guests {
    pub fn has(&self, a: &Agent) -> bool { a.session.as_ref().is_some_and(|s| self.ids.contains(s)) || a.pid.is_some_and(|p| self.programs.contains(&p)) }
}

impl Reach {
    pub fn has_link(&self) -> bool { self.link.is_some() }

    pub fn connect(&mut self, id: &str, link: Link) { (self.id, self.link, self.recalled) = (id.into(), Some(link), false) }

    /// The tab is not connected any more.
    pub fn leave(&mut self) {
        let mut all = GRANTS.lock().expect("lock");
        let over = all.get_mut(&self.id).is_some_and(|g| {
            g.live.retain(|t| *t != self.me);
            if g.holder == Some(self.me) { g.holder = None }
            // One that is there for good waits for the next connection, also while the vault is locked.
            g.live.is_empty() && g.span != Span::Always
        });
        let gone = if over { all.remove(&self.id) } else { None };
        drop(all);
        if let Some(g) = gone { g.gate.close(); self.tidy(g.gate.guests().into_iter().map(|g| g.id).collect()) }
        (self.door, self.link) = (None, None);
        self.waiting.clear();
    }

    pub fn is_open(&self) -> bool { with(&self.id, |_| ()).is_some() }

    pub fn trust(&self) -> Option<Trust> { with(&self.id, |g| g.gate.is().trust) }

    pub fn asks(&self) -> bool { with(&self.id, |g| g.gate.asks().is_some()).unwrap_or(false) }

    pub fn guests(&self) -> Guests {
        with(&self.id, |g| Guests { ids: g.gate.guests().into_iter().map(|g| g.conversation).filter(|c| !c.is_empty()).collect(), programs: g.gate.here().into_iter().flat_map(|h| h.1).collect() }).unwrap_or_default()
    }

    /// The access that the vault has kept, after [`News::recall`].
    pub fn recall(&mut self, m: Option<model::Reach>) {
        self.recalled = true;
        if let Some(m) = m && !self.is_open() { self.grant(m, Span::Always, None) }
    }

    fn grant(&mut self, m: model::Reach, span: Span, until: Option<i64>) {
        let Some(l) = &self.link else { return };
        let mut g = Grant::new(m, span, until, l, log(&self.id));
        g.live.push(self.me);
        GRANTS.lock().expect("lock").insert(self.id.clone(), g);
        self.failed = None;
    }

    /// Looks after the access. To be called again and again while the tab is connected.
    pub fn poll(&mut self, locked: bool, agents: &[Agent]) -> News {
        let mut n = News { keep: self.keep.take(), ..News::default() };
        for r in self.ready.lock().expect("lock").drain(..) { match r { Ok(x) => n.run.push(x), Err(e) => n.problem = Some(format!("The session was not let in: {e}")) } }
        let Some(link) = &self.link else { return n };
        let now = jiff::Timestamp::now().as_second();
        let over = with(&self.id, |g| g.gate.is().until.is_some_and(|t| t <= now)).unwrap_or(false);
        if over { self.stop(); return n }
        let found = with(&self.id, |g| {
            if !g.live.contains(&self.me) { g.live.push(self.me) }
            g.gate.lock(locked);
            // Another tab of this server takes over from one that was closed.
            if g.holder.is_none() && self.failed.is_none() {
                g.holder = Some(self.me);
                let w = link.wake.clone();
                self.door = Some(Door::open(&link.rt, link.access.clone(), crate::helpers::get, g.gate.clone(), g.socket.clone(), move || w()));
            }
            if g.holder != Some(self.me) { return }
            match self.door.as_ref().map(Door::stage) {
                Some(Stage::Open(d)) => g.dir = Some(d),
                Some(Stage::Failed(e)) => self.failed = Some(e),
                _ => {}
            }
            if let Some((id, ..)) = g.gate.asks() && id != g.told { (g.told, n.asked) = (id, true) }
            // Learns which conversation a session leads, so that it is let in again when the user resumes it.
            let mut learnt = false;
            for (id, programs) in g.gate.here() {
                let Some(c) = agents.iter().find(|a| a.pid.is_some_and(|p| programs.contains(&p))).and_then(|a| a.session.clone()) else { continue };
                if let Some(mut x) = g.gate.guests().into_iter().find(|x| x.id == id && x.conversation != c) { x.conversation = c; g.gate.admit(x); learnt = true }
            }
            if learnt && g.span == Span::Always { n.keep = Some(Some(g.model())) }
        }).is_some();
        if !found {
            self.door = None;
            n.recall = !self.recalled && !locked;
        }
        if self.failed.is_some() { self.end(false) }
        if !self.waiting.is_empty() && let Some((dir, socket, gate, span)) = with(&self.id, |g| g.dir.clone().map(|d| (d, g.socket.clone(), g.gate.clone(), g.span))).flatten() && let Some(l) = &self.link {
            for w in std::mem::take(&mut self.waiting) {
                // A session that was let in before keeps its place.
                let known = match &w { Launch::Go { agent, .. } if agent.pid.is_none() => gate.guests().into_iter().find(|g| Some(&g.conversation) == agent.session.as_ref()), _ => None };
                let g = known.unwrap_or_else(|| Guest { id: new_id(), key: new_id(), name: w.name().into(), conversation: String::new() });
                gate.admit(g.clone());
                let (a, dir, socket, ready, wake) = ((l.access)(), dir.clone(), socket.clone(), self.ready.clone(), l.wake.clone());
                l.rt.spawn(async move {
                    let r = door::admit(a, &dir, &socket, &g).await.map_err(|e| format!("{e:#}")).and_then(|p| w.command(&p).ok_or_else(|| "it has no conversation yet".into()));
                    ready.lock().expect("lock").push(r.map(|c| (w.name().to_owned(), c)));
                    wake();
                });
            }
            if span == Span::Always { n.keep = with(&self.id, |g| Some(g.model())) }
        }
        n
    }

    /// Lets a session in, after the user has said how far agents may go here.
    pub fn admit(&mut self, l: Launch) {
        if self.is_open() { return self.waiting.push(l) }
        self.setup = Some(Setup::new(None, Some(l)));
    }

    /// Takes the access away from a session.
    pub fn dismiss(&mut self, a: &Agent) {
        let gone = with(&self.id, |g| {
            let here = g.gate.here();
            let ids: Vec<String> = g.gate.guests().into_iter().filter(|x| !x.conversation.is_empty() && Some(&x.conversation) == a.session.as_ref() || here.iter().any(|h| h.0 == x.id && a.pid.is_some_and(|p| h.1.contains(&p)))).map(|x| x.id).collect();
            for i in &ids { g.gate.dismiss(i) }
            if g.span == Span::Always { self.keep = Some(Some(g.model())) }
            ids
        });
        self.tidy(gone.unwrap_or_default());
    }

    fn tidy(&self, ids: Vec<String>) { if !ids.is_empty() && let Some(l) = &self.link { let a = (l.access)(); l.rt.spawn(async move { door::dismiss(a, &ids).await }); } }

    /// Whether something should be written down. Not at every step, as an agent can read many files in a row.
    pub fn is_due(&self) -> bool { !self.id.is_empty() && !log(&self.id).lock().expect("lock").is_empty() && (!self.is_open() || self.noted.is_none_or(|t| t.elapsed() > Duration::from_secs(5))) }

    /// What happened since it was asked last.
    pub fn fresh(&mut self, id: &str, server: &str) -> Vec<Deed> {
        self.noted = Some(Instant::now());
        std::mem::take(&mut *log(id).lock().expect("lock")).into_iter().map(|d| Deed { at: d.at as u64, server: if d.who.is_empty() { server.into() } else { format!("{server}  ·  {}", d.who) }, text: d.text, look: d.look, refused: d.how == How::Refused, failed: d.how == How::Failed }).collect()
    }

    /// Ends the access at once, for all sessions and for good.
    pub fn stop(&mut self) { self.end(true) }

    fn end(&mut self, forget: bool) {
        let g = GRANTS.lock().expect("lock").remove(&self.id);
        if let Some(g) = g {
            g.gate.close();
            if forget && g.span == Span::Always { self.keep = Some(None) }
            if forget { self.tidy(g.gate.guests().into_iter().map(|g| g.id).collect()) }
        }
        // It does not come back by itself in this tab.
        (self.door, self.recalled) = (None, true);
        self.waiting.clear();
    }

    /// The state in a few words, for the end of the panel.
    pub fn card(&mut self, ui: &mut Ui) {
        let state = with(&self.id, |g| (g.gate.is(), g.span, g.dir.is_some(), g.gate.guests().len(), g.gate.here(), g.gate.guests()));
        let mut stop = false;
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(icon::DESKTOP).size(17.0).color(if state.is_some() { theme::warn(ui) } else { ui.visuals().weak_text_color() }));
            ui.label(RichText::new("Your computer").color(ui.visuals().strong_text_color()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if state.is_some() {
                    stop = ui.add(egui::Button::new(RichText::new(format!("{}  Stop", icon::HAND_PALM)).color(egui::Color32::WHITE)).fill(theme::DANGER_FILL)).on_hover_text("Ends the access at once, for all sessions. It does not come back by itself").clicked();
                    if theme::icon_button(ui, icon::GEAR, "Change what they may do").clicked() { self.setup = with(&self.id, |g| Setup::new(Some((g.gate.is(), g.span)), None)) }
                } else if ui.add_enabled(self.link.is_some(), egui::Button::new("Allow access…")).on_hover_text("Lets sessions that you choose use this computer").clicked() { self.setup = Some(Setup::new(None, None)) }
            });
        });
        let wrap = |ui: &mut Ui, t: RichText| ui.add(egui::Label::new(t).wrap());
        if let Some((r, span, ready, guests, here, names)) = state {
            let (name, help) = level(r.trust);
            ui.horizontal_wrapped(|ui| {
                theme::chip(ui, name, if r.trust >= Trust::Auto { theme::danger(ui) } else { theme::warn(ui) });
                ui.weak(match (span, r.until) { (_, Some(t)) => format!("until {}", theme::date(t, "%H:%M")), (Span::Always, _) => "on every connection".into(), _ => "until you disconnect".into() });
            }).response.on_hover_text(help);
            if r.trust != Trust::Full && !r.folders.is_empty() { wrap(ui, RichText::new(format!("In {}", theme::count(r.folders.len(), "folder", "folders"))).weak()).on_hover_text(r.folders.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join("\n")); }
            if !ready { ui.horizontal(|ui| { ui.spinner(); ui.weak("Preparing the server…"); }); }
            else if guests == 0 { wrap(ui, RichText::new(format!("No session uses it yet. Press {} on a session above, or start one with New.", icon::DESKTOP)).weak()); }
            else {
                let on: Vec<&str> = names.iter().filter(|g| here.iter().any(|h| h.0 == g.id)).map(|g| g.name.as_str()).collect();
                wrap(ui, if on.is_empty() { RichText::new("None of the sessions that may use it runs now.").weak() } else { RichText::new(format!("In use by {}", on.join(", "))) }).on_hover_text("No other session on this server can reach your computer");
            }
            self.deeds(ui);
            if let Some(t) = r.until { ui.ctx().request_repaint_after(Duration::from_secs((t - jiff::Timestamp::now().as_second()).clamp(1, 60) as u64)) }
        } else {
            if let Some(e) = &self.failed { theme::notice(ui, theme::danger(ui), icon::WARNING_CIRCLE, &sentence(e)) }
            wrap(ui, RichText::new("No agent on this server can reach it.").weak());
        }
        ui.add_space(8.0);
        if stop { self.stop() }
    }

    fn deeds(&self, ui: &mut Ui) {
        let Some((list, all)) = with(&self.id, |g| g.gate.deeds()) else { return };
        if all == 0 { return }
        egui::CollapsingHeader::new(format!("What they did here  {all}")).id_salt("deeds").show_unindented(ui, |ui| {
            egui::ScrollArea::vertical().max_height(160.0).auto_shrink([false, true]).show(ui, |ui| for d in list {
                let (glyph, color, how) = match d.how { How::Done => (icon::CHECK, theme::ok(ui), "Done"), How::Refused => (icon::HAND_PALM, theme::warn(ui), "Refused"), How::Failed => (icon::X, theme::danger(ui), "Not possible") };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(glyph).color(color));
                    ui.weak(theme::date(d.at, "%H:%M"));
                    ui.add(egui::Label::new(&d.text).truncate());
                }).response.on_hover_text(format!("{} · {how}: {}", d.who, d.text));
            });
        });
    }

    /// The questions in front of everything else.
    pub fn ui(&mut self, ctx: &egui::Context, server: &str) {
        if let Some(s) = &mut self.setup {
            match s.ui(ctx, server) {
                Some(true) => { let s = self.setup.take().expect("it was there"); self.accept(s) }
                Some(false) => self.setup = None,
                None => {}
            }
        }
        self.question(ctx, server);
    }

    fn accept(&mut self, s: Setup) {
        let until = if let Span::Minutes(m) = s.span { s.until.or_else(|| Some(jiff::Timestamp::now().as_second() + m * 60)) } else { None };
        let unattended = s.unattended && s.trust >= Trust::Auto;
        let known = with(&self.id, |g| {
            let before = std::mem::replace(&mut g.span, s.span);
            g.gate.set(Rules { folders: s.folders.clone(), trust: s.trust, unattended, until });
            if s.span == Span::Always { self.keep = Some(Some(g.model())) } else if before == Span::Always { self.keep = Some(None) }
        }).is_some();
        if !known {
            self.grant(model::Reach { socket: new_id(), folders: s.folders, trust: s.trust, unattended, guests: vec![] }, s.span, until);
            // One that was kept and has not come back is replaced.
            self.keep = Some(if s.span == Span::Always { with(&self.id, |g| g.model()) } else { None });
            self.recalled = true;
        }
        self.waiting.extend(s.then);
    }

    fn question(&mut self, ctx: &egui::Context, server: &str) {
        let Some((id, who, what)) = with(&self.id, |g| g.gate.asks()).flatten() else { self.shown = None; return };
        // Tabs of the same server beside each other show it once.
        let frame = ctx.cumulative_frame_nr();
        let first = ctx.data_mut(|d| { let x = d.get_temp_mut_or_insert_with(egui::Id::unique("agent question"), || (0, 0)); if x.0 != frame { *x = (frame, self.me) } x.1 == self.me });
        if !first { return }
        if self.shown.is_none_or(|s| s.0 != id) { self.shown = Some((id, Instant::now())) }
        let age = self.shown.map_or(Duration::ZERO, |s| s.1.elapsed());
        // More time to read before a command can be allowed.
        let wait = Duration::from_millis(if matches!(what, What::Command { .. }) { 2000 } else { 900 });
        if age < wait { ctx.request_repaint_after(wait.saturating_sub(age)) }
        let (mut answer, mut stop, mut more) = (None, false, None);
        let room = ctx.content_rect().size();
        let title = |ui: &mut Ui, t: &str| { ui.horizontal(|ui| { ui.label(RichText::new(icon::ROBOT).size(20.0).color(theme::warn(ui))); ui.label(RichText::new(t).size(18.0).strong()); }); ui.add_space(4.0); };
        let from = if who.is_empty() { format!("An AI agent on {server}") } else { format!("“{who}” on {server}") };
        theme::modal(ctx, if matches!(what, What::File { .. }) { "agent asks to change" } else { "agent asks to run" }).show(ctx, |ui| {
            ui.set_width((room.x - 80.0).clamp(300.0, 820.0));
            match &what {
                What::File { path, new, difference } => {
                    title(ui, if *new { "Create this file on your computer?" } else { "Change this file on your computer?" });
                    ui.add(egui::Label::new(theme::name(&path.display().to_string(), 14.0, Some(ui.visuals().strong_text_color()))).wrap());
                    ui.add(egui::Label::new(RichText::new(format!("{from} asks for this. Look at the whole change before you agree.")).weak()).wrap());
                    let lines = |mark| difference.lines().filter(|l| l.starts_with(mark) && !l[1..].starts_with('↪')).count() as u32;
                    ui.horizontal(|ui| { ui.weak("Lines:"); crate::changes::lines(ui, (lines('+'), lines('-'))) });
                    ui.add_space(8.0);
                    crate::changes::text(ui, difference, (room.y - 330.0).clamp(120.0, 460.0));
                }
                What::Command { lines, folder, reason, risks } => {
                    title(ui, "Run this command on your computer?");
                    ui.add(egui::Label::new(RichText::new(format!("{from} asks for this. It runs with your rights, and is not bound to the folders you opened.")).weak()).wrap());
                    ui.add_space(8.0);
                    let rows = lines.lines().count().clamp(2, 12) as f32;
                    crate::changes::text(ui, lines, rows * 18.0 + 24.0);
                    if lines.lines().count() > 12 { theme::notice(ui, theme::warn(ui), icon::WARNING, &format!("It has {} lines. Scroll down to see all of them.", lines.lines().count())) }
                    ui.weak(format!("In {}", folder.display()));
                    ui.add_space(8.0);
                    if !reason.is_empty() { ui.add(egui::Label::new(format!("The agent says: “{reason}”")).wrap()); ui.add_space(8.0) }
                    for r in risks { theme::notice(ui, theme::danger(ui), icon::WARNING, r); }
                    ui.add_space(4.0);
                    let help = if risks.is_empty() { "RustGate sees no typical danger in it, which does not make it safe. If you do not understand it, refuse." } else { "If you do not understand it, refuse." };
                    ui.add(egui::Label::new(RichText::new(format!("{help} What it answers goes to the agent.")).weak()).wrap());
                }
            }
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Neither has the focus, so that Enter pressed for something else does nothing.
                if ui.add_enabled(age >= wait, theme::primary("Allow once")).clicked() { answer = Some(true) }
                ui.add_enabled_ui(age >= wait, |ui| ui.menu_button("Allow and ask less…", |ui| {
                    ui.set_max_width(340.0);
                    ui.weak("For all sessions that you let in on this server:");
                    for t in [Trust::Auto, Trust::Full] {
                        let (name, help) = level(t);
                        if ui.add(egui::Button::new(RichText::new(format!("Allow, and go on with {name}")))).clicked() { more = Some(t); ui.close() }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| ui.add(egui::Label::new(RichText::new(help).small().weak()).wrap()));
                    }
                }));
                if ui.button("Refuse").clicked() { answer = Some(false) }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| if ui.button(RichText::new(format!("{}  Stop all access", icon::HAND_PALM)).color(theme::danger(ui))).on_hover_text("Refuses this, and closes your computer to the agents on this server").clicked() { stop = true });
            });
        });
        if stop { return self.stop() }
        with(&self.id, |g| {
            if let Some(trust) = more { g.gate.set(Rules { trust, ..g.gate.is() }); answer = Some(true); if g.span == Span::Always { self.keep = Some(Some(g.model())) } }
            if let Some(yes) = answer { g.gate.answer(id, yes) }
        });
    }
}

/// The name of a level, and what it means.
fn level(t: Trust) -> (&'static str, &'static str) {
    match t {
        Trust::Read => ("Read only", "Reads files in the folders you choose. Changes nothing."),
        Trust::Ask => ("Ask", "Reads in the folders. You see and allow every change and every command first."),
        Trust::Auto => ("Auto", "Changes files in the folders and runs simple commands by itself. Asks before commands that look risky."),
        Trust::Full => ("Full access", "Does everything without asking, anywhere on this computer."),
    }
}

/// What the user is choosing.
struct Setup { folders: Vec<PathBuf>, typed: String, wrong: String, trust: Trust, span: Span, unattended: bool, /** When it ends, as long as the time is not chosen anew. */ until: Option<i64>, new: bool, then: Option<Launch> }

/// What is wrong with opening this folder, if anything.
fn unfit(p: &Path) -> Option<&'static str> {
    if !p.is_absolute() { return Some("Write the complete path of the folder.") }
    if !p.is_dir() { return Some("There is no such folder on this computer.") }
    let real = p.canonicalize().unwrap_or_else(|_| p.to_owned());
    if real.parent().is_none() { return Some("This is a whole drive. Choose the folders that the work is about, or Full access.") }
    if crate::files::home().canonicalize().is_ok_and(|h| h.starts_with(&real)) { return Some("This holds everything of yours. Choose the folders that the work is about, or Full access.") }
    None
}

impl Setup {
    fn new(now: Option<(Rules, Span)>, then: Option<Launch>) -> Self {
        let new = now.is_none();
        let (r, span) = now.unwrap_or_default();
        Self { folders: r.folders, typed: String::new(), wrong: String::new(), trust: r.trust, span, unattended: r.unattended, until: r.until, new, then }
    }

    fn add(&mut self, p: PathBuf) {
        match unfit(&p) { Some(e) => self.wrong = e.into(), None => { self.wrong.clear(); self.typed.clear(); if !self.folders.contains(&p) { self.folders.push(p) } } }
    }

    fn ui(&mut self, ctx: &egui::Context, server: &str) -> Option<bool> {
        let mut out = None;
        let room = ctx.content_rect().height();
        let modal = theme::modal(ctx, "open computer").show(ctx, |ui| {
            ui.set_width(520.0);
            ui.label(RichText::new(match &self.then { Some(l) => format!("Let “{}” use your computer?", l.name()), None if self.new => "Let AI agents use your computer?".into(), None => "What agents may do on your computer".into() }).size(18.0).strong());
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new(format!("Only sessions that you let in one by one. Others on {server} get no access and are not told about it.")).weak()).wrap());
            ui.add_space(8.0);
            egui::ScrollArea::vertical().max_height((room - 190.0).max(160.0)).show(ui, |ui| self.choices(ui));
            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let b = if self.trust == Trust::Full { theme::destructive("Give full access") } else { theme::primary(if self.new { "Allow" } else { "Save" }) };
                if ui.add_enabled(!self.folders.is_empty() || self.trust != Trust::Read, b.min_size(vec2(90.0, 28.0))).on_disabled_hover_text("Choose a folder first").clicked() { out = Some(true) }
                if ui.button("Cancel").clicked() { out = Some(false) }
            });
        });
        if modal.should_close() { out = Some(false) }
        out
    }

    fn choices(&mut self, ui: &mut Ui) {
        for t in [Trust::Read, Trust::Ask, Trust::Auto, Trust::Full] {
            let (name, help) = level(t);
            let on = self.trust == t;
            let r = egui::Frame::new().fill(if on { ui.visuals().selection.bg_fill.gamma_multiply(0.35) } else { egui::Color32::TRANSPARENT }).stroke(if on { egui::Stroke::new(1.0, theme::ACCENT) } else { ui.visuals().widgets.noninteractive.bg_stroke }).corner_radius(8).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.spacing_mut().interact_size.y = 16.0;
                ui.radio_value(&mut self.trust, t, RichText::new(name).strong());
                ui.horizontal(|ui| { ui.add_space(24.0); ui.add(egui::Label::new(RichText::new(help).size(12.5).weak()).wrap().selectable(false)); });
            }).response;
            if r.interact(egui::Sense::click()).clicked() { self.trust = t }
        }
        ui.add_space(8.0);
        if self.trust != Trust::Full { self.places(ui); ui.add_space(8.0) }
        ui.horizontal(|ui| {
            ui.label("How long");
            let before = self.span;
            egui::ComboBox::from_id_salt("span").width(210.0).selected_text(self.span.name()).show_ui(ui, |ui| for s in Span::ALL { ui.selectable_value(&mut self.span, s, s.name()); });
            if before != self.span { self.until = None }
        });
        if self.trust >= Trust::Auto { ui.checkbox(&mut self.unattended, "Goes on while RustGate is locked").on_hover_text("What needs a question still waits for you"); }
        ui.add_space(6.0);
        match self.trust {
            Trust::Auto => theme::notice(ui, theme::danger(ui), icon::WARNING, "RustGate knows only typical dangers. A command that looks simple can still do harm, also outside the folders."),
            Trust::Full => theme::notice(ui, theme::danger(ui), icon::WARNING, "The agent can read, change, delete and send away whatever you can, including keys and passwords in your files. A text that it reads somewhere can mislead it. Only choose this if you could live with that."),
            _ => {}
        }
        theme::notice(ui, theme::warn(ui), icon::WARNING, "What an agent reads leaves your computer: it goes to the server and to the company behind the AI. Others who control your account there can read it too.");
    }

    fn places(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("Folders").color(ui.visuals().strong_text_color()));
        let mut gone = None;
        for (i, f) in self.folders.iter().enumerate() {
            ui.horizontal(|ui| ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::icon_button(ui, icon::X, "Take this folder out").clicked() { gone = Some(i) }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| { ui.label(icon::FOLDER_SIMPLE); ui.add(egui::Label::new(f.display().to_string()).truncate()); });
            }));
        }
        if let Some(i) = gone { self.folders.remove(i); }
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut self.typed).hint_text("Path of a folder").desired_width(250.0).margin(egui::Margin::symmetric(8, 6)));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.add_enabled(!self.typed.trim().is_empty(), egui::Button::new("Add")).clicked() || enter) && !self.typed.trim().is_empty() { self.add(PathBuf::from(self.typed.trim())) }
            if let Some(p) = crate::files::folder(ui) { self.add(p) }
        });
        if !self.wrong.is_empty() { ui.label(RichText::new(&self.wrong).color(theme::danger(ui))); }
    }
}
