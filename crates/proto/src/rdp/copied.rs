//! Files copied on a remote desktop, downloaded by this program itself.
//!
//! The clipboard channel lets the receiver ask for any part of a file. Other clients ask for one
//! part and wait, so distance limits them. Here many requests are under way at once, and because
//! any part can be asked for, an interrupted download goes on once the same files are copied again.

use std::{collections::{HashMap, HashSet, VecDeque}, path::{Path, PathBuf}, sync::{Arc, Mutex, OnceLock, atomic::{AtomicBool, Ordering}, mpsc}, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};

use ironrdp_client::rdp::RdpInputSender;
use ironrdp_cliprdr::{backend::{ClipboardMessage, ClipboardMessageProxy, CliprdrBackend, CliprdrBackendFactory}, pdu::*};

use super::offer::{Offers, WeakOffers};
use crate::{Events, files::{Job, JobState, list::local_name}, parts::{self, Parts}};

/// Requests of this program carry this bit, those of the system's own clipboard do not.
const OURS: u32 = 1 << 31;
const SMALL: u64 = 64 * 1024;
const LARGE: u64 = 1024 * 1024;
const REQUESTS: usize = 256;
const OPEN: usize = 24;
/// How much longer than the fastest answers may take before less is asked for. More would delay the picture.
const PATIENCE: Duration = Duration::from_millis(150);
const COPY_AGAIN: &str = "Copy the same files again on the server to continue";

/// Sends clipboard messages and remembers who asked for the clipboard's content, as answers carry no mark.
#[derive(Clone, Debug)]
pub(super) struct Link { input: RdpInputSender, asked: Arc<Mutex<VecDeque<bool>>>, offers: Arc<OnceLock<WeakOffers>>,
    /// Whether something from this computer took the place of what was copied on the server.
    taken: Arc<AtomicBool> }

impl Link {
    pub fn new(input: RdpInputSender) -> Self { Self { input, asked: Arc::default(), offers: Arc::default(), taken: Arc::default() } }

    pub fn send(&self, m: ClipboardMessage, ours: bool) {
        let mut asked = self.asked.lock().expect("lock");
        if matches!(m, ClipboardMessage::SendInitiatePaste(_)) { asked.push_back(ours) }
        if matches!(m, ClipboardMessage::SendInitiateCopy(_) | ClipboardMessage::SendInitiateFileCopy(_)) {
            self.taken.store(true, Ordering::Relaxed);
            if !ours && let Some(o) = self.offers.get() { o.replaced() }
        }
        let _ = self.input.send_clipboard(m);
    }

    /// Lets these offers know when something else is copied on this computer.
    pub(super) fn tell(&self, o: WeakOffers) { let _ = self.offers.set(o); }

    /// Whether the answer that just arrived is for this program.
    fn ours(&self) -> bool { self.asked.lock().expect("lock").pop_front().unwrap_or(false) }
}

impl ClipboardMessageProxy for Link { fn send_clipboard_message(&self, m: ClipboardMessage) { self.send(m, false) } }

enum Msg {
    /// A new connection. Everything asked for before is lost.
    Reset,
    /// The server's clipboard changed; holds the format of its file list, if there are files on it.
    Offer(Option<ClipboardFormatId>),
    List(Option<(Vec<FileDescriptor>, Option<u32>)>),
    Data(u32, Option<Vec<u8>>),
    Download(PathBuf), Pause(u64), Continue(u64), Cancel(u64), Dismiss, Clear(PathBuf), Forget(PathBuf),
    Leave(mpsc::Sender<Left>), Restore(Left),
}

/// Stands between the channel and the system's clipboard, and picks out what belongs to downloads.
#[derive(Debug)]
struct Backend { system: Option<Box<dyn CliprdrBackend>>, link: Link, to: mpsc::Sender<Msg>, offers: Offers }

ironrdp_core::impl_as_any!(Backend);

impl Backend {
    fn tell(&self, m: Msg) { let _ = self.to.send(m); }
}

