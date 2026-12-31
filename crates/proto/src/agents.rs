//! AI agents such as Claude Code that run on a server: which ones, what they do, and how to get to them.
//!
//! Everything is read over the connection that is open anyway. Nothing is changed on the server unless the user asks for it, see [`crate::meter`].

use std::{collections::HashMap, sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}}, time::{Duration, SystemTime, UNIX_EPOCH}};

use serde_json::{Value, json};
use tokio::{runtime, sync::Notify, time::Instant};

use crate::{Task, desktop::{self, Caller}, direct::{Machine, quoted, sh}, meter::{self, Account, Told}, rdp::Desk, ssh::Access, work::{self, Keep}};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind { Claude, Codex, Gemini, OpenCode, Aider, Goose, Cursor, Copilot, Amp, Qwen }

impl Kind {
    fn of(program: &str) -> Option<Self> {
        Some(match program.trim_end_matches(".js").trim_end_matches(".mjs") {
            "claude" => Self::Claude, "codex" => Self::Codex, "gemini" => Self::Gemini, "opencode" => Self::OpenCode, "aider" => Self::Aider,
            "goose" => Self::Goose, "cursor-agent" => Self::Cursor, "copilot" => Self::Copilot, "amp" => Self::Amp, "qwen" => Self::Qwen, _ => return None,
        })
    }

    /// Whether RustGate knows how to give a single session of it more tools.
    pub fn takes(self) -> bool { matches!(self, Self::Claude | Self::Codex) }

    /// What starts it.
    pub fn program(self) -> &'static str {
        match self { Self::Claude => "claude", Self::Codex => "codex", Self::Gemini => "gemini", Self::OpenCode => "opencode", Self::Aider => "aider", Self::Goose => "goose", Self::Cursor => "cursor-agent", Self::Copilot => "copilot", Self::Amp => "amp", Self::Qwen => "qwen" }
    }

    pub fn name(self) -> &'static str {
        match self { Self::Claude => "Claude Code", Self::Codex => "Codex", Self::Gemini => "Gemini CLI", Self::OpenCode => "OpenCode", Self::Aider => "Aider", Self::Goose => "Goose", Self::Cursor => "Cursor", Self::Copilot => "Copilot", Self::Amp => "Amp", Self::Qwen => "Qwen Code" }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Working,
    /// It has finished and waits for the next task.
    Idle,
    /// It cannot go on without an answer.
    Waiting,
    Ended,
    /// It runs, but does not tell what it does.
    Running,
}

/// Where an agent runs, which decides how one gets to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// In a terminal of this very connection.
    Here,
    Tmux { pane: String, session: String },
    Screen { session: String, window: Option<u32> },
    /// Without a terminal, kept by the agent's own service.
    Background,
    /// In a terminal of another connection or program, which only that one can type into.
    Elsewhere,
    /// It does not run at the moment.
    Nowhere,
    /// On a remote desktop, which is on screen anyway.
    Desktop,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub model: String,
    /// Tokens the conversation takes up now.
    pub context: u64,
    /// In dollars at the prices of the API, as the agent itself counts. Not what a subscription costs.
    pub cost: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Agent {
    pub kind: Kind,
    pub name: String,
    pub folder: String,
    pub state: State,
    pub place: Place,
    /// Seconds since 1970.
    pub started: i64,
    /// When it came into this state, if that was seen.
    pub since: Option<i64>,
    pub pid: Option<u32>,
    /// The conversation, and the short name of a background session.
    pub session: Option<String>,
    pub id: Option<String>,
    pub usage: Option<Usage>,
}

impl Agent {
    /// The same agent the next time one looks.
    pub fn key(&self) -> String { self.session.clone().unwrap_or_else(|| format!("{:?} {:?}", self.kind, self.pid)) }

