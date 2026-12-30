//! Copying files and folders between this computer and a server.

use std::{collections::HashMap, path::{Path, PathBuf}, sync::{Arc, Mutex}, time::{Duration, Instant, UNIX_EPOCH}};

use tokio::{fs, io::{AsyncReadExt as _, AsyncSeekExt as _, AsyncWriteExt as _}};

use super::{Entry, Job, JobState, Kind, Options, Policy, Problem, Queue, Remote, Source, join, list::local_name};
use crate::{Events, parts::{self, Parts}};

/// Size every SFTP server accepts for one request.
pub(crate) const PIECE: usize = 32 * 1024;

/// Files from this size on are downloaded in parts, over several connections.
const LARGE: u64 = 8 * 1024 * 1024;

/// Counts progress and notices when the user cancels.
pub(crate) struct Meter<'a> { queue: &'a Queue, id: u64, events: &'a Events, since: Instant, bytes: u64 }

impl Meter<'_> {
    fn add(&mut self, n: u64) -> Result<(), Problem> {
        self.bytes += n;
        let elapsed = self.since.elapsed();
        let tick = elapsed >= Duration::from_millis(250);
        let rate = self.bytes as f64 / elapsed.as_secs_f64().max(0.001);
        let state = self.queue.with(self.id, |j| {
            j.done += n;
            if tick { j.rate = if j.rate == 0.0 { rate } else { j.rate * 0.7 + rate * 0.3 } }
            j.state.clone()
        });
        if tick { (self.since, self.bytes) = (Instant::now(), 0); self.events.wake() }
        if !state.is_some_and(|s| s.runs()) { Err(Problem::Cancelled) } else { Ok(()) }
    }
}

/// One large file that several connections download together.
pub(crate) struct Split<'a> { parts: Mutex<Parts>, meter: Mutex<Meter<'a>>, workers: u64 }

/// A part of the file one connection works on. Given back when dropped, whatever happened.
pub(crate) struct Part<'a>(&'a Mutex<Parts>, u64);

impl Drop for Part<'_> { fn drop(&mut self) { self.0.lock().expect("lock").release(self.1) } }

impl Split<'_> {
    pub fn claim(&self) -> Option<Part<'_>> { self.parts.lock().expect("lock").claim(self.workers).map(|id| Part(&self.parts, id)) }
    pub fn piece(&self, p: &Part<'_>, max: u64) -> Option<(u64, u64)> { self.parts.lock().expect("lock").piece(p.1, max) }
    pub fn position(&self, p: &Part<'_>) -> Option<u64> { self.parts.lock().expect("lock").position(p.1) }

    pub fn put(&self, at: u64, d: &[u8]) -> Result<(), Problem> {
        // Writing can take long on slow disks, and must not hold up other sessions.
        tokio::task::block_in_place(|| self.parts.lock().expect("lock").put(at, d)).map_err(here)?;
        self.meter.lock().expect("lock").add(d.len() as u64)
    }
}

/// Where the bytes of a download go.
pub(crate) enum Sink<'a> { File(fs::File, Meter<'a>), Memory(Vec<u8>, usize) }

impl Sink<'_> {
    pub fn memory(limit: usize) -> Self { Self::Memory(vec![], limit) }
    pub fn into_memory(self) -> Vec<u8> { match self { Self::Memory(v, _) => v, Self::File(..) => vec![] } }

    pub async fn put(&mut self, d: &[u8]) -> Result<(), Problem> {
        match self {
            Self::File(f, m) => { f.write_all(d).await.map_err(here)?; m.add(d.len() as u64) }
            Self::Memory(v, limit) => { v.extend_from_slice(d); if v.len() > *limit { Err(Problem::Refused("the file is too large to edit here. Download it instead".into())) } else { Ok(()) } }
        }
    }
}

