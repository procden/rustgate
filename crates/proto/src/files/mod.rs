//! Files on a server, over SFTP or FTP: listing, changing and copying.
//!
//! Commands are answered in order by one connection. Copies run beside them, each on a
//! connection of its own, so browsing stays quick while large files are on their way.

mod copy;
pub(crate) use copy::numbered;
mod ftp;
pub mod list;
mod sftp;

use std::{path::Path, sync::{Arc, Mutex, mpsc as sync}};

use rustgate_core::{Connection, trust::TrustStore};
use tokio::{runtime::Handle, sync::{Notify, mpsc}, task::JoinSet};

use crate::{Event, Events, Task, parts, ssh};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Folder,
    #[default]
    File,
    /// A link, which may lead to a file or a folder.
    Link,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
    pub size: u64,
    /// Seconds since 1970.
    pub modified: Option<i64>,
    /// Unix permission bits.
    pub mode: Option<u32>,
    pub owner: String,
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// How many copies run at the same time.
    pub parallel: usize,
    /// Connections that download the parts of one large file.
    pub connections: usize,
    pub keep_times: bool,
}

#[derive(Debug)]
pub enum Command {
    /// The account's own folder.
    Home,
    List(String),
    /// Finds files below a folder whose name contains the text.
    Find(String, String),
    MakeFolder(String),
    Rename(String, String),
    /// Paths, and whether each is a folder. Folders are removed with everything in them.
    Remove(Vec<(String, bool)>),
    /// Like `Remove`, after making sure that these hold exactly so many files and bytes, as many as were copied from them.
    RemoveCopied(Vec<(String, bool)>, (usize, u64)),
    Mode(String, u32),
    /// Reads a small file to edit it.
    Read(String),
    Write(String, Vec<u8>),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    Done,
    Path(String),
    Entries(Vec<Entry>),
    /// Full paths, and whether the search stopped early.
    Found(Vec<(String, Entry)>, bool),
    /// The content, and when it was last changed.
    Content(Vec<u8>, Option<i64>),
}

#[derive(Debug)]
pub struct Reply { pub id: u64, pub result: Result<Answer, String> }

pub const MAX_EDIT: u64 = 2 * 1024 * 1024;
pub const MAX_FOUND: usize = 500;

/// What to do when the target of a copy exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy { Replace, Skip, Resume, KeepBoth }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobState {
    Waiting,
    Running,
    /// Stopped until [`FilesSession::decide`] says what to do about this existing file.
    Conflict(String),
    Done,
    Failed(String),
    Cancelled,
    /// Stopped, and can go on. Says what is needed for that, if anything.
    Paused(String),
}

impl JobState {
    /// Whether the worker that has the job should go on with it.
    fn runs(&self) -> bool { matches!(self, Self::Running | Self::Conflict(_)) }
}

/// One file or folder being copied.
#[derive(Clone, Debug)]
pub struct Job {
    pub id: u64,
    pub upload: bool,
    pub name: String,
    pub from: String,
    pub to: String,
    pub state: JobState,
    pub done: u64,
    pub total: u64,
    /// Files finished, and in all.
    pub files: (usize, usize),
    /// Files left out because they exist or are not regular files.
    pub skipped: usize,
    /// Bytes per second.
    pub rate: f64,
    pub(crate) policy: Option<Policy>,
    /// A worker still has it, even if it was stopped or queued again meanwhile.
    held: bool,
}

/// What a copy that did not end needs to start again elsewhere.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unfinished { pub upload: bool, pub from: String, pub to: String }

impl Job {
    pub(crate) fn new(id: u64, upload: bool, name: String, from: String, to: String) -> Self {
        Self { id, upload, name, from, to, state: JobState::Waiting, done: 0, total: 0, files: (0, 0), skipped: 0, rate: 0.0, policy: None, held: false }
    }

    /// Its path on this computer.
    pub fn here(&self) -> &Path { Path::new(if self.upload { &self.from } else { &self.to }) }