    /// What to run in a new terminal to get to it. `None` if that is not possible or not needed.
    pub fn open(&self) -> Option<String> {
        Some(match (&self.place, self.kind, &self.session, &self.id) {
            (Place::Tmux { pane, .. }, ..) => format!("tmux attach -t {}", quoted(pane)),
            (Place::Screen { session, window }, ..) => format!("screen -x {}{}", quoted(session), window.map(|w| format!(" -p {w}")).unwrap_or_default()),
            (Place::Background, Kind::Claude, _, Some(id)) => format!("claude attach {}", quoted(id)),
            // Two programs must not write into one conversation, so this goes on in a copy.
            (Place::Elsewhere, Kind::Claude, Some(s), _) => format!("cd {} && claude --resume {} --fork-session", quoted(&self.folder), quoted(s)),
            (Place::Elsewhere, Kind::Codex, Some(s), _) => format!("cd {} && codex fork {}", quoted(&self.folder), quoted(s)),
            (Place::Nowhere, Kind::Claude, Some(s), _) => format!("cd {} && claude --resume {}", quoted(&self.folder), quoted(s)),
            _ => return None,
        })
    }

    /// Whether this session can be given a way to this computer.
    pub fn takes(&self) -> bool { self.kind.takes() && self.session.is_some() && self.place != Place::Desktop }

    /// Goes on with this session so that it can use this computer. Agents learn of such things only when they start,
    /// and two programs must not write into one conversation: so this is a copy as long as the session runs.
    pub fn with(&self, pass: &Pass, keep: Option<Keep>, name: &str) -> Option<String> {
        let (s, runs) = (self.session.as_ref().filter(|_| self.takes())?, self.pid.is_some());
        let mut words = vec![format!("\"$(command -v {})\"", self.kind.program())];
        match self.kind {
            Kind::Codex => { words.extend(pass.words(self.kind)); words.extend([if runs { "fork" } else { "resume" }.into(), quoted(s)]) }
            _ => { words.extend(["--resume".into(), quoted(s)]); if runs { words.push("--fork-session".into()) } words.extend(pass.words(self.kind)) }
        }
        // What was kept running before is kept running again.
        Some(format!("cd {} && {}", quoted(&self.folder), work::kept(keep.filter(|_| matches!(self.place, Place::Tmux { .. } | Place::Screen { .. })), name, &words.join(" "))))
    }
}

/// What lets one session use this computer: where the helper is, and which session it stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pass { pub dir: String, pub id: String }

impl Pass {
    /// Given to the agent as it starts. Nothing is written into its settings, so other sessions do not learn of it.
    pub(crate) fn words(&self, kind: Kind) -> Vec<String> {
        let (program, args) = (format!("{}/rustgate-mcp", self.dir), json!(["mcp", self.id]));
        match kind {
            // RustGate itself asks the user where that is wanted, so the agent does not ask once more.
            Kind::Claude => vec!["--allowedTools".into(), "mcp__rustgate".into(), "--mcp-config".into(), quoted(&json!({"mcpServers": {"rustgate": {"command": program, "args": args}}}).to_string())],
            // A question may stay open for some minutes, and a command may take long.
            Kind::Codex => [format!("command={}", json!(program)), format!("args={args}"), "default_tools_approval_mode=\"approve\"".into(), "tool_timeout_sec=1000".into()].iter().flat_map(|v| ["-c".into(), quoted(&format!("mcp_servers.rustgate.{v}"))]).collect(),
            _ => vec![],
        }
    }
}

