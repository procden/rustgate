//! Tells RustGate which AI agents run on this desktop, and does small things there that the user asks for.
//!
//! The answer has the form that the scripts of RustGate give on servers with SSH, see `agents.sh` and `usage.sh`.
//! Command lines stay here, as those can hold secrets, and so does everything that was written to an agent.

use std::{collections::HashMap, fmt::Write as _, io::{Read as _, Seek as _, SeekFrom}, path::{Path, PathBuf}, process::{Command, Stdio}, time::{Duration, Instant, SystemTime}};

use anyhow::{Context as _, Result, ensure};

use crate::{Order, Wish, file, read, run::now};

pub const AGENTS: [&str; 10] = ["claude", "codex", "gemini", "opencode", "aider", "goose", "cursor-agent", "copilot", "amp", "qwen"];
/// Reading more of a conversation than this takes too long.
const TAIL: u64 = 4_000_000;

struct Process { pid: u32, parent: u32, started: i64, program: String, line: String }

/// Which agent this is, by its program or by the package that `node` or `python` runs.
fn agent(program: &str, line: &str) -> Option<&'static str> {
    let path = program.to_lowercase().replace('/', "\\");
    // The desktop apps of the same names are no agents.
    if ["\\windowsapps\\", "\\anthropicclaude\\", "\\resources\\app"].iter().any(|p| path.contains(p)) { return None }
    let name = path.rsplit('\\').next().unwrap_or("").trim_end_matches(".exe");
    if let Some(a) = AGENTS.iter().find(|a| **a == name) { return Some(a) }
    if !["node", "bun", "deno"].contains(&name) && !name.starts_with("python") { return None }
    // What runs is the first word after the program that is a path.
    let line = line.to_lowercase().replace('/', "\\");
    let line = line.strip_prefix('"').and_then(|l| l.split_once('"')).or_else(|| line.split_once(' ')).map_or("", |l| l.1);
    let what = line.split(['"', ' ']).find(|w| w.contains('\\') || w.ends_with(".js")).unwrap_or("");
    [("\\claude-code\\", "claude"), ("@openai\\codex\\", "codex"), ("\\gemini-cli\\", "gemini"), ("\\opencode", "opencode"), ("\\aider", "aider"), ("@github\\copilot\\", "copilot"), ("@sourcegraph\\amp\\", "amp"), ("\\qwen-code\\", "qwen")]
        .iter().find(|(p, _)| what.contains(p)).map(|(_, a)| *a)
}

/// Where a program is, as the command line would find it.
fn find(name: &str) -> Option<PathBuf> {
    let home = std::env::home_dir();
    let more = [".local/bin", ".bun/bin", ".cargo/bin", "AppData/Roaming/npm", "scoop/shims"].iter().filter_map(|d| Some(home.as_ref()?.join(d)));
    let ends: &[&str] = if cfg!(windows) { &[".exe", ".cmd"] } else { &[""] };
    std::env::split_paths(&std::env::var_os("PATH")?).filter(|d| d.is_absolute()).chain(more).flat_map(|d| ends.iter().map(move |e| d.join(format!("{name}{e}")))).find(|f| f.is_file())
}

/// Without a window of its own.
fn quiet(program: &Path) -> Command {
    let mut c = Command::new(program);
    c.stdin(Stdio::null()).stderr(Stdio::null()).stdout(Stdio::piped());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
    c
}

/// What a program says, as far as it is of use, and nothing if it takes too long.
fn output(mut c: Command, most: u64) -> Option<Vec<u8>> {
    let mut child = c.spawn().ok()?;
    let out = child.stdout.take()?;
    let reads = std::thread::spawn(move || { let mut b = vec![]; let _ = out.take(most).read_to_end(&mut b); b });
    let end = Instant::now() + Duration::from_secs(15);
    // It also ends when nobody reads the rest.
    while !reads.is_finished() && Instant::now() < end { std::thread::sleep(Duration::from_millis(20)) }
    let done = reads.is_finished();
    let _ = child.kill();
    let _ = child.wait();
    // What it started may still hold the other end, so there is no waiting for it.
    if done { reads.join().ok() } else { None }
}

fn tail(file: &Path, most: u64) -> Option<String> {
    let mut f = std::fs::File::open(file).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(most))).ok()?;
    let mut b = vec![];
    f.take(most).read_to_end(&mut b).ok()?;
    Some(String::from_utf8_lossy(&b).into_owned())
}

