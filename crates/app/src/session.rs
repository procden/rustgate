//! One open connection, in a tab or in a window of its own.

use std::{path::PathBuf, sync::{Arc, Mutex, atomic::{AtomicU64, Ordering}, mpsc::Receiver}, time::{Duration, Instant}};

use egui::{Align, Key, Layout, Modifiers, RichText, Ui, ViewportId};
use rustgate_core::{Connection, Protocol, Secret, model::{AgentSettings, FileSettings, Snippet, TerminalSettings}, trust::TrustStore};
use rustgate_proto::{agents::{Agent, Agents}, Event, Events, Identity, Prompt, files::{FilesSession, Options, Unfinished}, rdp::{Left, RdpOperation, RdpSession, Scancode}, routeros::RouterSession, ssh::SshSession, telnet::TelnetSession, terminal::{Console, Shell, Size}, vnc::VncSession, work::{self, Reach}};
use tokio::runtime::Handle;

use crate::{agents::Start, changes::ChangesView, downloads::Card, explorer::Explorer, keys, reach::Reach as AgentReach, router::RouterView, screen::{FULL_SCREEN, ScreenView}, sidebar::item, term::TermView, theme::{self, icon}, transfers::What};

mod bridge;
mod menus;
pub use bridge::End;
pub use menus::{COLORS, FITS, SPEEDS, scale};

/// Settings every window needs, also while the vault is locked.
#[derive(Clone, Default, PartialEq)]
pub struct Look {
    pub terminal: TerminalSettings,
    pub font: f32,
    pub files: FileSettings,
    pub agents: AgentSettings,
    pub snippets: Vec<Snippet>,
    pub reconnect: bool,
    /// Ask before closing something that is connected.
    pub confirm: bool,
    pub locked: bool,
}

type Pictures = Arc<Mutex<Vec<Result<String, String>>>>;

/// Terminal and files over one SSH connection.
struct Ssh { s: Arc<SshSession>, /** Pictures on their way to the server, and where they are once they arrive. */ pictures: Pictures, rt: Handle, terminal: Option<(Console, TermView)>, files: Option<Box<Explorer>>, terminal_on: bool, files_on: bool, /** The files are only there for the editor. */ editing: bool }

/// The AI agents at the other end, and what is open about them.
#[derive(Default)]
struct Panel {
    /// Watched from when they are first shown until the session ends, so that there is news of them while they are hidden.
    agents: Option<Agents>,
    on: bool,
    /// Whether the question about the usage of Claude is on screen.
    asking: bool,
    start: Option<Start>,
    changes: Option<ChangesView>,
    /// What the agents may do on this computer.
    reach: AgentReach,
    /// What came of starting an agent on a desktop.
    started: Arc<Mutex<Option<String>>>,
    rt: Option<Handle>,
}

enum Session {
    Ssh(Box<Ssh>),
    Rdp(RdpSession, Box<ScreenView>, Card),
    Vnc(VncSession, Box<ScreenView>),
    Router(RouterSession, Box<RouterView>),
    Files(Box<Explorer>),
    Telnet(TelnetSession, Box<TermView>),
}

pub enum State { Connecting(String), Connected, Closed(Option<String>) }

/// Where a session is drawn.
#[derive(Clone, Default)]
pub struct Place {
    pub detached: bool,
    pub full: bool,
    /// One of several side by side, and whether it is the one in use.
    pub split: bool,
    pub front: bool,
    /// The tabs one can go to from full screen.
    pub others: Vec<(u64, String, Protocol)>,
}

/// What a session wants from the application.
pub enum Request {
    Reconnect, Close, Trust(Identity), Winbox, Detach, Attach, FullScreen(bool), Switch(u64), Edit,
    /// Leaves the sessions it is shown beside.
    Alone,
    Duplicate,
    /// Another tab for this server, called so, in which this is typed first.
    Run { name: String, command: String },
    /// An agent waits for the user or has finished.
    News(Agent),
    /// An agent asks to change something on this computer.
    Asked,
    /// Agents did something here that is to be written down.
    Did,
    /// Asks the vault for the access of agents that comes back with this connection.
    Recall,
    /// Keeps that access in the vault, or forgets it there.
    Lasting(Option<rustgate_core::model::Reach>),
    /// What to tell about agents from now on.
    Tell(AgentSettings),
    /// Asks which connection these files of this one go to.
    Send(What),
    /// Copies files of another session to this one, into this folder.
    Take { from: u64, what: What, folder: String },
    /// Saves how this connection is shown.
    Keep,
    /// Opens the network tools for this server.
    Check,
    Say(bool, String),
    /// The connection is over. Holds how many seconds it lasted, and why it ended.
    Ended(u64, Option<String>),
}

pub struct Tab {
    pub id: u64,
    pub c: Connection,
    /// The name of the connection, which is not that of the tab when it was opened for an agent.
    pub server: String,
    pub state: State,
    /// When the last attempt got as far as a session.
    since: Option<Instant>,
    untrusted: Option<Identity>,
    prompt: Option<(Prompt, Vec<String>)>,
    /// Before the session, so that it can still tidy up on the server when the tab goes away.
    panel: Panel,
    seen: crate::agents::Seen,
    session: Option<Session>,
    events: Option<Receiver<Event>>,
    /// User name and password typed for this tab only. Never written to the vault.
    entered: Option<(String, Secret)>,
    /// Transfers that a lost connection interrupted; the next one goes on with them.
    left: Vec<Unfinished>,
    left_rdp: Left,
    /// The form asking for them, while it is shown.
    form: Option<(String, Secret)>,
    /// The window to wake when something arrives.
    window: Arc<Mutex<ViewportId>>,
    pub out: Vec<Request>,
    /// What this tab is called and types first, instead of what is saved. Also after a broken connection.
    pub run: Option<(String, String)>,
    /// When to connect again, and how often that was tried.
    retry: Option<Instant>,
    tries: u32,
    /// The bar of full screen: shown until then, or always.
    bar_until: Instant,
    pinned: bool,
    /// When to save how this connection is shown.
    pub keep: Option<Instant>,
    on_top: bool,
    /// Where files are saved without asking.
    downloads_dir: String,
    /// Files of this computer on their way to the clipboard of a remote desktop.
    own_offer: Option<u64>,
    /// An open file dialog that chooses them.
    choosing: Option<crate::files::Dialog>,
}

const RETRY: [u64; 5] = [2, 5, 10, 20, 30];

const SIZE: Size = Size { cols: 80, rows: 24 };

fn options(f: &FileSettings) -> Options { Options { parallel: f.parallel.clamp(1, 8) as usize, connections: f.connections.clamp(1, 16) as usize, keep_times: f.keep_times } }