/// Text from the server for one line on screen.
fn clean(t: &str) -> String { t.chars().filter(|c| !c.is_control() && !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')).take(200).collect::<String>().trim().to_owned() }

/// `[[days-]hours:]minutes:seconds`
fn age(t: &str) -> i64 {
    let (days, t) = t.split_once('-').map_or((0, t), |(d, t)| (d.parse().unwrap_or(0), t));
    days * 86_400 + t.split(':').fold(0, |s, p| s * 60 + p.parse::<i64>().unwrap_or(0))
}

struct Process { parent: u32, age: i64, kind: Option<Kind> }

/// What one look at a server finds.
#[derive(Default)]
struct Found { agents: Vec<Agent>, /// Whose accounts are shown.
    accounts: Vec<Kind>, installed: Vec<Kind>, keep: Option<Keep> }

fn parse(text: &str) -> Found {
    let mut part: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut at = "";
    for l in text.lines() { if let Some(p) = l.strip_prefix("RG:") { at = p } else { part.entry(at).or_default().push(l) } }
    let lines = |p: &str| part.get(p).map_or(&[][..], |v| v);
    let mut now = lines("now").first().unwrap_or(&"").split(' ').map(|n| n.parse::<i64>().unwrap_or(0));
    let (now, server) = (now.next().unwrap_or(0), now.next().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 1));
    let processes: HashMap<u32, Process> = lines("processes").iter().filter_map(|l| {
        let mut w = l.split_ascii_whitespace();
        let (pid, parent, t, a, b) = (w.next()?.parse().ok()?, w.next()?.parse().ok()?, w.next()?, w.next()?, w.next()?);
        Some((pid, Process { parent, age: age(t), kind: Kind::of(a).or_else(|| Kind::of(b)) }))
    }).collect();
    let places: HashMap<u32, (Option<u32>, &str)> = lines("places").iter().filter_map(|l| { let mut w = l.splitn(3, ' '); Some((w.next()?.parse().ok()?, (w.next()?.parse().ok(), w.next().unwrap_or("")))) }).collect();
    let panes: HashMap<u32, (&str, &str)> = lines("tmux").iter().filter_map(|l| { let mut w = l.splitn(3, ' '); Some((w.next()?.parse().ok()?, (w.next()?, w.next()?))) }).collect();
    let screens: HashMap<u32, &str> = lines("screen").iter().filter(|l| l.starts_with(['\t', ' '])).filter_map(|l| { let n = l.trim_start().split('\t').next()?.trim(); Some((n.split('.').next()?.parse().ok()?, n)) }).collect();
    let notes: Vec<(u32, &str, String)> = lines("codex").iter().filter_map(|l| { let mut w = l.splitn(3, ' '); let (p, e) = (w.next()?.parse().ok()?, w.next()?.trim_start_matches("\"type\":").trim_matches('"')); Some((p, e, conversation(w.next()?)?)) }).collect();
    let above = |pid: u32| { let mut p = pid; std::iter::from_fn(|| { p = processes.get(&p)?.parent; (p > 1).then_some(p) }).take(40).collect::<Vec<_>>() };
    let place = |pid: u32| {
        // It may be what the pane was opened for, without a shell around it.
        for p in std::iter::once(pid).chain(above(pid)) {
            if let Some((pane, session)) = panes.get(&p) { return Place::Tmux { pane: clean(pane), session: clean(session) } }
            if let Some(s) = screens.get(&p) { return Place::Screen { session: (*s).to_owned(), window: places.get(&pid).and_then(|x| x.0) } }
            if Some(p) == server { return Place::Here }
        }
        Place::Elsewhere
    };

    let mut out = vec![];
    // Claude Code tells about itself. Older versions do not know that command.
    let told: Option<Vec<Value>> = serde_json::from_str(&lines("claude").join("\n")).ok();
    for v in told.iter().flatten() {
        let text = |k: &str| v[k].as_str().map(clean).filter(|t| !t.is_empty());
        let pid = v["pid"].as_u64().and_then(|p| u32::try_from(p).ok()).filter(|p| processes.contains_key(p));
        let background = v["kind"] == "background";
        let folder = text("cwd").unwrap_or_default();
        out.push(Agent {
            kind: Kind::Claude,
            name: text("name").unwrap_or_else(|| last(&folder)),
            state: if pid.is_none() && !background { State::Ended } else { match (v["status"].as_str(), v["state"].as_str()) {
                (Some("busy"), _) => State::Working,
                (Some("waiting" | "blocked"), _) => State::Waiting,
                (Some("idle"), Some("blocked")) => State::Waiting,
                (Some("idle"), _) => State::Idle,
                (_, Some("blocked")) => State::Waiting,
                (_, Some("working")) => State::Working,
                (_, Some(_)) => State::Ended,
                _ => State::Running,
            } },
            place: match pid { _ if background => Place::Background, Some(p) => place(p), None => Place::Nowhere },
            started: v["startedAt"].as_i64().unwrap_or(0) / 1000,
            pid, session: text("sessionId"), id: text("id"), folder, usage: None, since: None,
        });
    }
    let mut pids: Vec<_> = processes.iter().filter_map(|(pid, p)| Some((*pid, p, p.kind?))).collect();
    pids.sort_by_key(|p| p.0);
    for (pid, p, kind) in pids {
        // Its helpers have the same name. The one on top is the agent.
        if kind == Kind::Claude && told.is_some() || above(pid).iter().any(|a| processes.get(a).is_some_and(|a| a.kind == Some(kind))) { continue }
        let folder = places.get(&pid).map(|x| clean(x.1)).unwrap_or_default();
        // The notes may be kept by a program below the one on top.
        let note = notes.iter().find(|(p, ..)| *p == pid || above(*p).contains(&pid)).filter(|_| kind == Kind::Codex);
        let state = match note.map(|n| n.1) { None => State::Running, Some("task_complete" | "turn_complete" | "turn_aborted" | "-") => State::Idle, Some(_) => State::Working };
        out.push(Agent { kind, name: if folder.is_empty() { kind.name().into() } else { last(&folder) }, folder, state, place: place(pid), started: now - p.age, pid: Some(pid), session: note.map(|n| n.2.clone()), id: None, usage: None, since: None });
    }
    let rank = |s: State| match s { State::Waiting => 0, State::Working => 1, State::Running => 2, State::Idle => 3, State::Ended => 4 };
    out.sort_by_key(|a| (a.pid.is_none(), rank(a.state), -a.started));
    let installed: Vec<Kind> = lines("installed").iter().filter_map(|k| Kind::of(k)).collect();
    // Others are only of interest while they run, as they do not tell what they use.
    let mut kinds: Vec<Kind> = installed.iter().copied().filter(|k| matches!(k, Kind::Claude | Kind::Codex)).collect();
    for a in &out { if a.pid.is_some() && !kinds.contains(&a.kind) { kinds.push(a.kind) } }
    // Always in the same order, whatever they do.
    kinds.sort_by_key(|k| *k as u8);
    let keep = if lines("installed").contains(&"tmux") { Some(Keep::Tmux) } else { lines("installed").contains(&"screen").then_some(Keep::Screen) };
    Found { agents: out, accounts: kinds, installed, keep }
}

/// The id at the end of the name of a file in which Codex keeps a conversation.
fn conversation(file: &str) -> Option<String> { file.get(file.len().checked_sub(36)?..).filter(|s| s.chars().all(|c| c.is_ascii_hexdigit() || c == '-')).map(str::to_owned) }

fn last(folder: &str) -> String { folder.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().filter(|n| !n.is_empty()).unwrap_or("/").to_owned() }

/// Usage by conversation, and what is known of the accounts.
fn usage(text: &str) -> (HashMap<String, Usage>, HashMap<Kind, Account>) {
    let (mut out, mut accounts) = (HashMap::new(), HashMap::<Kind, Account>::new());
    let mut lines = text.lines().peekable();
    while let Some(head) = lines.next() {
        let mut part = vec![];
        while let Some(l) = lines.next_if(|l| !l.starts_with("RG:")) { part.push(l) }
        if let Some(id) = head.strip_prefix("RG:claude ") {
            let mut u = Usage::default();
            for l in part {
                if let Some(c) = l.strip_prefix("\"totalCostUSD\":") { u.cost = c.parse().ok() }
                if let Some(m) = l.strip_prefix("\"model\":\"") { u.model = clean(m.trim_end_matches('"')) }
                if l.starts_with("\"usage\"") { u.context = ["\"input_tokens\":", "\"cache_read_input_tokens\":", "\"cache_creation_input_tokens\":"].iter().map(|k| l.split(k).nth(1).map_or(0, |t| t.chars().take_while(char::is_ascii_digit).collect::<String>().parse::<u64>().unwrap_or(0))).sum() }
            }
            if u.context > 0 || u.cost.is_some() { out.insert(id.to_owned(), u); }
        } else if head == "RG:meter" {
            let (limits, at) = meter::claude(&part);
            accounts.insert(Kind::Claude, Account { kind: Kind::Claude, plan: None, told: if limits.is_empty() { Told::Soon } else { Told::Known }, limits, at, meter: true });
        } else if let Some(file) = head.strip_prefix("RG:codex ") && let Some(v) = part.first().and_then(|l| serde_json::from_str::<Value>(l).ok()) {
            let context = v["payload"]["info"]["last_token_usage"]["total_tokens"].as_u64().unwrap_or(0);
            if let Some(id) = conversation(file).filter(|_| context > 0) { out.insert(id, Usage { context, ..Usage::default() }); }
            if let Some(a) = meter::codex(&v) && accounts.get(&Kind::Codex).is_none_or(|b| b.at < a.at) { accounts.insert(Kind::Codex, a); }
        }
    }
    (out, accounts)
}

fn now() -> i64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64) }