/// The conversations of Codex of the last days, the newest first.
fn rollouts(home: &Path) -> Vec<(SystemTime, PathBuf)> {
    let root = std::env::var_os("CODEX_HOME").map_or_else(|| home.join(".codex"), PathBuf::from).join("sessions");
    let folders = |d: PathBuf| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path());
    let since = SystemTime::now() - Duration::from_secs(8 * 86_400);
    // By year, month and day.
    let mut out: Vec<_> = folders(root).flat_map(folders).flat_map(folders).flat_map(folders)
        .filter(|f| f.extension().is_some_and(|e| e == "jsonl") && name(f).starts_with("rollout-"))
        .filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f))).filter(|f| f.0 > since).collect();
    out.sort_by(|a, b| b.cmp(a));
    out
}

fn name(f: &Path) -> String { f.file_stem().unwrap_or_default().to_string_lossy().into_owned() }

fn value(line: &str) -> Option<serde_json::Value> { serde_json::from_str(line).ok() }

/// The folder of a conversation of Codex, which is in its first line.
fn folder(file: &Path) -> Option<String> {
    let mut b = vec![];
    std::fs::File::open(file).ok()?.take(200_000).read_to_end(&mut b).ok()?;
    value(String::from_utf8_lossy(&b).lines().next()?)?["payload"]["cwd"].as_str().map(|f| f.replace(['\n', '\r'], ""))
}

fn agents(processes: &[Process], home: &Path, claude: &str, installed: &[&str], now: i64) -> String {
    let mut out = format!("RG:now\n{now} 0\nRG:processes\n");
    for p in processes { let _ = writeln!(out, "{} {} {} {} -", p.pid, p.parent, format_args!("00:{}", (now - p.started).max(0)), agent(&p.program, &p.line).unwrap_or("-")); }
    let by: HashMap<u32, &Process> = processes.iter().map(|p| (p.pid, p)).collect();
    // Its helpers have the same name. The one on top is the agent.
    let mut codex: Vec<_> = processes.iter().filter(|p| agent(&p.program, &p.line) == Some("codex")).filter(|p| {
        let mut at = p.parent;
        for _ in 0..20 { let Some(a) = by.get(&at) else { break }; if agent(&a.program, &a.line) == Some("codex") { return false } at = a.parent }
        true
    }).collect();
    codex.sort_by_key(|p| -p.started);
    // Which one writes which conversation is not known here, so the newest go together.
    let first = codex.iter().map(|p| p.started).min().unwrap_or(0);
    let talks: Vec<_> = rollouts(home).into_iter().filter(|(t, _)| t.duration_since(SystemTime::UNIX_EPOCH).is_ok_and(|t| t.as_secs() as i64 >= first)).take(codex.len()).collect();
    let (mut places, mut notes) = (String::new(), String::new());
    for (p, (_, f)) in codex.iter().zip(&talks) {
        if let Some(d) = folder(f) { let _ = writeln!(places, "{} - {d}", p.pid); }
        let t = tail(f, 1_000_000).unwrap_or_default();
        let state = t.lines().rev().find_map(|l| ["task_started", "turn_started", "task_complete", "turn_complete", "turn_aborted"].into_iter().find(|e| l.contains(&format!("\"type\":\"{e}\"")))).unwrap_or("-");
        let _ = writeln!(notes, "{} {state} {}", p.pid, name(f));
    }
    let _ = write!(out, "RG:places\n{places}RG:installed\n{}\nRG:codex\n{notes}RG:claude\n{}\nRG:end\n", installed.join("\n"), claude.trim());
    out
}

