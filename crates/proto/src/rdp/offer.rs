//! Files of this computer on a server's clipboard, to be pasted there with Ctrl+V.

use std::{collections::HashMap, fs::File, io::{Read as _, Seek as _, SeekFrom}, path::{Path, PathBuf}, sync::{Arc, Mutex, Weak, atomic::{AtomicU64, Ordering}, mpsc}, time::UNIX_EPOCH};

use ironrdp_cliprdr::{backend::ClipboardMessage, pdu::*};

use super::copied::Link;
use crate::Events;

/// Longest path the clipboard can carry, in UTF-16 units.
const LONGEST: usize = 259;
/// More would hold up the picture for long, and servers become slow with it.
const MOST: usize = 20_000;
/// Most to answer at once, whatever is asked for.
const PIECE: u32 = 8 << 20;

/// What became of files that were offered.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Offered {
    pub id: u64,
    pub name: String,
    pub files: usize,
    pub total: u64,
    /// How much the server has fetched.
    pub sent: u64,
    /// Every file was fetched to its end.
    pub done: bool,
    /// The server can still paste them.
    pub alive: bool,
    /// Entries whose names are too long for the clipboard.
    pub left_out: usize,
    pub error: Option<String>,
}

struct Item { path: PathBuf, size: u64, folder: bool, reached: AtomicU64 }

struct List { id: u64, name: String, items: Vec<Item>, left_out: usize }

impl List {
    fn descriptors(&self, names: &[(Option<String>, String)]) -> Vec<FileDescriptor> {
        self.items.iter().zip(names).map(|(i, (folder, name))| {
            let time = std::fs::metadata(&i.path).ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(UNIX_EPOCH).ok());
            let mut f = FileDescriptor::new(name.clone());
            f.relative_path.clone_from(folder);
            // Tenths of microseconds since 1601.
            if let Some(t) = time { f = f.with_last_write_time((t.as_secs() + 11_644_473_600) * 10_000_000) }
            if i.folder { f.with_attributes(ClipboardFileAttributes::DIRECTORY) } else { f.with_file_size(i.size) }
        }).collect()
    }
}

struct Entry { list: Arc<List>, sent: Vec<FileDescriptor>, error: Option<String> }

#[derive(Default)]
pub(super) struct State {
    /// Whether the channel is open, and whether the server takes files at all.
    ready: bool,
    refuses: bool,
    /// All that was offered in this session, by number.
    all: HashMap<u64, Entry>,
    /// What is on the server's clipboard now, if it came from here.
    current: Option<u64>,
    /// What the server holds on to while it pastes; `None` if that is not from here.
    locked: HashMap<u32, Option<u64>>,
}

/// Offers files to one server.
#[derive(Clone)]
pub struct Offers { state: Arc<Mutex<State>>, link: Link, events: Events, ask: mpsc::Sender<(Arc<List>, FileContentsRequest)> }

/// Tells an [`Offers`] about copies made on this computer without keeping it alive.
#[derive(Debug)]
pub(super) struct WeakOffers(Weak<Mutex<State>>);

impl WeakOffers {
    /// What this computer offers when a connection begins does not count.
    pub fn replaced(&self) { if let Some(s) = self.0.upgrade() { let mut s = s.lock().expect("lock"); if s.ready { s.current = None } } }
}

impl std::fmt::Debug for Offers { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("Offers") } }

impl Offers {
    pub(super) fn new(link: Link, events: Events) -> Self {
        let (ask, asked) = mpsc::channel();
        let me = Self { state: Arc::default(), link, events, ask };
        me.link.tell(WeakOffers(Arc::downgrade(&me.state)));
        let (link, events) = (me.link.clone(), me.events.clone());
        // Reading must not hold up the session.
        std::thread::Builder::new().name("rdp paste".into()).spawn(move || answer(&asked, &link, &events)).expect("a thread");
        me
    }