/// How far the look at a desktop is, where a helper has to be started first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage { Off, Starting, On }

#[derive(Clone, Debug, Default)]
pub struct View {
    /// Only for desktops.
    pub stage: Option<Stage>,
    pub agents: Vec<Agent>,
    pub accounts: Vec<Account>,
    /// What can be started, and what keeps it running.
    pub installed: Vec<Kind>,
    pub keep: Option<Keep>,
    /// Whether the server has answered yet, and what went wrong.
    pub known: bool,
    pub problem: Option<String>,
    /// Agents that began to wait for the user or finished since this was last emptied.
    pub news: Vec<Agent>,
    /// Whether a change of the user is being made on the server, and why the last one failed.
    pub changing: bool,
    pub refused: Option<String>,
}

/// What the user wants, for the task that watches.
#[derive(Default)]
struct Wish { look: Notify, /// Somebody is looking at the list.
    open: AtomicBool, /// The helper may be started on the desktop.
    begin: AtomicBool, meter: Mutex<Option<bool>> }

/// Watches the agents of one server until it is dropped.
pub struct Agents { view: Arc<Mutex<View>>, wish: Arc<Wish>, caller: Option<Caller>, _task: Task }

impl Agents {
    /// Until the list is opened for the first time, this looks only at computers, and gives up at the first problem.
    pub fn start(rt: &runtime::Handle, access: impl Fn() -> Option<Access> + Send + 'static, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (view, wish) = (Arc::<Mutex<View>>::default(), Arc::<Wish>::default());
        let (v, w) = (view.clone(), wish.clone());
        let task = rt.spawn(async move {
            let (mut used, mut known, mut counted) = (HashMap::new(), HashMap::new(), None::<Instant>);
            let mut since = Since::new();
            let opened = async || while !w.open.load(Ordering::Relaxed) { w.look.notified().await };
            loop {
                let Some(a) = access() else { return };
                let Ok(site) = a.0.await else { return };
                // It takes a moment until the server has said what it is.
                for _ in 0..20 { if site.is_computer() || w.open.load(Ordering::Relaxed) { break } tokio::time::sleep(Duration::from_millis(500)).await }
                if !site.is_computer() { opened().await }
                let asked = w.meter.lock().expect("lock").take();
                if let Some(on) = asked {
                    let r = meter::set(&site, on).await;
                    let mut v = v.lock().expect("lock");
                    (v.changing, v.refused, counted) = (false, r.err().map(|e| format!("{e:#}")), None);
                }
                let found = match sh(&site, include_str!("agents.sh"), &[]).await { Ok(Some(t)) if t.contains("RG:end") => Ok(parse(&t)), Ok(None) => return, Ok(_) => Err("the server did not answer in full".to_owned()), Err(e) => Err(format!("{e:#}")) };
                let mut wait = 60;
                match found {
                    Ok(found) => {
                        let a = &found.agents;
                        if !found.accounts.is_empty() && counted.is_none_or(|t| t.elapsed() > Duration::from_secs(25)) {
                            let names: Vec<_> = a.iter().filter(|a| a.kind == Kind::Claude).filter_map(|a| a.session.as_deref()).filter(|s| s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).map(quoted).take(30).collect();
                            if let Ok(Some(t)) = sh(&site, &format!("set -- {}\n{}", names.join(" "), include_str!("usage.sh")), &[]).await { (used, known) = usage(&t) }
                            counted = Some(Instant::now());
                        }
                        let mut v = v.lock().expect("lock");
                        take(&mut v, found, &used, &known, &mut since);
                        if v.agents.iter().any(|a| a.pid.is_some()) { wait = 10 }
                    }
                    Err(e) => { let first = { let mut v = v.lock().expect("lock"); v.problem = Some(e); !v.known }; wake(); if first { opened().await } }
                }
                wake();
                if w.open.load(Ordering::Relaxed) { wait = 5 }
                tokio::select! { () = tokio::time::sleep(Duration::from_secs(wait)) => {} () = w.look.notified() => counted = None }
            }
        });
        Self { view, wish, caller: None, _task: Task(task) }
    }