/// Passes a call on to the system's clipboard, where there is one.
macro_rules! pass { ($($name:ident($($arg:ident: $t:ty),*);)*) => { $(fn $name(&mut self, $($arg: $t),*) { if let Some(s) = &mut self.system { s.$name($($arg),*) } })* }; }

impl CliprdrBackend for Backend {
    pass! {
        on_format_list_response(ok: bool);
        on_format_data_request(r: FormatDataRequest);
        on_outgoing_locks_cleared(ids: &[LockDataId]);
        on_outgoing_locks_expired(ids: &[LockDataId]);
    }

    fn on_ready(&mut self) { if let Some(s) = &mut self.system { s.on_ready() } self.offers.ready() }
    fn on_process_negotiated_capabilities(&mut self, c: ClipboardGeneralCapabilityFlags) {
        self.offers.negotiated(c);
        if let Some(s) = &mut self.system { s.on_process_negotiated_capabilities(c) }
    }
    fn on_lock(&mut self, id: LockDataId) { self.offers.lock(id.0); if let Some(s) = &mut self.system { s.on_lock(id) } }
    fn on_unlock(&mut self, id: LockDataId) { self.offers.unlock(id.0); if let Some(s) = &mut self.system { s.on_unlock(id) } }
    fn on_file_contents_request(&mut self, r: FileContentsRequest) {
        let Some(r) = self.offers.request(r) else { return };
        match &mut self.system { Some(s) => s.on_file_contents_request(r), None => self.link.send(ClipboardMessage::SendFileContentsResponse(FileContentsResponse::new_error(r.stream_id)), true) }
    }
    fn temporary_directory(&self) -> &str { ".cliprdr" }
    fn max_message_size(&self) -> Option<usize> { self.system.as_ref().and_then(|s| s.max_message_size()) }
    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        type F = ClipboardGeneralCapabilityFlags;
        F::STREAM_FILECLIP_ENABLED | F::FILECLIP_NO_FILE_PATHS | F::CAN_LOCK_CLIPDATA | F::HUGE_FILE_SUPPORT_ENABLED | self.system.as_ref().map_or(F::empty(), |s| s.client_capabilities())
    }
    fn on_request_format_list(&mut self) {
        // The channel only opens once it knows what this side has to offer.
        match &mut self.system { Some(s) => s.on_request_format_list(), None => self.link.send(ClipboardMessage::SendInitiateCopy(vec![]), true) }
    }
    fn on_remote_copy(&mut self, formats: &[ClipboardFormat]) {
        self.offers.replaced();
        self.link.taken.store(false, Ordering::Relaxed);
        self.tell(Msg::Offer(formats.iter().find(|f| f.name().is_some_and(|n| n.value() == ClipboardFormatName::FILE_LIST.value())).map(|f| f.id())));
        if let Some(s) = &mut self.system { s.on_remote_copy(formats) }
    }
    fn on_remote_empty_copy(&mut self) {
        self.offers.replaced();
        self.tell(Msg::Offer(None));
        if let Some(s) = &mut self.system { s.on_remote_empty_copy() }
    }
    fn on_format_data_response(&mut self, r: FormatDataResponse<'_>) {
        if self.link.ours() { self.tell(Msg::List(None)) } else if let Some(s) = &mut self.system { s.on_format_data_response(r) }
    }
    fn on_remote_file_list(&mut self, files: &[FileDescriptor], lock: Option<u32>) {
        if self.link.ours() { self.tell(Msg::List(Some((files.to_vec(), lock)))) } else if let Some(s) = &mut self.system { s.on_remote_file_list(files, lock) }
    }
    fn on_file_contents_response(&mut self, r: FileContentsResponse<'_>) {
        if r.stream_id() & OURS != 0 { self.tell(Msg::Data(r.stream_id(), (!r.is_error()).then(|| r.data().to_vec()))) } else if let Some(s) = &mut self.system { s.on_file_contents_response(r) }
    }
    fn now_ms(&self) -> u64 { self.system.as_ref().map_or_else(|| Instant::now().duration_since(epoch()).as_millis() as u64, |s| s.now_ms()) }
    fn elapsed_ms(&self, since: u64) -> u64 { self.now_ms().saturating_sub(since) }
}