    /// Puts files and folders on the server's clipboard. They are read when the server pastes them, so they must stay until then.
    /// Returns the number to ask for with [`Self::state`].
    pub fn offer(&self, paths: Vec<PathBuf>) -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let empty = List { id, name: label(&paths), items: vec![], left_out: 0 };
        self.state.lock().expect("lock").all.insert(id, Entry { list: Arc::new(empty), sent: vec![], error: None });
        let me = self.clone();
        // Folders can hold a lot.
        std::thread::spawn(move || {
            let found = collect(id, &paths);
            let mut s = me.state.lock().expect("lock");
            match found {
                Ok((list, names)) => {
                    let sent = list.descriptors(&names);
                    s.all.insert(id, Entry { list: Arc::new(list), sent, error: None });
                    s.current = Some(id);
                    me.announce(&mut s);
                }
                Err(e) => if let Some(x) = s.all.get_mut(&id) { x.error = Some(e) },
            }
            drop(s);
            me.events.wake();
        });
        id
    }

    fn announce(&self, s: &mut State) {
        let Some(x) = s.current.filter(|_| s.ready).and_then(|id| s.all.get_mut(&id)) else { return };
        if s.refuses { (x.error, s.current) = (Some("this server does not take files through the clipboard".into()), None); return }
        self.link.send(ClipboardMessage::SendInitiateFileCopy(x.sent.clone()), true);
    }

    /// What became of an offer, unless it belongs to another session.
    pub fn state(&self, id: u64) -> Option<Offered> {
        let s = self.state.lock().expect("lock");
        let x = s.all.get(&id)?;
        let (mut sent, mut total, mut files) = (0, 0, 0);
        for i in x.list.items.iter().filter(|i| !i.folder) { files += 1; total += i.size; sent += i.reached.load(Ordering::Relaxed).min(i.size) }
        // Nothing tells that a folder without content was pasted.
        let done = files > 0 && x.list.items.iter().filter(|i| !i.folder).all(|i| i.reached.load(Ordering::Relaxed) >= i.size.max(1));
        let preparing = x.sent.is_empty() && x.error.is_none();
        let alive = x.error.is_none() && (preparing || s.current == Some(id) || s.locked.values().any(|l| *l == Some(id)));
        Some(Offered { id, name: x.list.name.clone(), files, total, sent, done, alive, left_out: x.list.left_out, error: x.error.clone() })
    }

    /// What can be pasted now.
    pub fn current(&self) -> Option<Offered> { let id = self.state.lock().expect("lock").current?; self.state(id) }

    /// Whether the server can still paste files from below `dir`.
    pub fn below(&self, dir: &Path) -> bool {
        let s = self.state.lock().expect("lock");
        s.current.iter().chain(s.locked.values().flatten()).any(|id| s.all.get(id).is_some_and(|x| x.list.items.iter().any(|i| i.path.starts_with(dir))))
    }

    /// Takes an offer back, so that its files may go.
    pub fn withdraw(&self, id: u64) {
        let mut s = self.state.lock().expect("lock");
        s.locked.retain(|_, l| *l != Some(id));
        if s.current == Some(id) { s.current = None; if s.ready { self.link.send(ClipboardMessage::SendInitiateCopy(vec![]), true) } }
    }

    /// The clipboard now holds something else. What is being pasted goes on.
    pub(super) fn replaced(&self) { self.state.lock().expect("lock").current = None; }

    /// A connection begins, perhaps again after a break.
    pub(super) fn reset(&self) { let mut s = self.state.lock().expect("lock"); s.ready = false; s.locked.clear(); }

    pub(super) fn negotiated(&self, flags: ClipboardGeneralCapabilityFlags) { self.state.lock().expect("lock").refuses = !flags.contains(ClipboardGeneralCapabilityFlags::STREAM_FILECLIP_ENABLED) }

    pub(super) fn ready(&self) { let mut s = self.state.lock().expect("lock"); if !std::mem::replace(&mut s.ready, true) { self.announce(&mut s) } }

    pub(super) fn lock(&self, id: u32) { let mut s = self.state.lock().expect("lock"); let now = s.current; if s.locked.len() < 1000 { s.locked.insert(id, now); } }

    pub(super) fn unlock(&self, id: u32) { self.state.lock().expect("lock").locked.remove(&id); self.events.wake() }

    /// Answers the server if it asks for a file that was offered here. Otherwise returns the request.
    pub(super) fn request(&self, r: FileContentsRequest) -> Option<FileContentsRequest> {
        let s = self.state.lock().expect("lock");
        let id = match r.data_id.and_then(|l| s.locked.get(&l)) { Some(held) => *held, None => s.current };
        match id.and_then(|id| s.all.get(&id)) { Some(x) => { let _ = self.ask.send((x.list.clone(), r)); None } None => Some(r) }
    }
}

/// `report.pdf`, or `report.pdf and 2 more`.
fn label(paths: &[PathBuf]) -> String {
    let first = paths.first().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if paths.len() > 1 { format!("{first} and {} more", paths.len() - 1) } else { first }
}

/// A name Windows accepts. What other systems allow in names would end up as part of a path there.
fn windows_name(n: &str) -> String { n.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect() }

type Names = Vec<(Option<String>, String)>;

