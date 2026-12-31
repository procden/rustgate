//! One copy, from the first look into the mailbox to the end.

use std::{path::{Path, PathBuf}, sync::Arc, time::{Duration, SystemTime, UNIX_EPOCH}};

use anyhow::{Context as _, Result, ensure};
use tokio::sync::Notify;

use crate::{Existing, Folder, Job, Link, Phase, Role, Source, Try, VERSION, copy::{self, Ask, Final, Shared, Taker}, file, link::{self, Keep, Open}, read, write};

/// Named by whoever works on a copy now. An older process that still hangs on a dead connection gives way.
const TURN: &str = "turn";
const LOG: &str = "log";

pub fn now() -> i64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64) }

fn job(dir: &Path) -> Result<Job> {
    let j: Job = read(dir, file::JOB).context("there is nothing to do here")?;
    ensure!(j.version == VERSION, "RustGate and its helper are of different versions");
    ensure!(!j.id.is_empty() && j.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && j.token.len() >= 32, "not a job");
    Ok(j)
}

/// Where keys and notes are kept. A folder shared through a remote desktop is no place for them.
fn work(_dir: &Path, _id: &str) -> Result<PathBuf> {
    #[cfg(not(windows))]
    return Ok(_dir.to_owned());
    #[cfg(windows)]
    {
        let w = std::env::temp_dir().join("RustGate-copy").join(_id);
        std::fs::create_dir_all(&w)?;
        Ok(w)
    }
}

/// Keeps notes on this server for when something goes wrong, as nobody sees what the helper says there.
#[cfg_attr(not(windows), allow(unused_variables, reason = "RustGate sees everything there"))]
pub fn note(text: &str) {
    #[cfg(windows)]
    {
        use std::io::Write as _;
        let Some(dir) = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("RustGate")) else { return };
        let file = dir.join("log.txt");
        let full = file.metadata().is_ok_and(|m| m.len() > 200_000);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).write(true).append(!full).truncate(full).open(file) { let _ = writeln!(f, "{} {} {text}", now(), std::process::id()); }
    }
}

