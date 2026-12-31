//! AI agents such as Claude Code that run on a server: which ones, what they do, and how to get to them.
//!
//! Everything is read over the connection that is open anyway. Nothing is installed or changed on the server.

use std::{collections::HashMap, sync::{Arc, Mutex}, time::Duration};

use serde_json::Value;
use tokio::{runtime, sync::Notify};

use crate::{Task, direct::{quoted, sh}, ssh::Access};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind { Claude, Codex, Gemini, OpenCode, Aider, Goose, Cursor, Copilot, Amp, Qwen }

impl Kind {
    fn of(program: &str) -> Option<Self> {
        Some(match program.trim_end_matches(".js").trim_end_matches(".mjs") {
            "claude" => Self::Claude, "codex" => Self::Codex, "gemini" => Self::Gemini, "opencode" => Self::OpenCode, "aider" => Self::Aider,
            "goose" => Self::Goose, "cursor-agent" => Self::Cursor, "copilot" => Self::Copilot, "amp" => Self::Amp, "qwen" => Self::Qwen, _ => return None,
        })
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
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub model: String,
    /// Tokens the conversation takes up now.
    pub context: u64,
    /// In dollars at the prices of the API, as the agent itself counts. Not what a subscription costs.
    pub cost: Option<f64>,
    pub limits: Vec<Limit>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Limit { pub minutes: u64, pub percent: f64, /// Seconds since 1970.
    pub resets: Option<i64> }

#[derive(Clone, Debug, PartialEq)]
pub struct Agent {
    pub kind: Kind,
    pub name: String,
    pub folder: String,
    pub state: State,
    pub place: Place,
    /// Seconds since 1970.
    pub started: i64,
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
            (Place::Nowhere, Kind::Claude, Some(s), _) => format!("cd {} && claude --resume {}", quoted(&self.folder), quoted(s)),
            _ => return None,
        })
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

fn parse(text: &str) -> Vec<Agent> {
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
            pid, session: text("sessionId"), id: text("id"), folder, usage: None,
        });
    }
    let mut pids: Vec<_> = processes.iter().filter_map(|(pid, p)| Some((*pid, p, p.kind?))).collect();
    pids.sort_by_key(|p| p.0);
    for (pid, p, kind) in pids {
        // Its helpers have the same name. The one on top is the agent.
        if kind == Kind::Claude && told.is_some() || above(pid).iter().any(|a| processes.get(a).is_some_and(|a| a.kind == Some(kind))) { continue }
        let folder = places.get(&pid).map(|x| clean(x.1)).unwrap_or_default();
        out.push(Agent { kind, name: if folder.is_empty() { kind.name().into() } else { last(&folder) }, folder, state: State::Running, place: place(pid), started: now - p.age, pid: Some(pid), session: None, id: None, usage: None });
    }
    let rank = |s: State| match s { State::Waiting => 0, State::Working => 1, State::Running => 2, State::Idle => 3, State::Ended => 4 };
    out.sort_by_key(|a| (a.pid.is_none(), rank(a.state), -a.started));
    out
}

fn last(folder: &str) -> String { folder.trim_end_matches('/').rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("/").to_owned() }

/// Usage by conversation; the one of Codex has no name.
fn usage(text: &str) -> HashMap<String, Usage> {
    let mut out = HashMap::new();
    let mut lines = text.lines();
    let mut next = lines.next();
    while let Some(l) = next {
        next = lines.next();
        if let Some(id) = l.strip_prefix("RG:claude ") {
            let mut u = Usage::default();
            while let Some(l) = next.filter(|l| !l.starts_with("RG:")) {
                if let Some(c) = l.strip_prefix("\"totalCostUSD\":") { u.cost = c.parse().ok() }
                if let Some(m) = l.strip_prefix("\"model\":\"") { u.model = clean(m.trim_end_matches('"')) }
                if l.starts_with("\"usage\"") { u.context = ["\"input_tokens\":", "\"cache_read_input_tokens\":", "\"cache_creation_input_tokens\":"].iter().map(|k| l.split(k).nth(1).map_or(0, |t| t.chars().take_while(char::is_ascii_digit).collect::<String>().parse::<u64>().unwrap_or(0))).sum() }
                next = lines.next();
            }
            if u.context > 0 || u.cost.is_some() { out.insert(id.to_owned(), u); }
        } else if l == "RG:codex" && let Some(v) = next.and_then(|l| serde_json::from_str::<Value>(l).ok()) {
            let p = &v["payload"];
            let limits = ["primary", "secondary"].iter().filter_map(|k| { let l = &p["rate_limits"][k]; Some(Limit { percent: l["used_percent"].as_f64()?, minutes: l["window_minutes"].as_u64().unwrap_or(0), resets: l["resets_at"].as_i64() }) }).collect();
            out.insert(String::new(), Usage { context: p["info"]["last_token_usage"]["total_tokens"].as_u64().unwrap_or(0), limits, ..Usage::default() });
        }
    }
    out
}