    /// Whether something that existed at the target had to be dealt with, or might have been.
    pub fn met_existing(&self) -> bool { self.policy.is_some() }

    pub fn active(&self) -> bool { matches!(self.state, JobState::Waiting | JobState::Running | JobState::Conflict(_)) }
}

#[derive(Default)]
pub(crate) struct Queue { jobs: Mutex<Vec<Job>>, changed: Notify }

impl Queue {
    pub fn with<R>(&self, id: u64, f: impl FnOnce(&mut Job) -> R) -> Option<R> { self.jobs.lock().expect("lock").iter_mut().find(|j| j.id == id).map(f) }

    /// Takes the next waiting job.
    fn next(&self) -> Option<Job> {
        let mut jobs = self.jobs.lock().expect("lock");
        let j = jobs.iter_mut().find(|j| j.state == JobState::Waiting && !j.held)?;
        (j.state, j.held) = (JobState::Running, true);
        Some(j.clone())
    }

    /// Whether the user stopped it.
    pub fn stopped(&self, id: u64) -> bool { self.with(id, |j| !j.state.runs()).unwrap_or(true) }
}

pub struct FilesSession {
    commands: mpsc::UnboundedSender<(u64, Command)>,
    pub replies: sync::Receiver<Reply>,
    queue: Arc<Queue>,
    next: u64,
    _task: Option<Task>,
}

/// The engine's side of a [`FilesSession`].
pub(crate) struct Server { commands: mpsc::UnboundedReceiver<(u64, Command)>, replies: sync::Sender<Reply>, queue: Arc<Queue>, options: Options }

impl FilesSession {
    pub(crate) fn new(options: Options) -> (Self, Server) {
        let (commands, rx) = mpsc::unbounded_channel();
        let (tx, replies) = sync::channel();
        let queue = Arc::<Queue>::default();
        (Self { commands, replies, queue: queue.clone(), next: 0, _task: None }, Server { commands: rx, replies: tx, queue, options })
    }

    pub fn open_ftp(rt: &Handle, c: Connection, trust: TrustStore, options: Options, events: Events) -> Self {
        let (mut session, server) = Self::new(options);
        session._task = Some(Task(rt.spawn(async move {
            let end = async {
                let source = ftp::Site::new(c, trust, &events).await?;
                // Signs in once here, so that a wrong password is reported as such.
                let first = source.sign_in(&events).await?;
                events.send(Event::Connected);
                server.serve_from(Source::Ftp(Arc::new(source)), Some(Remote::Ftp(Box::new(first))), events.clone()).await;
                Ok(())
            }.await;
            events.send(crate::closed(end));
        })));
        session
    }

    /// Queues a command and returns the id its reply will carry.
    pub fn send(&mut self, c: Command) -> u64 {
        self.next += 1;
        let _ = self.commands.send((self.next, c));
        self.next
    }

    /// Copies a file or a folder to `to`, which is the full path of the copy.
    pub fn copy(&mut self, upload: bool, from: String, to: String, policy: Option<Policy>) -> u64 {
        self.next += 1;
        let name = from.trim_end_matches(['/', '\\']).rsplit(if upload && cfg!(windows) { ['/', '\\'] } else { ['/', '/'] }).next().unwrap_or_default().to_owned();
        self.queue.jobs.lock().expect("lock").push(Job { policy, ..Job::new(self.next, upload, name, from, to) });
        self.queue.changed.notify_waiters();
        self.next
    }

    pub fn jobs(&self) -> Vec<Job> { self.queue.jobs.lock().expect("lock").clone() }

    /// Answers a conflict. With `all`, every other copy that is waiting or running follows it too.
    pub fn decide(&self, id: u64, policy: Policy, all: bool) {
        for j in self.queue.jobs.lock().expect("lock").iter_mut().filter(|j| j.id == id || all && j.active()) { j.policy = Some(policy) }
        self.queue.changed.notify_waiters();
    }