    /// The same for a remote desktop. Nothing happens there before [`Self::begin`].
    pub fn desktop(rt: &runtime::Handle, desk: Desk, helper: impl Fn(Machine) -> Option<Vec<u8>> + Send + Sync + 'static, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (view, wish, caller) = (Arc::new(Mutex::new(View { stage: Some(Stage::Off), ..View::default() })), Arc::<Wish>::default(), Caller::default());
        let (v, w, c) = (view.clone(), wish.clone(), caller.clone());
        let task = rt.spawn(async move {
            loop {
                while !w.begin.swap(false, Ordering::Relaxed) { w.look.notified().await }
                { let mut v = v.lock().expect("lock"); (v.stage, v.problem) = (Some(Stage::Starting), None) }
                wake();
                let mut since = HashMap::new();
                let end = desktop::look(desk.clone(), &helper, &c, |t| {
                    let (list, used) = t.split_once("RG:usage\n").unwrap_or((t, ""));
                    let mut found = parse(list);
                    // They are on screen there, and only the desktop itself can open them.
                    for a in &mut found.agents { a.place = Place::Desktop }
                    let (used, known) = usage(used);
                    let mut v = v.lock().expect("lock");
                    take(&mut v, found, &used, &known, &mut since);
                    // RustGate's script for Claude Code does not run on Windows.
                    for a in &mut v.accounts { if a.told == Told::Off { a.told = Told::Never } }
                    v.stage = Some(Stage::On);
                    drop(v);
                    wake();
                }).await;
                { let mut v = v.lock().expect("lock"); v.stage = Some(Stage::Off); v.problem = end.err().map(|e| format!("{e:#}")); v.known = false; v.agents.clear() }
                wake();
            }
        });
        Self { view, wish, caller: Some(caller), _task: Task(task) }
    }