#[derive(Clone, Debug, Default)]
pub struct View {
    pub agents: Vec<Agent>,
    /// Whether the server has answered yet, and what went wrong.
    pub known: bool,
    pub problem: Option<String>,
    /// Agents that began to wait for the user or finished since this was last emptied.
    pub news: Vec<Agent>,
}

/// Watches the agents of one server until it is dropped.
pub struct Agents { view: Arc<Mutex<View>>, look: Arc<Notify>, _task: Task }

impl Agents {
    pub fn start(rt: &runtime::Handle, access: impl Fn() -> Option<Access> + Send + 'static, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (view, look) = (Arc::<Mutex<View>>::default(), Arc::new(Notify::new()));
        let (v, l) = (view.clone(), look.clone());
        let task = rt.spawn(async move {
            let mut used = HashMap::new();
            for n in 0u64.. {
                let Some(a) = access() else { return };
                let Ok(site) = a.0.await else { return };
                let found = match sh(&site, include_str!("agents.sh"), &[]).await { Ok(Some(t)) if t.contains("RG:end") => Ok(parse(&t)), Ok(None) => return, Ok(_) => Err("the server did not answer in full".to_owned()), Err(e) => Err(format!("{e:#}")) };
                match found {
                    Ok(mut a) => {
                        if n % 6 == 0 && !a.is_empty() {
                            let names: Vec<_> = a.iter().filter(|a| a.kind == Kind::Claude).filter_map(|a| a.session.as_deref()).filter(|s| s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).map(quoted).take(30).collect();
                            if let Ok(Some(t)) = sh(&site, &format!("set -- {}\n{}", names.join(" "), include_str!("usage.sh")), &[]).await { used = usage(&t) }
                        }
                        for a in &mut a { a.usage = match (&a.session, a.kind) { (Some(s), _) => used.get(s), (None, Kind::Codex) => used.get(""), _ => None }.cloned() }
                        let mut v = v.lock().expect("lock");
                        let old = std::mem::replace(&mut v.agents, a);
                        let news: Vec<_> = if v.known { news(&old, &v.agents) } else { vec![] };
                        v.news.extend(news);
                        (v.known, v.problem) = (true, None);
                    }
                    Err(e) => v.lock().expect("lock").problem = Some(e),
                }
                wake();
                tokio::select! { () = tokio::time::sleep(Duration::from_secs(5)) => {} () = l.notified() => {} }
            }
        });
        Self { view, look, _task: Task(task) }
    }

    pub fn view(&self) -> std::sync::MutexGuard<'_, View> { self.view.lock().expect("lock") }

    pub fn refresh(&self) { self.look.notify_one() }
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
        let a = parse(&format!("{LIST}{told}\nRG:end\n"));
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
    fn an_older_claude_is_found_by_its_program() {
        for told in ["", "error: unknown command 'agents'"] {
            let a = parse(&format!("{LIST}{told}\nRG:end\n"));
            let claude: Vec<_> = a.iter().filter(|a| a.kind == Kind::Claude).map(|a| a.pid.unwrap()).collect();
            assert_eq!({ let mut c = claude; c.sort_unstable(); c }, [502, 602, 802]);
        }
        assert!(parse("").is_empty() && parse("RG:now\nx y\nRG:processes\n1 1 a b c\nRG:end").is_empty());
    }

    #[test]
    fn reads_usage_and_tells_news() {
        let u = usage("RG:claude s-1\n\"totalCostUSD\":12.5\n\"model\":\"claude-opus-5-6\"\n\"usage\":{\"input_tokens\":2,\"cache_creation_input_tokens\":1000,\"cache_read_input_tokens\":200000,\"output\nRG:claude s-2\n\n\n\nRG:codex\n{\"payload\":{\"type\":\"token_count\",\"info\":{\"last_token_usage\":{\"total_tokens\":5000}},\"rate_limits\":{\"primary\":{\"used_percent\":42.0,\"window_minutes\":300,\"resets_at\":1000},\"secondary\":null}}}\nRG:end\n");
        assert_eq!(u["s-1"], Usage { model: "claude-opus-5-6".into(), context: 201_002, cost: Some(12.5), limits: vec![] });
        assert_eq!((u.len(), u[""].context, &u[""].limits[..]), (2, 5000, &[Limit { minutes: 300, percent: 42.0, resets: Some(1000) }][..]));

        let one = parse(&format!("{LIST}{}\nRG:end", r#"[{"pid":502,"sessionId":"s","status":"busy"}]"#));
        let two = parse(&format!("{LIST}{}\nRG:end", r#"[{"pid":502,"sessionId":"s","status":"idle"}]"#));
        assert_eq!((news(&one, &two).len(), news(&two, &one).len(), news(&two, &two).len(), news(&[], &two).len()), (1, 0, 0, 0));
    }
}
