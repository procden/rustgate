use std::{collections::BTreeSet, path::PathBuf, sync::{Arc, Mutex, MutexGuard}, time::{Duration, Instant}};

use egui::{Key, KeyboardShortcut, Modifiers, RichText, TextEdit, Ui, ViewportCommand, ViewportId};
use rustgate_core::{Connection, Protocol, Secret, model::{Database, Deleted, Folder, Login, LoginFrom, OpenIn, Theme, Visit, clean_folder, in_folder, new_id}, transfer, vault::{MIN_PASSWORD_CHARS, Vault}};
use rustgate_proto::agents::Agent;
use tokio::runtime::Runtime;

use crate::{
    clipboard::Clipboard, editor::{self, Bulk, Editor, Known, LoginEditor, Outcome}, home::Home, launch, notify::{Notice, Notifier}, palette::{Chosen, Command, Palette}, session::{Look, Place, Request, State, Tab}, settings::{Out, Page, SettingsPage},
    sidebar::{Action, Sidebar, item}, split::{self, MOST, Shape, Side, Split}, theme::{self, icon}, toast::Toasts, tools::{Checks, Tools}, transfers::{Order, Send, Side as End, Target, Transfers}, update::Updates, window::{Shared, Window},
};

/// An open connection, in a tab of the main window or in a window of its own.
struct Slot { id: u64, tab: Arc<Mutex<Tab>>, window: Option<Window> }

impl Slot { fn tab(&self) -> MutexGuard<'_, Tab> { self.tab.lock().expect("lock") } }

/// What Undo brings back.
struct Before { connections: Vec<Connection>, logins: Vec<Login>, folders: std::collections::BTreeMap<String, Folder>, trash: Vec<Deleted> }

impl Before { fn of(db: &Database) -> Self { Self { connections: db.connections.clone(), logins: db.logins.clone(), folders: db.folders.clone(), trash: db.trash.clone() } } }

enum FolderTask { New(String), Rename(String), Move(Vec<String>) }

/// Something to confirm before it interrupts sessions.
enum Ask { Close(Vec<u64>), Quit }

pub struct App {
    rt: Runtime,
    path: PathBuf,
    vault: Option<Vault>,
    password: Secret,
    repeat: Secret,
    error: Option<String>,
    slots: Vec<Slot>,
    /// The tab on screen; `None` shows the home page.
    active: Option<u64>,
    /// Tabs shown side by side while one of them is active.
    splits: Vec<Split>,
    /// Where they were drawn last.
    panes: Vec<(u64, egui::Rect)>,
    /// The tab that had the keyboard last.
    fronted: Option<u64>,
    /// The main window shows only the active tab, on the whole screen.
    full: bool,
    shared: Arc<Mutex<Shared>>,
    sidebar: Sidebar,
    hide_sidebar: bool,
    home: Home,
    settings: Option<Box<SettingsPage>>,
    palette: Option<Palette>,
    tools: Tools,
    checks: Checks,
    editor: Option<Editor>,
    bulk: Option<Bulk>,
    login: Option<LoginEditor>,
    /// Connections to delete, and the folder to delete with them.
    remove: Option<(Vec<String>, Option<String>)>,
    /// What to do with a folder, and the name typed so far.
    folder: Option<(FolderTask, String)>,
    ask: Option<Ask>,
    quit: bool,
    /// Visits that ended while the vault was locked.
    visits: Vec<Visit>,
    /// What AI agents did on this computer.
    deeds: Vec<rustgate_core::model::Deed>,
    reopened: bool,
    toasts: Toasts,
    transfers: Transfers,
    /// Asks where files of a session should go.
    send: Option<Send>,
    undo: Option<Before>,
    clipboard: Clipboard,
    updates: Updates,
    notifier: Option<Notifier>,
    /// How many frames there were when input was last looked for.
    passes: u64,
}

const fn ctrl_shift(k: Key) -> KeyboardShortcut { KeyboardShortcut::new(Modifiers::CTRL.plus(Modifiers::SHIFT), k) }

pub const MOVE: KeyboardShortcut = ctrl_shift(Key::D);

impl App {
    pub fn new(path: PathBuf) -> std::io::Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        Ok(Self {
            updates: Updates::new(&path), rt, path, vault: None, password: Secret::default(), repeat: Secret::default(), error: None, slots: vec![], active: None, splits: vec![], panes: vec![], fronted: None, full: false, shared: Arc::default(),
            sidebar: Sidebar::default(), hide_sidebar: false, home: Home::default(), settings: None, palette: None, tools: Tools::default(), checks: Checks::default(),
            editor: None, bulk: None, login: None, remove: None, folder: None, ask: None, quit: false, visits: vec![], deeds: vec![], reopened: false, toasts: Toasts::default(), transfers: Transfers::default(), send: None, undo: None, clipboard: Clipboard::default(), notifier: None, passes: 0,
        })
    }

    fn look(&self) -> Look { self.shared.lock().expect("lock").look.clone() }

    fn slot(&self, id: u64) -> Option<&Slot> { self.slots.iter().find(|s| s.id == id) }

    /// The tab on screen in the main window.
    fn shown(&self) -> Option<&Slot> { self.active.and_then(|id| self.slot(id)).filter(|s| s.window.is_none()) }

    /// The tabs that share the main window with this one, itself included.
    fn group(&self, id: u64) -> Vec<u64> { self.splits.iter().find(|s| s.has(id)).map_or(vec![id], Split::tabs) }

    /// Takes a tab out of those it is shown beside.
    fn alone(&mut self, id: u64) {
        for s in &mut self.splits { if s.has(id) { s.remove(id) } }
        self.splits.retain(|s| s.tabs().len() > 1);
    }

    /// Shows a tab next to another one.
    fn beside(&mut self, id: u64, other: u64, side: Side) {
        if id == other || self.slot(id).is_none_or(|s| s.window.is_some()) { return }
        if !self.group(other).contains(&id) && self.group(other).len() >= MOST { return self.toasts.error(format!("Up to {MOST} sessions fit side by side")) }
        self.alone(id);
        if !self.splits.iter().any(|s| s.has(other)) { self.splits.push(Split::new(&[other], Shape::Columns)) }
        if let Some(s) = self.splits.iter_mut().find(|s| s.has(other)) { s.insert(id, other, side) }
        (self.active, self.settings) = (Some(id), None);
    }

    /// Arranges the tabs on screen. If there is only one, others join it.
    fn arrange(&mut self, shape: Shape) {
        let Some(active) = self.shown().map(|s| s.id) else { return };
        let mut tabs = self.group(active);
        if tabs.len() < 2 {
            let free: Vec<u64> = self.slots.iter().filter(|s| s.window.is_none() && (s.id == active || self.group(s.id).len() < 2)).map(|s| s.id).collect();
            let at = free.iter().position(|t| *t == active).unwrap_or(0);
            let n = if shape == Shape::Grid { 4 } else { 2 };
            tabs = free.iter().cycle().skip(at).take(n.min(free.len())).copied().collect();
        }
        if tabs.len() < 2 { return self.toasts.info("Open another connection first, then show both side by side") }
        self.splits.retain(|s| !s.has(active));
        self.splits.push(Split::new(&tabs, shape));
    }

    /// `run` is the name of the new tab and what is typed there first. The saved connection keeps its own.
    fn duplicate(&mut self, ctx: &egui::Context, id: u64, run: Option<(String, String)>) -> Option<u64> {
        let c = self.slot(id)?.tab().c.clone();
        let c = self.find(&c.id).unwrap_or(c);
        let mut tab = self.slot(id)?.tab().duplicate(c);
        tab.run = run;
        let new = tab.id;
        let at = self.slots.iter().position(|s| s.id == id).map_or(self.slots.len(), |i| i + 1);
        self.slots.insert(at, Slot { id: new, tab: Arc::new(Mutex::new(tab)), window: None });
        (self.active, self.settings) = (Some(new), None);
        self.connect(ctx, new);
        self.note_open();
        Some(new)
    }

    fn find(&self, id: &str) -> Option<Connection> { self.vault.as_ref()?.db.find(id).cloned() }

    /// The connection with the login it uses, for showing and copying.
    fn full(&self, id: &str) -> Option<Connection> { let db = &self.vault.as_ref()?.db; db.find(id).map(|c| db.with_login(c)) }

    fn save(&mut self) {
        if let Some(Err(e)) = self.vault.as_ref().map(Vault::save) { self.toasts.error(format!("Changes were not saved: {e}")) }
    }

    /// Changes the vault. With `undo`, says so and offers to take it back.
    fn change(&mut self, undo: Option<String>, f: impl FnOnce(&mut Database)) {
        let Some(v) = &mut self.vault else { return };
        let before = undo.is_some().then(|| Before::of(&v.db));
        f(&mut v.db);
        self.undo = before;
        match undo { Some(text) => self.toasts.undoable(text), None => self.toasts.no_undo() }
        self.save();
    }

    fn lock(&mut self, ctx: &egui::Context) {
        // Sessions stay connected; their stored passwords are dropped and read again from the vault to reconnect.
        for s in &self.slots { s.tab().forget_secrets() }
        if self.full { self.set_full(ctx, false) }
        (self.vault, self.settings, self.palette, self.editor, self.bulk) = (None, None, None, None, None);
        (self.login, self.remove, self.folder, self.undo, self.error) = (None, None, None, None, None);
        (self.password, self.repeat, self.send) = Default::default();
        self.sidebar.clear();
        (self.home, self.tools, self.checks) = Default::default();
        self.toasts.clear();
        self.clipboard.clear();
    }

    /// What goes on whether or not there is anything to see, such as locking, messages, and forgetting copied passwords.
    fn work(&mut self, ctx: &egui::Context) {
        self.clipboard.tick(ctx);
        self.follow_settings(ctx);
        self.sessions(ctx);
        self.transfers.tick(&mut self.toasts);
        if ctx.input(|i| i.viewport().close_requested()) && !self.quit && self.shared.lock().expect("lock").look.confirm && self.busy(&self.slots.iter().map(|s| s.id).collect::<Vec<_>>()) > 0 {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            // Nobody sees a question in a window that is minimised.
            if ctx.input(|i| i.viewport().minimized == Some(true)) { Self::raise(ctx, ViewportId::ROOT) }
            self.ask = Some(Ask::Quit);
        }
    }