/// Where the bytes of an upload come from.
pub(crate) enum Feed<'a> { File(fs::File, Meter<'a>), Memory(&'a [u8]) }

impl<'a> Feed<'a> {
    pub fn memory(d: &'a [u8]) -> Self { Self::Memory(d) }

    pub async fn next(&mut self) -> Result<Option<Vec<u8>>, Problem> {
        match self {
            Self::File(f, _) => {
                let mut b = Vec::with_capacity(PIECE);
                while b.len() < PIECE && f.take((PIECE - b.len()) as u64).read_buf(&mut b).await.map_err(here)? > 0 {}
                Ok((!b.is_empty()).then_some(b))
            }
            Self::Memory(d) => { let (a, b) = d.split_at(d.len().min(PIECE)); *d = b; Ok((!a.is_empty()).then(|| a.to_vec())) }
        }
    }

    pub fn count(&mut self, n: usize) -> Result<(), Problem> { match self { Self::File(_, m) => m.add(n as u64), Self::Memory(_) => Ok(()) } }
}

/// A problem with a file on this computer.
fn here(e: std::io::Error) -> Problem { Problem::Refused(format!("on this computer: {e}")) }

/// Takes copies from the queue for as long as the session is open.
pub(crate) async fn work(source: Source, queue: Arc<Queue>, options: Options, events: Events) {
    let mut remote: Option<Remote> = None;
    let mut more: Vec<Option<Remote>> = vec![];
    loop {
        let changed = queue.changed.notified();
        tokio::pin!(changed);
        // From here on a new copy is noticed, even one added before the wait below.
        changed.as_mut().enable();
        let Some(job) = queue.next() else {
            // An idle connection is given up, as the server would do itself.
            if tokio::time::timeout(Duration::from_secs(45), changed).await.is_err() { remote = None; more.clear() }
            continue;
        };
        events.wake();
        if remote.is_none() {
            match source.open().await {
                Ok(r) => remote = Some(r),
                Err(e) => {
                    let others = queue.jobs.lock().expect("lock").iter().any(|j| j.id != job.id && j.state.runs());
                    // Probably one connection more than the server allows: leave the work to the others.
                    let state = if others { JobState::Waiting } else { JobState::Failed(e.to_string()) };
                    queue.with(job.id, |j| { j.held = false; if j.state.runs() { j.state = state } });
                    events.wake();
                    if others { return }
                    continue;
                }
            }
        }
        let c = Copy { queue: &queue, options, events: &events, id: job.id, source: &source };
        let (mut end, mut tries, mut before) = (Ok(()), 0, 0);
        loop {
            if let Some(r) = remote.as_mut() { end = if job.upload { c.upload(r, &job).await } else { c.download(r, &mut more, &job).await } }
            // A download goes on by itself after a short break. It waits longer while nothing arrives at all.
            if job.upload || !matches!(end, Err(Problem::Lost(_))) { break }
            let done = queue.with(job.id, |j| { j.rate = 0.0; j.policy = Some(Policy::Resume); j.done }).unwrap_or(0);
            tries = if done > before { 1 } else { tries + 1 };
            before = done.max(before);
            (remote, more) = (None, vec![]);
            if tries > 4 { break }
            events.wake();
            tokio::time::sleep(Duration::from_secs(1 << tries.min(4))).await;
            if queue.stopped(job.id) { end = Err(Problem::Cancelled); break }
            remote = source.open().await.ok();
        }
        // After an interruption the server may still be in the middle of a file.
        if matches!(end, Err(Problem::Lost(_) | Problem::Cancelled)) { remote = None }
        queue.with(job.id, |j| {
            (j.rate, j.held) = (0.0, false);
            // Otherwise it was stopped, or stopped and queued again.
            if j.state.runs() { j.state = match end { Ok(()) => JobState::Done, Err(Problem::Cancelled) => JobState::Cancelled, Err(e) => JobState::Failed(e.to_string()) } }
        });
        queue.changed.notify_waiters();
        events.wake();
    }
}

struct Copy<'a> { queue: &'a Arc<Queue>, options: Options, events: &'a Events, id: u64, source: &'a Source }

/// `name (2).txt` for `name.txt`.
pub(crate) fn numbered(name: &str, n: usize) -> String {
    match name.rsplit_once('.') { Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({n}).{ext}"), _ => format!("{name} ({n})") }
}

impl Copy<'_> {
    fn meter(&self) -> Meter<'_> { Meter { queue: self.queue, id: self.id, events: self.events, since: Instant::now(), bytes: 0 } }

    fn job<R>(&self, f: impl FnOnce(&mut Job) -> R) -> Result<R, Problem> { self.queue.with(self.id, f).ok_or(Problem::Cancelled) }

    /// What to do about a file that exists. Waits for the user the first time.
    async fn policy(&self, path: &str) -> Result<Policy, Problem> {
        loop {
            let changed = self.queue.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let decided = self.job(|j| {
                if !j.state.runs() { return Err(Problem::Cancelled) }
                if let Some(p) = j.policy { j.state = JobState::Running; return Ok(Some(p)) }
                j.state = JobState::Conflict(path.into());
                Ok(None)
            })??;
            if let Some(p) = decided { return Ok(p) }
            self.events.wake();
            changed.await;
        }
    }

    fn plan(&self, files: &[(String, Entry)]) -> Result<(), Problem> {
        self.job(|j| (j.total, j.done, j.files) = (files.iter().map(|f| f.1.size).sum(), 0, (0, files.len())))
    }

    /// Counts a file that is not copied, or the part of it that already was.
    fn pass(&self, bytes: u64, skipped: bool) -> Result<(), Problem> { self.job(|j| { j.done += bytes; if skipped { j.skipped += 1 } }) }

    async fn download(&self, r: &mut Remote, more: &mut Vec<Option<Remote>>, job: &Job) -> Result<(), Problem> {
        let top = r.stat(&job.from).await?;
        let base = PathBuf::from(&job.to);
        if top.kind != Kind::Folder {
            self.plan(&[(String::new(), top.clone())])?;
            self.fetch(r, more, &job.from, &base, &top).await?;
            return self.job(|j| j.files.0 = 1);
        }
        // The names below come from the server, so each becomes a single harmless name first.
        let (mut folders, mut files, mut waiting) = (vec![base.clone()], vec![], vec![(job.from.clone(), base)]);
        while let Some((from, to)) = waiting.pop() {
            if self.queue.stopped(self.id) { return Err(Problem::Cancelled) }
            for mut e in r.list(&from).await? {
                let (from, to) = (join(&from, &e.name), to.join(local_name(&e.name)));
                if e.kind == Kind::Link {
                    // A link to a folder could lead back up and never end.
                    match r.stat(&from).await { Ok(t) if t.kind == Kind::File => e = t, Err(e @ Problem::Lost(_)) => return Err(e), _ => { self.pass(0, true)?; continue } }
                }
                if e.kind == Kind::Folder { folders.push(to.clone()); waiting.push((from, to)) } else { files.push((from, to, e)) }
            }
        }
        self.job(|j| (j.total, j.done, j.files) = (files.iter().map(|f| f.2.size).sum(), 0, (0, files.len())))?;
        for f in folders { fs::create_dir_all(f).await.map_err(here)? }
        for (from, to, e) in files {
            self.fetch(r, more, &from, &to, &e).await?;
            self.job(|j| j.files.0 += 1)?;
        }
        Ok(())
    }

    /// Downloads one file. It gets its name only when it is complete.
    async fn fetch(&self, r: &mut Remote, more: &mut Vec<Option<Remote>>, from: &str, to: &Path, e: &Entry) -> Result<(), Problem> {
        let mut to = to.to_owned();
        let part = |p: &Path| parts::temp(p);
        let same_time = |m: &std::fs::Metadata| !self.options.keep_times || e.modified.is_none_or(|t| m.modified().ok().and_then(|m| m.duration_since(UNIX_EPOCH).ok()).is_none_or(|m| m.as_secs().abs_diff(t.max(0) as u64) <= 2));
        let resume = self.job(|j| j.policy == Some(Policy::Resume))?;
        if let Ok(old) = fs::metadata(&to).await {
            match self.policy(&to.display().to_string()).await? {
                _ if old.is_dir() => return Err(Problem::Refused(format!("{} is a folder here", to.display()))),
                Policy::Replace => {}
                Policy::Skip => return self.pass(e.size, true),
                Policy::Resume if old.len() == e.size && same_time(&old) => return self.pass(e.size, false),
                Policy::Resume => if old.len() < e.size && fs::metadata(part(&to)).await.is_err() { fs::rename(&to, part(&to)).await.map_err(here)? },
                Policy::KeepBoth => {
                    let name = to.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    let mut n = 2;
                    while fs::metadata(to.with_file_name(numbered(&name, n))).await.is_ok() { n += 1 }
                    to = to.with_file_name(numbered(&name, n));
                }
            }
        }
        if let Some(dir) = to.parent() { fs::create_dir_all(dir).await.map_err(here)? }
        let resume = resume || self.job(|j| j.policy == Some(Policy::Resume))?;
        if e.size >= LARGE && r.splits() { return self.split(r, more, from, &to, e, resume).await }
        let temp = part(&to);
        // Its parts could be anywhere in the file.
        if fs::remove_file(parts::map(&to)).await.is_ok() { let _ = fs::remove_file(&temp).await; }
        let offset = if resume { fs::metadata(&temp).await.map_or(0, |m| m.len()) } else { 0 };
        let offset = if offset <= e.size { offset } else { 0 };
        let mut file = fs::OpenOptions::new().write(true).create(true).truncate(offset == 0).open(&temp).await.map_err(here)?;
        file.seek(std::io::SeekFrom::Start(offset)).await.map_err(here)?;
        self.pass(offset, false)?;
        let mut sink = Sink::File(file, self.meter());
        r.download(from, offset, &mut sink).await?;
        let Sink::File(mut file, _) = sink else { unreachable!("made above") };
        file.flush().await.map_err(here)?;
        if file.metadata().await.map_err(here)?.len() < e.size { return Err(Problem::Lost("the file arrived incomplete".into())) }
        let file = file.into_std().await;
        if self.options.keep_times && let Some(t) = e.modified.and_then(|t| u64::try_from(t).ok()) { let _ = file.set_modified(UNIX_EPOCH + Duration::from_secs(t)); }
        drop(file);
        fs::rename(&temp, &to).await.map_err(here)
    }

    /// Downloads a large file in parts, over several connections, or what is still missing of it.
    async fn split(&self, r: &mut Remote, more: &mut Vec<Option<Remote>>, from: &str, to: &Path, e: &Entry, resume: bool) -> Result<(), Problem> {
        let parts = tokio::task::block_in_place(|| Parts::open(to, e.size, e.modified, resume)).map_err(here)?;
        self.pass(parts.done(), false)?;
        let workers = self.options.connections.clamp(1, 16);
        let s = Split { parts: Mutex::new(parts), meter: Mutex::new(self.meter()), workers: workers as u64 };
        more.resize_with(workers - 1, || None);
        let help = more.iter_mut().map(|link| async {
            // The first connection is already working. A server that allows no more of them is left alone.
            if link.is_none() { *link = self.source.another().await.ok(); }
            let Some(r) = link else { return };
            if r.download_parts(from, &s).await.is_err() { *link = None }
        });
        let (first, _) = tokio::join!(r.download_parts(from, &s), futures_util::future::join_all(help));
        let parts = s.parts.into_inner().expect("lock");
        if parts.complete() {
            tokio::task::block_in_place(|| parts.finish(self.options.keep_times)).map_err(here)?;
            // The others finished the work, but this connection is needed again.
            if matches!(first, Err(Problem::Lost(_))) { *r = self.source.open().await? }
            return Ok(());
        }
        first?;
        // Another connection broke off after this one had nothing left to do.
        Err(Problem::Lost("a connection broke".into()))
    }

    async fn upload(&self, r: &mut Remote, job: &Job) -> Result<(), Problem> {
        let base = PathBuf::from(&job.from);
        let top = fs::metadata(&base).await.map_err(here)?;
        let (mut folders, mut files) = (vec![], vec![]);
        if top.is_dir() {
            let mut waiting = vec![(base, job.to.clone())];
            while let Some((from, to)) = waiting.pop() {
                if self.queue.stopped(self.id) { return Err(Problem::Cancelled) }
                let mut dir = fs::read_dir(&from).await.map_err(here)?;
                while let Some(e) = dir.next_entry().await.map_err(here)? {
                    let link = e.file_type().await.map_err(here)?.is_symlink();
                    let meta = match fs::metadata(e.path()).await { Ok(m) if m.is_file() || m.is_dir() && !link => m, _ => { self.pass(0, true)?; continue } };
                    let to = join(&to, &e.file_name().to_string_lossy());
                    if meta.is_dir() { waiting.push((e.path(), to)) } else { files.push((e.path(), to, meta)) }
                }
                folders.push(to);
            }
        } else { files.push((base, job.to.clone(), top)) }
        self.job(|j| (j.total, j.done, j.files) = (files.iter().map(|f| f.2.len()).sum(), 0, (0, files.len())))?;
        // What each target folder holds, so that every existing file is noticed with few questions.
        let mut known: HashMap<String, HashMap<String, Entry>> = HashMap::new();
        for f in &folders {
            let there = match r.list(f).await { Ok(l) => l, Err(e @ Problem::Lost(_)) => return Err(e), Err(_) => { r.make_folder(f).await?; vec![] } };
            known.insert(f.clone(), there.into_iter().map(|e| (e.name.clone(), e)).collect());
        }
        for (from, to, meta) in files {
            let dir = super::above(&to).to_owned();
            if !known.contains_key(&dir) { let l = r.list(&dir).await?; known.insert(dir.clone(), l.into_iter().map(|e| (e.name.clone(), e)).collect()); }
            self.store(r, &from, &to, &meta, &known[&dir]).await?;
            self.job(|j| j.files.0 += 1)?;
        }
        Ok(())
    }

    async fn store(&self, r: &mut Remote, from: &Path, to: &str, meta: &std::fs::Metadata, there: &HashMap<String, Entry>) -> Result<(), Problem> {
        let (mut to, mut offset, name) = (to.to_owned(), 0, to.rsplit('/').next().unwrap_or_default());
        if let Some(old) = there.get(name) {
            if old.kind == Kind::Folder { return Err(Problem::Refused(format!("{to} is a folder on the server"))) }
            match self.policy(&to).await? {
                Policy::Replace => {}
                Policy::Skip => return self.pass(meta.len(), true),
                Policy::Resume if old.size == meta.len() => return self.pass(meta.len(), false),
                Policy::Resume => if old.size < meta.len() { offset = old.size },
                Policy::KeepBoth => { let n = (2..).find(|n| !there.contains_key(&numbered(name, *n))).expect("endless"); to = join(super::above(&to), &numbered(name, n)) }
            }
        }
        let mut file = fs::File::open(from).await.map_err(here)?;
        file.seek(std::io::SeekFrom::Start(offset)).await.map_err(here)?;
        self.pass(offset, false)?;
        r.upload(&to, offset, &mut Feed::File(file, self.meter())).await?;
        if self.options.keep_times && let Some(t) = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()) {
            // Not every server allows it, and the file is complete either way.
            if let Err(e @ Problem::Lost(_)) = r.set_time(&to, t.as_secs() as i64).await { return Err(e) }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_names() {
        assert_eq!([numbered("a.txt", 2), numbered("a", 3), numbered(".bashrc", 2)], ["a (2).txt", "a (3)", ".bashrc (2)"]);
    }
}