/// Everything below the given paths, folders before what is in them. Links inside folders are left out.
fn collect(id: u64, paths: &[PathBuf]) -> Result<(List, Names), String> {
    let (mut items, mut names, mut left_out) = (vec![], vec![], 0);
    let mut waiting: Vec<(PathBuf, Option<String>)> = paths.iter().rev().map(|p| (p.clone(), None)).collect();
    while let Some((path, folder)) = waiting.pop() {
        let meta = std::fs::metadata(&path).map_err(|e| format!("{} cannot be read: {e}", path.display()))?;
        let name = windows_name(&path.file_name().unwrap_or_default().to_string_lossy());
        let whole = folder.as_ref().map_or_else(|| name.clone(), |f| format!("{f}\\{name}"));
        // Counted the way the channel does, as it would silently leave these out and shift all that follow.
        if name.is_empty() || whole.encode_utf16().count() > LONGEST || !meta.is_dir() && !meta.is_file() { left_out += 1; continue }
        if items.len() >= MOST { return Err(format!("these are more than {MOST} files. Pack them into one archive first")) }
        if meta.is_dir() {
            let mut inner: Vec<PathBuf> = std::fs::read_dir(&path).and_then(|d| d.map(|e| e.map(|e| e.path())).collect()).map_err(|e| format!("{} cannot be read: {e}", path.display()))?;
            inner.sort();
            for p in inner.into_iter().rev() { if p.is_symlink() { left_out += 1 } else { waiting.push((p, Some(whole.clone()))) } }
        }
        items.push(Item { size: if meta.is_dir() { 0 } else { meta.len() }, folder: meta.is_dir(), path, reached: AtomicU64::new(0) });
        names.push((folder, name));
    }
    if items.is_empty() { return Err("nothing here can be pasted".into()) }
    Ok((List { id, name: label(paths), items, left_out }, names))
}

fn answer(asked: &mpsc::Receiver<(Arc<List>, FileContentsRequest)>, link: &Link, events: &Events) {
    let mut open: Option<((u64, i32), File)> = None;
    let mut shown = std::time::Instant::now();
    while let Ok((list, r)) = asked.recv() {
        use ironrdp_core::IntoOwned as _;
        let item = usize::try_from(r.index).ok().and_then(|i| list.items.get(i)).filter(|i| !i.folder);
        let response = match item {
            None => FileContentsResponse::new_error(r.stream_id),
            Some(i) if r.flags.contains(FileContentsFlags::SIZE) => {
                // An empty file is complete as soon as its size is known.
                if i.size == 0 { i.reached.store(1, Ordering::Relaxed) }
                FileContentsResponse::new_size_response(r.stream_id, i.size)
            }
            Some(i) => match read(&mut open, (list.id, r.index), &i.path, r.position, r.requested_size.min(PIECE)) {
                Ok(d) => { i.reached.fetch_max((r.position + d.len() as u64).max(1), Ordering::Relaxed); FileContentsResponse::new_data_response(r.stream_id, d) }
                Err(_) => FileContentsResponse::new_error(r.stream_id),
            },
        };
        link.send(ClipboardMessage::SendFileContentsResponse(response.into_owned()), true);
        if shown.elapsed().as_millis() > 200 || item.is_some_and(|i| i.reached.load(Ordering::Relaxed) >= i.size) { shown = std::time::Instant::now(); events.wake() }
    }
}

fn read(open: &mut Option<((u64, i32), File)>, key: (u64, i32), path: &Path, at: u64, most: u32) -> std::io::Result<Vec<u8>> {
    if open.as_ref().is_none_or(|o| o.0 != key) { *open = Some((key, File::open(path)?)) }
    let f = &mut open.as_mut().expect("opened above").1;
    f.seek(SeekFrom::Start(at))?;
    let mut d = vec![];
    f.take(most.into()).read_to_end(&mut d)?;
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_fit_for_windows_and_folders_come_first() {
        let d = tempfile::tempdir().unwrap();
        let top = d.path().join("top");
        std::fs::create_dir_all(top.join("in")).unwrap();
        std::fs::write(top.join("in/b.txt"), "12345").unwrap();
        std::fs::write(top.join("a"), "1").unwrap();
        #[cfg(unix)]
        {
            std::fs::write(top.join(r"c:\x?"), "").unwrap();
            std::os::unix::fs::symlink("/", top.join("link")).unwrap();
        }
        let (l, names) = collect(1, &[top.clone(), top.join("a")]).unwrap();
        let names: Vec<String> = names.into_iter().map(|(f, n)| f.map_or(n.clone(), |f| format!("{f}\\{n}"))).collect();
        #[cfg(unix)]
        assert_eq!((names, l.left_out), (["top", r"top\a", r"top\c__x_", r"top\in", r"top\in\b.txt", "a"].map(String::from).to_vec(), 1));
        #[cfg(not(unix))]
        assert_eq!(names, ["top", r"top\a", r"top\in", r"top\in\b.txt", "a"]);
        assert_eq!((l.items.iter().map(|i| i.size).sum::<u64>(), l.name.as_str()), (7, "top and 1 more"));
        assert!(collect(1, &[top.join("none")]).is_err());
    }
}