    fn frame(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if self.vault.is_none() {
            self.unlock_ui(ui);
        } else {
            self.shortcuts(&ctx);
            self.dropped(&ctx);
            if self.settings.is_some() { self.settings_ui(ui) } else { self.main_ui(ui) }
            self.dialogs(&ctx);
            self.update_ui(&ctx);
        }
        self.ask_ui(&ctx);
        if self.toasts.ui(&ctx) && let Some(b) = self.undo.take() {
            if let Some(v) = &mut self.vault { (v.db.connections, v.db.logins, v.db.folders, v.db.trash) = (b.connections, b.logins, b.folders, b.trash) }
            // It may have another path again.
            self.sidebar.folder = None;
            self.save();
            self.toasts.info("Undone");
        }
        for s in &self.slots { if let Some(w) = &s.window { w.show(&ctx, s.id, &s.tab, &self.shared) } }
    }

    /// Applies the settings of the vault, and hands windows what they need of them.
    fn follow_settings(&mut self, ctx: &egui::Context) {
        let typed = crate::winkeys::typed();
        let mut shared = self.shared.lock().expect("lock");
        // Input that comes after too long a time must not keep the vault open.
        let idle = shared.last_input.elapsed();
        // While the window is hidden, the input of its last frame stays there and must not count again.
        let new = std::mem::replace(&mut self.passes, ctx.cumulative_pass_nr()) != ctx.cumulative_pass_nr();
        if typed || new && ctx.input(|i| !i.events.is_empty()) { shared.last_input = Instant::now() }
        let mut look = shared.look.clone();
        look.locked = self.vault.is_none();
        let mut lock = false;
        if let Some(v) = &self.vault {
            let s = &v.db.settings;
            look.agents = s.agents;
            (look.terminal, look.font, look.files, look.snippets, look.reconnect, look.confirm) = (s.terminal.clone(), s.terminal_font_size as f32, s.files.clone(), s.snippets.clone(), s.reconnect, s.confirm_close);
            ctx.set_theme(match s.theme { Theme::System => egui::ThemePreference::System, Theme::Dark => egui::ThemePreference::Dark, Theme::Light => egui::ThemePreference::Light });
            if !ctx.egui_is_using_pointer() { ctx.set_zoom_factor(s.zoom.clamp(50, 200) as f32 / 100.0) }
            theme::COMPACT.store(s.compact, std::sync::atomic::Ordering::Relaxed);
            if s.auto_lock_minutes > 0 {
                match Duration::from_secs(60 * u64::from(s.auto_lock_minutes)).checked_sub(idle) { Some(left) => ctx.request_repaint_after(left), None => lock = true }
            }
            lock |= s.lock_on_minimize && ctx.input(|i| i.viewport().minimized == Some(true));
        }
        if lock { look.locked = true }
        if look != shared.look {
            shared.look = look;
            for s in &self.slots { if let Some(w) = &s.window { ctx.request_repaint_of(w.id) } }
        }
        drop(shared);
        if lock { self.lock(ctx) }
    }

    /// Lets every tab handle what arrived, and does what they ask for.
    fn sessions(&mut self, ctx: &egui::Context) {
        let look = self.look();
        let visible = self.settings.is_none().then_some(self.active).flatten();
        let mut asked: Vec<(u64, Request)> = vec![];
        for s in &self.slots {
            let mut t = s.tab();
            // Windows do this themselves, whether or not the main window is awake. But while they are hidden they do nothing at all.
            let hidden = s.window.as_ref().is_some_and(|w| ctx.input(|i| i.raw.viewports.get(&w.id).is_some_and(|v| v.visible() == Some(false))));
            if hidden { ctx.request_repaint_after(Duration::from_secs(1)) }
            if s.window.is_none() || hidden { t.poll(ctx, visible == Some(s.id), &look) }
            asked.extend(t.out.drain(..).map(|r| (s.id, r)));
        }
        // Whatever is in front of the user needs no mark.
        if !look.locked && let Some(v) = visible && ctx.input(|i| i.viewport().focused == Some(true)) {
            for id in self.group(v) { if let Some(s) = self.slot(id) && s.window.is_none() { s.tab().looked() } }
        }
        for (id, r) in asked { self.answer(ctx, id, r) }
        if let Some(e) = self.notifier.as_ref().and_then(Notifier::problem) { self.toasts.error(format!("The desktop did not show the notification: {e}")) }
        if let Some(id) = self.notifier.as_ref().and_then(Notifier::clicked) { self.lead_to(ctx, id) }
    }

    fn notify(&mut self, ctx: &egui::Context, n: Notice) {
        let (rt, ctx) = (self.rt.handle(), ctx.clone());
        self.notifier.get_or_insert_with(|| Notifier::new(rt, move || ctx.request_repaint_of(ViewportId::ROOT))).show(n);
    }