fn epoch() -> Instant { static E: OnceLock<Instant> = OnceLock::new(); *E.get_or_init(Instant::now) }

pub(super) struct Factory { pub system: Option<Box<dyn CliprdrBackendFactory + Send>>, link: Link, to: mpsc::Sender<Msg>, offers: Offers }

impl CliprdrBackendFactory for Factory {
    fn build_cliprdr_backend(&self) -> Box<dyn CliprdrBackend> {
        epoch();
        self.link.asked.lock().expect("lock").clear();
        let _ = self.to.send(Msg::Reset);
        self.offers.reset();
        Box::new(Backend { system: self.system.as_ref().map(|s| s.build_cliprdr_backend()), link: self.link.clone(), to: self.to.clone(), offers: self.offers.clone() })
    }
}

/// What the window shows.
#[derive(Clone, Debug, Default)]
pub struct Copied {
    /// Files were copied on the server and can be downloaded.
    pub offered: bool,
    /// The list of files is on its way.
    pub asking: bool,
    /// Why the last list could not be used.
    pub error: Option<String>,
    pub jobs: Vec<Job>,
}

/// Unfinished downloads of a session that ended, for the next one to the same server.
#[derive(Default)]
pub struct Left(Vec<Task>);

impl Left {
    pub fn is_empty(&self) -> bool { self.0.is_empty() }
    /// Drops downloads into folders below this one.
    pub fn forget(&mut self, dir: &Path) { self.0.retain(|t| !t.dir.starts_with(dir)) }
}

/// Downloads of one session. They run on a thread of their own.
pub struct Downloads { shown: Arc<Mutex<Copied>>, to: mpsc::Sender<Msg>, taken: Arc<AtomicBool> }

impl Downloads {
    pub(super) fn new(link: Link, events: Events, offers: Offers) -> (Self, Factory) {
        let (to, rx) = mpsc::channel();
        let shown = Arc::<Mutex<Copied>>::default();
        let mut w = Worker { rx, link: link.clone(), shown: shown.clone(), events, tasks: vec![], format: None, offered: false, asking: false, error: None, list: None, start: vec![], flights: HashMap::new(), stream: 0, last: 0, speed: Speed::default(), open: vec![], again: vec![], published: Instant::now(), meter: (Instant::now(), 0) };
        std::thread::Builder::new().name("rdp files".into()).spawn(move || w.run()).expect("a thread");
        (Self { shown, to: to.clone(), taken: link.taken.clone() }, Factory { system: None, link, to, offers })
    }

    pub fn shown(&self) -> Copied {
        let mut s = self.shown.lock().expect("lock").clone();
        s.offered &= !self.taken.load(Ordering::Relaxed);
        s
    }
    /// Downloads what was copied on the server into this folder.
    pub fn download(&self, dir: PathBuf) { let _ = self.to.send(Msg::Download(dir)); }
    pub fn pause(&self, id: u64) { let _ = self.to.send(Msg::Pause(id)); }
    pub fn resume(&self, id: u64) { let _ = self.to.send(Msg::Continue(id)); }
    pub fn cancel(&self, id: u64) { let _ = self.to.send(Msg::Cancel(id)); }
    /// Stops offering what was copied.
    pub fn dismiss(&self) { let _ = self.to.send(Msg::Dismiss); }
    /// Forgets downloads that have ended, except those into folders below `but`.
    pub fn clear(&self, but: &Path) { let _ = self.to.send(Msg::Clear(but.into())); }
    /// Ends and forgets downloads into folders below this one.
    pub fn forget(&self, dir: &Path) { let _ = self.to.send(Msg::Forget(dir.into())); }

    /// Ends all downloads and returns those that are not complete.
    pub fn leave(&self) -> Left {
        let (tx, rx) = mpsc::channel();
        let _ = self.to.send(Msg::Leave(tx));
        rx.recv_timeout(Duration::from_secs(3)).unwrap_or_default()
    }
    pub fn restore(&self, left: Left) { let _ = self.to.send(Msg::Restore(left)); }
}