/// Tokens, cost and limits. Only numbers and names of models and plans, nothing that was written.
fn usage(home: &Path, claude: &str) -> String {
    let mut out = String::new();
    let config = std::env::var_os("CLAUDE_CONFIG_DIR").map_or_else(|| home.join(".claude"), PathBuf::from);
    let told = value(claude);
    let ids = told.iter().filter_map(|v| v.as_array()).flatten().filter_map(|v| v["sessionId"].as_str()).filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    let projects: Vec<_> = std::fs::read_dir(config.join("projects")).into_iter().flatten().flatten().map(|e| e.path()).collect();
    for id in ids.take(30) {
        let Some(t) = projects.iter().map(|p| p.join(format!("{id}.jsonl"))).find(|f| f.is_file()).and_then(|f| tail(&f, TAIL)) else { continue };
        let _ = writeln!(out, "RG:claude {id}");
        if let Some(c) = t.lines().rev().filter(|l| l.contains("\"type\":\"cost-state\"")).find_map(|l| cost(&value(l)?)) { let _ = writeln!(out, "\"totalCostUSD\":{c}"); }
        for v in t.lines().rev().filter(|l| l.contains("\"type\":\"assistant\"")).filter_map(value) {
            let m = &v["message"];
            let Some(model) = m["model"].as_str().filter(|m| m.starts_with("claude") && v["isSidechain"] != true) else { continue };
            let n = |k: &str| m["usage"][k].as_u64().unwrap_or(0);
            let _ = writeln!(out, "\"model\":\"{model}\"\n\"usage\":{{\"input_tokens\":{},\"cache_creation_input_tokens\":{},\"cache_read_input_tokens\":{}", n("input_tokens"), n("cache_creation_input_tokens"), n("cache_read_input_tokens"));
            break;
        }
    }
    for (_, f) in rollouts(home).into_iter().take(8) {
        let Some(t) = tail(&f, 2_000_000) else { continue };
        let counts = || t.lines().rev().filter(|l| l.contains("\"token_count\""));
        if let Some(l) = counts().find(|l| l.contains("\"rate_limits\":{")).or_else(|| counts().next()) { let _ = writeln!(out, "RG:codex {}\n{l}", name(&f)); }
    }
    out
}

/// It may be anywhere in the line.
fn cost(v: &serde_json::Value) -> Option<f64> {
    match v { serde_json::Value::Object(m) => m.get("totalCostUSD").and_then(serde_json::Value::as_f64).or_else(|| m.values().find_map(cost)), _ => None }
}

fn git(folder: &Path, args: &[&str]) -> Option<String> {
    let mut c = quiet(&find("git").or_else(|| Some(PathBuf::from(r"C:\Program Files\Git\cmd\git.exe")).filter(|g| g.is_file()))?);
    // Without the programs that a project can name for showing its files, and without getting in the way of the agent.
    c.current_dir(folder).envs([("LC_ALL", "C"), ("GIT_OPTIONAL_LOCKS", "0"), ("GIT_PAGER", "cat")]).args(["-c", "core.fsmonitor=false", "-c", "core.quotePath=false"]).args(args);
    output(c, 400_000).map(|b| String::from_utf8_lossy(&b).into_owned())
}

fn top(folder: &Path) -> Option<PathBuf> { git(folder, &["rev-parse", "--show-toplevel"]).map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()).map(PathBuf::from) }

fn head(top: &Path) -> String {
    let known = git(top, &["rev-parse", "-q", "--verify", "HEAD"]).is_some_and(|h| !h.trim().is_empty());
    // An empty folder, if nothing was ever committed.
    if known { "HEAD".into() } else { "4b825dc642cb6eb9a060e54bf8d69288fbee4904".into() }
}

fn changes(folder: &Path) -> String {
    if !folder.is_dir() { return "RG:folder\n".into() }
    if git(folder, &["--version"]).is_none() { return "RG:git\n".into() }
    let Some(top) = top(folder) else { return "RG:none\n".into() };
    let h = head(&top);
    let say = |a: &[&str]| git(&top, a).unwrap_or_default();
    let lines = |t: String| t.replace('\n', "?").replace('\0', "\n");
    let branch = Some(say(&["symbolic-ref", "-q", "--short", "HEAD"])).filter(|b| !b.trim().is_empty()).unwrap_or_else(|| say(&["rev-parse", "--short", "HEAD"]));
    format!("RG:ok {}\n{}\n{}RG:lines\n{}", branch.trim(), top.display(), lines(say(&["status", "--porcelain=v1", "-z", "--untracked-files=all"])), lines(say(&["diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--numstat", "-z", &h])))
}

fn difference(folder: &Path, path: &str, new: bool) -> Result<String> {
    let top = top(folder).context("this folder does not use git")?;
    // It names a file of this project and nothing else.
    ensure!(Path::new(path).components().all(|c| matches!(c, std::path::Component::Normal(_))), "not a file of this project");
    let here = format!("./{path}");
    Ok(if new { git(&top, &["diff", "--no-index", "--no-ext-diff", "--no-textconv", "--", "/dev/null", &here]) } else { git(&top, &["--literal-pathspecs", "diff", "--no-ext-diff", "--no-textconv", &head(&top), "--", path]) }.unwrap_or_default())
}