    /// Starts the helper on the desktop, through its Run window.
    pub fn begin(&self) { self.wish.begin.store(true, Ordering::Relaxed); self.refresh() }

    /// The way to the helper on a desktop.
    pub fn caller(&self) -> Option<Caller> { self.caller.clone()
    }

    /// Whether the list is on screen, where it is kept up to date more often.
    pub fn open(&self, on: bool) { if self.wish.open.swap(on, Ordering::Relaxed) != on && on { self.refresh() } }

    /// Lets Claude Code tell how much of its plan is used, or stops that.
    pub fn meter(&self, on: bool) {
        *self.wish.meter.lock().expect("lock") = Some(on);
        { let mut v = self.view(); (v.changing, v.refused) = (true, None) }
        self.refresh();
    }

    pub fn view(&self) -> std::sync::MutexGuard<'_, View> { self.view.lock().expect("lock") }

    pub fn refresh(&self) { self.wish.look.notify_one() }
}

/// The state of each agent, and when it came into it.
type Since = HashMap<String, (State, Option<i64>)>;

/// Shows what was found, and notes what is new.
fn take(v: &mut View, found: Found, used: &HashMap<String, Usage>, known: &HashMap<Kind, Account>, since: &mut Since) {
    let mut a = found.agents;
    for a in &mut a {
        a.usage = a.session.as_ref().and_then(|s| used.get(s)).cloned();
        a.since = match since.get(&a.key()) { Some((s, t)) if *s == a.state => *t, None if !v.known => None, _ => Some(now()) };
    }
    *since = a.iter().map(|a| (a.key(), (a.state, a.since))).collect();
    (v.installed, v.keep) = (found.installed, found.keep);
    v.accounts = meter::accounts(&found.accounts, known);
    let old = std::mem::replace(&mut v.agents, a);
    if v.known { let n = news(&old, &v.agents); v.news.extend(n) }
    (v.known, v.problem) = (true, None);
}