#[derive(Clone)]
struct Item {
    /// Place in the server's list. Changes whenever the files are copied again.
    index: i32,
    /// Path below the folder of the download.
    name: PathBuf,
    folder: bool,
    size: Option<u64>,
    modified: Option<i64>,
    to: Option<PathBuf>,
    done: bool,
    /// Times it could not be read in a row.
    failed: u8,
}

struct Task { job: Job, dir: PathBuf, items: Vec<Item>, lock: Option<u32>, bound: bool }

impl Task {
    fn size(&self) -> u64 { self.items.iter().filter_map(|i| i.size).sum() }

    /// Attaches the download to files copied again, if they are the same ones.
    fn bind(&mut self, list: &[Item], lock: Option<u32>) -> bool {
        let there: HashMap<&Path, &Item> = list.iter().map(|i| (i.name.as_path(), i)).collect();
        let mut places = vec![];
        for (n, i) in self.items.iter().enumerate().filter(|(_, i)| !i.done) {
            match there.get(i.name.as_path()) { Some(x) if (x.folder, x.size, x.modified) == (i.folder, i.size, i.modified) || i.size.is_none() && !i.folder => places.push((n, x.index)), _ => return false }
        }
        for (n, index) in places { (self.items[n].index, self.items[n].failed) = (index, 0) }
        (self.lock, self.bound) = (lock, true);
        true
    }
}

struct Flight { task: u64, item: usize, at: u64, len: u64, sent: Instant, tries: u8 }

/// Decides how much may be under way at once: more while answers stay quick, less when they start to queue up.
struct Speed { budget: u64, least: Option<Duration>, window: (Instant, Option<Duration>), cut: Instant, limit: u64 }

impl Default for Speed { fn default() -> Self { Self { budget: 512 * 1024, least: None, window: (Instant::now(), None), cut: Instant::now(), limit: LARGE } } }

impl Speed {
    fn answered(&mut self, took: Duration, len: u64, busy: bool) {
        self.window.1 = Some(self.window.1.map_or(took, |w| w.min(took)));
        // The way to the server may have changed since the fastest answer.
        if self.window.0.elapsed() > Duration::from_secs(20) { self.least = self.window.1; self.window = (Instant::now(), None) }
        let least = *self.least.insert(self.least.map_or(took, |l| l.min(took)));
        if took < least + PATIENCE / 2 { if busy { self.budget = (self.budget + len).min(48 * 1024 * 1024) } }
        else if took > least + PATIENCE && self.cut.elapsed() > took { (self.budget, self.cut) = ((self.budget * 3 / 4).max(2 * SMALL), Instant::now()) }
    }

    fn piece(&self) -> u64 { (self.budget / 16 / SMALL * SMALL).clamp(SMALL, self.limit) }
}

struct Open { item: usize, parts: Parts, segment: u64 }

struct Worker {
    rx: mpsc::Receiver<Msg>, link: Link, shown: Arc<Mutex<Copied>>, events: Events,
    tasks: Vec<Task>,
    format: Option<ClipboardFormatId>, offered: bool, asking: bool, error: Option<String>,
    list: Option<(Vec<Item>, Option<u32>)>,
    /// Folders to download into once the list is there.
    start: Vec<PathBuf>,
    flights: HashMap<u32, Flight>, stream: u32, last: u64,
    speed: Speed,
    /// Files of the running download, and pieces to ask for once more.
    open: Vec<Open>, again: Vec<Flight>,
    published: Instant, meter: (Instant, u64),
}