    /// Tells that an agent waits for the user or has finished.
    fn news(&mut self, ctx: &egui::Context, id: u64, a: &Agent) {
        let look = self.look();
        let waits = a.state == rustgate_proto::agents::State::Waiting;
        if !(if waits { look.agents.waiting } else { look.agents.done }) { return }
        let Some(s) = self.slot(id) else { return };
        let window = s.window.as_ref().map_or(ViewportId::ROOT, |w| w.id);
        let (server, terminal) = { let t = s.tab(); (t.c.display_name().to_owned(), t.shows_terminal()) };
        let front = ctx.input(|i| i.raw.viewports.iter().find(|(_, v)| v.focused == Some(true)).map(|(id, _)| *id));
        let does = if waits { "needs you" } else { "has finished" };
        if front.is_none() {
            // What agents work on is nobody's business while RustGate is locked.
            let (title, text) = if look.locked { (format!("An AI agent {does}"), String::new()) } else { (format!("{} {does}", a.name), format!("{} on {server}", a.kind.name())) };
            self.notify(ctx, Notice { title, text, key: format!("{id} {}", a.key()), tab: id });
            ctx.send_viewport_cmd_to(window, ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        } else if !look.locked {
            // Nobody has to be told what happens in front of them.
            let seen = front == Some(window) && terminal && a.place == rustgate_proto::agents::Place::Here && (window != ViewportId::ROOT || self.settings.is_none() && self.active.is_some_and(|t| self.group(t).contains(&id)));
            if !seen { self.toasts.info(format!("{} on {server} {does}", a.name)) }
        }
    }

    /// Tells that an agent asks to change something on this computer, if the question is not on screen.
    fn asked(&mut self, ctx: &egui::Context, id: u64) {
        let look = self.look();
        let Some(s) = self.slot(id) else { return };
        let window = s.window.as_ref().map_or(ViewportId::ROOT, |w| w.id);
        let server = s.tab().server.clone();
        let front = ctx.input(|i| i.raw.viewports.values().any(|v| v.focused == Some(true)));
        if !front {
            if look.agents.waiting { self.notify(ctx, Notice { title: "An AI agent asks you something".into(), text: format!("From {server}"), key: format!("{id} asks"), tab: id }) }
            ctx.send_viewport_cmd_to(window, ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        } else if self.settings.is_none() && self.active.is_some_and(|t| self.group(t).iter().filter_map(|t| self.slot(*t)).any(|x| x.id != id && x.tab().c.id == s.tab().c.id)) {
            // Another tab of the same server shows it.
        } else if window == ViewportId::ROOT && (self.settings.is_some() || self.active.is_none_or(|t| !self.group(t).contains(&id))) {
            self.toasts.info(format!("An AI agent on {server} asks for something on this computer. The question is in its tab"));
        }
    }

    /// Goes to the agents of a session after a click on a message about them.
    fn lead_to(&mut self, ctx: &egui::Context, id: u64) {
        let window = self.slot(id).and_then(|s| { s.tab().show_agents(); s.window.as_ref().map(|w| w.id) });
        Self::raise(ctx, window.unwrap_or(ViewportId::ROOT));
        if window.is_none() && self.slot(id).is_some() { (self.active, self.settings) = (Some(id), None) }
    }

    fn answer(&mut self, ctx: &egui::Context, id: u64, r: Request) {
        let Some(i) = self.slots.iter().position(|s| s.id == id) else { return };
        match r {
            Request::Reconnect => self.connect(ctx, id),
            Request::Close => self.close(ctx, &[id]),
            Request::Trust(identity) => {
                if let Some(v) = &mut self.vault { v.db.trust.pin(identity.key, identity.fingerprint) }
                self.save();
                self.connect(ctx, id);
            }
            Request::Winbox => { let c = self.slots[i].tab().c.clone(); self.winbox(&c) }
            Request::Detach => self.detach(ctx, id, None, false),
            Request::Attach => self.attach(ctx, id),
            Request::Alone => { let rest = self.group(id).into_iter().find(|t| *t != id); self.alone(id); if self.active == Some(id) { self.active = rest } }
            Request::Duplicate => { self.duplicate(ctx, id, None); }
            Request::Run { name, command } => { self.duplicate(ctx, id, Some((name, command))); }
            Request::News(a) => self.news(ctx, id, &a),
            Request::Asked => self.asked(ctx, id),
            Request::Recall => if let Some(v) = &self.vault { let r = v.db.reach.get(&self.slots[i].tab().c.id).cloned(); self.slots[i].tab().recall(r) },
            Request::Lasting(r) => {
                let c = self.slots[i].tab().c.id.clone();
                let Some(v) = &mut self.vault else { return };
                match r {
                    Some(r) if v.db.find(&c).is_some() => if v.db.reach.insert(c, r.clone()) != Some(r) { self.save() },
                    Some(_) => self.toasts.info("Save this connection first if the access is to come back with it"),
                    None => if v.db.reach.remove(&c).is_some() { self.save() }
                }
            }
            Request::Did => { let d = self.slots[i].tab().deeds(); self.deeds.extend(d); self.remember_visits() }
            Request::Tell(a) => if let Some(v) = &mut self.vault {
                v.db.settings.agents = a;
                if let Some(s) = &mut self.settings { s.set_agents(a) }
                self.save();
            }
            Request::Send(what) => {
                if self.slots[i].window.is_some() { Self::raise(ctx, ViewportId::ROOT) }
                if let Some(from) = self.end(id) { self.send = Some(Send::new(from, what)) }
            }
            Request::Take { from, what, folder } => if let (Some(a), Some(b)) = (self.end(from), self.end(id)) {
                let desktop = self.slots[i].tab().c.protocol == Protocol::Rdp;
                self.transfer(ctx, Order { what, from: a, to: b, desktop, folder, remove: false, look: self.look(), rt: self.rt.handle().clone() });
            },
            Request::Keep => { let c = self.slots[i].tab().c.clone(); self.keep_display(&c) }
            Request::Check => {
                let host = self.slots[i].tab().c.host.clone();
                if self.slots[i].window.is_some() { Self::raise(ctx, ViewportId::ROOT) }
                self.tools.look_at(&host);
                self.open_settings(Page::Tools);
            }
            Request::FullScreen(on) => self.set_full(ctx, on),
            Request::Switch(to) => { self.active = Some(to); if let Some(s) = self.slot(to) { s.tab().show_bar() } }
            Request::Edit => {
                let c = self.slots[i].tab().c.clone();
                let known = self.find(&c.id);
                if self.slots[i].window.is_some() { Self::raise(ctx, ViewportId::ROOT) }
                let new = known.is_none();
                self.edit(known.unwrap_or(c), new);
            }
            Request::Say(bad, text) => if bad { self.toasts.error(text) } else { self.toasts.info(text) },
            Request::Ended(seconds, error) => {
                let (v, d) = { let mut t = self.slots[i].tab(); (visit(&t, seconds, error), t.deeds()) };
                self.visits.push(v);
                self.deeds.extend(d);
                self.remember_visits();
            }
        }
    }

    /// A session as one side of a transfer.
    fn end(&self, id: u64) -> Option<End> { self.slot(id).map(|s| End { id, name: s.tab().c.display_name().to_owned(), tab: Arc::downgrade(&s.tab) }) }

    fn transfer(&mut self, ctx: &egui::Context, o: Order) {
        if let Err(e) = self.transfers.start(ctx, o) { self.toasts.error(format!("The files cannot pass through this computer: {e}")) }
    }

    fn send_dialog(&mut self, ctx: &egui::Context) {
        let Some(from) = self.send.as_ref().map(|s| s.from.id) else { return };
        let targets: Vec<Target> = self.slots.iter().filter(|s| s.id != from).filter_map(|s| {
            let (protocol, end, direct) = { let t = s.tab(); (t.c.protocol, t.end_of_transfer()?, t.direct()) };
            Some(Target { side: self.end(s.id)?, protocol, end, direct })
        }).collect();
        let (look, straight) = (self.look(), self.slot(from).map_or(Err("The first connection is gone."), |s| s.tab().direct()));
        let rt = self.rt.handle().clone();
        let Some(answer) = self.send.as_mut().and_then(|s| s.ui(ctx, &targets, &look, straight, &rt)) else { return };
        self.send = None;
        if let Some(o) = answer { self.transfer(ctx, o) }
    }

    /// Writes finished visits to the history, once the vault is open.
    fn remember_visits(&mut self) {
        let Some(v) = &mut self.vault else { return };
        if self.visits.is_empty() && self.deeds.is_empty() { return }
        let (visits, deeds) = (std::mem::take(&mut self.visits), std::mem::take(&mut self.deeds));
        if !v.db.settings.keep_history { return }
        for x in visits { v.db.remember(x) }
        for x in deeds { v.db.record(x) }
        self.save();
    }

    fn raise(ctx: &egui::Context, window: ViewportId) {
        ctx.send_viewport_cmd_to(window, ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd_to(window, ViewportCommand::Focus);
    }

    fn set_full(&mut self, ctx: &egui::Context, on: bool) {
        self.full = on;
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(on));
        if on && let Some(s) = self.shown() { s.tab().show_bar() }
    }

    /// Moves a tab into a window of its own, without interrupting it.
    fn detach(&mut self, ctx: &egui::Context, id: u64, at: Option<egui::Pos2>, full: bool) {
        let Some(i) = self.slots.iter().position(|s| s.id == id && s.window.is_none()) else { return };
        if self.active == Some(id) {
            if self.full { self.set_full(ctx, false) }
            self.active = self.neighbour(i);
        }
        self.alone(id);
        let w = Window::new(ctx, id, at, full);
        self.slots[i].tab().move_to(w.id);
        self.slots[i].window = Some(w);
        // Shown at the end of this frame already.
        ctx.request_repaint();
    }

    fn attach(&mut self, ctx: &egui::Context, id: u64) {
        let Some(s) = self.slots.iter_mut().find(|s| s.id == id) else { return };
        s.window = None;
        s.tab().move_to(ViewportId::ROOT);
        (self.active, self.settings) = (Some(id), None);
        Self::raise(ctx, ViewportId::ROOT);
        ctx.request_repaint();
    }

    /// The tab to show when the one at `i` leaves the main window.
    fn neighbour(&self, i: usize) -> Option<u64> {
        let id = self.slots[i].id;
        if let Some(t) = self.group(id).into_iter().find(|t| *t != id) { return Some(t) }
        self.near(i)
    }

    fn near(&self, i: usize) -> Option<u64> { self.slots[..i].iter().rev().chain(&self.slots[i + 1..]).find(|s| s.window.is_none()).map(|s| s.id) }

    /// How many of these are doing something.
    fn busy(&self, ids: &[u64]) -> usize { self.slots.iter().filter(|s| ids.contains(&s.id) && s.tab().is_busy()).count() }

    /// Closes tabs, after asking if that would interrupt any.
    fn close(&mut self, ctx: &egui::Context, ids: &[u64]) {
        // A window has asked already.
        let tabs: Vec<u64> = ids.iter().copied().filter(|id| self.slot(*id).is_some_and(|s| s.window.is_none())).collect();
        if self.look().confirm && self.busy(&tabs) > 0 { self.ask = Some(Ask::Close(ids.to_vec())) } else { self.close_now(ctx, ids) }
    }

    fn close_now(&mut self, ctx: &egui::Context, ids: &[u64]) {
        for id in ids {
            let Some(i) = self.slots.iter().position(|s| s.id == *id) else { continue };
            self.slots[i].tab().disconnect();
            let last: Vec<Request> = self.slots[i].tab().out.drain(..).filter(|r| matches!(r, Request::Ended(..))).collect();
            for r in last { self.answer(ctx, *id, r) }
            if self.active == Some(*id) { self.active = self.neighbour(i) }
            self.alone(*id);
            self.slots.remove(i);
        }
        if self.full && self.active.is_none() { self.set_full(ctx, false) }
        self.note_open();
    }

    /// Remembers which connections are open, to open them again next time.
    fn note_open(&mut self) {
        let open: Vec<String> = self.slots.iter().map(|s| s.tab().c.id.clone()).collect();
        let Some(v) = &mut self.vault else { return };
        if v.db.settings.reopen && v.db.open != open { v.db.open = open; self.save() }
    }

    fn open(&mut self, ctx: &egui::Context, id: &str, how: Option<OpenIn>) {
        let Some(v) = &self.vault else { return };
        let Some(c) = v.db.find(id).cloned() else { return };
        if how.is_none() && v.db.settings.reuse_tabs && let Some(s) = self.slots.iter().find(|s| s.tab().c.id == id) {
            let (slot, open, window) = (s.id, s.tab().is_open(), s.window.as_ref().map(|w| w.id));
            match window { Some(w) => Self::raise(ctx, w), None => (self.active, self.settings) = (Some(slot), None) }
            if !open { self.connect(ctx, slot) }
            return;
        }
        self.open_new(ctx, c, how);
    }

    fn open_new(&mut self, ctx: &egui::Context, c: Connection, how: Option<OpenIn>) {
        let Some(v) = &mut self.vault else { return };
        let how = how.unwrap_or(v.db.settings.open_in);
        if let Some(x) = v.db.connections.iter_mut().find(|x| x.id == c.id) { x.last_used = theme::now(); self.save() }
        if c.protocol == Protocol::Web {
            match editor::web(&c.host) { Some(url) => ctx.open_url(egui::OpenUrl::new_tab(url)), None => self.toasts.error("This is not a web address") }
            return;
        }
        // Only WinBox can reach a router by its MAC address.
        if c.protocol == Protocol::Mikrotik && (c.mikrotik.open_in_winbox || transfer::is_mac(&c.host)) { return self.winbox(&c) }
        let tab = Tab::new(c);
        let id = tab.id;
        self.slots.push(Slot { id, tab: Arc::new(Mutex::new(tab)), window: None });
        match how {
            OpenIn::Tab => (self.active, self.settings) = (Some(id), None),
            OpenIn::Window => self.detach(ctx, id, None, false),
            OpenIn::FullScreen => self.detach(ctx, id, None, true),
        }
        self.connect(ctx, id);
        self.note_open();
    }

    /// Remembers how a connection is shown.
    fn keep_display(&mut self, c: &Connection) {
        self.change_quietly(|db| if let Some(x) = db.connections.iter_mut().find(|x| x.id == c.id) { x.show_like(c) });
    }

    fn change_quietly(&mut self, f: impl FnOnce(&mut Database)) {
        let Some(v) = &mut self.vault else { return };
        f(&mut v.db);
        self.save();
    }

    fn connect(&mut self, ctx: &egui::Context, id: u64) {
        // Otherwise the saved connection would undo what was just changed.
        let changed = self.slot(id).and_then(|s| { let mut t = s.tab(); t.keep.take().map(|_| t.c.clone()) });
        if let Some(c) = changed { self.keep_display(&c) }
        let (Some(v), Some(s)) = (&self.vault, self.slot(id)) else { return };
        let mut t = s.tab();
        let c = v.db.find(&t.c.id).cloned().unwrap_or_else(|| t.c.clone());
        match v.db.resolve(&c) {
            Ok(full) => { t.c = full; t.start(ctx, self.rt.handle(), v.db.trust.clone(), &self.look()) }
            Err(e) => t.fail(e),
        }
    }

    fn winbox(&mut self, c: &Connection) {
        let Some(v) = &self.vault else { return };
        let (path, c) = (v.db.settings.winbox_path.clone(), v.db.with_login(c));
        if path.is_empty() {
            self.open_settings(Page::Mikrotik);
            return self.toasts.error("Choose where WinBox is, then open the router again");
        }
        match launch::winbox(&c, &path) { Ok(()) => self.toasts.info(format!("WinBox started for {}", c.display_name())), Err(e) => self.toasts.error(format!("{e:#}")) }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let hit = |s| ctx.input_mut(|i| i.consume_shortcut(&s));
        // Whatever is open.
        if hit(ctrl_shift(Key::L)) { return self.lock(ctx) }
        if ctx.memory(|m| m.top_modal_layer().is_some()) { return }
        if hit(ctrl_shift(Key::N)) { self.act(ctx, Action::New(Protocol::Rdp, self.sidebar.folder.clone().unwrap_or_default())) }
        // Looks for the character, as its key is elsewhere on other keyboards. The key itself must not reach the search field.
        let slash = |i: &mut egui::InputState| {
            let n = i.events.len();
            i.events.retain(|e| !matches!(e, egui::Event::Text(t) if t == "/"));
            n != i.events.len()
        };
        if hit(ctrl_shift(Key::K)) || !theme::is_typing(ctx) && ctx.input_mut(slash) { return self.palette = Some(Palette::default()) }
        if self.settings.is_some() { return }
        if hit(ctrl_shift(Key::B)) { self.hide_sidebar = !self.hide_sidebar }
        let Some((id, screen)) = self.shown().map(|s| (s.id, s.tab().c.protocol.is_screen())) else {
            if hit(ctrl_shift(Key::F)) { self.hide_sidebar = false; self.sidebar.focus_search() }
            return;
        };
        if hit(ctrl_shift(Key::W)) { return self.close(ctx, &[id]) }
        if hit(MOVE) { return self.detach(ctx, id, None, false) }
        // Remote desktops need these keys themselves.
        if screen { return }
        let tabs: Vec<u64> = self.slots.iter().filter(|s| s.window.is_none()).map(|s| s.id).collect();
        let (n, i) = (tabs.len(), tabs.iter().position(|t| *t == id).unwrap_or(0));
        if hit(ctrl_shift(Key::Tab)) { self.active = Some(tabs[(i + n - 1) % n]) }
        else if hit(KeyboardShortcut::new(Modifiers::CTRL, Key::Tab)) { self.active = Some(tabs[(i + 1) % n]) }
    }

    /// Files dropped on the window go to the server on screen, or to the import.
    fn dropped(&mut self, ctx: &egui::Context) {
        let upload = if self.settings.is_none() { self.shown().and_then(|s| s.tab().takes_files()) } else { None };
        let files: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !files.is_empty() {
            if upload.is_some() { if let Some(s) = self.shown() { s.tab().drop_files(&files); } }
            else {
                self.open_settings(Page::Import);
                if let (Some(s), Some(v)) = (&mut self.settings, &self.vault) { s.import.load(&files, &v.db.connections) }
            }
        }
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) { drop_hint(ctx, upload.unwrap_or("Drop to import")) }
    }

    fn open_settings(&mut self, page: Page) {
        match (&mut self.settings, &self.vault) {
            (Some(s), _) => s.page = page,
            (None, Some(v)) => self.settings = Some(Box::new(SettingsPage::new(page, &v.db.settings))),
            _ => {}
        }
    }

    fn settings_ui(&mut self, ui: &mut Ui) {
        let (Some(s), Some(v)) = (&mut self.settings, &mut self.vault) else { return };
        let ctx = ui.ctx().clone();
        match s.ui(ui, v, self.rt.handle(), &mut self.tools, &mut self.updates, &mut self.toasts) {
            Out::Stay => {}
            Out::Back => self.settings = None,
            Out::Act(a) => self.act(&ctx, a),
            Out::EditLogin(id) => self.login = v.db.logins.iter().find(|l| l.id == id).map(|l| LoginEditor::new(l.clone(), false)),
            Out::Notify => self.notify(&ctx, Notice { title: "Notifications work".into(), text: "This is how RustGate tells you about your AI agents".into(), key: "test".into(), tab: 0 }),
            Out::Restore(ids) => {
                let n = ids.len();
                self.change(None, |db| {
                    let (back, kept) = std::mem::take(&mut db.trash).into_iter().partition(|d| ids.contains(&d.connection.id));
                    let back: Vec<Deleted> = back;
                    db.trash = kept;
                    db.connections.extend(back.into_iter().map(|d| d.connection));
                });
                self.toasts.info(format!("{} restored", theme::count(n, "connection", "connections")));
            }
            Out::Merge(items, options) => {
                self.settings = None;
                let mut m = transfer::Merged::default();
                let before = Before::of(&v.db);
                self.change(None, |db| m = transfer::merge(&mut db.connections, items, &options));
                self.undo = Some(before);
                let mut text = format!("{} imported", theme::count(m.added, "connection", "connections"));
                if m.updated > 0 { text += &format!(", {} updated", m.updated) }
                if m.skipped > 0 { text += &format!(", {} already saved", m.skipped) }
                self.toasts.undoable(text);
            }
        }
    }

    fn unlock_ui(&mut self, ui: &mut Ui) {
        let new = !self.path.exists();
        egui::CentralPanel::default().show(ui, |ui| ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.5 - 200.0).max(10.0));
            ui.set_max_width(400.0);
            egui::Frame::new().fill(ui.visuals().window_fill).stroke(ui.visuals().widgets.noninteractive.bg_stroke).corner_radius(14).inner_margin(28).show(ui, |ui| {
                ui.set_width(340.0);
                ui.label(RichText::new(if new { icon::SHIELD_CHECK } else { icon::LOCK_KEY }).size(38.0).color(theme::ACCENT));
                ui.label(RichText::new("RustGate").size(26.0).strong());
                ui.add(egui::Label::new(RichText::new(if new { "Choose a master password. It encrypts your connections and cannot be recovered if you forget it." } else { "Enter your master password" }).weak()).wrap());
                ui.add_space(12.0);
                let mut submit = false;
                let field = |ui: &mut Ui, s: &mut Secret, hint: &str| {
                    let r = ui.add(TextEdit::singleline(s.expose_mut()).password(true).hint_text(hint).desired_width(f32::INFINITY).margin(egui::vec2(10.0, 8.0)));
                    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, hint));
                    r
                };
                let first = field(ui, &mut self.password, "Master password");
                if ui.memory(|m| m.focused().is_none()) && !first.lost_focus() { first.request_focus() }
                submit |= first.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !new;
                if new {
                    let second = field(ui, &mut self.repeat, "Repeat password");
                    submit |= second.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.weak(format!("At least {MIN_PASSWORD_CHARS} characters. A few unrelated words work well."));
                }
                if let Some(e) = &self.error { ui.colored_label(theme::danger(ui), e); }
                ui.add_space(6.0);
                submit |= ui.add(theme::primary(if new { "Create vault" } else { "Unlock" }).min_size(egui::vec2(340.0, 34.0))).clicked();
                let running = self.slots.iter().filter(|s| s.tab().is_open()).count();
                if running > 0 { ui.add_space(4.0); ui.weak(format!("{} still connected", if running == 1 { "1 session is".into() } else { format!("{running} sessions are") })); }
                if submit { let ctx = ui.ctx().clone(); self.unlock(&ctx, new) }
            });
        }));
    }

    fn unlock(&mut self, ctx: &egui::Context, new: bool) {
        if new && self.password != self.repeat { return self.error = Some("The passwords do not match".into()) }
        let result = if new { Vault::create(&self.path, self.password.expose()) } else { Vault::open(&self.path, self.password.expose()) };
        self.password = Secret::default();
        let mut v = match result { Ok(v) => v, Err(e) => return self.error = Some(e.to_string()) };
        let now = theme::now();
        if let Err(e) = v.back_up(v.db.settings.backups, &theme::date(now as i64, "%Y-%m-%d")) { self.toasts.error(format!("No daily copy of the vault was made: {e}")) }
        let changed = v.db.purge(now);
        let again = if v.db.settings.reopen && !std::mem::replace(&mut self.reopened, true) { v.db.open.clone() } else { vec![] };
        (self.vault, self.error, self.repeat) = (Some(v), None, Secret::default());
        self.shared.lock().expect("lock").last_input = Instant::now();
        if changed { self.save() }
        self.remember_visits();
        // The settings have to be known to the tabs before any is opened.
        self.follow_settings(ctx);
        for id in again { self.open(ctx, &id, Some(OpenIn::Tab)) }
    }

    fn known(&self) -> Option<Known> { self.vault.as_ref().map(|v| Known::new(&v.db)) }

    fn edit(&mut self, c: Connection, is_new: bool) { if let Some(k) = self.known() { self.editor = Some(Editor::new(c, is_new, k)) } }

    fn act(&mut self, ctx: &egui::Context, a: Action) {
        match a {
            Action::Open(id) => self.open(ctx, &id, None),
            Action::OpenIn(id, how) => self.open(ctx, &id, Some(how)),
            Action::OpenMany(ids) => {
                if ids.len() > 20 { return self.toasts.error("These are more than 20 connections. Open them in smaller groups.") }
                for id in ids { self.open(ctx, &id, None) }
            }
            Action::Quick(c) => { self.sidebar.search.clear(); self.open_new(ctx, *c, None) }
            Action::Show(id) => self.active = self.slots.iter().find(|s| s.window.is_none() && s.tab().c.id == id).map(|s| s.id),
            Action::New(p, folder) => {
                let Some(v) = &self.vault else { return };
                let mut c = v.db.blank(p);
                if !folder.is_empty() {
                    // A folder with a login is there so that new connections use it.
                    if c.login == LoginFrom::Own && c.username.is_empty() && v.db.folder_login(&folder).is_some() { c.login = LoginFrom::Folder }
                    c.folder = folder;
                }
                self.edit(c, true);
            }
            Action::NewLogin => self.login = Some(LoginEditor::new(Login::new(), true)),
            Action::NewFolder(f) => self.folder = Some((FolderTask::New(f), String::new())),
            Action::Edit(id) => if let Some(c) = self.find(&id) { self.edit(c, false) },
            Action::EditMany(ids) => self.bulk = self.known().map(|k| Bulk::new(ids, k)),
            Action::Duplicate(id) => if let Some(mut c) = self.find(&id) {
                (c.id, c.name, c.last_used) = (new_id(), format!("{} (copy)", c.display_name()), 0);
                self.edit(c, true);
            },
            Action::Favorite(id) => self.change(None, |db| db.connections.iter_mut().filter(|c| c.id == id).for_each(|c| c.favorite = !c.favorite)),
            Action::Mstsc(id) => if let Some(Err(e)) = self.find(&id).map(|c| launch::mstsc(&c)) { self.toasts.error(format!("{e:#}")) },
            Action::Winbox(id) => if let Some(c) = self.find(&id) { self.winbox(&c) },
            Action::Wake(id) => if let Some(m) = self.find(&id).and_then(|c| rustgate_proto::tools::parse_mac(&c.mac)) {
                match self.rt.block_on(rustgate_proto::tools::wake(m)) { Ok(()) => self.toasts.info("Sent. The computer needs a moment to start"), Err(e) => self.toasts.error(format!("{e:#}")) }
            } else { self.toasts.error("This connection has no valid hardware address. Add one under Network") },
            Action::Check(ids) => for c in ids.iter().take(200).filter_map(|id| self.find(id)) { self.checks.start(ctx, self.rt.handle(), &c) },
            Action::CopyAddress(id) => if let Some(c) = self.find(&id) {
                ctx.copy_text(if c.protocol == Protocol::Mikrotik { launch::winbox_address(&c).unwrap_or(c.host) } else { c.host });
                self.toasts.info("Address copied");
            },
            Action::CopyUser(id) => match self.full(&id) { Some(c) if !c.username.is_empty() => { ctx.copy_text(c.username); self.toasts.info("User name copied") } _ => self.toasts.error("There is no user name to copy") },
            Action::CopyPassword(id) => match (self.full(&id), &self.vault) {
                (Some(c), Some(v)) if !c.password.is_empty() => { let text = self.clipboard.copy_secret(ctx, c.password, v.db.settings.clipboard_seconds); self.toasts.info(text) }
                _ => self.toasts.error("There is no password to copy"),
            },
            Action::Remove(ids) => self.remove = Some((ids, None)),
            Action::Move(ids, to) => self.move_to(&ids, &to),
            Action::Place(ids, next_to, after) => {
                let to = self.find(&next_to).map(|c| c.folder).unwrap_or_default();
                let n = self.vault.as_ref().map_or(0, |v| v.db.connections.iter().filter(|c| ids.contains(&c.id) && c.folder != to).count());
                self.change((n > 0).then(|| moved(n, &to)), |db| db.place(&ids, &next_to, after));
            }
            Action::PlaceFolder(from, into, next_to) => {
                let Some(v) = &self.vault else { return };
                // Tried on a copy, so that nothing is changed if it is not possible.
                let mut db = Database { connections: v.db.connections.clone(), folders: v.db.folders.clone(), ..Database::default() };
                match db.place_folder(&from, &into, next_to.as_ref().map(|(f, after)| (f.as_str(), *after))) {
                    Ok(to) => {
                        let text = (to != from).then(|| format!("Folder moved to {}", if into.is_empty() { "the top level" } else { &into }));
                        self.change(text, |v| (v.connections, v.folders) = (db.connections, db.folders));
                        if to != from { self.sidebar.renamed(&from, &to) }
                    }
                    Err(e) => self.toasts.error(e),
                }
            }
            Action::Shift(id, up) => self.change(None, |db| db.shift(&id, up)),
            Action::ShiftFolder(f, up) => self.change(None, |db| db.shift_folder(&f, up)),
            Action::SortByName(f) => self.change(Some("Sorted by name".into()), |db| db.sort_by_name(&f)),
            Action::AskMove(ids) => self.folder = Some((FolderTask::Move(ids), String::new())),
            Action::RenameFolder(f) => self.folder = Some((FolderTask::Rename(f.clone()), f)),
            Action::DeleteFolder(f) => {
                let Some(v) = &self.vault else { return };
                self.remove = Some((v.db.connections.iter().filter(|c| in_folder(&c.folder, &f)).map(|c| c.id.clone()).collect(), Some(f)));
            }
            Action::FolderLogin(f, login) => self.change(None, |db| db.folders.entry(f).or_default().login = login),
            Action::ExportFolder(f) => { self.open_settings(Page::Export); if let Some(s) = &mut self.settings { s.export.p.folder = f } }
            Action::Page(p) => self.open_settings(p),
            Action::Beside(id) => match self.shown().map(|s| s.id) {
                Some(other) => {
                    let before = self.slots.len();
                    self.open(ctx, &id, Some(OpenIn::Tab));
                    // Websites and routers in WinBox open elsewhere.
                    if self.slots.len() > before && let Some(new) = self.active { self.beside(new, other, Side::Right) }
                }
                None => self.open(ctx, &id, Some(OpenIn::Tab)),
            },
            Action::Search => self.palette = Some(Palette::default()),
            Action::Lock => self.lock(ctx),
        }
    }

    fn move_to(&mut self, ids: &[String], to: &str) {
        let Some(v) = &self.vault else { return };
        let to = clean_folder(to);
        let n = v.db.connections.iter().filter(|c| ids.contains(&c.id) && c.folder != to).count();
        if n == 0 { return }
        self.change(Some(moved(n, &to)), |db| {
            // The folder they leave stays, even if it is empty now.
            for c in db.connections.iter_mut().filter(|c| ids.contains(&c.id)) {
                if c.folder == to { continue }
                if !c.folder.is_empty() { db.folders.entry(c.folder.clone()).or_default(); }
                (c.folder, c.position) = (to.clone(), None);
            }
        });
    }

    fn command(&mut self, ctx: &egui::Context, c: Command) {
        let shown = self.shown().map(|s| s.id);
        let look = self.look();
        let tab = |s: &Self, f: &dyn Fn(&mut Tab)| if let Some(s) = s.shown() { f(&mut s.tab()) };
        match c {
            Command::ToggleList => self.hide_sidebar = !self.hide_sidebar,
            Command::ExpandAll | Command::CollapseAll => if let Some(v) = &self.vault { self.hide_sidebar = false; self.sidebar.open_all(&v.db, c == Command::ExpandAll) },
            Command::Home => (self.active, self.settings) = (None, None),
            Command::FullScreen => if shown.is_some() { self.set_full(ctx, !self.full) },
            Command::Detach => if let Some(id) = shown { self.detach(ctx, id, None, false) },
            Command::AttachAll => for id in self.slots.iter().filter(|s| s.window.is_some()).map(|s| s.id).collect::<Vec<_>>() { self.attach(ctx, id) },
            Command::Reconnect => if let Some(id) = shown { self.connect(ctx, id) },
            Command::Disconnect => tab(self, &Tab::disconnect),
            Command::CloseTab => if let Some(id) = shown { self.close(ctx, &[id]) },
            Command::CloseAll => self.close(ctx, &self.slots.iter().filter(|s| s.window.is_none()).map(|s| s.id).collect::<Vec<_>>()),
            Command::Duplicate => if let Some(id) = shown { self.duplicate(ctx, id, None); },
            Command::Columns => self.arrange(Shape::Columns),
            Command::Rows => self.arrange(Shape::Rows),
            Command::Grid => self.arrange(Shape::Grid),
            Command::Alone => if let Some(id) = shown { self.splits.retain(|s| !s.has(id)) },
            Command::Files => tab(self, &|t| t.toggle_files(&look)),
            Command::Compose => tab(self, &Tab::compose),
            Command::EditFile => tab(self, &Tab::edit_file),
            Command::Find => tab(self, &Tab::find),
        }
    }

    fn main_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if self.shown().is_none() { self.active = None; if self.full { self.set_full(&ctx, false) } }
        if !self.full {
            if !self.hide_sidebar {
                egui::Panel::left("connections").default_size(290.0).size_range(230.0..=520.0).show(ui, |ui| self.sidebar_ui(ui));
            }
            egui::Panel::top("tabs").show(ui, |ui| self.tab_bar(ui));
        }
        let fill = ui.visuals().panel_fill;
        egui::CentralPanel::default().frame(egui::Frame::new().fill(fill)).show(ui, |ui| self.central(ui));
        let visible: Vec<u64> = if self.active.is_some() { self.panes.iter().map(|p| p.0).collect() } else { vec![] };
        let area = ui.max_rect();
        let area = if self.full { area } else { area.with_min_y(area.top() + 82.0) };
        if let Some(id) = self.transfers.ui(&ctx, area, &visible) {
            match self.slot(id).map(|s| s.window.as_ref().map(|w| w.id)) { Some(Some(w)) => Self::raise(&ctx, w), Some(None) => self.active = Some(id), None => {} }
        }
    }

    /// Ids of the connections that are open somewhere.
    fn open_ids(&self) -> Vec<String> { self.slots.iter().filter_map(|s| { let t = s.tab(); t.is_open().then(|| t.c.id.clone()) }).collect() }

    fn sidebar_ui(&mut self, ui: &mut Ui) {
        let open = self.open_ids();
        let open: BTreeSet<&str> = open.iter().map(String::as_str).collect();
        let Some(v) = &self.vault else { return };
        let bottom = egui::Panel::bottom("sidebar footer").show(ui, |ui| Sidebar::footer(ui, v.db.trash.len())).inner;
        ui.add_space(6.0);
        let list = self.sidebar.ui(ui, &v.db, &open);
        if let Some(a) = bottom.or(list) { let ctx = ui.ctx().clone(); self.act(&ctx, a) }
    }

    fn tab_bar(&mut self, ui: &mut Ui) {
        enum Do { Show(u64), Close(Vec<u64>), Reconnect(u64), Again(u64), Save(u64), Detach(u64, Option<egui::Pos2>), Attach(u64), Raise(ViewportId), Full(u64), Place(u64, usize), Beside(u64, u64, Side), Arrange(Shape), AgainBeside(u64), Alone(u64), Apart(u64) }
        let mut act = None;
        let bar = ui.max_rect();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if theme::icon_button(ui, icon::SIDEBAR_SIMPLE, "Show or hide the list (Ctrl+Shift+B)").clicked() { self.hide_sidebar = !self.hide_sidebar }
            if theme::toggle(ui, self.active.is_none(), icon::HOUSE, "Home", "Start page and details of what is chosen in the list").clicked() { self.active = None }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(id) = self.shown().map(|s| s.id) {
                    ui.menu_button(RichText::new(icon::SQUARE_SPLIT_HORIZONTAL).size(17.0), |ui| {
                        ui.set_width(260.0);
                        let group = self.group(id);
                        let others: Vec<(u64, String, Protocol)> = self.slots.iter().filter(|s| s.window.is_none() && !group.contains(&s.id)).map(|s| { let t = s.tab(); (s.id, t.c.display_name().to_owned(), t.c.protocol) }).collect();
                        if group.len() < MOST {
                            ui.weak("Show beside this session");
                            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| for (o, name, p) in &others { if item(ui, theme::protocol_icon(*p), name) { act = Some(Do::Beside(*o, id, Side::Right)) } });
                            if item(ui, icon::COPY_SIMPLE, "The same server a second time") { act = Some(Do::AgainBeside(id)) }
                        }
                        if group.len() > 1 || !others.is_empty() {
                            ui.separator();
                            if item(ui, icon::SQUARE_SPLIT_HORIZONTAL, "Side by side") { act = Some(Do::Arrange(Shape::Columns)) }
                            if item(ui, icon::SQUARE_SPLIT_VERTICAL, "One above the other") { act = Some(Do::Arrange(Shape::Rows)) }
                            if group.len() + others.len() > 2 && item(ui, icon::GRID_FOUR, "Grid") { act = Some(Do::Arrange(Shape::Grid)) }
                        }
                        if group.len() > 1 && item(ui, icon::SQUARE, "One at a time") { act = Some(Do::Apart(id)) }
                    }).response.on_hover_text("Show sessions side by side");
                }
                self.updates.button(ui);
                if !self.transfers.is_empty() {
                    let n = self.transfers.running();
                    if theme::toggle(ui, self.transfers.open, icon::PAPER_PLANE_TILT, &if n > 0 { n.to_string() } else { String::new() }, "Files on their way between connections").clicked() { self.transfers.open = !self.transfers.open }
                }
                if theme::icon_button(ui, icon::MAGNIFYING_GLASS, "Search everything (press /, or Ctrl+Shift+K in a session)").clicked() { self.palette = Some(Palette::default()) }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.separator();
                    egui::ScrollArea::horizontal().scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| ui.horizontal(|ui| {
                        let mut places = vec![];
                        let mut dropped = None;
                        let group = self.active.map(|id| self.group(id)).unwrap_or_default();
                        let marks = self.look().agents.marks;
                        // An agent in the terminal of one tab is no reason to mark the others of that server.
                        let own: Vec<(u64, String, Vec<u32>)> = if marks { self.slots.iter().map(|s| { let t = s.tab(); (s.id, t.c.id.clone(), t.own_agents()) }).collect() } else { vec![] };
                        for (n, s) in self.slots.iter().enumerate() {
                            let t = s.tab();
                            let mark = if marks { t.mark(&own.iter().filter(|o| o.0 != s.id && o.1 == t.c.id).flat_map(|o| o.2.iter().copied()).collect::<Vec<_>>()) } else { None };
                            let (r, close) = ui.push_id(s.id, |ui| tab_button(ui, &t, mark.as_ref(), Some(s.id) == self.active && s.window.is_none() && self.settings.is_none(), group.contains(&s.id), s.window.is_some())).inner;
                            places.push(r.rect);
                            if Some(s.id) == self.active && !ui.input(|i| i.pointer.any_down()) && !ui.clip_rect().contains_rect(r.rect) && ui.data(|d| d.get_temp::<u64>(egui::Id::unique("last tab"))) != Some(s.id) { r.scroll_to_me(None) }
                            if close || r.middle_clicked() { act = Some(Do::Close(vec![s.id])) }
                            else if r.clicked() { act = Some(match &s.window { Some(w) => Do::Raise(w.id), None => Do::Show(s.id) }) }
                            if r.double_clicked() && s.window.is_none() { act = Some(Do::Full(s.id)) }
                            if s.window.is_none() && let Some(p) = r.interact_pointer_pos() {
                                let out = p.y > bar.bottom() + 24.0 || p.y < bar.top() - 24.0;
                                // Near the edge of another session it goes beside that one, elsewhere it becomes a window.
                                // The only session on screen shares its place with the tab next to it.
                                let next = || self.slots[..n].iter().rev().chain(&self.slots[n + 1..]).find(|o| o.window.is_none()).map(|o| o.id);
                                let side = self.panes.iter().find(|(_, r)| r.contains(p)).and_then(|(id, r)| {
                                    let other = if *id != s.id { *id } else if self.panes.len() == 1 { next()? } else { return None };
                                    split::side(*r, p).map(|side| (other, *r, side))
                                });
                                if r.dragged() && r.total_drag_delta().is_some_and(|d| d.length() > 6.0) {
                                    if let Some((_, pane, side)) = side {
                                        let layer = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop beside")));
                                        let half = split::half(pane, side).shrink(4.0);
                                        layer.rect_filled(half, 8.0, theme::ACCENT.gamma_multiply(0.22));
                                        layer.rect_stroke(half, 8.0, (2.0, theme::ACCENT), egui::StrokeKind::Inside);
                                    }
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                                    r.clone().show_tooltip_ui(|ui| { ui.add(egui::Label::new(if side.is_some() { "Release to show it here" } else if out { "Release to open it in its own window" } else { t.c.display_name() }).extend()); });
                                }
                                if r.drag_stopped() && r.total_drag_delta().is_none_or(|d| d.length() > 6.0) { dropped = Some((s.id, p, out, side)) }
                            }
                            r.context_menu(|ui| {
                                ui.set_width(240.0);
                                if s.window.is_some() { if item(ui, icon::ARROW_SQUARE_IN, "Put back into the main window") { act = Some(Do::Attach(s.id)) } }
                                else {
                                    if group.len() > 1 && group.contains(&s.id) { if item(ui, icon::SQUARE, "Take out of this view") { act = Some(Do::Alone(s.id)) } }
                                    else if let Some(a) = self.active.filter(|a| *a != s.id) && item(ui, icon::SQUARE_SPLIT_HORIZONTAL, "Show beside the current tab") { act = Some(Do::Beside(s.id, a, Side::Right)) }
                                    if item(ui, icon::ARROW_SQUARE_OUT, "Move to its own window") { act = Some(Do::Detach(s.id, None)) }
                                    if item(ui, icon::CORNERS_OUT, "Full screen") { act = Some(Do::Full(s.id)) }
                                }
                                ui.separator();
                                if item(ui, icon::ARROW_CLOCKWISE, "Reconnect") { act = Some(Do::Reconnect(s.id)) }
                                if item(ui, icon::COPY_SIMPLE, "Duplicate") { act = Some(Do::Again(s.id)) }
                                if self.find(&t.c.id).is_none() && item(ui, icon::FLOPPY_DISK, "Save connection") { act = Some(Do::Save(s.id)) }
                                ui.separator();
                                if item(ui, icon::X, "Close") { act = Some(Do::Close(vec![s.id])) }
                                let tabs = |but: Option<u64>| self.slots.iter().filter(|x| x.window.is_none() && Some(x.id) != but).map(|x| x.id).collect::<Vec<_>>();
                                if item(ui, icon::X_SQUARE, "Close the others") { act = Some(Do::Close(tabs(Some(s.id)))) }
                                if item(ui, icon::X_SQUARE, "Close all") { act = Some(Do::Close(tabs(None))) }
                            });
                        }
                        if let Some(id) = self.active { ui.data_mut(|d| { d.insert_temp(egui::Id::unique("last tab"), id); }) } else { ui.data_mut(|d| { d.remove_temp::<u64>(egui::Id::unique("last tab")); }) }
                        if let Some((id, p, out, side)) = dropped {
                            act = Some(if let Some((other, _, side)) = side { Do::Beside(id, other, side) } else if out { Do::Detach(id, Some(p)) } else { Do::Place(id, places.iter().filter(|r| r.center().x < p.x).count()) });
                        }
                    }));
                });
            });
        });
        let ctx = ui.ctx().clone();
        match act {
            Some(Do::Show(id)) => self.active = Some(id),
            Some(Do::Raise(w)) => Self::raise(&ctx, w),
            Some(Do::Close(ids)) => {
                // Only windows ask on their own, and this did not come from one.
                if self.look().confirm && self.busy(&ids) > 0 { self.ask = Some(Ask::Close(ids)) } else { self.close_now(&ctx, &ids) }
            }
            Some(Do::Reconnect(id)) => { if self.slot(id).is_some_and(|s| s.window.is_none()) { self.active = Some(id) } self.connect(&ctx, id) }
            Some(Do::Again(id)) => { self.duplicate(&ctx, id, None); }
            Some(Do::AgainBeside(id)) => if let Some(new) = self.duplicate(&ctx, id, None) { self.beside(new, id, Side::Right) },
            Some(Do::Beside(id, other, side)) => self.beside(id, other, side),
            Some(Do::Arrange(shape)) => self.arrange(shape),
            Some(Do::Alone(id)) => self.answer(&ctx, id, Request::Alone),
            Some(Do::Apart(id)) => self.splits.retain(|s| !s.has(id)),
            Some(Do::Save(id)) => if let Some(c) = self.slot(id).map(|s| s.tab().c.clone()) { self.edit(c, true) },
            Some(Do::Detach(id, at)) => self.detach(&ctx, id, at, false),
            Some(Do::Attach(id)) => self.attach(&ctx, id),
            Some(Do::Full(id)) => { self.active = Some(id); self.set_full(&ctx, true) }
            Some(Do::Place(id, to)) => if let Some(from) = self.slots.iter().position(|s| s.id == id) {
                let s = self.slots.remove(from);
                self.slots.insert(if to > from { to - 1 } else { to }.min(self.slots.len()), s);
            },
            None => {}
        }
    }

    fn central(&mut self, ui: &mut Ui) {
        let Some(s) = self.shown() else {
            let open = self.open_ids();
            let open: BTreeSet<&str> = open.iter().map(String::as_str).collect();
            let Some(v) = &self.vault else { return };
            if let Some(a) = self.home.ui(ui, &v.db, &self.sidebar.selected, self.sidebar.folder.as_deref(), &open, &self.checks) { let ctx = ui.ctx().clone(); self.act(&ctx, a) }
            return;
        };
        let active = s.id;
        let look = self.look();
        let area = ui.available_rect_before_wrap();
        let ctx = ui.ctx().clone();
        let panes = match self.splits.iter_mut().find(|s| s.has(active)) { Some(s) => s.layout(ui, area), None => vec![(active, area)] };
        // A press anywhere in a session makes it the one in use.
        let pressed = ctx.input(|i| if i.pointer.any_pressed() { i.pointer.interact_pos() } else { None }).filter(|p| ctx.layer_id_at(*p).is_none_or(|l| l == ui.layer_id()));
        if let Some((id, _)) = pressed.and_then(|p| panes.iter().find(|(_, r)| r.contains(p))) { self.active = Some(*id) }
        let front = self.active;
        if self.fronted != front {
            // The keyboard follows, unless something else such as the list is using it.
            if panes.len() > 1 && let Some(f) = ctx.memory(|m| m.focused()) && self.fronted.is_some_and(|f| panes.iter().any(|p| p.0 == f)) { ctx.memory_mut(|m| m.surrender_focus(f)) }
            self.fronted = front;
        }
        let others = if self.full { self.slots.iter().filter(|s| s.window.is_none()).map(|s| { let t = s.tab(); (s.id, t.c.display_name().to_owned(), t.c.protocol) }).collect() } else { vec![] };
        let mut news = false;
        for (id, rect) in &panes {
            let Some(s) = self.slot(*id) else { continue };
            let on = front == Some(*id);
            let place = Place { full: self.full, split: panes.len() > 1, front: on, others: others.clone(), ..Place::default() };
            theme::set_front(&ctx, on);
            // Tabs of one kind must not share widget state.
            ui.scope_builder(egui::UiBuilder::new().id_salt(id).max_rect(*rect), |ui| { ui.set_clip_rect(rect.intersect(ui.clip_rect())); s.tab().ui(ui, &look, &place) });
            if place.split { ui.painter().rect_stroke(*rect, 0.0, if on { (2.0, theme::ACCENT) } else { (1.0, ui.visuals().widgets.noninteractive.bg_stroke.color) }, egui::StrokeKind::Inside); }
            news |= !s.tab().out.is_empty();
        }
        theme::set_front(&ctx, true);
        self.panes = panes;
        if news { ctx.request_repaint() }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if self.palette.is_some() { self.palette_ui(ctx) }
        if self.send.is_some() { self.send_dialog(ctx) } else if ctx.memory(|m| m.top_modal_layer().is_none()) || self.transfers.asking { self.transfers.questions(ctx) }
        if self.editor.is_some() { self.editor_ui(ctx) }
        if let Some(b) = &mut self.bulk && let Some(yes) = b.ui(ctx) && let Some(b) = self.bulk.take() && yes {
            self.change(Some(format!("{} changed", theme::count(b.ids.len(), "connection", "connections"))), |db| for c in db.connections.iter_mut().filter(|c| b.ids.contains(&c.id)) { b.apply(c) });
        }
        if let Some(l) = &mut self.login && let Some(yes) = l.ui(ctx) && let Some(l) = self.login.take() && yes {
            let l = l.l.clone();
            self.change(None, |db| match db.logins.iter_mut().find(|x| x.id == l.id) { Some(x) => *x = l, None => db.logins.push(l) });
            self.toasts.info("Login saved");
        }
        if self.remove.is_some() { self.remove_dialog(ctx) }
        if self.folder.is_some() { self.folder_dialog(ctx) }
    }

    fn palette_ui(&mut self, ctx: &egui::Context) {
        let tabs: Vec<_> = self.slots.iter().map(|s| { let t = s.tab(); (s.id, t.c.display_name().to_owned(), t.c.protocol) }).collect();
        let has_tab = self.settings.is_none() && self.shown().is_some();
        let (Some(p), Some(v)) = (&mut self.palette, &self.vault) else { return };
        let Some(chosen) = p.ui(ctx, &v.db, &tabs, has_tab) else { return };
        self.palette = None;
        match chosen {
            Some(Chosen::Tab(id)) => match self.slot(id).and_then(|s| s.window.as_ref()).map(|w| w.id) { Some(w) => Self::raise(ctx, w), None => (self.active, self.settings) = (Some(id), None) },
            Some(Chosen::Act(a)) => self.act(ctx, a),
            Some(Chosen::Command(c)) => self.command(ctx, c),
            None => {}
        }
    }

    fn editor_ui(&mut self, ctx: &egui::Context) {
        let Some(e) = &mut self.editor else { return };
        let out = e.ui(ctx);
        let (c, is_new) = (e.c.clone(), e.is_new);
        match out {
            Outcome::Open => return,
            Outcome::Template => {
                let mut t = c.clone();
                (t.id, t.name, t.host, t.notes, t.mac, t.last_used, t.favorite, t.position) = Default::default();
                self.change(None, |db| { db.templates.insert(t.protocol, t); });
                return self.toasts.info(format!("New {} connections now start with these settings", c.protocol.label()));
            }
            Outcome::Cancel => return self.editor = None,
            Outcome::Save | Outcome::SaveAndConnect => {}
        }
        self.editor = None;
        let (id, folder) = (c.id.clone(), c.folder.clone());
        self.change(None, |db| match db.connections.iter_mut().find(|x| x.id == c.id) { Some(x) => *x = c, None => db.connections.push(c) });
        if matches!(out, Outcome::SaveAndConnect) {
            // With changed settings an open session has to start anew.
            let slot = self.slots.iter().find(|s| s.window.is_none() && s.tab().c.id == id).map(|s| s.id);
            match slot { Some(slot) => { (self.active, self.settings) = (Some(slot), None); self.connect(ctx, slot) } None => self.open(ctx, &id, None) }
        } else {
            if is_new { self.sidebar.reveal(&folder); (self.sidebar.selected, self.sidebar.folder) = ([id].into(), None); if self.shown().is_none() { self.settings = None } }
            self.toasts.info("Saved");
        }
    }

    fn remove_dialog(&mut self, ctx: &egui::Context) {
        let (Some((ids, folder)), Some(v)) = (&self.remove, &self.vault) else { return };
        let names: Vec<&str> = v.db.connections.iter().filter(|c| ids.contains(&c.id)).map(Connection::display_name).collect();
        let title = match (folder, &names[..]) { (Some(f), _) => format!("Delete the folder {f}?"), (None, [one]) => format!("Delete {one}?"), _ => format!("Delete {} connections?", names.len()) };
        let days = v.db.settings.trash_days;
        let (mut yes, mut no) = (false, names.is_empty() && folder.is_none());
        let modal = theme::modal(ctx, "remove").show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading(title);
            if folder.is_some() && !names.is_empty() { ui.label(format!("{} inside will be deleted too:", theme::count(names.len(), "connection", "connections"))); }
            if names.len() > 1 || folder.is_some() && !names.is_empty() { ui.weak(names.iter().take(8).copied().collect::<Vec<_>>().join(", ") + if names.len() > 8 { ", …" } else { "" }); }
            if !names.is_empty() { ui.label(format!("You can restore from the recycle bin for {}.", theme::count(days as usize, "day", "days"))); }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let (delete, cancel) = (ui.add(theme::destructive("Delete")), ui.button("Cancel"));
                // Enter presses the focused button, so it never deletes while Cancel is chosen.
                if !delete.has_focus() && !cancel.has_focus() { delete.request_focus() }
                yes = delete.clicked();
                no |= cancel.clicked();
            });
        });
        if yes && let Some((ids, folder)) = self.remove.take() {
            let text = match (&folder, ids.len()) { (Some(_), _) => "Folder deleted".into(), (None, 1) => "Connection deleted".into(), (None, n) => format!("{n} connections deleted") };
            self.change(Some(text), |db| {
                // Without this, deleting the last connection of a folder would make the folder vanish as well.
                for f in db.connections.iter().filter(|c| ids.contains(&c.id) && !c.folder.is_empty()).map(|c| c.folder.clone()).collect::<Vec<_>>() { db.folders.entry(f).or_default(); }
                db.delete(&ids, theme::now());
                if let Some(f) = &folder { db.folders.retain(|k, _| !in_folder(k, f)) }
            });
            if folder.is_some() { self.sidebar.folder = None }
        } else if no || modal.should_close() { self.remove = None }
    }

    fn folder_dialog(&mut self, ctx: &egui::Context) {
        let known = self.vault.as_ref().map(|v| v.db.all_folders()).unwrap_or_default();
        let Some((task, name)) = &mut self.folder else { return };
        let (mut yes, mut no) = (false, false);
        let (title, button, help) = match task {
            FolderTask::New(at) => ("New folder".to_owned(), "Create", if at.is_empty() { "A folder can have its own login that connections in it use.".to_owned() } else { format!("Inside {at}.") }),
            FolderTask::Rename(_) => ("Rename or move folder".into(), "Rename", "Separate folders inside each other with /. Leave empty for the top level.".into()),
            FolderTask::Move(ids) => (format!("Move {} to a folder", if ids.len() == 1 { "connection".into() } else { format!("{} connections", ids.len()) }), "Move", "Separate folders inside each other with /. Leave empty for the top level.".into()),
        };
        let needed = matches!(task, FolderTask::New(_));
        let modal = theme::modal(ctx, "folder").show(ctx, |ui| {
            ui.set_width(400.0);
            ui.heading(title);
            ui.weak(help);
            let r = ui.add(TextEdit::singleline(name).hint_text("Folder").desired_width(f32::INFINITY).margin(egui::vec2(8.0, 6.0)));
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Folder"));
            if ui.memory(|m| m.focused().is_none()) && !r.lost_focus() { r.request_focus() }
            yes = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if matches!(task, FolderTask::Move(_)) && !known.is_empty() {
                egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| for f in &known {
                    if (theme::Row { icon: icon::FOLDER, text: f, selected: name == f, ..Default::default() }).show(ui).clicked() { name.clone_from(f) }
                });
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                yes |= ui.add_enabled(!needed || !clean_folder(name).is_empty(), theme::primary(button)).clicked();
                no = ui.button("Cancel").clicked();
            });
        });
        yes &= !needed || !clean_folder(name).is_empty();
        if yes && let Some((task, name)) = self.folder.take() {
            let to = clean_folder(&name);
            match task {
                FolderTask::New(at) => {
                    let path = clean_folder(&format!("{at}/{to}"));
                    self.change(None, |db| { db.folders.entry(path.clone()).or_default(); });
                    self.sidebar.selected.clear();
                    if let Some(above) = rustgate_core::model::parent(&path) { self.sidebar.reveal(above) }
                    self.sidebar.folder = Some(path);
                }
                FolderTask::Move(ids) => self.move_to(&ids, &to),
                FolderTask::Rename(from) if from != to => { self.change(Some("Folder renamed".into()), |db| db.rename_folder(&from, &to)); self.sidebar.renamed(&from, &to); self.sidebar.folder = Some(to).filter(|t| !t.is_empty()) }
                FolderTask::Rename(_) => {}
            }
        } else if no || modal.should_close() { self.folder = None }
    }

    fn update_ui(&mut self, ctx: &egui::Context) {
        let Some(v) = &self.vault else { return };
        self.updates.tick(ctx, self.rt.handle(), v.db.settings.check_updates);
        if !self.updates.open { return }
        let ids: Vec<u64> = self.slots.iter().map(|s| s.id).collect();
        let (n, copying) = (self.busy(&ids), self.slots.iter().map(|s| s.tab().copying()).sum());
        if self.updates.dialog(ctx, self.rt.handle(), (n > 0).then(|| interrupted(n, copying))) { self.quit = true; ctx.send_viewport_cmd(ViewportCommand::Close) }
    }

    fn ask_ui(&mut self, ctx: &egui::Context) {
        let Some(ask) = &self.ask else { return };
        let ids = match ask { Ask::Close(ids) => ids.clone(), Ask::Quit => self.slots.iter().map(|s| s.id).collect() };
        let (n, quit) = (self.busy(&ids), matches!(ask, Ask::Quit));
        let copying: usize = self.slots.iter().filter(|s| ids.contains(&s.id)).map(|s| s.tab().copying()).sum();
        let title = if quit { "Close RustGate?" } else if ids.len() == 1 { "Close this session?" } else { "Close these sessions?" };
        // It may have ended while the question was on screen.
        let go = if n == 0 { Some(true) } else { confirm(ctx, title, &interrupted(n, copying), if quit { "Close RustGate" } else { "Close" }) };
        let Some(yes) = go else { return };
        self.ask = None;
        if !yes { return }
        if quit { self.quit = true; ctx.send_viewport_cmd(ViewportCommand::Close) } else { self.close_now(ctx, &ids) }
    }
}