    pub fn cancel(&self, id: u64) {
        self.queue.with(id, |j| {
            // Nothing runs that would tidy up after a paused download.
            if matches!(j.state, JobState::Paused(_)) && !j.upload { for f in [parts::temp(j.to.as_ref()), parts::map(j.to.as_ref())] { let _ = std::fs::remove_file(f); } }
            if j.active() || matches!(j.state, JobState::Paused(_)) { j.state = JobState::Cancelled }
        });
        self.queue.changed.notify_waiters();
    }

    /// Stops a copy so that it can go on later.
    pub fn pause(&self, id: u64) {
        self.queue.with(id, |j| if j.active() { j.state = JobState::Paused(String::new()) });
        self.queue.changed.notify_waiters();
    }

    /// Copies that a broken connection or a pause left unfinished.
    pub fn unfinished(&self) -> Vec<Unfinished> {
        let left = |j: &&Job| !matches!(j.state, JobState::Done | JobState::Cancelled);
        self.queue.jobs.lock().expect("lock").iter().filter(left).map(|j| Unfinished { upload: j.upload, from: j.from.clone(), to: j.to.clone() }).collect()
    }

    /// Tries again, continuing files that were copied in part.
    pub fn retry(&self, id: u64) {
        self.queue.with(id, |j| if !j.active() { (j.state, j.policy, j.skipped) = (JobState::Waiting, Some(Policy::Resume), 0) });
        self.queue.changed.notify_waiters();
    }

    /// Forgets copies that have ended, except those from or into folders of this computer below `but`.
    pub fn clear(&self, but: &Path) { self.queue.jobs.lock().expect("lock").retain(|j| j.active() || matches!(j.state, JobState::Paused(_)) || j.here().starts_with(but)) }

    /// Ends and forgets copies from or into folders of this computer below this one.
    pub fn forget(&self, dir: &Path) {
        self.queue.jobs.lock().expect("lock").retain(|j| !j.here().starts_with(dir));
        self.queue.changed.notify_waiters();
    }
}

/// Opens connections to one server.
#[derive(Clone)]
pub(crate) enum Source { Ssh(Arc<ssh::Site>), Ftp(Arc<ftp::Site>) }

impl Source {
    async fn open(&self) -> Result<Remote, Problem> {
        Ok(match self {
            Self::Ssh(s) => Remote::Sftp(sftp::Sftp::open(&s.main).await?),
            Self::Ftp(s) => Remote::Ftp(Box::new(s.quietly().await?)),
        })
    }

    /// A connection of its own, for part of a file. Only separate connections make a download faster over long distances.
    async fn another(&self) -> Result<Remote, Problem> {
        if let Self::Ssh(s) = self && let Some(own) = s.another().await {
            let mut r = sftp::Sftp::open(&own).await?;
            r.own = Some(own);
            return Ok(Remote::Sftp(r));
        }
        self.open().await
    }
}

/// Why something did not work.
#[derive(Debug)]
pub(crate) enum Problem {
    /// The server said no. The connection is fine.
    Refused(String),
    /// The connection is gone.
    Lost(String),
    Cancelled,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self { Self::Refused(m) | Self::Lost(m) => f.write_str(m), Self::Cancelled => f.write_str("cancelled") }
    }
}

impl From<std::io::Error> for Problem { fn from(e: std::io::Error) -> Self { Self::Lost(format!("the connection broke: {e}")) } }

pub(crate) enum Remote { Sftp(sftp::Sftp), Ftp(Box<ftp::Ftp>) }

/// Sends each call to whichever protocol is in use.
macro_rules! both {
    ($(fn $name:ident($($arg:ident: $t:ty),*) -> $out:ty;)*) => { impl Remote { $(
        pub async fn $name(&mut self, $($arg: $t),*) -> Result<$out, Problem> { match self { Self::Sftp(r) => r.$name($($arg),*).await, Self::Ftp(r) => r.$name($($arg),*).await } }
    )* } };
}