fn items(list: &[FileDescriptor]) -> Vec<Item> {
    let mut seen = HashSet::new();
    list.iter().enumerate().filter_map(|(n, f)| {
        let folder = f.attributes.is_some_and(|a| a.contains(ClipboardFileAttributes::DIRECTORY));
        // Each part becomes a single harmless name, whatever the server sent.
        let name: PathBuf = f.relative_path.iter().flat_map(|p| p.split(['\\', '/'])).filter(|p| !p.is_empty()).chain([f.name.as_str()]).map(local_name).collect();
        // Seconds since 1970 from tenths of microseconds since 1601.
        let modified = f.last_write_time.filter(|t| *t > 0).map(|t| (t / 10_000_000) as i64 - 11_644_473_600);
        seen.insert(name.clone()).then_some(Item { index: n as i32, name, folder, size: if folder { None } else { f.file_size }, modified, to: None, done: false, failed: 0 })
    }).collect()
}

impl Worker {
    fn run(&mut self) {
        loop {
            let first = if self.flights.is_empty() { self.rx.recv().ok() } else { match self.rx.recv_timeout(Duration::from_millis(500)) { Ok(m) => Some(m), Err(mpsc::RecvTimeoutError::Timeout) => None, Err(_) => return } };
            if first.is_none() && self.flights.is_empty() { return }
            let mut important = false;
            for m in first.into_iter().chain(std::iter::from_fn(|| self.rx.try_recv().ok()).take(64)).collect::<Vec<_>>() {
                important |= !matches!(m, Msg::Data(..));
                if let Msg::Leave(tx) = m { let _ = tx.send(self.leave()); return }
                self.handle(m);
            }
            important |= self.fill();
            self.publish(important);
        }
    }

    fn leave(&mut self) -> Left {
        self.halt("");
        Left(std::mem::take(&mut self.tasks).into_iter().filter(|t| t.job.active() || matches!(t.job.state, JobState::Paused(_))).map(|mut t| { (t.job.state, t.bound, t.lock) = (JobState::Paused(COPY_AGAIN.into()), false, None); t }).collect())
    }

    /// Stops the running download, for a reason to show.
    fn halt(&mut self, why: &str) {
        self.open.clear();
        self.again.clear();
        self.flights.clear();
        for t in self.tasks.iter_mut().filter(|t| t.job.state == JobState::Running) { (t.job.state, t.job.rate) = (JobState::Paused(why.into()), 0.0) }
    }

    fn handle(&mut self, m: Msg) {
        match m {
            Msg::Reset => {
                self.halt(COPY_AGAIN);
                for t in &mut self.tasks { (t.bound, t.lock) = (false, None); if t.job.active() || matches!(t.job.state, JobState::Paused(_)) { t.job.state = JobState::Paused(COPY_AGAIN.into()) } }
                (self.format, self.offered, self.asking, self.list, self.speed) = (None, false, false, None, Speed::default());
                self.start.clear();
            }
            Msg::Offer(f) => {
                (self.format, self.offered, self.asking, self.list, self.error) = (f, f.is_some(), false, None, None);
                self.start.clear();
                // Perhaps these are the files an interrupted download is waiting for.
                if self.tasks.iter().any(|t| !t.bound && matches!(t.job.state, JobState::Paused(_))) { self.ask() }
            }
            Msg::List(l) => {
                if !std::mem::take(&mut self.asking) { return }
                let Some((files, lock)) = l else { self.start.clear(); self.error = Some("The server did not say which files were copied. Copy them again".into()); return };
                let list = items(&files);
                for t in self.tasks.iter_mut().filter(|t| !t.bound && matches!(t.job.state, JobState::Paused(_))) {
                    if t.bind(&list, lock) { t.job.state = JobState::Waiting; self.offered = false }
                }
                self.list = Some((list, lock));
                for dir in std::mem::take(&mut self.start) { self.begin(dir) }
            }
            Msg::Download(dir) => if self.list.is_some() { self.begin(dir) } else { self.start.push(dir); self.ask() },
            Msg::Data(stream, d) => self.data(stream, d),
            Msg::Pause(id) => self.stop(id, JobState::Paused(String::new())),
            Msg::Cancel(id) => {
                let running = self.tasks.iter().any(|t| t.job.id == id && t.job.state == JobState::Running);
                if running { for o in self.open.drain(..) { o.parts.discard() } }
                // What was interrupted earlier is thrown away too.
                if let Some(t) = self.tasks.iter().find(|t| t.job.id == id && t.job.state != JobState::Done) {
                    for to in t.items.iter().filter(|i| !i.done).filter_map(|i| i.to.as_ref()) { let _ = std::fs::remove_file(parts::temp(to)); let _ = std::fs::remove_file(parts::map(to)); }
                }
                self.stop(id, JobState::Cancelled);
            }
            Msg::Continue(id) => {
                let Some(t) = self.tasks.iter_mut().find(|t| t.job.id == id && !t.job.active()) else { return };
                for i in &mut t.items { i.failed = 0 }
                t.job.state = if t.bound { JobState::Waiting } else { JobState::Paused(COPY_AGAIN.into()) };
                if !t.bound && self.format.is_some() { self.ask() }
            }
            Msg::Dismiss => (self.offered, self.error) = (false, None),
            Msg::Clear(but) => self.tasks.retain(|t| t.job.active() || matches!(t.job.state, JobState::Paused(_)) || t.dir.starts_with(&but)),
            Msg::Forget(dir) => {
                if self.running().is_some_and(|t| self.tasks[t].dir.starts_with(&dir)) { self.halt("") }
                self.tasks.retain(|t| !t.dir.starts_with(&dir));
                self.start.retain(|d| !d.starts_with(&dir));
            }
            Msg::Restore(left) => for mut t in left.0 { self.last += 1; t.job.id = self.last; self.tasks.push(t) },
            Msg::Leave(_) => {}
        }
    }