impl Tab {
    pub fn new(c: Connection) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed), server: c.display_name().to_owned(), c, state: State::Connecting("Connecting".into()), since: None, untrusted: None, prompt: None, session: None, panel: Panel::default(), seen: crate::agents::Seen::default(), events: None, entered: None, left: vec![], left_rdp: Left::default(), form: None,
            window: Arc::new(Mutex::new(ViewportId::ROOT)), out: vec![], run: None, retry: None, tries: 0, bar_until: Instant::now(), pinned: false, keep: None, on_top: false, downloads_dir: String::new(), own_offer: None, choosing: None,
        }
    }

    /// Another tab for the same server. What was typed to sign in is used again.
    pub fn duplicate(&self, c: Connection) -> Self { Self { entered: self.entered.clone(), ..Self::new(c) } }

    /// Ends the session, but keeps what a next one can go on with.
    fn end(&mut self) {
        self.panel = Panel { on: self.panel.on, ..Panel::default() };
        match self.session.take() {
            Some(Session::Files(f)) => self.left = f.unfinished(),
            Some(Session::Ssh(x)) => if let Some(f) = x.files { self.left = f.unfinished() },
            Some(Session::Rdp(s, ..)) => if let Some(d) = &s.downloads { self.left_rdp = d.leave() },
            _ => {}
        }
    }

    pub fn move_to(&self, window: ViewportId) { *self.window.lock().expect("lock") = window }

    /// Shows the bar of full screen for a moment, so that people find the way back.
    pub fn show_bar(&mut self) { self.bar_until = Instant::now() + Duration::from_millis(2800) }

    pub fn fail(&mut self, why: String) { self.end(); self.retry = None; self.state = State::Closed(Some(why)) }

    /// Connects. `self.c` has its login and route filled in.
    pub fn start(&mut self, ctx: &egui::Context, rt: &Handle, trust: TrustStore, look: &Look) {
        let (repaint, window) = (ctx.clone(), self.window.clone());
        let (events, rx) = Events::new(move || repaint.request_repaint_of(*window.lock().expect("lock")));
        (self.events, self.untrusted, self.prompt, self.retry) = (Some(rx), None, None, None);
        (self.state, self.since) = (State::Connecting("Connecting".into()), None);
        // Drop the old session first, so two never run at once.
        self.end();
        if self.run.is_none() || self.server.is_empty() { self.server = self.c.display_name().to_owned() }
        if let Some((name, command)) = &self.run { (self.c.name, self.c.ssh.command) = (name.clone(), command.clone()) }
        let mut c = self.c.clone();
        let entered = self.entered.is_some();
        if let Some((user, password)) = &self.entered { (c.username, c.password) = (user.clone(), password.clone()) }
        let missing = match c.protocol {
            Protocol::Rdp => c.username.is_empty() || c.password.is_empty(),
            // New routers have no password, so an empty one is accepted once it was asked for.
            Protocol::Mikrotik => c.username.is_empty() || c.password.is_empty() && !entered,
            Protocol::Ssh | Protocol::Sftp => c.username.is_empty(),
            Protocol::Ftp => !c.username.is_empty() && c.password.is_empty() && !entered,
            Protocol::Vnc | Protocol::Telnet | Protocol::Web => false,
        };
        if missing {
            self.form = Some((c.username, Secret::default()));
            self.state = State::Closed(None);
            return;
        }
        self.panel = Panel { on: self.panel.on, rt: Some(rt.clone()), ..Panel::default() };
        self.session = Some(match c.protocol {
            Protocol::Ssh | Protocol::Sftp => {
                let files = c.protocol == Protocol::Sftp;
                let s = Arc::new(SshSession::open(rt, c, trust, events));
                let mut x = Ssh { s, pictures: Arc::default(), rt: rt.clone(), terminal: None, files: None, terminal_on: !files, files_on: files, editing: false };
                // The files come back too if they were being copied.
                if !self.left.is_empty() { x.files_on = true }
                if self.run.is_some() { (x.terminal_on, x.files_on) = (true, false) }
                x.open(&self.c, look);
                if let Some(f) = &mut x.files { f.resume(std::mem::take(&mut self.left)) }
                Session::Ssh(Box::new(x))
            }
            Protocol::Ftp => {
                let mut f = Explorer::new(FilesSession::open_ftp(rt, c.clone(), trust, options(&look.files), events), &c, look.files.clone(), true);
                f.resume(std::mem::take(&mut self.left));
                Session::Files(Box::new(f))
            }
            Protocol::Telnet => Session::Telnet(TelnetSession::open(rt, c, trust, SIZE, events), Box::new(TermView::new())),
            Protocol::Vnc => {
                let view_only = c.vnc.view_only;
                let mut view = ScreenView::default();
                view.view_only = view_only;
                Session::Vnc(VncSession::open(rt, c, trust, events), Box::new(view))
            }
            Protocol::Mikrotik => Session::Router(RouterSession::open(rt, c, trust, events), Box::new(RouterView::new())),
            Protocol::Rdp => {
                let r = ctx.content_rect().size() * ctx.pixels_per_point();
                let size = if !c.rdp.dynamic_resolution && c.rdp.width > 0 { (c.rdp.width, c.rdp.height) } else { ((r.x * 0.8).max(640.0) as u16, (r.y * 0.88).max(480.0) as u16) };
                c.rdp.scale = scale(ctx, c.rdp.scale);
                // Whatever the settings say, as the way can be chosen for each copy.
                match RdpSession::open(rt, &c, trust, size, crate::helpers::there(rustgate_proto::direct::Machine::Windows), events) {
                    Ok(s) => {
                        if let Some(d) = &s.downloads && !self.left_rdp.is_empty() { d.restore(std::mem::take(&mut self.left_rdp)) }
                        Session::Rdp(s, Box::new(ScreenView::new(size)), Card::default())
                    }
                    Err(e) => return self.fail(format!("{e:#}")),
                }
            }
            // Opened in the browser instead.
            Protocol::Web => return self.fail("Websites open in your browser".into()),
        });
    }

    /// Opens the list of the agents on this server.
    pub fn show_agents(&mut self) { self.panel.on = true }

    /// Whether the terminal is on screen, in which one of the agents may run.
    pub fn shows_terminal(&self) -> bool { matches!(&self.session, Some(Session::Ssh(x)) if x.terminal_on) }

    /// The user looks at this tab.
    pub fn looked(&mut self) { if let Some(a) = &self.panel.agents { self.seen.looked(&a.view().agents) } }

    /// The agents in the terminal of this tab.
    pub fn own_agents(&self) -> Vec<u32> { self.panel.agents.as_ref().map_or(vec![], |a| a.view().agents.iter().filter(|a| a.place == rustgate_proto::agents::Place::Here).filter_map(|a| a.pid).collect()) }

    /// Why this tab should stand out, if it should.
    pub fn mark(&self, others: &[u32]) -> Option<crate::agents::Mark> {
        if self.panel.reach.asks() { return Some(crate::agents::Mark { waits: true, fresh: true, text: "An agent asks for something on this computer".into() }) }
        self.seen.mark(&self.panel.agents.as_ref()?.view().agents, others)
    }

    /// Handles events. Runs for every tab, visible or not.
    pub fn poll(&mut self, ctx: &egui::Context, visible: bool, look: &Look) {
        while let Some(e) = self.events.as_ref().and_then(|e| e.try_recv().ok()) {
            match e {
                Event::Status(s) => self.state = State::Connecting(s),
                Event::Connected => (self.state, self.since) = (State::Connected, Some(Instant::now())),
                Event::Prompt(p) => { let n = p.fields.len(); self.prompt = Some((p, vec![String::new(); n])) }
                Event::Notice(t) => self.out.push(Request::Say(true, t)),
                Event::Untrusted(i) => {
                    self.fail("The server's identity has not been approved".into());
                    self.untrusted = Some(i);
                }
                // A background session must not replace what the user has copied since.
                Event::ClipboardText(t) => if visible && !look.locked { ctx.copy_text(t) },
                Event::Closed(why) => {
                    self.prompt = None;
                    // Typed credentials that did not work are asked for again.
                    if matches!(self.state, State::Connecting(_)) { self.entered = None }
                    self.ended(why.clone());
                    if why.is_some() && let Some(since) = self.since && look.reconnect && !look.locked {
                        if since.elapsed() > Duration::from_secs(30) { self.tries = 0 }
                        if let Some(wait) = RETRY.get(self.tries as usize) { self.retry = Some(Instant::now() + Duration::from_secs(*wait)); self.tries += 1 }
                    }
                    self.state = State::Closed(why);
                    // The way for agents ends with the connection.
                    self.panel.reach.leave();
                    // Terminal output stays readable; other views are useless without a connection.
                    match &mut self.session {
                        Some(Session::Ssh(x)) if x.terminal.is_some() => {
                            if let Some(f) = x.files.take() { self.left = f.unfinished() }
                            (x.files_on, x.terminal_on) = (false, true);
                        }
                        Some(Session::Telnet(..)) => {}
                        _ => self.end(),
                    }
                }
            }
        }
        if let Some(Session::Ssh(x)) = &mut self.session && let Some(f) = &mut x.files { f.receive(ctx) }
        if let Some(Session::Files(f)) = &mut self.session { f.receive(ctx) }
        self.watch_offer();
        if let Some(found) = self.choosing.as_ref().and_then(|d| d.done()) { self.choosing = None; self.offer_own(&found) }
        if let Some(Session::Ssh(x)) = &mut self.session && let Some(f) = &mut x.files { self.out.extend(f.said.drain(..).map(|(bad, t)| Request::Say(bad, t))) }
        self.look_after_reach(ctx, look);
        if self.panel.reach.is_due() && !look.locked { self.out.push(Request::Did) }
        // On a desktop this does nothing before the user says so.
        if matches!(self.state, State::Connected) && (self.panel.on || self.c.protocol == Protocol::Ssh && (look.agents.watched() || self.panel.reach.is_open())) { self.watch(ctx) }
        if let Some(a) = &self.panel.agents {
            let news = { let mut v = a.view(); self.seen.tidy(&v.agents); std::mem::take(&mut v.news) };
            for a in news.iter().filter(|a| a.state != rustgate_proto::agents::State::Waiting) { self.seen.finished(a) }
            self.out.extend(news.into_iter().map(Request::News));
        }
        if let Some(Session::Files(f)) = &mut self.session { self.out.extend(f.said.drain(..).map(|(bad, t)| Request::Say(bad, t))) }
        self.downloads_dir = crate::explorer::downloads(&look.files).display().to_string();
        if let Some(at) = self.keep {
            match at.checked_duration_since(Instant::now()) { Some(left) => ctx.request_repaint_after_for(left, *self.window.lock().expect("lock")), None => { self.keep = None; self.out.push(Request::Keep) } }
        }
        if look.locked { self.retry = None }
        if let Some(at) = self.retry {
            match at.checked_duration_since(Instant::now()) { Some(left) => ctx.request_repaint_after_for(left.min(Duration::from_secs(1)), *self.window.lock().expect("lock")), None => { self.retry = None; self.out.push(Request::Reconnect) } }
        }
        // Only the main window answers requests.
        if !self.out.is_empty() { ctx.request_repaint_of(ViewportId::ROOT) }
    }

    fn ended(&mut self, why: Option<String>) { self.out.push(Request::Ended(self.since.map_or(0, |s| s.elapsed().as_secs()), why)) }

    /// Drops every secret this tab holds.
    pub fn forget_secrets(&mut self) {
        self.c.forget_secrets();
        (self.entered, self.form, self.retry) = (None, None, None);
    }

    pub fn is_open(&self) -> bool { !matches!(self.state, State::Closed(_)) }

    /// Whether closing would interrupt something.
    pub fn is_busy(&self) -> bool { matches!(self.state, State::Connected) }

    pub fn encrypted(&self) -> bool {
        match self.c.protocol {
            Protocol::Vnc | Protocol::Telnet => false,
            Protocol::Mikrotik => !self.c.mikrotik.api || self.c.mikrotik.tls,
            Protocol::Ftp => self.c.files.security != rustgate_core::model::FtpSecurity::Plain,
            _ => true,
        }
    }

    pub fn color(&self, ui: &Ui) -> egui::Color32 {
        match self.state { _ if self.untrusted.is_some() => theme::warn(ui), State::Connecting(_) => theme::warn(ui), State::Connected => theme::ok(ui), State::Closed(None) => ui.visuals().weak_text_color(), State::Closed(_) => theme::danger(ui) }
    }

    pub fn disconnect(&mut self) {
        if !self.is_open() { return }
        let seconds = self.since;
        self.ended(None);
        self.end();
        (self.events, self.prompt, self.retry, self.since) = (None, None, None, seconds);
        self.state = State::Closed(None);
    }

    fn explorer(&mut self) -> Option<&mut Explorer> {
        match &mut self.session { Some(Session::Files(f)) => Some(f), Some(Session::Ssh(x)) if x.files_on => x.files.as_deref_mut(), _ => None }
    }

    /// Takes files dropped on the window, if it shows a server's files.
    pub fn drop_files(&mut self, paths: &[PathBuf]) -> bool {
        if !matches!(self.state, State::Connected) { return false }
        if matches!(self.end_of_transfer(), Some(End::Desktop)) { self.offer_own(paths); return true }
        self.explorer().map(|e| e.upload(paths)).is_some()
    }

    /// What dropping files here does, if it does anything.
    pub fn takes_files(&mut self) -> Option<&'static str> {
        if matches!(self.end_of_transfer(), Some(End::Desktop)) { return Some("Drop, then press Ctrl+V on the server") }
        (matches!(self.state, State::Connected) && self.explorer().is_some()).then_some("Drop to upload")
    }

    pub fn find(&mut self) { if let Some((_, v)) = self.terminal() { v.search() } }

    pub fn copying(&mut self) -> usize { match &self.session { Some(Session::Files(f)) => f.copying(), Some(Session::Ssh(x)) => x.files.as_ref().map_or(0, |f| f.copying()), Some(Session::Rdp(s, ..)) => s.downloads.as_ref().map_or(0, |d| d.shown().jobs.iter().filter(|j| j.active()).count()), _ => 0 } }

    /// The terminal on screen.
    fn terminal(&mut self) -> Option<(&Shell, &mut TermView)> {
        match &mut self.session {
            Some(Session::Ssh(x)) if x.terminal_on => x.terminal.as_mut().map(|(c, v)| (&c.shell, v)),
            Some(Session::Telnet(s, v)) => Some((&s.console.shell, &mut **v)),
            Some(Session::Router(_, v)) => v.terminal(),
            _ => None,
        }
    }

    pub fn compose(&mut self) { if let Some((s, v)) = self.terminal() { v.compose(s) } }

    /// Lets the user choose a file to edit.
    pub fn edit_file(&mut self) { if let Some((_, v)) = self.terminal() && v.files { v.open = Some(String::new()) } }

    pub fn toggle_files(&mut self, look: &Look) {
        let Some(Session::Ssh(x)) = &mut self.session else { return };
        x.editing = false;
        x.files_on = !x.files_on || !x.terminal_on;
        x.open(&self.c, look);
        if let Some((_, v)) = &mut x.terminal { v.focus() }
    }

    fn keys(&mut self, ui: &Ui, place: &Place) {
        let hit = |s| ui.input_mut(|i| i.consume_shortcut(&s));
        let mut full = hit(FULL_SCREEN);
        full |= crate::winkeys::full_screen();
        if !self.c.protocol.is_screen() {
            full |= hit(egui::KeyboardShortcut::new(Modifiers::NONE, Key::F11));
            if hit(egui::KeyboardShortcut::new(Modifiers::CTRL | Modifiers::SHIFT, Key::F)) && let Some((_, v)) = self.terminal() { v.search() }
            if ui.memory(|m| m.top_modal_layer().is_none()) && hit(egui::KeyboardShortcut::new(Modifiers::CTRL | Modifiers::SHIFT, Key::E)) && let Some((s, v)) = self.terminal() { v.compose(s) }
        }
        if full { self.out.push(Request::FullScreen(!place.full)) }
    }

    pub fn ui(&mut self, ui: &mut Ui, look: &Look, place: &Place) {
        if !place.split || place.front { self.keys(ui, place) }
        if place.full { self.floating_bar(ui, look, place) } else {
            egui::Panel::top(ui.scope_id().with("bar")).show(ui, |ui| ui.horizontal(|ui| self.bar(ui, look, place)));
        }
        self.prompt_ui(ui.ctx());
        if let Some(i) = &self.untrusted && let Some(yes) = trust_dialog(ui.ctx(), &self.c, i) && let Some(i) = self.untrusted.take() && yes { self.out.push(Request::Trust(i)) }
        if self.form.is_some() { return self.form_ui(ui) }
        if let State::Closed(why) = &self.state {
            let why = why.clone();
            if self.session.is_some() {
                egui::Panel::bottom(ui.scope_id().with("closed")).show(ui, |ui| ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::PLUGS).size(17.0).color(theme::warn(ui)));
                    if self.retrying(ui) { return }
                    ui.label(why.map_or("The session ended.".into(), |w| sentence(&w)));
                    if ui.add(theme::primary("Reconnect")).clicked() { self.out.push(Request::Reconnect) }
                    if ui.button("Close").clicked() { self.out.push(Request::Close) }
                }));
            } else { return self.closed_ui(ui, why) }
        }
        let connecting = matches!(self.state, State::Connecting(_));
        let mut paste = false;
        if !connecting { self.agents(ui, look) }
        match &mut self.session {
            _ if connecting => { ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.36);
                ui.add(egui::Spinner::new().size(30.0).color(theme::ACCENT));
                ui.add_space(6.0);
                if let State::Connecting(s) = &self.state { ui.label(RichText::new(format!("{s}…")).size(16.0)); }
                ui.weak(self.c.address());
            }); }
            Some(Session::Ssh(x)) => {
                self.out.extend(x.pictures(ui.ctx()));
                x.ui(ui, self.id, &self.c, look);
            }
            Some(Session::Telnet(s, v)) => { let (o, size) = terminal_look(&self.c, look); v.ui(ui, &s.console, &o, size) }
            Some(Session::Files(f)) => f.ui(ui, self.id, &self.c.host, &look.files),
            Some(Session::Rdp(s, v, card)) => {
                v.rdp(ui, s, self.c.rdp.dynamic_resolution, &self.c.screen);
                match card.ui(ui, s, &look.files) { Some(crate::downloads::CardDo::Send) => self.out.push(Request::Send(What::Copied)), Some(crate::downloads::CardDo::Paste) => paste = true, None => {} }
            }
            Some(Session::Vnc(s, v)) => v.vnc(ui, s, &self.c.screen),
            Some(Session::Router(s, v)) => {
                let (terminal, font) = terminal_look(&self.c, look);
                v.ui(ui, s, !self.c.mikrotik.api, &Look { terminal, font, ..look.clone() });
            }
            None => {}
        }
        if paste { self.paste_there() }
        self.drop_on_desktop(ui);
        self.wishes();
        if let Some(z) = self.terminal().and_then(|(_, v)| v.zoom.take()) { self.zoom(z, look) }
    }

    /// Keeps up what sessions of agents may do on this computer.
    fn look_after_reach(&mut self, ctx: &egui::Context, look: &Look) {
        if matches!(self.state, State::Connected) && !self.panel.reach.has_link() && let (Some(Session::Ssh(x)), Some(rt)) = (&self.session, &self.panel.rt) {
            let (s, c, window) = (Arc::downgrade(&x.s), ctx.clone(), self.window.clone());
            self.panel.reach.connect(&self.c.id, crate::reach::Link {
                rt: rt.clone(), access: Arc::new(move || s.upgrade().map(|s| s.access())), keep_out: crate::vault_path().parent().map(PathBuf::from).into_iter().collect(),
                wake: Arc::new(move || { c.request_repaint_of(ViewportId::ROOT); c.request_repaint_of(*window.lock().expect("lock")) }),
            });
        }
        let n = { let v = self.panel.agents.as_ref().map(|a| a.view()); self.panel.reach.poll(look.locked, v.as_ref().map_or(&[], |v| &v.agents)) };
        if n.asked { self.out.push(Request::Asked) }
        if n.recall { self.out.push(Request::Recall) }
        if let Some(k) = n.keep { self.out.push(Request::Lasting(k)) }
        if let Some(p) = n.problem { self.out.push(Request::Say(true, p)) }
        self.out.extend(n.run.into_iter().map(|(name, command)| Request::Run { name, command }));
    }

    /// What the vault has kept about this, after [`Request::Recall`].
    pub fn recall(&mut self, r: Option<rustgate_core::model::Reach>) { self.panel.reach.recall(r) }

    /// Begins to watch the agents at the other end.
    fn watch(&mut self, ctx: &egui::Context) {
        if self.panel.agents.is_some() { return }
        let Some(rt) = &self.panel.rt else { return };
        let (ctx, window) = (ctx.clone(), self.window.clone());
        let wake = move || ctx.request_repaint_of(*window.lock().expect("lock"));
        self.panel.agents = match &self.session {
            Some(Session::Ssh(x)) => { let s = Arc::downgrade(&x.s); Some(Agents::start(rt, move || s.upgrade().map(|s| s.access()), wake)) }
            Some(Session::Rdp(s, ..)) if self.direct().is_ok() => s.desk.clone().map(|d| Agents::desktop(rt, d, crate::helpers::get, wake)),
            _ => None,
        };
    }

    /// The panel with the agents, and the questions that belong to it.
    fn agents(&mut self, ui: &mut Ui, look: &Look) {
        use crate::agents::Do;
        let (p, ctx) = (&mut self.panel, ui.ctx().clone());
        let (Some(a), Some(rt)) = (&p.agents, &p.rt) else { return };
        a.open(p.on);
        let there = a.caller();
        let server = if let Some(Session::Ssh(x)) = &self.session { Some(x.s.clone()) } else { None };
        // Each way to a server is good for one question.
        let to = || there.clone().map(Reach::Desktop).or_else(|| server.as_ref().map(|s| Reach::Server(s.access())));
        let mut wants = vec![];
        if p.on {
            let wide = ui.available_width();
            wants.extend(egui::Panel::right(ui.scope_id().with("agents")).frame(egui::Frame::new().fill(ui.visuals().panel_fill)).default_size(330.0).size_range(240.0..=(wide - 200.0).clamp(250.0, 560.0)).show(ui, |ui| {
                // Only OpenSSH has a private way for this, and only there the helper runs.
                if there.is_none() { egui::Panel::bottom(ui.scope_id().with("reach")).show(ui, |ui| p.reach.card(ui)); }
                crate::agents::ui(ui, a, look.agents, &p.reach.guests())
            }).inner);
        }
        if server.is_some() { p.reach.ui(&ctx, &self.server) }
        if p.asking && let Some(yes) = crate::agents::ask(&ctx, self.c.display_name()) { p.asking = false; if yes { a.meter(true) } }
        if let Some(s) = &mut p.start {
            let (open, what) = s.ui(&ctx, a);
            wants.extend(what);
            if !open { p.start = None }
        }
        let mut edit = None;
        if let Some(c) = &mut p.changes {
            let (open, file) = c.ui(&ctx, rt, &to);
            if !open { p.changes = None }
            edit = file;
        }
        if let Some(e) = p.started.lock().expect("lock").take() { self.out.push(Request::Say(true, format!("The agent did not start: {e}"))) }
        for w in wants {
            match w {
                Do::Admit(l) => p.reach.admit(l),
                Do::Dismiss(a) => p.reach.dismiss(&a),
                Do::Open { name, command } => self.out.push(Request::Run { name, command }),
                Do::There { program, folder } => if let Some(c) = &there {
                    let (c, said, ctx) = (c.clone(), p.started.clone(), ctx.clone());
                    rt.spawn(async move { if let Err(e) = work::start_there(c, program, &folder).await { *said.lock().expect("lock") = Some(format!("{e:#}")); ctx.request_repaint() } });
                },
                Do::Begin => a.begin(),
                Do::Look => if let Some(Session::Ssh(x)) = &mut self.session { x.terminal_on = true; x.open(&self.c, look); if let Some((_, v)) = &mut x.terminal { v.focus() } },
                Do::Ask => p.asking = true,
                Do::Start => p.start = Some(Start::new(match &self.session { Some(Session::Ssh(x)) => x.terminal.as_ref().and_then(|(t, v)| v.folder(&t.shell)), _ => None })),
                Do::Changes { name, folder } => if let Some(to) = to() { p.changes = Some(ChangesView::open(name, folder, rt, &ctx, to)) },
                Do::Tell(s) => self.out.push(Request::Tell(s)),
            }
        }
        if edit.is_some() && let Some(Session::Ssh(x)) = &mut self.session { x.terminal_on = true; x.open(&self.c, look); if let Some((_, v)) = &mut x.terminal { v.open = edit } }
    }

    /// The button for them in the bar.
    /// What agents did on this computer since this was called last.
    pub fn deeds(&mut self) -> Vec<rustgate_core::model::Deed> { self.panel.reach.fresh(&self.c.id, &self.server) }

    fn agents_button(&mut self, ui: &mut Ui, narrow: bool) {
        let able = match &self.session { Some(Session::Ssh(_)) => Ok(()), Some(Session::Rdp(..)) => self.direct(), _ => return };
        let n = self.panel.agents.as_ref().map_or(0, crate::agents::waiting) + usize::from(self.panel.reach.asks());
        let help = match able { Err(why) => why.into(), Ok(()) if n > 0 => format!("{} for you", theme::count(n, "agent waits", "agents wait")), Ok(()) => "Show or hide the AI agents here, such as Claude Code".into() };
        let r = ui.add_enabled_ui(able.is_ok(), |ui| theme::toggle(ui, self.panel.on && able.is_ok(), icon::ROBOT, if narrow { "" } else { "Agents" }, &help)).inner;
        if n > 0 { theme::badge(ui, r.rect, n) }
        if r.on_disabled_hover_text(help).clicked() {
            self.panel.on = !self.panel.on;
            self.watch(ui.ctx());
            if let Some((_, v)) = self.terminal() { v.focus() }
        }
    }

    /// Says when the next attempt is made. Returns whether there will be one.
    fn retrying(&mut self, ui: &mut Ui) -> bool {
        let Some(at) = self.retry else { return false };
        ui.label(format!("The connection was lost. Connecting again in {} s", at.saturating_duration_since(Instant::now()).as_secs() + 1));
        if ui.add(theme::primary("Now")).clicked() { self.retry = None; self.out.push(Request::Reconnect) }
        if ui.button("Stop").clicked() { self.retry = None }
        true
    }

    fn closed_ui(&mut self, ui: &mut Ui, why: Option<String>) {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.24);
            let reached = self.since.is_some();
            let (g, color, title) = if self.untrusted.is_some() { (icon::SHIELD_WARNING, theme::warn(ui), "Waiting for your approval") }
                else if why.is_none() { (icon::PLUGS, ui.visuals().weak_text_color(), "Session ended") }
                else if reached { (icon::PLUGS, theme::warn(ui), "The connection was lost") }
                else { (icon::WARNING_CIRCLE, theme::danger(ui), "Could not connect") };
            ui.label(RichText::new(g).size(44.0).color(color));
            ui.label(RichText::new(title).size(20.0).strong());
            ui.set_max_width(560.0);
            if let Some(m) = why { ui.add(egui::Label::new(sentence(&m)).wrap()); }
            let copy_again = !self.left_rdp.is_empty();
            if copy_again || !self.left.is_empty() { ui.weak(if copy_again { "Your download is not finished. Reconnect and copy the same files again, and it goes on where it stopped." } else { "Some transfers are not finished. They go on where they stopped once you reconnect." }); }
            ui.add_space(10.0);
            if self.retry.is_some() {
                // Centred, which a horizontal row is not by itself.
                ui.allocate_ui(egui::vec2(430.0, 30.0), |ui| ui.horizontal(|ui| self.retrying(ui)));
                return;
            }
            if ui.add(theme::primary("Reconnect").min_size(egui::vec2(180.0, 32.0))).clicked() { self.out.push(Request::Reconnect) }
            if ui.add(egui::Button::new("Edit connection").min_size(egui::vec2(180.0, 30.0))).clicked() { self.out.push(Request::Edit) }
            if ui.add(egui::Button::new("Close").min_size(egui::vec2(180.0, 30.0))).clicked() { self.out.push(Request::Close) }
        });
    }

    /// State and tools of the session, above it or floating in full screen.
    fn bar(&mut self, ui: &mut Ui, look: &Look, place: &Place) {
        let (wide, narrow) = (ui.available_width() > 780.0, ui.available_width() < 560.0);
        let color = self.color(ui);
        theme::dot(ui, color);
        if place.detached || place.full || place.split { ui.add(egui::Label::new(theme::name(self.c.display_name(), 14.0, Some(ui.visuals().strong_text_color()))).truncate()); }
        else { ui.label(match &self.state { State::Connecting(s) => s.as_str(), State::Connected => "Connected", State::Closed(_) if self.untrusted.is_some() => "Waiting for your approval", State::Closed(_) => "Disconnected" }); }
        if wide { ui.weak(self.c.address()); }
        if self.terminal().is_some_and(|(s, _)| s.terminal.lock().expect("lock").is_recording()) { theme::chip(ui, "Recording", theme::danger(ui)) }
        if let Some(t) = self.panel.reach.trust() { theme::chip(ui, if t == rustgate_core::model::Trust::Full { "Agents have full access to this computer" } else { "Agents can use this computer" }, if t >= rustgate_core::model::Trust::Auto { theme::danger(ui) } else { theme::warn(ui) }) }
        if !self.encrypted() { theme::chip(ui, "Not encrypted", theme::warn(ui)) }
        if let Some(Session::Ssh(x)) = &self.session { tunnels(ui, x) }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if place.split && theme::icon_button(ui, icon::X, "Take out of this view. The session stays open in its tab").clicked() { self.out.push(Request::Alone) }
            if narrow { self.more(ui, place) } else if self.is_open() { if theme::icon_button(ui, icon::PLUGS, "Disconnect").clicked() { self.disconnect() } }
            else if theme::icon_button(ui, icon::ARROW_CLOCKWISE, "Reconnect").clicked() { self.out.push(Request::Reconnect) }
            if place.full && theme::icon_button(ui, icon::MINUS, "Minimise").clicked() { ui.ctx().send_viewport_cmd(egui::ViewportCommand::Minimized(true)) }
            let (g, t) = if place.full { (icon::CORNERS_IN, "Leave full screen (Ctrl+Alt+Enter)") } else { (icon::CORNERS_OUT, "Full screen (Ctrl+Alt+Enter)") };
            if !narrow && theme::icon_button(ui, g, t).clicked() { self.out.push(Request::FullScreen(!place.full)) }
            let (g, t) = if place.detached { (icon::ARROW_SQUARE_IN, "Put back into the main window") } else { (icon::ARROW_SQUARE_OUT, "Open in its own window") };
            if !narrow && theme::icon_button(ui, g, t).clicked() { self.out.push(if place.detached { Request::Attach } else { Request::Detach }) }
            if !matches!(self.state, State::Connected) { return }
            ui.separator();
            if self.terminal().is_some() && theme::icon_button(ui, icon::MAGNIFYING_GLASS, "Find in the terminal (Ctrl+Shift+F)").clicked() && let Some((_, v)) = self.terminal() { v.search() }
            if self.terminal().is_some() && !narrow {
                let files = matches!(self.session, Some(Session::Ssh(..)));
                ui.menu_button(RichText::new(format!("{}  Edit", icon::PENCIL_SIMPLE)), |ui| {
                    ui.set_width(270.0);
                    if item(ui, icon::TERMINAL_WINDOW, "What I am typing   (Ctrl+Shift+E)") { self.compose() }
                    if files && item(ui, icon::FILE_TEXT, "A file on this server…") { self.edit_file() }
                }).response.on_hover_text("Edit a command before it is sent, or a file, in a text editor");
            }
            self.send_menu(ui, look, narrow);
            self.tools_menu(ui, look, narrow);
            self.display_menu(ui, look, place, narrow);
            self.agents_button(ui, narrow);
            match &mut self.session {
                Some(Session::Router(..)) => if ui.button(format!("{}  WinBox", icon::ARROW_SQUARE_OUT)).on_hover_text("Open this router in WinBox").clicked() { self.out.push(Request::Winbox) },
                Some(Session::Ssh(x)) => {
                    let ftp = self.c.protocol == Protocol::Sftp;
                    let (on, g, t, help) = if ftp { (x.terminal_on, icon::TERMINAL_WINDOW, "Terminal", "Show or hide a terminal on this server") } else { (x.files_on, icon::FOLDERS, "Files", "Show or hide the files of this server (SFTP)") };
                    if theme::toggle(ui, on, g, if narrow { "" } else { t }, help).clicked() {
                        if ftp { x.terminal_on = !on } else { x.files_on = !on }
                        x.editing = false;
                        x.open(&self.c, look);
                        if let Some((_, v)) = &mut x.terminal { v.focus() }
                    }
                }
                _ => {}
            }
        });
    }

    /// What does not fit into a narrow bar.
    fn more(&mut self, ui: &mut Ui, place: &Place) {
        ui.menu_button(RichText::new(icon::DOTS_THREE_VERTICAL).size(17.0), |ui| {
            ui.set_width(230.0);
            if item(ui, icon::CORNERS_OUT, if place.full { "Leave full screen" } else { "Full screen" }) { self.out.push(Request::FullScreen(!place.full)) }
            if item(ui, icon::ARROW_SQUARE_OUT, if place.detached { "Put back into the main window" } else { "Open in its own window" }) { self.out.push(if place.detached { Request::Attach } else { Request::Detach }) }
            if item(ui, icon::COPY_SIMPLE, "Duplicate") { self.out.push(Request::Duplicate) }
            ui.separator();
            if self.is_open() { if item(ui, icon::PLUGS, "Disconnect") { self.disconnect() } } else if item(ui, icon::ARROW_CLOCKWISE, "Reconnect") { self.out.push(Request::Reconnect) }
        });
    }

    fn send_menu(&mut self, ui: &mut Ui, look: &Look, narrow: bool) {
        let text = match &self.session { Some(Session::Rdp(..) | Session::Vnc(..)) => true, _ => self.terminal().is_some() };
        if !text { return }
        let mut send = None;
        ui.menu_button(if narrow { RichText::new(icon::PAPER_PLANE_TILT).size(17.0) } else { RichText::new(format!("{}  Send", icon::PAPER_PLANE_TILT)) }, |ui| {
            ui.set_width(230.0);
            let (user, password) = self.entered.clone().unwrap_or_else(|| (self.c.username.clone(), self.c.password.clone()));
            ui.add_enabled_ui(!user.is_empty(), |ui| if item(ui, icon::USER, "User name") { send = Some((Secret::new(user), false)) });
            ui.add_enabled_ui(!password.is_empty(), |ui| if item(ui, icon::KEY, "Password") { send = Some((password, false)) });
            if let Some(Session::Rdp(s, ..)) = &mut self.session {
                ui.separator();
                for (label, codes) in COMBOS {
                    if item(ui, icon::KEYBOARD, label) { combo(s, codes) }
                }
            }
            if let Some(Session::Vnc(s, _)) = &self.session {
                ui.separator();
                if item(ui, icon::KEYBOARD, "Ctrl+Alt+Del") {
                    let keys = [0xFFE3, 0xFFE9, 0xFFFF];
                    for k in keys { s.key(k, true) }
                    for k in keys.iter().rev() { s.key(*k, false) }
                }
            }
            ui.separator();
            if look.snippets.is_empty() { ui.weak("Save commands you use often under Settings, Snippets."); }
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| for s in &look.snippets { if item(ui, icon::LIGHTNING, if s.name.is_empty() { &s.text } else { &s.name }) { send = Some((Secret::new(s.text.clone()), s.enter)) } });
        });
        if let Some((t, enter)) = send { self.type_text(t.expose(), enter) }
    }

    /// Types a text on the server.
    fn type_text(&mut self, t: &str, enter: bool) {
        match &mut self.session {
            Some(Session::Rdp(s, ..)) => {
                s.input(t.chars().flat_map(|c| [RdpOperation::UnicodeKeyPressed(c), RdpOperation::UnicodeKeyReleased(c)]));
                if enter { s.input([RdpOperation::KeyPressed(Scancode::from_u16(0x1C)), RdpOperation::KeyReleased(Scancode::from_u16(0x1C))]) }
            }
            Some(Session::Vnc(s, _)) => for k in t.chars().map(keys::char_keysym).chain(enter.then_some(0xFF0D)) { s.key(k, true); s.key(k, false) },
            _ => if let Some((s, v)) = self.terminal() { s.send(format!("{}{}", t.replace("\r\n", "\r").replace('\n', "\r"), if enter { "\r" } else { "" })); v.focus() },
        }
    }

    fn floating_bar(&mut self, ui: &mut Ui, look: &Look, place: &Place) {
        let screen = ui.max_rect();
        let at_edge = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| p.y <= screen.top() + 3.0 && screen.expand(1.0).contains(p));
        if at_edge { self.bar_until = self.bar_until.max(Instant::now() + Duration::from_millis(900)) }
        if !self.pinned && !egui::Popup::is_any_open(ui.ctx()) {
            let Some(left) = self.bar_until.checked_duration_since(Instant::now()) else { return };
            ui.ctx().request_repaint_after(left);
        }
        let width = (screen.width() - 40.0).min(860.0);
        let r = egui::Area::new(ui.scope_id().with("floating")).order(egui::Order::Foreground).fixed_pos(egui::pos2(screen.center().x - width / 2.0, screen.top())).show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).corner_radius(egui::CornerRadius { nw: 0, ne: 0, sw: 12, se: 12 }).inner_margin(egui::Margin::symmetric(12, 7)).show(ui, |ui| {
                ui.set_width(width - 26.0);
                ui.horizontal(|ui| {
                    let (g, t) = if self.pinned { (icon::PUSH_PIN_SLASH, "Hide this bar when it is not used") } else { (icon::PUSH_PIN, "Keep this bar visible") };
                    if theme::icon_button(ui, g, t).clicked() { self.pinned = !self.pinned }
                    if place.others.len() > 1 { ui.menu_button(icon::CARET_DOWN, |ui| {
                        ui.set_width(260.0);
                        for (id, name, p) in &place.others { if item(ui, theme::protocol_icon(*p), name) { self.out.push(Request::Switch(*id)) } }
                    }).response.on_hover_text("Go to another tab"); }
                    self.bar(ui, look, place);
                });
            });
        });
        if r.response.contains_pointer() { self.bar_until = Instant::now() + Duration::from_millis(900) }
    }

    fn form_ui(&mut self, ui: &mut Ui) {
        let Some((user, password)) = &mut self.form else { return };
        let mut go = false;
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.22);
            ui.set_max_width(320.0);
            ui.label(RichText::new(theme::protocol_icon(self.c.protocol)).size(40.0).color(theme::protocol(ui, self.c.protocol)));
            ui.heading(format!("Sign in to {}", self.c.display_name()));
            ui.weak("Used for this tab only and not saved.");
            ui.add_space(6.0);
            let field = |ui: &mut Ui, e: egui::TextEdit<'_>, hint: &'static str| {
                let r = ui.add(e.hint_text(hint).desired_width(300.0).margin(egui::vec2(10.0, 7.0)));
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, hint));
                r
            };
            let u = field(ui, egui::TextEdit::singleline(user), "User name");
            let p = field(ui, egui::TextEdit::singleline(password.expose_mut()).password(true), "Password");
            if ui.memory(|m| m.focused().is_none()) && !p.lost_focus() { if user.is_empty() { u.request_focus() } else { p.request_focus() } }
            go = p.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.add_space(4.0);
            go |= ui.add(theme::primary("Connect").min_size(egui::vec2(320.0, 34.0))).clicked();
            go &= !user.is_empty() || self.c.protocol == Protocol::Ftp;
        });
        if go { self.entered = self.form.take(); self.out.push(Request::Reconnect) }
    }

    fn prompt_ui(&mut self, ctx: &egui::Context) {
        let Some((p, answers)) = &mut self.prompt else { return };
        let (mut send, mut cancel) = (false, false);
        let modal = theme::modal(ctx, "prompt").show(ctx, |ui| {
            ui.set_width(340.0);
            ui.heading(&p.title);
            ui.weak(format!("Asked by {}", self.c.host));
            if !p.instructions.is_empty() { ui.label(&p.instructions); }
            for ((label, echo), a) in p.fields.iter().zip(answers.iter_mut()) {
                let l = ui.label(label);
                let r = ui.add(egui::TextEdit::singleline(a).password(!echo).desired_width(f32::INFINITY)).labelled_by(l.id);
                if ui.memory(|m| m.focused().is_none()) && !r.lost_focus() { r.request_focus() }
                send |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            }
            ui.horizontal(|ui| {
                send |= ui.add(theme::primary("Continue")).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        cancel |= modal.should_close();
        if (send || cancel) && let Some((p, answers)) = self.prompt.take() && send {
            let _ = p.reply.send(answers);
        }
    }
}

impl Ssh {
    /// Sends the pictures that were pasted, and types where they are once they have arrived.
    fn pictures(&mut self, ctx: &egui::Context) -> Vec<Request> {
        let Some((t, v)) = &mut self.terminal else { return vec![] };
        let mut out = vec![];
        if let Some(p) = v.picture.take_sent() {
            let (access, to, ctx) = (self.s.access(), self.pictures.clone(), ctx.clone());
            self.rt.spawn(async move {
                let work = async { rustgate_proto::work::save_picture(access, &tokio::task::spawn_blocking(move || crate::picture::png(&p)).await??).await };
                let r = work.await.map_err(|e: anyhow::Error| format!("{e:#}"));
                to.lock().expect("lock").push(r);
                ctx.request_repaint();
            });
            out.push(Request::Say(false, "Sending the picture".into()));
        }
        for r in self.pictures.lock().expect("lock").drain(..) {
            match r { Ok(path) => v.insert_path(&t.shell, &path), Err(e) => out.push(Request::Say(true, format!("The picture was not sent: {e}"))) }
        }
        out
    }

    /// Starts whatever is switched on and not running yet.
    fn open(&mut self, c: &Connection, look: &Look) {
        if self.terminal_on && self.terminal.is_none() { self.terminal = Some((self.s.shell(SIZE), TermView::new())) }
        if (self.files_on || self.editing) && self.files.is_none() { self.files = Some(Box::new(Explorer::new(self.s.files(options(&look.files)), c, look.files.clone(), c.protocol == Protocol::Sftp))) }
    }

    fn ui(&mut self, ui: &mut Ui, tab: u64, c: &Connection, look: &Look) {
        let size = ui.available_size();
        let ssh = c.protocol == Protocol::Ssh;
        // A file from the terminal, with the folder of its prompt to start from.
        if let Some((t, v)) = &mut self.terminal {
            v.files = true;
            if let Some(path) = v.open.take() {
                let here = v.folder(&t.shell);
                self.editing |= !self.files_on && self.files.is_none();
                self.open(c, look);
                if let Some(f) = &mut self.files { f.edit_file(path, here) }
            }
        }
        if !self.files_on && let Some(f) = &mut self.files {
            f.editors(ui.ctx(), tab);
            if self.editing && !f.is_editing() && f.copying() == 0 {
                (self.files, self.editing) = (None, false);
                if let Some((_, v)) = &mut self.terminal { v.focus() }
                ui.ctx().request_repaint();
            }
        }
        if self.files_on && let Some(f) = &mut self.files {
            if !self.terminal_on { return f.ui(ui, tab, &c.host, &look.files) }
            if ssh {
                egui::Panel::right(ui.scope_id().with("files")).frame(egui::Frame::new().fill(ui.visuals().panel_fill)).default_size(size.x * 0.44).size_range(260.0..=(size.x - 200.0).max(270.0)).show(ui, |ui| f.ui(ui, tab, &c.host, &look.files));
            }
        }
        if !ssh {
            egui::Panel::bottom(ui.scope_id().with("shell")).frame(egui::Frame::NONE).resizable(true).default_size(size.y * 0.38).size_range(90.0..=(size.y - 160.0).max(100.0)).show(ui, |ui| self.console(ui, c, look));
            if let Some(f) = &mut self.files { f.ui(ui, tab, &c.host, &look.files) }
            return;
        }
        self.console(ui, c, look);
    }

    fn console(&mut self, ui: &mut Ui, c: &Connection, look: &Look) {
        let Some((t, v)) = &mut self.terminal else { return };
        let mut again = false;
        if t.is_closed() && !self.s.is_closed() {
            egui::Panel::bottom(ui.scope_id().with("ended")).show(ui, |ui| ui.horizontal(|ui| {
                ui.label("The terminal has ended.");
                again = ui.add(theme::primary("Open again")).clicked();
            }));
        }
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| { let (o, size) = terminal_look(c, look); v.ui(ui, &t.shell, &o, size) });
        if again { self.terminal = Some((self.s.shell(SIZE), TermView::new())) }
    }
}

/// The settings for terminals with what this connection does differently.
fn terminal_look(c: &Connection, look: &Look) -> (TerminalSettings, f32) {
    let mut o = look.terminal.clone();
    if !c.terminal.font.is_empty() { o.font.clone_from(&c.terminal.font) }
    if !c.terminal.scheme.is_empty() { o.scheme.clone_from(&c.terminal.scheme) }
    (o, if c.terminal.font_size > 0 { c.terminal.font_size.clamp(6, 72) as f32 } else { look.font })
}

/// Presses keys together and lets them go again.
fn combo(s: &mut RdpSession, keys: &[u16]) {
    s.input(keys.iter().map(|c| RdpOperation::KeyPressed(Scancode::from_u16(*c))));
    s.input(keys.iter().rev().map(|c| RdpOperation::KeyReleased(Scancode::from_u16(*c))));
}

fn tunnels(ui: &mut Ui, x: &Ssh) {
    let list = x.s.tunnels.lock().expect("lock");
    if list.is_empty() { return }
    let bad = list.iter().any(|t| t.state.is_err());
    let color = if bad { theme::danger(ui) } else { theme::ok(ui) };
    ui.menu_button(RichText::new(format!("{}  {}", icon::PATH, theme::count(list.len(), "tunnel", "tunnels"))).color(color), |ui| {
        ui.set_width(380.0);
        for t in list.iter() {
            ui.horizontal(|ui| {
                theme::dot(ui, if t.state.is_ok() { theme::ok(ui) } else { theme::danger(ui) });
                ui.label(t.forward.describe());
            });
            match &t.state { Ok(0) => ui.weak("Ready"), Ok(n) => ui.weak(format!("{n} in use")), Err(e) => ui.colored_label(theme::danger(ui), e) };
        }
    });
}

/// Error texts are written to be combined; on their own they start with a capital.
fn sentence(m: &str) -> String {
    let mut c = m.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

const COMBOS: &[(&str, &[u16])] = &[
    ("Ctrl+Alt+Del", &[0x1D, 0x38, 0xE053]),
    ("Windows key", &[0xE05B]),
    ("Alt+Tab", &[0x38, 0x0F]),
    ("Alt+F4", &[0x38, 0x3E]),
    ("Ctrl+Esc", &[0x1D, 0x01]),
    ("Ctrl+Shift+Esc", &[0x1D, 0x2A, 0x01]),
    ("Win+R", &[0xE05B, 0x13]),
    ("Win+L", &[0xE05B, 0x26]),
    ("Win+Shift+S", &[0xE05B, 0x2A, 0x1F]),
    ("Print Screen", &[0xE037]),
];

/// Asks whether to trust a server. Returns the decision once made.
pub fn trust_dialog(ctx: &egui::Context, c: &Connection, i: &Identity) -> Option<bool> {
    let mut decision = None;
    let modal = theme::modal(ctx, "trust").show(ctx, |ui| {
        ui.set_width(540.0);
        if let Some(old) = &i.previous {
            ui.heading(RichText::new("The server's identity has changed").color(theme::danger(ui)));
            ui.label("Someone may be intercepting this connection, or the server was reinstalled. Do not continue unless you know why it changed.");
            ui.add_space(4.0);
            ui.weak("Approved before");
            ui.monospace(old);
        } else {
            ui.heading("Is this the right server?");
            ui.label("This is the first connection to this server. Compare the fingerprint with one from its administrator. Your password has not been sent.");
        }
        ui.add_space(4.0);
        ui.weak(format!("{} ({})", c.display_name(), i.key));
        if !i.detail.is_empty() { ui.weak(sentence(&i.detail)); }
        ui.monospace(&i.fingerprint);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            // For a changed identity the safe choice is the prominent one.
            if i.previous.is_some() {
                if ui.add(theme::primary("Disconnect")).clicked() { decision = Some(false) }
                if ui.button("Trust the new identity").clicked() { decision = Some(true) }
            } else {
                if ui.add(theme::primary("Trust and connect")).clicked() { decision = Some(true) }
                if ui.button("Cancel").clicked() { decision = Some(false) }
            }
        });
    });
    if modal.should_close() { decision = Some(false) }
    decision
}

