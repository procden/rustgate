//! Working with agents on a server: pictures for them, and what they have changed.

use anyhow::{Context as _, Result, bail};

use rustgate_courier::Wish;

use crate::{agents::{Kind, Pass}, desktop::Caller, direct::{quoted, sh}, ssh::Access};

/// Where the agents are.
pub enum Reach { Server(Access), Desktop(Caller) }

const GONE: &str = "the connection broke";

async fn run(access: Access, script: &str, input: &[u8]) -> Result<String> { sh(&*access.0.await.context(GONE)?, script, input).await?.context(GONE) }

/// Only the user can read them there, and they go away after a week.
const PICTURE: &str = r#"umask 077; d="${XDG_CACHE_HOME:-$HOME/.cache}/rustgate/pictures"; mkdir -p "$d" && cd "$d" || exit 1
find . -type f -name 'picture-*.png' -mtime +7 -exec rm -f {} + 2>/dev/null
f="picture-$(date +%Y%m%d-%H%M%S)-$$.png"; cat > "$f" && echo "RG:$(pwd)/$f""#;

/// Puts a picture on the server and returns where it is.
pub async fn save_picture(access: Access, png: &[u8]) -> Result<String> {
    let told = run(access, PICTURE, png).await?;
    told.lines().find_map(|l| l.strip_prefix("RG:")).map(str::to_owned).context("the server answers with something else")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How { Added, Changed, Removed, Renamed }

/// A file that differs from the last commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub how: How,
    /// Git does not know this file yet.
    pub new: bool,
    /// Lines, if it is text and git has counted them.
    pub lines: Option<(u32, u32)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes { pub branch: String, /// The folder that the paths begin at.
    pub top: String, pub files: Vec<Change>, /// There are more than are listed.
    pub more: bool }

/// Git without the programs that a project can name for showing its files, and without getting in the way of the agent.
const GIT: &str = "export LC_ALL=C GIT_OPTIONAL_LOCKS=0 GIT_PAGER=cat; g() { git -c core.fsmonitor=false -c core.quotePath=false \"$@\"; }";
const MOST: usize = 500;

fn listing(folder: &str) -> String {
    format!(r#"{GIT}; cd {} || {{ echo RG:folder; exit 0; }}
command -v git >/dev/null 2>&1 || {{ echo RG:git; exit 0; }}
top=$(g rev-parse --show-toplevel 2>/dev/null) || {{ echo RG:none; exit 0; }}; cd "$top" || exit 1
h=HEAD; g rev-parse -q --verify HEAD >/dev/null || h=$(g hash-object -t tree /dev/null)
echo "RG:ok $(g symbolic-ref -q --short HEAD || g rev-parse --short HEAD)"; echo "$top"
g status --porcelain=v1 -z --untracked-files=all | head -c 400000 | tr '\0\n' '\n?'
echo RG:lines; g diff --no-ext-diff --no-textconv --no-renames --numstat -z $h | head -c 400000 | tr '\0\n' '\n?'"#, quoted(folder))
}

/// What differs from the last commit in the project that holds this folder.
pub async fn changes(to: Reach, folder: &str) -> Result<Changes> {
    read(&match to { Reach::Server(a) => run(a, &listing(folder), &[]).await?, Reach::Desktop(c) => c.ask(Wish::Changes { folder: folder.into() }).await? })
}

fn read(told: &str) -> Result<Changes> {
    let (head, rest) = told.split_once('\n').unwrap_or((told, ""));
    let branch = match head { "RG:folder" => bail!("this folder is not there any more"), "RG:git" => bail!("git is not installed on this server"), "RG:none" => bail!("this folder does not use git, so there is nothing to compare with"), h => h.strip_prefix("RG:ok ").context("the server answers with something else")?.to_owned() };
    let (files, lines) = rest.split_once("RG:lines\n").unwrap_or((rest, ""));
    let counted: std::collections::HashMap<&str, (u32, u32)> = lines.lines().filter_map(|l| { let mut w = l.splitn(3, '\t'); let (a, b) = (w.next()?.parse().ok()?, w.next()?.parse().ok()?); Some((w.next()?, (a, b))) }).collect();
    let mut l = files.lines();
    let mut out = Changes { branch, top: l.next().unwrap_or_default().to_owned(), ..Changes::default() };
    while let Some(line) = l.next() {
        let (Some(state), Some(path)) = (line.get(..2), line.get(3..)) else { continue };
        let how = match state { "??" => How::Added, s if s.contains('R') || s.contains('C') => { l.next(); How::Renamed }, s if s.contains('D') => How::Removed, s if s.starts_with('A') => How::Added, _ => How::Changed };
        if out.files.len() == MOST { out.more = true; break }
        out.files.push(Change { path: path.to_owned(), how, new: state == "??", lines: counted.get(path).copied() });
    }
    out.files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn comparing(folder: &str, c: &Change) -> String {
    let p = quoted(&c.path);
    // A path is always a path here, never an option or a pattern.
    let what = if c.new { format!("g diff --no-index --no-ext-diff --no-textconv -- /dev/null ./{p}") } else { format!("g --literal-pathspecs diff --no-ext-diff --no-textconv $h -- {p}") };
    format!(r#"{GIT}; cd {} && cd "$(g rev-parse --show-toplevel)" || exit 1
h=HEAD; g rev-parse -q --verify HEAD >/dev/null || h=$(g hash-object -t tree /dev/null)
{what} | head -c 300000; exit 0"#, quoted(folder))
}

/// How a file differs from the last commit, as git writes it, without the lines above the first change.
pub async fn difference(to: Reach, folder: &str, c: &Change) -> Result<String> {
    Ok(body(&match to { Reach::Server(a) => run(a, &comparing(folder, c), &[]).await?, Reach::Desktop(d) => d.ask(Wish::Difference { folder: folder.into(), path: c.path.clone(), new: c.new }).await? }))
}

fn body(told: &str) -> String {
    if let Some(i) = if told.starts_with("@@") { Some(0) } else { told.find("\n@@").map(|i| i + 1) } { return told[i..].to_owned() }
    if told.contains("\nBinary files ") { return "This is not a text file".into() }
    "Nothing in the text of the file is different".into()
}

/// The command that starts an agent so that it goes on when the connection ends.
pub fn start(kind: Kind, folder: &str, keep: Option<Keep>, name: &str, pass: Option<&Pass>) -> String {
    // A folder may begin at the home folder, which only the shell knows.
    let folder = match folder.trim() { "" | "~" => "~".into(), f => f.strip_prefix("~/").map_or_else(|| quoted(f), |rest| format!("~/{}", quoted(rest))) };
    let words = [format!("\"$(command -v {})\"", kind.program())].into_iter().chain(pass.map_or(vec![], |p| p.words(kind))).collect::<Vec<_>>().join(" ");
    format!("cd {folder} && {}", kept(keep, name, &words))
}

/// Runs a command in what keeps it running.
pub(crate) fn kept(keep: Option<Keep>, name: &str, words: &str) -> String {
    let name = quoted(&name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).take(40).collect::<String>());
    match keep { Some(Keep::Tmux) => format!("tmux new-session -s {name} {words}"), Some(Keep::Screen) => format!("screen -S {name} {words}"), None => words.into() }
}

/// Opens a window with an agent on a desktop.
pub async fn start_there(on: Caller, program: &str, folder: &str) -> Result<()> { on.ask(Wish::Start { program: program.into(), folder: folder.trim().into() }).await.map(|_| ()) }

/// What keeps a program running without a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keep { Tmux, Screen }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::{Agent, Place, State};

    #[test]
    fn starts_agents_that_stay() {
        assert_eq!(start(Kind::Claude, "~/my shop", Some(Keep::Tmux), "my shop.1", None), "cd ~/'my shop' && tmux new-session -s 'my-shop-1' \"$(command -v claude)\"");
        assert_eq!(start(Kind::Codex, "/srv/it's", Some(Keep::Screen), "a", None), r#"cd '/srv/it'\''s' && screen -S 'a' "$(command -v codex)""#);
        assert_eq!(start(Kind::Claude, " ", None, "a", None), "cd ~ && \"$(command -v claude)\"");
    }

    #[test]
    fn lets_only_one_session_in() {
        let p = Pass { dir: "/home/a b/x".into(), id: "7f".into() };
        assert_eq!(start(Kind::Claude, "/srv", None, "a", Some(&p)), r#"cd '/srv' && "$(command -v claude)" --allowedTools mcp__rustgate --mcp-config '{"mcpServers":{"rustgate":{"command":"/home/a b/x/rustgate-mcp","args":["mcp","7f"]}}}'"#);
        let mut a = Agent { kind: Kind::Codex, name: "Shop".into(), folder: "/srv".into(), state: State::Idle, place: Place::Nowhere, started: 0, since: None, pid: None, session: Some("s-1".into()), id: None, usage: None };
        let codex = r#"cd '/srv' && "$(command -v codex)" -c 'mcp_servers.rustgate.command="/home/a b/x/rustgate-mcp"' -c 'mcp_servers.rustgate.args=["mcp","7f"]' -c 'mcp_servers.rustgate.default_tools_approval_mode="approve"' -c 'mcp_servers.rustgate.tool_timeout_sec=1000'"#;
        assert_eq!(a.with(&p, None, "x").unwrap(), format!("{codex} resume 's-1'"));
        a.pid = Some(4);
        assert_eq!(a.with(&p, Some(Keep::Tmux), "x").unwrap(), format!("{codex} fork 's-1'"));
        (a.kind, a.place) = (Kind::Claude, Place::Tmux { pane: "%1".into(), session: "0".into() });
        assert!(a.with(&p, Some(Keep::Tmux), "x").unwrap().starts_with(r#"cd '/srv' && tmux new-session -s 'x' "$(command -v claude)" --resume 's-1' --fork-session --allowedTools"#));
        a.kind = Kind::Gemini;
        assert_eq!((a.takes(), a.with(&p, None, "x")), (false, None));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn tells_what_was_changed() {
        use std::{fs, process::{Command, Stdio}, io::Write as _};
        let d = tempfile::tempdir().unwrap();
        let (home, shop) = (d.path().join("home"), d.path().join("it's a shop"));
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(shop.join("src")).unwrap();
        let sh = |script: &str, input: &[u8]| {
            let mut c = Command::new("sh").arg("-c").arg(script).env("HOME", &home).env_remove("XDG_CACHE_HOME").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            let _ = c.stdin.take().unwrap().write_all(input);
            let o = c.wait_with_output().unwrap();
            assert!(o.status.success(), "{script}");
            String::from_utf8_lossy(&o.stdout).into_owned()
        };
        let git = |a: &[&str]| assert!(Command::new("git").args(a).current_dir(&shop).env("HOME", &home).env("GIT_CONFIG_NOSYSTEM", "1").stdout(Stdio::null()).status().unwrap().success());
        let folder = shop.join("src").display().to_string();
        let look = || read(&sh(&listing(&folder), b""));
        assert!(look().unwrap_err().to_string().contains("does not use git"));
        assert!(read(&sh(&listing("/no such folder"), b"")).is_err());
        git(&["init", "-q", "-b", "work"]);
        fs::write(shop.join("a.txt"), "one\ntwo\n").unwrap();
        // Before the first commit there is nothing to compare with, and that is no problem.
        git(&["add", "a.txt"]);
        assert_eq!(look().unwrap(), Changes { branch: "work".into(), top: shop.canonicalize().unwrap().display().to_string(), files: vec![Change { path: "a.txt".into(), how: How::Added, new: false, lines: Some((2, 0)) }], more: false });
        for (f, t) in [("gone.txt", "x\n"), ("old name.txt", "1\n2\n3\n4\n5\n"), ("src/سلام.txt", "a\n")] { fs::write(shop.join(f), t).unwrap() }
        git(&["add", "-A"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "first"]);
        assert_eq!(look().unwrap().files, []);
        fs::write(shop.join("a.txt"), "one\n2\nthree\n").unwrap();
        fs::remove_file(shop.join("gone.txt")).unwrap();
        git(&["mv", "old name.txt", "new name.txt"]);
        fs::write(shop.join("src/سلام.txt"), "b\n").unwrap();
        fs::write(shop.join("src/-n *.txt"), "new\nfile\n").unwrap();
        fs::write(shop.join("picture"), [0, 1, 2, 0]).unwrap();
        // A project must not be able to start programs just because someone looks at it.
        fs::write(shop.join("run.sh"), format!("#!/bin/sh\ntouch '{}'\n", d.path().join("ran").display())).unwrap();
        git(&["config", "core.fsmonitor", "sh run.sh"]);
        git(&["config", "diff.external", "sh run.sh"]);
        let c = look().unwrap();
        let got: Vec<_> = c.files.iter().map(|c| (c.path.as_str(), c.how, c.new, c.lines)).collect();
        assert_eq!(got, [
            ("a.txt", How::Changed, false, Some((2, 1))), ("gone.txt", How::Removed, false, Some((0, 1))), ("new name.txt", How::Renamed, false, Some((5, 0))), ("picture", How::Added, true, None),
            ("run.sh", How::Added, true, None), ("src/-n *.txt", How::Added, true, None), ("src/سلام.txt", How::Changed, false, Some((1, 1))),
        ]);
        let diff = |p: &str| body(&sh(&comparing(&folder, c.files.iter().find(|c| c.path == p).unwrap()), b""));
        assert_eq!(diff("a.txt"), "@@ -1,2 +1,3 @@\n one\n-two\n+2\n+three\n");
        assert_eq!(diff("src/-n *.txt"), "@@ -0,0 +1,2 @@\n+new\n+file\n");
        assert!(diff("src/سلام.txt").contains("+b"));
        assert_eq!(diff("picture"), "This is not a text file");
        assert!(!d.path().join("ran").exists());

        let told = sh(PICTURE, &[137, 80, 0, 255]);
        let path = std::path::PathBuf::from(told.trim().strip_prefix("RG:").unwrap());
        assert!(path.starts_with(home.join(".cache/rustgate/pictures")) && path.extension().is_some_and(|e| e == "png"));
        assert_eq!(fs::read(&path).unwrap(), [137, 80, 0, 255]);
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&path).unwrap().permissions()) & 0o777, 0o600);
    }
}