    fn ask(&mut self) {
        let Some(f) = self.format else { self.start.clear(); return };
        if !std::mem::replace(&mut self.asking, true) { self.link.send(ClipboardMessage::SendInitiatePaste(f), true) }
    }

    fn begin(&mut self, dir: PathBuf) {
        let Some((list, lock)) = &self.list else { return };
        if list.is_empty() { self.error = Some("Nothing that can be downloaded was copied".into()); return }
        let name = match &list[..] { [one] => one.name.display().to_string(), all => {
            let top: HashSet<_> = all.iter().filter_map(|i| i.name.components().next()).collect();
            let first = all[0].name.components().next().map(|c| c.as_os_str().to_string_lossy().into_owned()).unwrap_or_default();
            if top.len() == 1 { first } else { format!("{first} and {} more", top.len() - 1) }
        } };
        self.last += 1;
        let mut t = Task { job: Job::new(self.last, false, name, "the server".into(), dir.display().to_string()), dir, items: list.clone(), lock: *lock, bound: true };
        (t.job.total, t.job.files.1) = (t.size(), t.items.iter().filter(|i| !i.folder).count());
        self.tasks.push(t);
        self.offered = false;
    }

    fn stop(&mut self, id: u64, state: JobState) {
        let Some(t) = self.tasks.iter().position(|t| t.job.id == id) else { return };
        if self.tasks[t].job.state == JobState::Running { self.halt("") }
        let j = &mut self.tasks[t].job;
        if j.state != JobState::Done { (j.state, j.rate) = (state, 0.0) }
    }

    fn running(&self) -> Option<usize> { self.tasks.iter().position(|t| t.job.state == JobState::Running) }