/// Opens a window with an agent in it, as the user would.
fn start(program: &str, folder: &str) -> Result<()> {
    ensure!(AGENTS.contains(&program), "this is not an agent");
    let folder = match folder { "" | "~" => std::env::home_dir().context("this account has no home folder")?, f => f.into() };
    ensure!(folder.is_dir(), "there is no such folder");
    let found = find(program).context("it is not installed")?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // With the window, and that stays when the agent ends, so that its last words can be read.
        Command::new("cmd").raw_arg(format!("/k \"\"{}\"\"", found.display())).current_dir(folder).creation_flags(0x0000_0010).spawn()?;
    }
    #[cfg(not(windows))]
    anyhow::bail!("only a Windows desktop can open a window for {}", found.display());
    #[cfg(windows)]
    Ok(())
}

fn obey(o: &Order) -> Result<String> {
    match &o.wish {
        Wish::Changes { folder } => Ok(changes(Path::new(folder))),
        Wish::Difference { folder, path, new } => difference(Path::new(folder), path, *new),
        Wish::Start { program, folder } => start(program, folder).map(|()| String::new()),
    }
}

/// In one step, so that nobody reads half of it. If that does not work there, the end of the text tells.
fn put(dir: &Path, name: &str, text: &str) -> bool {
    let new = dir.join(format!("{name}.new"));
    std::fs::write(&new, text).is_ok() && (std::fs::rename(&new, dir.join(name)).is_ok() || std::fs::write(dir.join(name), text).is_ok())
}

/// Goes on until RustGate says so, the connection has been away for a minute, or another one takes over.
pub fn watch(dir: &Path) -> Result<()> {
    let turn = format!("{} {}", std::process::id(), now());
    let there = dir.join(file::TURN);
    std::fs::write(&there, &turn)?;
    let home = std::env::home_dir().context("this account has no home folder")?;
    let (mut lost, mut last, mut look, mut counted, mut used) = (Instant::now(), 0, Instant::now(), None::<Instant>, String::new());
    loop {
        match std::fs::read_to_string(&there) {
            Ok(t) if t == turn => lost = Instant::now(),
            Ok(t) if !t.is_empty() => return Ok(()),
            _ if lost.elapsed() > Duration::from_secs(60) => return Ok(()),
            _ => {}
        }
        if dir.join(file::STOP).exists() { return Ok(()) }
        if let Some(o) = read::<Order>(dir, file::ORDER).filter(|o| o.number > last) {
            last = o.number;
            let (ok, text) = match obey(&o) { Ok(t) => ("ok", t), Err(e) => ("no", format!("{e:#}")) };
            put(dir, file::SAID, &format!("{last} {ok}\n{text}\nRG:done"));
            look = Instant::now();
        }
        if Instant::now() >= look {
            let claude = find("claude").and_then(|c| { let mut c = quiet(&c); c.args(["agents", "--json"]); output(c, 1_000_000) }).map(|b| String::from_utf8_lossy(&b).into_owned()).filter(|t| value(t).is_some_and(|v| v.is_array())).unwrap_or_default();
            let installed: Vec<&str> = AGENTS.into_iter().filter(|a| find(a).is_some()).collect();
            let list = processes();
            if counted.is_none_or(|t| t.elapsed() > Duration::from_secs(25)) { used = usage(&home, &claude); counted = Some(Instant::now()) }
            put(dir, file::AGENTS, &format!("{}RG:usage\n{used}RG:done", agents(&list, &home, &claude, &installed, now())));
            let some = list.iter().any(|p| agent(&p.program, &p.line).is_some());
            look = Instant::now() + Duration::from_secs(if some { 5 } else { 15 });
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

/// The programs that run in this session of Windows.
#[cfg(windows)]
fn processes() -> Vec<Process> {
    use windows::{Wdk::System::Threading::{NtQueryInformationProcess, PROCESSINFOCLASS}, Win32::{Foundation::{CloseHandle, FILETIME, HANDLE, UNICODE_STRING}, System::{Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS}, RemoteDesktop::ProcessIdToSessionId, Threading::{GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW}}}};

    struct Open(HANDLE);
    // SAFETY: opened below, and closed only here.
    impl Drop for Open { fn drop(&mut self) { let _ = unsafe { CloseHandle(self.0) }; } }
    // SAFETY: only asks for a number.
    let session = |pid| { let mut s = 0; unsafe { ProcessIdToSessionId(pid, &raw mut s) }.is_ok().then_some(s) };
    let mine = session(std::process::id());
    let mut out = vec![];
    // SAFETY: takes a list of what runs now.
    let Ok(list) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }).map(Open) else { return out };
    let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    // SAFETY: the entry knows its size.
    let mut more = unsafe { Process32FirstW(list.0, &raw mut e) }.is_ok();
    while more {
        let mut p = Process { pid: e.th32ProcessID, parent: e.th32ParentProcessID, started: now(), program: String::new(), line: String::new() };
        // SAFETY: as above.
        more = unsafe { Process32NextW(list.0, &raw mut e) }.is_ok();
        if session(p.pid) != mine { continue }
        // SAFETY: may be refused, for programs of others.
        let Ok(h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, p.pid) }).map(Open) else { continue };
        let (mut path, mut len) = (vec![0u16; 1024], 1024);
        // SAFETY: the length is that of the buffer.
        if unsafe { QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, windows::core::PWSTR(path.as_mut_ptr()), &raw mut len) }.is_ok() { p.program = String::from_utf16_lossy(&path[..len as usize]) }
        let mut t = [FILETIME::default(); 4];
        let [a, b, c, d] = &mut t;
        // SAFETY: four times to fill in.
        if unsafe { GetProcessTimes(h.0, a, b, c, d) }.is_ok() { p.started = ((u64::from(t[0].dwHighDateTime) << 32 | u64::from(t[0].dwLowDateTime)) / 10_000_000) as i64 - 11_644_473_600 }
        // Aligned for the text that stands at its beginning.
        let mut b = vec![0u64; 8200];
        let mut n = 0;
        // SAFETY: the size is that of the buffer. Number 60 is the command line, a text that points into the same buffer.
        unsafe {
            if NtQueryInformationProcess(h.0, PROCESSINFOCLASS(60), b.as_mut_ptr().cast(), (b.len() * 8) as u32, &raw mut n).is_ok() {
                let u = &*b.as_ptr().cast::<UNICODE_STRING>();
                if !u.Buffer.is_null() { p.line = String::from_utf16_lossy(std::slice::from_raw_parts(u.Buffer.0, usize::from(u.Length) / 2)) }
            }
        }
        out.push(p);
    }
    out
}