fn news(old: &[Agent], new: &[Agent]) -> Vec<Agent> {
    let before: HashMap<_, _> = old.iter().map(|a| (a.key(), a.state)).collect();
    new.iter().filter(|a| before.get(&a.key()).is_some_and(|b| *b != a.state && (a.state == State::Waiting || *b == State::Working && a.state == State::Idle))).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "RG:now\n1000000 500\nRG:processes\n\
        500 1 01:00 sshd: -\n501 500 01:00 bash -\n502 501 00:30 claude -\n503 502 00:20 claude -\n\
        600 1 2-01:00:00 SCREEN -\n601 600 2-00:00:00 bash -\n602 601 1-00:00:00 claude -\n\
        700 1 03:00 tmux: -\n701 700 03:00 bash -\n702 701 02:00 node codex\n703 702 02:00 codex -\n\
        800 1 05:00 sshd: -\n801 800 05:00 bash -\n710 700 01:00 aider -\n802 801 04:00 claude -\n803 801 04:00 node gemini.js\n804 801 04:00 vim -\n\
        RG:places\n502 - /srv/my app\n602 3 /srv/shop\n702 - /srv/api\n803 - /home/x\n\
        RG:tmux\n701 %4 work\n710 %5 work\nRG:screen\nThere is a screen on:\n\t600.night\t(12/30/26 10:00:00)\t(Detached)\n1 Socket in /run/screen/S-x.\nRG:claude\n";

    #[test]
    fn finds_agents_wherever_they_run() {
        let told = r#"[{"pid":502,"cwd":"/srv/my app","kind":"interactive","startedAt":999970000,"sessionId":"s-1","name":"Fix\u001b[31m it","status":"busy"},
            {"pid":602,"cwd":"/srv/shop","kind":"interactive","startedAt":900000000,"sessionId":"s-2","name":"فروشگاه","status":"idle"},
            {"pid":802,"cwd":"/it's","kind":"interactive","startedAt":999760000,"sessionId":"s-3","status":"idle"},
            {"id":"b4","cwd":"/srv","kind":"background","startedAt":999000000,"sessionId":"s-4","name":"Old","state":"blocked"},
            {"pid":9,"cwd":"/srv","kind":"interactive","startedAt":1,"sessionId":"s-5","name":"Gone","status":"idle"}]"#;
        let a = parse(&format!("{LIST}{told}\nRG:end\n")).agents;
        let get = |s: &str| a.iter().find(|a| a.session.as_deref() == Some(s) || a.kind.name() == s).unwrap();
        assert_eq!(a.len(), 8, "{a:#?}");
        assert_eq!(get("Aider").open().unwrap(), "tmux attach -t '%5'");
        // Plain, in a terminal of this connection: nothing has to be opened.
        assert_eq!((get("s-1").place.clone(), get("s-1").state, get("s-1").open(), get("s-1").name.as_str()), (Place::Here, State::Working, None, "Fix[31m it"));
        assert_eq!(get("s-2").open().unwrap(), "screen -x '600.night' -p 3");
        // Plain, in another program: a copy of the conversation, never the same one twice.
        assert_eq!((get("s-3").place.clone(), get("s-3").name.as_str()), (Place::Elsewhere, "it's"));
        assert_eq!(get("s-3").open().unwrap(), r"cd '/it'\''s' && claude --resume 's-3' --fork-session");
        assert_eq!((get("s-4").open().unwrap(), get("s-4").state), ("claude attach 'b4'".into(), State::Waiting));
        // Its program is gone, so the conversation itself can go on.
        assert_eq!(get("s-5").state, State::Ended);
        assert_eq!(get("s-5").open().unwrap(), "cd '/srv' && claude --resume 's-5'");
        assert_eq!((get("Codex").open().unwrap(), get("Codex").pid, get("Codex").started, get("Codex").name.as_str()), ("tmux attach -t '%4'".into(), Some(702), 999_880, "api"));
        assert_eq!((get("Gemini CLI").place.clone(), get("Gemini CLI").open(), get("Gemini CLI").state), (Place::Elsewhere, None, State::Running));
        assert_eq!(a[0].session.as_deref(), Some("s-1"));
    }

    #[test]
    fn codex_tells_when_a_turn_ends() {
        let id = "0199aaaa-bbbb-7ccc-8ddd-eeeeffff0001";
        for (event, state) in [("\"type\":\"task_started\"", State::Working), ("\"type\":\"task_complete\"", State::Idle), ("\"type\":\"turn_aborted\"", State::Idle), ("-", State::Idle)] {
            // The program that writes is below the one that was started.
            let Found { agents: a, accounts: kinds, installed, keep } = parse(&format!("{}\nRG:installed\nclaude\nqwen\nscreen\nRG:codex\n703 {event} rollout-2026-12-31T10-00-00-{id}\nRG:end\n", LIST.replace("RG:claude\n", "")));
            let c = a.iter().find(|a| a.kind == Kind::Codex).unwrap();
            assert_eq!((c.pid, c.state, c.session.as_deref()), (Some(702), state, Some(id)));
            assert_eq!(kinds, [Kind::Claude, Kind::Codex, Kind::Gemini, Kind::Aider]);
            assert_eq!((&installed[..], keep), (&[Kind::Claude, Kind::Qwen][..], Some(Keep::Screen)));
        }
    }

    #[test]
    fn an_older_claude_is_found_by_its_program() {
        for told in ["", "error: unknown command 'agents'"] {
            let a = parse(&format!("{LIST}{told}\nRG:end\n")).agents;
            let claude: Vec<_> = a.iter().filter(|a| a.kind == Kind::Claude).map(|a| a.pid.unwrap()).collect();
            assert_eq!({ let mut c = claude; c.sort_unstable(); c }, [502, 602, 802]);
        }
        assert!(parse("").agents.is_empty() && parse("RG:now\nx y\nRG:processes\n1 1 a b c\nRG:end").agents.is_empty());
    }

    #[test]
    fn reads_usage_and_tells_news() {
        let (u, accounts) = usage("RG:claude s-1\n\"totalCostUSD\":12.5\n\"model\":\"claude-opus-5-6\"\n\"usage\":{\"input_tokens\":2,\"cache_creation_input_tokens\":1000,\"cache_read_input_tokens\":200000,\"output\nRG:claude s-2\n\n\n\nRG:meter\n9 {\"five_hour\":{\"used_percentage\":3.5}}\nRG:codex rollout-2026-12-31T10-00-00-0199aaaa-bbbb-7ccc-8ddd-eeeeffff0001\n{\"timestamp\":\"2026-12-31T10:00:00.1Z\",\"payload\":{\"type\":\"token_count\",\"info\":{\"last_token_usage\":{\"total_tokens\":5000}},\"rate_limits\":{\"primary\":{\"used_percent\":42.0,\"window_minutes\":300,\"resets_at\":1000},\"secondary\":null,\"plan_type\":\"plus\"}}}\nRG:codex rollout-2026-12-30T10-00-00-0199aaaa-bbbb-7ccc-8ddd-eeeeffff0002\n{\"timestamp\":\"2026-12-30T10:00:00Z\",\"payload\":{\"info\":null,\"rate_limits\":{\"primary\":{\"used_percent\":99}}}}\nRG:codex x\n\nRG:end\n");
        assert_eq!(u["s-1"], Usage { model: "claude-opus-5-6".into(), context: 201_002, cost: Some(12.5) });
        assert_eq!((u.len(), u["0199aaaa-bbbb-7ccc-8ddd-eeeeffff0001"].context), (2, 5000));
        // The newest note counts, whichever conversation it is from.
        let c = &accounts[&Kind::Codex];
        assert_eq!((c.limits.len(), c.limits[0].percent, c.limits[0].minutes, c.limits[0].resets, c.plan.as_deref()), (1, 42.0, 300, Some(1000), Some("plus")));
        assert_eq!((accounts[&Kind::Claude].told, accounts[&Kind::Claude].limits[0].percent), (Told::Known, 3.5));
        let all = meter::accounts(&[Kind::Claude, Kind::Codex, Kind::Gemini], &HashMap::new());
        assert_eq!(all.iter().map(|a| a.told).collect::<Vec<_>>(), [Told::Off, Told::Soon, Told::Never]);

        let one = parse(&format!("{LIST}{}\nRG:end", r#"[{"pid":502,"sessionId":"s","status":"busy"}]"#)).agents;
        let two = parse(&format!("{LIST}{}\nRG:end", r#"[{"pid":502,"sessionId":"s","status":"idle"}]"#)).agents;
        assert_eq!((news(&one, &two).len(), news(&two, &one).len(), news(&two, &two).len(), news(&[], &two).len()), (1, 0, 0, 0));
    }
}