    fn data(&mut self, stream: u32, d: Option<Vec<u8>>) {
        let Some(f) = self.flights.remove(&stream) else { return };
        let Some(t) = self.running().filter(|t| self.tasks[*t].job.id == f.task) else { return };
        let item = &mut self.tasks[t].items[f.item];
        // An answer to the question for the size.
        if f.len == 0 {
            match d.and_then(|d| Some(u64::from_le_bytes(d.try_into().ok()?))) {
                Some(n) => { item.size = Some(n); self.tasks[t].job.total += n }
                None => item.failed = 3,
            }
            return;
        }
        match d.filter(|d| !d.is_empty() && d.len() as u64 <= f.len) {
            Some(d) => {
                let Some(o) = self.open.iter_mut().find(|o| o.item == f.item) else { return };
                item.failed = 0;
                let n = d.len() as u64;
                if let Err(e) = o.parts.put(f.at, &d) { return self.fail(t, &e) }
                let busy = (self.flights.values().map(|f| f.len).sum::<u64>() + n) * 2 >= self.speed.budget;
                self.speed.answered(f.sent.elapsed(), n, busy);
                self.meter.1 += n;
                self.tasks[t].job.done += n;
                if n < f.len { self.again.push(Flight { at: f.at + n, len: f.len - n, ..f }) }
                self.settle(t, f.item);
            }
            None => {
                // Perhaps the server does not like large requests.
                self.speed.limit = SMALL;
                if f.tries < 2 { self.again.push(Flight { tries: f.tries + 1, ..f }) } else {
                    // Leaves this file for later and goes on with the others.
                    item.failed += 1;
                    self.open.retain(|o| o.item != f.item);
                    self.again.retain(|a| a.item != f.item);
                }
            }
        }
    }

    /// Gives a file its name if it is complete.
    fn settle(&mut self, t: usize, item: usize) {
        let Some(at) = self.open.iter().position(|o| o.item == item && o.parts.complete()) else { return };
        match self.open.swap_remove(at).parts.finish(true) {
            Ok(()) => { self.tasks[t].items[item].done = true; self.tasks[t].job.files.0 += 1 }
            Err(e) => self.fail(t, &e),
        }
    }

    fn fail(&mut self, t: usize, e: &std::io::Error) {
        let id = self.tasks[t].job.id;
        self.stop(id, JobState::Failed(format!("on this computer: {e}")));
    }

    /// Asks for as much as currently makes sense. Returns whether a download started or ended.
    fn fill(&mut self) -> bool {
        let mut news = false;
        loop {
            let t = match self.running() {
                Some(t) => t,
                None => {
                    let Some(t) = self.tasks.iter().position(|t| t.job.state == JobState::Waiting) else { return news };
                    if let Err(e) = self.prepare(t) { self.fail(t, &e); news = true; continue }
                    self.tasks[t].job.state = JobState::Running;
                    self.meter = (Instant::now(), 0);
                    news = true;
                    t
                }
            };
            let mut flying: u64 = self.flights.values().map(|f| f.len).sum();
            while flying < self.speed.budget && self.flights.len() < REQUESTS {
                let Some(f) = self.next(t) else { break };
                // Preparing the next file may have failed.
                if self.tasks[t].job.state != JobState::Running { break }
                flying += f.len;
                self.stream = (self.stream + 1) | OURS;
                let (flags, size) = if f.len == 0 { (FileContentsFlags::SIZE, 8) } else { (FileContentsFlags::RANGE, f.len as u32) };
                self.link.send(ClipboardMessage::SendFileContentsRequest(FileContentsRequest { stream_id: self.stream, index: self.tasks[t].items[f.item].index, flags, position: f.at, requested_size: size, data_id: self.tasks[t].lock }), true);
                self.flights.insert(self.stream, f);
            }
            let task = &mut self.tasks[t];
            if task.job.state != JobState::Running { news = true; continue }
            if !self.flights.is_empty() { return news }
            // Nothing is under way and nothing is left to ask for.
            let failed = task.items.iter().filter(|i| !i.done).count();
            task.job.rate = 0.0;
            task.job.state = match failed {
                0 => JobState::Done,
                n => {
                    (task.bound, task.lock) = (false, None);
                    JobState::Paused(if n < task.job.files.1 { format!("{n} of {} files could not be read. {COPY_AGAIN}", task.job.files.1) } else { COPY_AGAIN.into() })
                }
            };
            self.open.clear();
            news = true;
        }
    }

    /// Makes the folders, and counts what an earlier attempt left.
    fn prepare(&mut self, t: usize) -> std::io::Result<()> {
        let task = &mut self.tasks[t];
        std::fs::create_dir_all(&task.dir)?;
        let mut done = 0;
        for i in &mut task.items {
            if i.folder { std::fs::create_dir_all(task.dir.join(&i.name))?; i.done = true; continue }
            if i.done { done += i.size.unwrap_or(0) }
        }
        task.job.done = done;
        Ok(())
    }