both! {
    fn home() -> String;
    fn list(path: &str) -> Vec<Entry>;
    fn stat(path: &str) -> Entry;
    fn make_folder(path: &str) -> ();
    fn rename(from: &str, to: &str) -> ();
    fn remove_file(path: &str) -> ();
    fn remove_folder(path: &str) -> ();
    fn set_mode(path: &str, mode: u32) -> ();
    fn set_time(path: &str, time: i64) -> ();
    fn download(path: &str, offset: u64, sink: &mut copy::Sink<'_>) -> ();
    fn upload(path: &str, offset: u64, feed: &mut copy::Feed<'_>) -> ();
    fn keep_alive() -> ();
}

impl Remote {
    /// Downloads the parts it can claim until nothing is left for it to do.
    pub async fn download_parts(&mut self, path: &str, split: &copy::Split<'_>) -> Result<(), Problem> {
        match self { Self::Sftp(r) => r.download_parts(path, split).await, Self::Ftp(r) => r.download_parts(path, split).await }
    }

    /// Whether a download can start in the middle of a file.
    pub fn splits(&self) -> bool { match self { Self::Sftp(_) => true, Self::Ftp(r) => r.rest } }
}

/// `name` inside `folder`.
pub fn join(folder: &str, name: &str) -> String { if folder.ends_with('/') { format!("{folder}{name}") } else { format!("{folder}/{name}") } }

/// The folder that holds `path`; the top stays the top.
pub fn above(path: &str) -> &str { match path.trim_end_matches('/').rsplit_once('/') { Some(("", _)) | None => "/", Some((p, _)) => p } }

impl Server {
    pub async fn serve(self, source: Source, events: Events) { self.serve_from(source, None, events).await }

    async fn serve_from(mut self, source: Source, mut remote: Option<Remote>, events: Events) {
        let mut workers = JoinSet::new();
        for _ in 0..self.options.parallel.clamp(1, 8) { workers.spawn(copy::work(source.clone(), self.queue.clone(), self.options, events.clone())); }
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(30));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let (id, command) = tokio::select! {
                c = self.commands.recv() => match c { Some(c) => c, None => return },
                _ = tick.tick() => {
                    if let Some(r) = &mut remote && r.keep_alive().await.is_err() { remote = None }
                    continue;
                }
            };
            // Only reading is repeated after a broken connection: a change may already have been made.
            let again = matches!(command, Command::Home | Command::List(_) | Command::Read(_)) && remote.is_some();
            let mut result = self.attempt(&source, &mut remote, &command).await;
            if again && matches!(result, Err(Problem::Lost(_))) { result = self.attempt(&source, &mut remote, &command).await }
            if self.replies.send(Reply { id, result: result.map_err(|e| e.to_string()) }).is_err() { return }
            events.wake();
        }
    }

    async fn attempt(&self, source: &Source, remote: &mut Option<Remote>, command: &Command) -> Result<Answer, Problem> {
        if remote.is_none() { *remote = Some(source.open().await?) }
        let result = self.run(remote.as_mut().expect("opened above"), command).await;
        if matches!(result, Err(Problem::Lost(_))) { *remote = None }
        result
    }

    async fn run(&self, r: &mut Remote, command: &Command) -> Result<Answer, Problem> {
        Ok(match command {
            Command::Home => Answer::Path(r.home().await?),
            Command::List(p) => Answer::Entries(r.list(p).await?),
            Command::MakeFolder(p) => { r.make_folder(p).await?; Answer::Done }
            Command::Rename(a, b) => { r.rename(a, b).await?; Answer::Done }
            Command::Mode(p, m) => { r.set_mode(p, *m).await?; Answer::Done }
            Command::Remove(items) => {
                for (path, folder) in items { if *folder { remove_all(r, path).await? } else { r.remove_file(path).await? } }
                Answer::Done
            }
            Command::RemoveCopied(items, copied) => {
                let mut found = (0, 0);
                for (path, _) in items { count(r, path, &mut found).await? }
                if found != *copied { return Err(Problem::Refused("the originals were kept, because they changed while they were copied".into())) }
                Box::pin(self.run(r, &Command::Remove(items.clone()))).await?
            }
            Command::Read(p) => {
                let e = r.stat(p).await?;
                if e.kind == Kind::Folder { return Err(Problem::Refused("this is a folder".into())) }
                if e.size > MAX_EDIT { return Err(Problem::Refused("the file is too large to edit here. Download it instead".into())) }
                let mut sink = copy::Sink::memory(MAX_EDIT as usize);
                r.download(p, 0, &mut sink).await?;
                Answer::Content(sink.into_memory(), e.modified)
            }
            Command::Write(p, d) => { r.upload(p, 0, &mut copy::Feed::memory(d)).await?; Answer::Done }
            Command::Find(folder, text) => self.find(r, folder, text).await?,
        })
    }

    async fn find(&self, r: &mut Remote, folder: &str, text: &str) -> Result<Answer, Problem> {
        let (text, mut found, mut waiting) = (text.to_lowercase(), vec![], std::collections::VecDeque::from([folder.to_owned()]));
        while let Some(at) = waiting.pop_front() {
            // Anything the user does next is more important.
            if !self.commands.is_empty() || found.len() >= MAX_FOUND { return Ok(Answer::Found(found, true)) }
            let entries = match r.list(&at).await { Ok(e) => e, Err(Problem::Refused(_)) if at != folder => continue, Err(e) => return Err(e) };
            for e in entries {
                let path = join(&at, &e.name);
                if e.kind == Kind::Folder { waiting.push_back(path.clone()) }
                if e.name.to_lowercase().contains(&text) { found.push((path, e)) }
            }
        }
        Ok(Answer::Found(found, false))
    }
}