fn visit(t: &Tab, seconds: u64, error: Option<String>) -> Visit {
    Visit { id: t.c.id.clone(), name: t.c.display_name().into(), address: t.c.address(), protocol: t.c.protocol, at: theme::now().saturating_sub(seconds), seconds, error }
}

/// Says that connections went to another folder.
fn moved(n: usize, to: &str) -> String { format!("{} moved to {}", if n == 1 { "Connection".into() } else { format!("{n} connections") }, if to.is_empty() { "the top level" } else { to }) }

/// One tab of the strip, and whether its close button was pressed.
fn tab_button(ui: &mut Ui, t: &Tab, mark: Option<&crate::agents::Mark>, on: bool, seen: bool, away: bool) -> (egui::Response, bool) {
    let name = t.c.display_name();
    let v = ui.visuals().clone();
    let color = if on { v.strong_text_color() } else if t.is_open() { v.text_color() } else { v.weak_text_color() };
    let text = theme::name(name, 14.0, Some(color)).into_galley(ui, Some(egui::TextWrapMode::Truncate), 170.0, egui::TextStyle::Button);
    let sign = if mark.is_some() { 22.0 } else { 0.0 };
    let width = text.size().x + sign + if away { 60.0 } else { 74.0 };
    let (rect, r) = ui.allocate_exact_size(egui::vec2(width, 34.0), egui::Sense::click_and_drag());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, on, mark.map_or_else(|| name.to_owned(), |m| format!("{name}. {}", m.text))));
    let p = ui.painter();
    // The tab in use is tinted and framed, so that it stands out in every row of tabs.
    let tint = |by| v.panel_fill.lerp_to_gamma(theme::ACCENT, by);
    p.rect_filled(rect, 8.0, if on { tint(if v.dark_mode { 0.26 } else { 0.18 }) } else if r.hovered() { v.widgets.hovered.weak_bg_fill } else if seen { tint(0.08) } else { v.faint_bg_color });
    if on || r.has_focus() { p.rect_stroke(rect, 8.0, (if on { 1.5 } else { 1.0 }, theme::ACCENT), egui::StrokeKind::Inside); }
    if let Some(m) = mark {
        let color = if m.waits { theme::warn(ui) } else { theme::ok(ui) };
        if m.fresh {
            // It swells a few times when it begins, and then stays as it is.
            let (now, id) = (ui.input(|i| i.time), r.id.with("mark"));
            let began = ui.data_mut(|d| { let x = d.get_temp_mut_or_insert_with(id, || (m.waits, now)); if x.0 != m.waits { *x = (m.waits, now) } x.1 });
            let age = (now - began) as f32;
            let swell = if age < 4.8 && ui.style().animation_time > 0.0 { ui.ctx().request_repaint_after(Duration::from_millis(33)); (age * std::f32::consts::TAU / 1.6).sin().abs() } else { 0.0 };
            p.rect_filled(rect, 8.0, v.panel_fill.lerp_to_gamma(color, (if v.dark_mode { 0.34 } else { 0.24 }) + 0.22 * swell));
            p.rect_stroke(rect, 8.0, (2.0, color), egui::StrokeKind::Inside);
        } else { ui.data_mut(|d| d.remove::<(bool, f64)>(r.id.with("mark"))) }
        p.text(egui::pos2(rect.left() + 36.0, rect.center().y), egui::Align2::LEFT_CENTER, if m.waits { icon::BELL_RINGING } else { icon::CHECK_CIRCLE }, egui::FontId::proportional(17.0), color);
    } else { ui.data_mut(|d| d.remove::<(bool, f64)>(r.id.with("mark"))) }
    // The user's own mark, or the accent under the tab in front.
    if let Some(c) = theme::mark(ui, t.c.color).or(on.then_some(theme::ACCENT)).or(seen.then_some(theme::ACCENT.gamma_multiply(0.45))) { p.rect_filled(egui::Rect::from_min_max(rect.left_bottom() + egui::vec2(9.0, -3.0), rect.right_bottom() - egui::vec2(9.0, 0.5)), 1.5, c); }
    let y = rect.center().y;
    let tint = theme::protocol(ui, t.c.protocol);
    p.text(egui::pos2(rect.left() + 11.0, y), egui::Align2::LEFT_CENTER, if away { icon::ARROW_SQUARE_OUT } else { theme::protocol_icon(t.c.protocol) }, egui::FontId::proportional(16.0), if t.is_open() { tint } else { v.weak_text_color() });
    if !matches!(t.state, State::Closed(None)) { p.circle(egui::pos2(rect.left() + 26.0, y + 7.0), 3.5, t.color(ui), (1.0, v.panel_fill)); }
    p.galley(egui::pos2(rect.left() + 36.0 + sign, y - text.size().y / 2.0), text, color);
    let mut close = false;
    if !away {
        let at = egui::Rect::from_center_size(egui::pos2(rect.right() - 17.0, y), egui::vec2(24.0, 24.0));
        let x = ui.interact(at, r.id.with("close"), egui::Sense::click());
        x.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Close {name}")));
        if x.hovered() || x.has_focus() { ui.painter().rect_filled(at, 6.0, v.widgets.hovered.bg_fill); }
        ui.painter().text(at.center(), egui::Align2::CENTER_CENTER, icon::X, egui::FontId::proportional(13.0), if x.hovered() { v.strong_text_color() } else { v.weak_text_color() });
        close = x.on_hover_text("Close (Ctrl+Shift+W)").clicked();
    }
    let state = match &t.state { State::Connecting(_) => "Connecting", State::Connected => "Connected", State::Closed(_) => "Disconnected" };
    let r = if r.dragged() { r } else { r.on_hover_ui(|ui| {
        ui.strong(name);
        if let Some(m) = mark { ui.label(RichText::new(&m.text).color(if m.waits { theme::warn(ui) } else { theme::ok(ui) })); }
        ui.label(t.c.address());
        ui.weak(if away { format!("{state}, in its own window") } else { format!("{state}. Double-click for full screen. Drag it onto another session to show both, or down for its own window.") });
    }) };
    (r, close)
}