    /// The next thing to ask for.
    fn next(&mut self, t: usize) -> Option<Flight> {
        if let Some(f) = self.again.pop() { return Some(Flight { sent: Instant::now(), ..f }) }
        let (piece, id) = (self.speed.piece(), self.tasks[t].job.id);
        let ask = |item, at, len| Some(Flight { task: id, item, at, len, sent: Instant::now(), tries: 0 });
        loop {
            for o in &mut self.open {
                loop {
                    if let Some((at, len)) = o.parts.piece(o.segment, piece) { return ask(o.item, at, len) }
                    // What lies between parts that were already there. Nothing is taken twice, as each part stays claimed.
                    match o.parts.claim_free() { Some(s) => o.segment = s, None => break }
                }
            }
            if self.open.len() >= OPEN { return None }
            let task = &mut self.tasks[t];
            let n = task.items.iter().enumerate().position(|(n, i)| !i.done && i.failed == 0 && !self.open.iter().any(|o| o.item == n) && !self.flights.values().any(|f| f.item == n))?;
            let Some(size) = task.items[n].size else { return ask(n, 0, 0) };
            let i = &mut task.items[n];
            let to = match place(&task.dir, i) { Place::There => { i.done = true; task.job.done += size; task.job.files.0 += 1; continue } Place::At(to) => i.to.insert(to).clone() };
            let r = to.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| Parts::open(&to, size, i.modified, false));
            match r {
                Ok(mut parts) => {
                    task.job.done += parts.done();
                    let segment = parts.claim_free().unwrap_or(0);
                    self.open.push(Open { item: n, parts, segment });
                    self.settle(t, n);
                }
                Err(e) => { self.fail(t, &e); return ask(n, 0, SMALL) }
            }
        }
    }

    fn publish(&mut self, important: bool) {
        if !important && self.published.elapsed() < Duration::from_millis(150) { return }
        let elapsed = self.meter.0.elapsed();
        if elapsed > Duration::from_millis(400) {
            let rate = self.meter.1 as f64 / elapsed.as_secs_f64();
            if let Some(t) = self.running() { let j = &mut self.tasks[t].job; j.rate = if j.rate == 0.0 { rate } else { j.rate * 0.6 + rate * 0.4 } }
            self.meter = (Instant::now(), 0);
        }
        *self.shown.lock().expect("lock") = Copied { offered: self.offered, asking: self.asking, error: self.error.clone(), jobs: self.tasks.iter().map(|t| t.job.clone()).collect() };
        self.published = Instant::now();
        self.events.wake();
    }
}

enum Place { There, At(PathBuf) }

/// Where a file goes. An existing one is never replaced; one that is already complete is left alone.
fn place(dir: &Path, i: &Item) -> Place {
    if let Some(to) = &i.to { return Place::At(to.clone()) }
    let (first, size) = (dir.join(&i.name), i.size.unwrap_or(0));
    let name = first.file_name().unwrap_or_default().to_string_lossy().into_owned();
    for n in 1.. {
        let to = if n == 1 { first.clone() } else { first.with_file_name(crate::files::numbered(&name, n)) };
        if parts::begun(&to, size, i.modified) { return Place::At(to) }
        match std::fs::metadata(&to) {
            Err(_) if !parts::temp(&to).exists() => return Place::At(to),
            Ok(m) if m.is_file() && m.len() == size && same_time(m.modified().ok(), i.modified) => return Place::There,
            _ => {}
        }
    }
    unreachable!("endless")
}

/// Some disks only keep every second one.
fn same_time(here: Option<SystemTime>, there: Option<i64>) -> bool {
    matches!((here.and_then(|t| t.duration_since(UNIX_EPOCH).ok()), there), (Some(a), Some(b)) if a.as_secs().abs_diff(b.max(0) as u64) <= 2)
}