/// Whether a path may be deleted with everything below it: never the top, nor a path that could lead back up to it.
fn may_remove(path: &str) -> bool {
    let mut parts = path.split('/').filter(|p| !p.is_empty()).peekable();
    path.starts_with('/') && parts.peek().is_some() && parts.all(|p| !matches!(p.trim(), "" | "." | ".."))
}

/// Counts files and their bytes the way a copy does.
async fn count(r: &mut Remote, path: &str, n: &mut (usize, u64)) -> Result<(), Problem> {
    let e = r.stat(path).await?;
    if e.kind != Kind::Folder { *n = (n.0 + 1, n.1 + e.size); return Ok(()) }
    for e in r.list(path).await? {
        let inner = join(path, &e.name);
        match e.kind {
            Kind::Folder => Box::pin(count(r, &inner, n)).await?,
            Kind::File => *n = (n.0 + 1, n.1 + e.size),
            // Never into a folder behind a link: it could lead back up.
            Kind::Link => match r.stat(&inner).await? { e if e.kind == Kind::File => *n = (n.0 + 1, n.1 + e.size), _ => return Err(Problem::Refused(format!("{inner} is a link to a folder, which was not copied"))) },
        }
    }
    Ok(())
}

/// Removes a folder and everything in it. Links are removed, never followed.
async fn remove_all(r: &mut Remote, path: &str) -> Result<(), Problem> {
    if !may_remove(path) { return Err(Problem::Refused("this folder cannot be deleted".into())) }
    for e in r.list(path).await? {
        let inner = join(path, &e.name);
        if e.kind == Kind::Folder { Box::pin(remove_all(r, &inner)).await? } else { r.remove_file(&inner).await? }
    }
    r.remove_folder(path).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checked without a server on purpose: a mistake here must not delete anything.
    #[test]
    fn the_top_folder_is_never_removed() {
        for bad in ["", "/", "//", "/.", "/..", "/a/..", "/a/../..", "a", ".", "..", "/ ", "/a/./b"] { assert!(!may_remove(bad), "{bad:?}") }
        for good in ["/a", "/a/", "/a/b c", "/..a"] { assert!(may_remove(good), "{good:?}") }
    }

    #[test]
    fn paths() {
        assert_eq!([join("/", "a"), join("/a", "b")], ["/a", "/a/b"]);
        assert_eq!([above("/a/b/"), above("/a"), above("/"), above("")], ["/a", "/", "/", "/"]);
    }
}