struct Answers(PathBuf, Shared);
impl Ask for Answers {
    async fn ask(&mut self, path: &str) -> Result<Existing> {
        loop {
            if let Some(a) = read(&self.0, file::ANSWER) { return Ok(a) }
            self.1.with(|s| s.phase = Phase::Conflict(path.into()));
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }
}

/// Which side this is.
enum Part { Give(Vec<PathBuf>), Take(Box<Taker<Answers>>) }

impl Part {
    /// Copies over one connection.
    async fn over(&mut self, o: Open, token: &str, s: &Shared) -> Result<()> {
        let watch = link::watch(&o.keep, s);
        let gives = matches!(self, Part::Give(_));
        let end = match self { Part::Give(p) => copy::give(o.r, o.w, token, p, s).await, Part::Take(t) => t.take(o.r, o.w, token).await };
        o.keep.end(gives, end.is_ok()).await;
        if let Some(w) = watch { w.abort() }
        end
    }
}

/// Writes the status, and tells when the work must end.
fn attend(dir: PathBuf, turn: String, until: i64, s: Shared, stop: Arc<Notify>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // What the mailbox says, once it has been written.
        let mut last = None;
        let mut n = 0u64;
        let mut trouble = String::new();
        loop {
            let st = s.with(|s| { s.beat = n / 8; s.clone() });
            if last.as_ref() != Some(&st) {
                match write(&dir, file::STATUS, &st) {
                    Ok(()) => { if !trouble.is_empty() { note("the status is written again"); trouble.clear() } last = Some(st) }
                    Err(e) => { let e = format!("the status cannot be written: {e}"); if e != trouble { note(&e); trouble = e } }
                }
            }
            let other = std::fs::read_to_string(dir.join(TURN)).is_ok_and(|t| !t.is_empty() && t != turn);
            if dir.join(file::STOP).exists() || other || now() > until { stop.notify_one() }
            n += 1;
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
}

async fn part(j: &Job, dir: &Path, work: &Path, s: &Shared) -> Result<Part> {
    Ok(match &j.role {
        Role::Send(from) => {
            let paths = match from { Source::Paths(p) => p.iter().map(PathBuf::from).collect(), Source::Clipboard => desktop::copied()? };
            ensure!(!paths.is_empty(), "there are no files to copy");
            s.with(|s| s.name = copy::label(&paths));
            Part::Give(paths)
        }
        Role::Receive { folder, existing } => {
            let folder = match folder {
                // As in a terminal, everything starts at the home folder.
                Folder::Path(p) => match p.strip_prefix("~/").unwrap_or(if p == "~" { "" } else { p }) { p if Path::new(p).is_absolute() => p.into(), p => std::env::home_dir().context("this account has no home folder")?.join(p) },
                Folder::Ask => { s.with(|s| s.phase = Phase::Asking); note("asks for a folder"); let f = tokio::task::spawn_blocking(desktop::folder).await??; note(if f.is_some() { "a folder was chosen" } else { "no folder was chosen" }); f.context("no folder was chosen")? }
            };
            // The question is answered, and RustGate waits to hear so before it goes on.
            s.with(|s| (s.phase, s.folder) = (Phase::Ready, folder.display().to_string()));
            Part::Take(Box::new(Taker { folder, existing: *existing, ask: Answers(dir.into(), s.clone()), log: work.join(LOG), shared: s.clone() }))
        }
    })
}

/// Waits for a way that was not tried yet.
async fn way(dir: &Path, last: u32) -> Try {
    loop {
        if let Some(t) = read::<Try>(dir, file::LINK).filter(|t| t.number > last) { return t }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Tries the ways one after the other until one works, and then keeps to it whatever happens.
async fn travel(j: &Job, dir: &Path, work: &Path, p: &mut Part, s: &Shared) -> Result<()> {
    let mut last = 0;
    loop {
        let t = way(dir, last).await;
        last = t.number;
        s.with(|s| (s.phase, s.address) = (Phase::Connecting, None));
        let why = tokio::select! {
            r = one_way(&t.link, j, dir, work, p, s) => match r { Ok(()) => return Ok(()), Err(e) if e.is::<Final>() => return Err(e), Err(e) => format!("{e:#}") },
            // RustGate has given up on this way itself.
            _ = way(dir, last) => continue,
        };
        s.with(|s| (s.phase, s.address) = (Phase::Unreachable(why), None));
    }
}

async fn one_way(l: &Link, j: &Job, dir: &Path, work: &Path, p: &mut Part, s: &Shared) -> Result<()> {
    let relay = match l { Link::Listen { relay } | Link::Dial { relay, .. } => *relay, Link::Ssh { .. } => false };
    let end = if let Link::Ssh { .. } = l {
        #[cfg(windows)]
        for f in [file::KEY, file::HOSTS] { std::fs::copy(dir.join(f), work.join(f)).context("the key for this copy is missing")?; }
        #[cfg(not(windows))]
        let _ = dir;
        None
    } else { Some(link::endpoint(relay, matches!(l, Link::Listen { .. })).await?) };
    if let (Link::Listen { .. }, Some(e)) = (l, &end) { let a = link::address(e)?; s.with(|s| s.address = Some(a)) }
    let (mut met, mut pause) = (false, 1);
    loop {
        let o = match (l, &end) {
            (Link::Ssh { host, port, user }, _) => link::over_ssh(work, host, *port, user).await,
            (Link::Dial { address, .. }, Some(e)) => link::dial(e, address).await,
            (_, Some(e)) => link::accept(e).await,
            _ => unreachable!("every other way has an endpoint"),
        };
        let r = match o {
            Ok(o) => {
                let before = s.with(|s| s.done);
                let r = p.over(o, &j.token, s).await;
                // Someone else who knocks here is no reason to stop.
                if matches!(l, Link::Listen { .. }) && !met && s.with(|s| s.phase == Phase::Connecting) { continue }
                met = true;
                if s.with(|s| s.done) > before { pause = 1 }
                r
            }
            Err(e) => Err(e),
        };
        match r {
            Ok(()) => return Ok(()),
            Err(e) if e.is::<Final>() || !met && !matches!(l, Link::Listen { .. }) => return Err(e),
            Err(_) => {}
        }
        s.with(|s| s.phase = Phase::Connecting);
        tokio::time::sleep(Duration::from_secs(pause)).await;
        pause = (pause * 2).min(30);
    }
}

/// Does the work and leaves the result in the mailbox. `served` is the connection of someone who signed in with the temporary key.
pub async fn work_on(dir: &Path, served: bool) -> Result<()> {
    let j = job(dir)?;
    ensure!(now() <= j.until, "this copy is too old");
    let work = work(dir, &j.id)?;
    let s = Shared::default();
    let turn = format!("{} {:?}", std::process::id(), SystemTime::now());
    let _ = std::fs::write(dir.join(TURN), &turn);
    let stop = Arc::new(Notify::new());
    let ssh = link::has_ssh().await;
    s.with(|s| s.ssh = ssh);
    let attends = attend(dir.into(), turn.clone(), j.until, s.clone(), stop.clone());
    let end = tokio::select! {
        r = async {
            let mut p = part(&j, dir, &work, &s).await.map_err(|e| Final(format!("{e:#}")))?;
            if !served { return travel(&j, dir, &work, &mut p, &s).await }
            use tokio::io::AsyncWriteExt as _;
            let mut out = tokio::io::stdout();
            out.write_all(link::START).await?;
            out.flush().await?;
            p.over(Open { r: Box::new(tokio::io::stdin()), w: Box::new(out), keep: Keep::Nothing }, &j.token, &s).await
        } => Some(r),
        () = stop.notified() => None,
    };
    // From here on nobody else writes the status.
    attends.abort();
    let _ = attends.await;
    let mine = std::fs::read_to_string(dir.join(TURN)).map_or(true, |t| t == turn);
    s.with(|s| match &end {
        Some(Ok(())) => s.phase = Phase::Done,
        Some(Err(e)) if e.is::<Final>() => s.phase = Phase::Failed(format!("{e:#}")),
        // The other side comes back by itself.
        Some(Err(_)) => s.phase = Phase::Connecting,
        None => s.phase = Phase::Stopped,
    });
    // Whoever took over tells the rest, and still needs everything.
    if !mine { return Ok(()) }
    if end.is_none() { s.clean() }
    let st = s.with(|s| s.clone());
    // The secrets go first: whoever reads that the copy has ended can rely on it.
    let forget = || for f in [file::KEY, file::HOSTS, file::ALLOW, file::LINK] { let _ = std::fs::remove_file(dir.join(f)); let _ = std::fs::remove_file(work.join(f)); };
    #[cfg(unix)]
    let mut closed = Ok(());
    if st.phase.over() {
        forget();
        #[cfg(unix)]
        if served { closed = crate::keys::forget(None, &j.id) }
    }
    note(&format!("ends: {:?}, {} of {} files", st.phase, st.files.0, st.files.1));
    // If the desktop is disconnected right now, the last word waits until it is back. RustGate clears the folder away when it needs no answer.
    for _ in 0..300 {
        if write(dir, file::STATUS, &st).is_ok() || !dir.exists() && dir.parent().is_some_and(Path::exists) { break }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    if st.phase.over() {
        // Once more for a desktop that was disconnected until now.
        forget();
        #[cfg(windows)]
        let _ = std::fs::remove_dir_all(&work);
    }
    #[cfg(unix)]
    closed?;
    Ok(())
}

/// Year, month and day of a day counted from 1970.
#[cfg(unix)]
fn date(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let d = z.rem_euclid(146_097);
    let y = (d - d / 1460 + d / 36_524 - d / 146_096) / 365;
    let n = d - (365 * y + y / 4 - y / 100);
    let m = (5 * n + 2) / 153;
    let month = if m < 10 { m + 3 } else { m - 9 };
    format!("{:04}{month:02}{:02}", y + era * 400 + i64::from(month <= 2), n - (153 * m + 2) / 5 + 1)
}

/// Lets the temporary key in, for nothing but this copy.
#[cfg(unix)]
pub fn allow(dir: &Path) -> Result<()> {
    let j = job(dir)?;
    let key = std::fs::read_to_string(dir.join(file::ALLOW))?;
    let mut words = key.split_whitespace();
    let (Some("ssh-ed25519"), Some(k)) = (words.next(), words.next()) else { anyhow::bail!("not a key") };
    ensure!(k.chars().all(|c| c.is_ascii_alphanumeric() || "+/=".contains(c)), "not a key");
    let quoted = |p: &Path| -> Result<String> { let p = p.to_str().filter(|p| !p.contains(['\'', '"', '\\', '\n'])).context("the home folder has a name that does not work here")?; Ok(format!("'{p}'")) };
    let command = format!("{} serve {}", quoted(&std::env::current_exe()?)?, quoted(&dir.canonicalize()?)?);
    // The date is meant in the time of the server, so a day more is given. The job itself ends to the second.
    let line = format!("restrict,expiry-time=\"{}\",command=\"{command}\" ssh-ed25519 {k}", date(j.until.div_euclid(86_400) + 2));
    crate::keys::allow(None, &j.id, &line)?;
    Ok(())
}

#[cfg(unix)]
pub fn forget(dir: &Path) -> Result<()> { crate::keys::forget(None, &job(dir)?.id)?; Ok(()) }

/// Starts the work on its own, so that it goes on when the one who started it leaves.
#[cfg(unix)]
pub fn start(dir: &Path) -> Result<()> {
    use std::{os::unix::process::CommandExt as _, process::Stdio};
    job(dir)?;
    std::process::Command::new(std::env::current_exe()?).arg("run").arg(dir.canonicalize()?).current_dir("/").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn()?;
    Ok(())
}

#[cfg(windows)]
mod desktop {
    use std::path::PathBuf;
    use anyhow::Result;
    use windows::Win32::{System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard}, UI::Shell::{DragQueryFileW, HDROP}};

    const FILES: u32 = 15;

    /// The files that were copied with Ctrl+C.
    pub fn copied() -> Result<Vec<PathBuf>> {
        // Another program may hold the clipboard for a moment.
        for n in 0.. {
            // SAFETY: closed below, on this thread.
            match unsafe { OpenClipboard(None) } { Ok(()) => break, Err(e) if n > 40 => return Err(e.into()), Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)) }
        }
        let mut out = vec![];
        // SAFETY: the handle belongs to the clipboard, which stays open until it is no longer used.
        unsafe {
            if let Ok(h) = GetClipboardData(FILES) {
                let h = HDROP(h.0);
                for i in 0..DragQueryFileW(h, u32::MAX, None) {
                    let mut b = vec![0; DragQueryFileW(h, i, None) as usize + 1];
                    let n = DragQueryFileW(h, i, Some(&mut b)) as usize;
                    out.push(PathBuf::from(<std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(&b[..n])));
                }
            }
            let _ = CloseClipboard();
        }
        Ok(out)
    }

    #[allow(clippy::unnecessary_wraps, reason = "elsewhere this fails")]
    pub fn folder() -> Result<Option<PathBuf>> { Ok(rfd::FileDialog::new().set_title("Choose where RustGate puts the files").pick_folder()) }
}

#[cfg(not(windows))]
mod desktop {
    use std::path::PathBuf;
    use anyhow::{Result, bail};
    pub fn copied() -> Result<Vec<PathBuf>> { bail!("only a Windows desktop has copied files") }
    pub fn folder() -> Result<Option<PathBuf>> { bail!("only a Windows desktop can ask for a folder") }
}

#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn dates() { for (d, s) in [(0, "19700101"), (59, "19700301"), (11_016, "20000229"), (20_819, "20270101"), (20_818, "20261231")] { assert_eq!(super::date(d), s) } }
}