/// What a file held over the window would do.
pub fn drop_hint(ctx: &egui::Context, text: &str) {
    egui::Area::new(egui::Id::unique("drop")).order(egui::Order::Foreground).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).inner_margin(28).show(ui, |ui| ui.heading(format!("{}  {text}", icon::DOWNLOAD_SIMPLE)));
    });
}

pub fn interrupted(sessions: usize, copying: usize) -> String {
    let mut s = if sessions == 1 { "1 session is still connected.".to_owned() } else { format!("{sessions} sessions are still connected.") };
    if copying > 0 { s += &format!(" {} being copied will be left unfinished.", if copying == 1 { "1 file".into() } else { format!("{copying} files") }) }
    s
}

/// Asks before something is interrupted. Returns the answer once given.
pub fn confirm(ctx: &egui::Context, title: &str, text: &str, yes: &str) -> Option<bool> {
    let mut out = None;
    let modal = theme::modal(ctx, "confirm").show(ctx, |ui| {
        ui.set_width(380.0);
        ui.heading(title);
        ui.add(egui::Label::new(text).wrap());
        ui.weak("Settings, Connections turns this question off.");
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let (go, stay) = (ui.add(theme::destructive(yes)), ui.button("Cancel"));
            if !go.has_focus() && !stay.has_focus() { go.request_focus() }
            if go.clicked() { out = Some(true) }
            if stay.clicked() { out = Some(false) }
        });
    });
    if modal.should_close() { out = Some(false) }
    out
}

impl eframe::App for App {
    /// Also called while the window is minimised or covered, and always before `ui`.
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) { self.work(ctx) }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        crate::winkeys::begin(ViewportId::ROOT);
        self.frame(ui);
        crate::winkeys::end(ViewportId::ROOT);
    }

    #[cfg(windows)]
    fn on_exit(&mut self) { self.finish() }
    #[cfg(not(windows))]
    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) { self.finish() }
}

impl App {
    /// Notes what was still open, without forgetting that it was.
    fn finish(&mut self) {
        for s in &self.slots {
            let mut t = s.tab();
            t.disconnect();
            let out = std::mem::take(&mut t.out);
            for r in out { if let Request::Ended(seconds, error) = r { self.visits.push(visit(&t, seconds, error)) } }
            self.deeds.extend(t.deeds());
        }
        self.transfers.end();
        self.remember_visits();
        self.clipboard.clear();
    }
}