/// Only for tests, as elsewhere RustGate looks through SSH.
#[cfg(not(windows))]
fn processes() -> Vec<Process> { vec![] }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_agents_by_program_and_package() {
        for (p, l, a) in [
            (r"C:\Users\Ann Lee\.local\bin\claude.exe", "", Some("claude")),
            (r"C:\Program Files\nodejs\node.exe", r#""C:\Program Files\nodejs\node.exe" "C:\Users\a\AppData\Roaming\npm\node_modules\@openai\codex\bin\codex.js" --full-auto"#, Some("codex")),
            (r"C:\nodejs\node.exe", r"node C:\Users\a\npm\node_modules\@google\gemini-cli\dist\index.js", Some("gemini")),
            (r"C:\nodejs\node.exe", r"node server.js C:\x\claude-code\notes.txt", None),
            (r"C:\nodejs\node.exe", "node", None),
            (r"C:\Users\a\AppData\Local\AnthropicClaude\app-1.0\claude.exe", "", None),
            (r"C:\Program Files\WindowsApps\OpenAI.Codex_1\app\Codex.exe", "", None),
            (r"C:\Windows\notepad.exe", r"notepad C:\codex.js", None),
        ] { assert_eq!(agent(p, l), a, "{p} {l}") }
    }

    #[test]
    fn tells_what_agents_do_and_use() {
        let home = tempfile::tempdir().unwrap();
        let day = home.path().join(".codex/sessions/2026/12/31");
        std::fs::create_dir_all(&day).unwrap();
        let talk = "rollout-2026-12-31T10-00-00-0199aaaa-bbbb-7ccc-8ddd-eeeeffff0001";
        std::fs::write(day.join(format!("{talk}.jsonl")), concat!(
            r#"{"type":"session_meta","payload":{"cwd":"C:\\work\\my api"}}"#, "\n", r#"{"type":"event_msg","payload":{"type":"task_complete"}}"#, "\n",
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{},"rate_limits":{"primary":{"used_percent":7.0}}}}"#, "\n", r#"{"type":"event_msg","payload":{"type":"task_started"}}"#, "\n")).unwrap();
        let project = home.path().join(".claude/projects/C--work");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("aa-1.jsonl"), concat!(
            r#"{"type":"assistant","message":{"model":"claude-opus-5-6","content":"a secret","usage":{"input_tokens":5,"cache_read_input_tokens":1000,"cache_creation_input_tokens":20}}}"#, "\n",
            r#"{"type":"assistant","isSidechain":true,"message":{"model":"claude-haiku-5-5","usage":{"input_tokens":1}}}"#, "\n", r#"{"type":"cost-state","state":{"totalCostUSD":1.5}}"#, "\n")).unwrap();
        let p = |pid, parent, program: &str| Process { pid, parent, started: 1000, program: program.into(), line: "--token secret".into() };
        let claude = r#"[{"pid":7,"sessionId":"aa-1"},{"sessionId":"../../x"}]"#;
        let t = agents(&[p(5, 1, "codex.exe"), p(6, 5, "codex.exe"), p(8, 1, "explorer.exe")], home.path(), claude, &["claude", "codex"], 1065);
        assert_eq!(t, format!("RG:now\n1065 0\nRG:processes\n5 1 00:65 codex -\n6 5 00:65 codex -\n8 1 00:65 - -\nRG:places\n5 - C:\\work\\my api\nRG:installed\nclaude\ncodex\nRG:codex\n5 task_started {talk}\nRG:claude\n{claude}\nRG:end\n"));
        let u = usage(home.path(), claude);
        assert!(u.starts_with("RG:claude aa-1\n\"totalCostUSD\":1.5\n\"model\":\"claude-opus-5-6\"\n\"usage\":{\"input_tokens\":5,"), "{u}");
        assert!(u.contains(&format!("RG:codex {talk}\n{{\"type\":\"event_msg\"")) && !u.contains("secret") && !u.contains("RG:claude .."), "{u}");
    }

    /// With the real list of processes on Windows, and real programs.
    #[test]
    fn answers_through_the_folder() {
        let d = tempfile::tempdir().unwrap();
        let (dir, project) = (d.path().join("box"), d.path().join("a project"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let sh = |a: &[&str]| assert!(Command::new("git").args(a).current_dir(&project).stdout(Stdio::null()).status().unwrap().success());
        sh(&["init", "-q", "-b", "work"]);
        std::fs::write(project.join("a.txt"), "one\n").unwrap();
        let at = dir.clone();
        let watcher = std::thread::spawn(move || watch(&at));
        let wait = |name: &str, begin: &str| (0..150).find_map(|_| { std::thread::sleep(Duration::from_millis(200)); std::fs::read_to_string(dir.join(name)).ok().filter(|t| t.starts_with(begin) && t.ends_with("RG:done")) }).expect(name);
        let all = wait(file::AGENTS, "RG:now\n");
        assert!(all.contains("RG:end\nRG:usage\n"));
        #[cfg(windows)]
        assert!(all.lines().any(|l| l.starts_with(&format!("{} ", std::process::id()))), "{all}");
        let folder = project.display().to_string();
        let ask = |number, wish| { assert!(put(&dir, file::ORDER, &serde_json::to_string(&Order { number, wish }).unwrap())); wait(file::SAID, &format!("{number} ")) };
        let t = ask(1, Wish::Changes { folder: folder.clone() });
        assert!(t.starts_with("1 ok\nRG:ok work\n") && t.contains("\n?? a.txt\nRG:lines\n"), "{t}");
        assert!(ask(2, Wish::Difference { folder: folder.clone(), path: "a.txt".into(), new: true }).contains("\n+one\n"));
        assert!(ask(3, Wish::Difference { folder, path: "../box/turn".into(), new: true }).starts_with("3 no\nnot a file"));
        assert!(ask(4, Wish::Start { program: "cmd".into(), folder: "~".into() }).starts_with("4 no\nthis is not an agent"));
        std::fs::write(dir.join(file::STOP), "").unwrap();
        watcher.join().unwrap().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn reads_command_lines_of_windows() {
        let mut c = Command::new("cmd").args(["/c", "ping -n 20 127.0.0.1 >nul & rem mark-7391"]).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let p = processes().into_iter().find(|p| p.pid == c.id());
        let _ = c.kill();
        let p = p.unwrap();
        assert!(p.line.contains("mark-7391") && p.program.to_lowercase().ends_with(r"\cmd.exe") && p.parent == std::process::id() && (now() - p.started).abs() < 30);
    }
}
