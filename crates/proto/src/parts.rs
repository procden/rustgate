//! A download that arrives in pieces, in any order, and can go on after an interruption.
//!
//! The file is `name.part` until it is complete. `name.part.map` beside it says which parts are
//! there, and which size and date the original had: only the same file is ever continued.

use std::{fs::{File, OpenOptions}, io, path::{Path, PathBuf}, time::{Duration, Instant, UNIX_EPOCH}};

/// Segments are not split into less than this.
const SMALLEST: u64 = 1024 * 1024;
const HEAD: &str = "RustGate download 1";

/// `start..end`
type Range = (u64, u64);

struct Segment { id: u64, start: u64, next: u64, end: u64 }

pub(crate) struct Parts {
    file: Option<File>,
    to: PathBuf,
    size: u64,
    modified: Option<i64>,
    /// In order, never touching each other.
    done: Vec<Range>,
    segments: Vec<Segment>,
    last: u64,
    saved: Instant,
    changed: bool,
}

pub(crate) fn beside(to: &Path, ending: &str) -> PathBuf { let mut p = to.as_os_str().to_owned(); p.push(ending); p.into() }

/// Where the unfinished file is, and the map of its parts.
pub(crate) fn temp(to: &Path) -> PathBuf { beside(to, ".part") }
pub(crate) fn map(to: &Path) -> PathBuf { beside(to, ".part.map") }

fn add(list: &mut Vec<Range>, (mut start, mut end): Range) {
    let from = list.partition_point(|r| r.1 < start);
    let to = list.partition_point(|r| r.0 <= end);
    if from < to { (start, end) = (start.min(list[from].0), end.max(list[to - 1].1)) }
    list.splice(from..to, [(start, end)]);
}

fn sum(list: &[Range]) -> u64 { list.iter().map(|r| r.1 - r.0).sum() }

/// Reads a map, if it belongs to this very file.
fn read(to: &Path, size: u64, modified: Option<i64>) -> Option<Vec<Range>> {
    let text = std::fs::read_to_string(map(to)).ok()?;
    let there = std::fs::metadata(temp(to)).ok()?.len();
    let mut lines = text.lines();
    if lines.next() != Some(HEAD) || lines.next()? != about(size, modified) { return None }
    let mut done = vec![];
    for l in lines {
        let (a, b) = l.split_once('-')?;
        let r: Range = (a.parse().ok()?, b.parse().ok()?);
        if r.0 >= r.1 || r.1 > size.min(there) { return None }
        add(&mut done, r);
    }
    Some(done)
}

fn about(size: u64, modified: Option<i64>) -> String { format!("{size} {}", modified.map_or("-".into(), |m| m.to_string())) }

/// Whether an interrupted download of this very file can go on.
pub(crate) fn begun(to: &Path, size: u64, modified: Option<i64>) -> bool { read(to, size, modified).is_some_and(|d| !d.is_empty()) }

impl Parts {
    /// Starts or continues a download. `prefix` also accepts a file without a map, which then holds the beginning.
    pub fn open(to: &Path, size: u64, modified: Option<i64>, prefix: bool) -> io::Result<Self> {
        let done = match read(to, size, modified) {
            Some(d) => d,
            None if prefix && !map(to).exists() => std::fs::metadata(temp(to)).ok().map(|m| m.len()).filter(|l| (1..=size).contains(l)).map(|l| vec![(0, l)]).unwrap_or_default(),
            None => vec![],
        };
        let file = OpenOptions::new().write(true).create(true).truncate(done.is_empty()).open(temp(to))?;
        sparse(&file);
        file.set_len(size)?;
        let mut me = Self { file: Some(file), to: to.into(), size, modified, done, segments: vec![], last: 0, saved: Instant::now(), changed: true };
        me.save()?;
        Ok(me)
    }

    pub fn done(&self) -> u64 { sum(&self.done) }
    pub fn complete(&self) -> bool { self.done() == self.size }

    /// Takes over a part nobody works on, or half of the largest one somebody does.
    pub fn claim(&mut self, workers: u64) -> Option<u64> {
        let mut taken = self.done.clone();
        for s in &self.segments { add(&mut taken, (s.start, s.end)) }
        let mut at = 0;
        let free = taken.iter().chain([&(self.size, self.size)]).find_map(|r| { let gap = (at, r.0); at = r.1; (gap.0 < gap.1).then_some(gap) });
        let (start, end) = match free {
            Some((a, b)) => (a, b.min(a + (self.size / workers.max(1) + 1).max(SMALLEST))),
            None => {
                let s = self.segments.iter_mut().max_by_key(|s| s.end - s.next).filter(|s| s.end - s.next >= 2 * SMALLEST)?;
                let (middle, end) = (s.next + (s.end - s.next) / 2, s.end);
                s.end = middle;
                (middle, end)
            }
        };
        self.last += 1;
        self.segments.push(Segment { id: self.last, start, next: start, end });
        Some(self.last)
    }

    /// Takes over a part nobody works on, for a single worker that keeps all of them.
    pub fn claim_free(&mut self) -> Option<u64> {
        let mut taken = self.done.clone();
        for s in &self.segments { add(&mut taken, (s.start, s.end)) }
        let end = taken.first().map_or(self.size, |r| if r.0 > 0 { r.0 } else { taken.get(1).map_or(self.size, |r| r.0) });
        let start = taken.first().map_or(0, |r| if r.0 > 0 { 0 } else { r.1 });
        if start >= end { return None }
        self.last += 1;
        self.segments.push(Segment { id: self.last, start, next: start, end });
        Some(self.last)
    }

    /// The next bytes to ask for in a claimed part: where, and how many at most `max`.
    pub fn piece(&mut self, id: u64, max: u64) -> Option<(u64, u64)> {
        let s = self.segments.iter_mut().find(|s| s.id == id).filter(|s| s.next < s.end)?;
        let (at, n) = (s.next, max.min(s.end - s.next));
        s.next += n;
        Some((at, n))
    }

    /// Where a claimed part goes on.
    pub fn position(&self, id: u64) -> Option<u64> { self.segments.iter().find(|s| s.id == id).filter(|s| s.next < s.end).map(|s| s.next) }

    /// Gives a part back. What did not arrive can be claimed again.
    pub fn release(&mut self, id: u64) { self.segments.retain(|s| s.id != id) }

    pub fn put(&mut self, at: u64, d: &[u8]) -> io::Result<()> {
        if d.is_empty() { return Ok(()) }
        let end = at + d.len() as u64;
        if end > self.size { return Err(io::Error::other("more arrived than was asked for")) }
        write_at(self.file.as_ref().expect("open until finished"), d, at)?;
        add(&mut self.done, (at, end));
        self.changed = true;
        if self.saved.elapsed() > Duration::from_secs(5) { self.save()? }
        Ok(())
    }

    /// Notes what has arrived, after making sure that it is really on the disk.
    pub fn save(&mut self) -> io::Result<()> {
        if !self.changed { return Ok(()) }
        self.file.as_ref().expect("open until finished").sync_data()?;
        let mut text = format!("{HEAD}\n{}\n", about(self.size, self.modified));
        for (a, b) in &self.done { text.push_str(&format!("{a}-{b}\n")) }
        let new = beside(&self.to, ".part.new");
        std::fs::write(&new, text)?;
        std::fs::rename(&new, map(&self.to))?;
        (self.saved, self.changed) = (Instant::now(), false);
        Ok(())
    }

    /// Gives the complete file its name.
    pub fn finish(mut self, keep_time: bool) -> io::Result<()> {
        if !self.complete() { return Err(io::Error::other("the file arrived incomplete")) }
        let file = self.file.take().expect("open until finished");
        if keep_time && let Some(t) = self.modified.and_then(|t| u64::try_from(t).ok()) { let _ = file.set_modified(UNIX_EPOCH + Duration::from_secs(t)); }
        drop(file);
        std::fs::rename(temp(&self.to), &self.to)?;
        let _ = std::fs::remove_file(map(&self.to));
        Ok(())
    }

    /// Throws away what has arrived.
    pub fn discard(mut self) {
        self.file = None;
        let _ = std::fs::remove_file(temp(&self.to));
        let _ = std::fs::remove_file(map(&self.to));
    }
}

impl Drop for Parts { fn drop(&mut self) { if self.file.is_some() { let _ = self.save(); } } }

#[cfg(unix)]
fn write_at(f: &File, d: &[u8], at: u64) -> io::Result<()> { std::os::unix::fs::FileExt::write_all_at(f, d, at) }

#[cfg(windows)]
fn write_at(f: &File, mut d: &[u8], mut at: u64) -> io::Result<()> {
    while !d.is_empty() {
        let n = std::os::windows::fs::FileExt::seek_write(f, d, at)?;
        if n == 0 { return Err(io::ErrorKind::WriteZero.into()) }
        (d, at) = (&d[n..], at + n as u64);
    }
    Ok(())
}

#[cfg(unix)]
fn sparse(_: &File) {}

/// Without this, Windows fills everything before the first byte written with zeros, which takes long for large files.
#[cfg(windows)]
fn sparse(f: &File) {
    use std::os::windows::io::AsRawHandle as _;
    use windows::Win32::{Foundation::HANDLE, System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE}};
    // SAFETY: the handle is open, and this request takes and returns no data. Not every disk supports it, which does no harm.
    let _ = unsafe { DeviceIoControl(HANDLE(f.as_raw_handle()), FSCTL_SET_SPARSE, None, 0, None, 0, None, None) };
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: u64 = SMALLEST;

    #[test]
    fn ranges_merge() {
        let mut l = vec![];
        for r in [(5, 7), (1, 2), (9, 12), (7, 8), (2, 3), (4, 10), (0, 1), (20, 21)] { add(&mut l, r) }
        assert_eq!(l, [(0, 3), (4, 12), (20, 21)]);
    }

    #[test]
    fn several_workers_share_a_file_and_an_interruption_costs_nothing() {
        let d = tempfile::tempdir().unwrap();
        let to = d.path().join("x.bin");
        let size = 10 * M + 123;
        let data: Vec<u8> = (0..size).map(|i| ((i * 31) >> 7) as u8).collect();
        let mut p = Parts::open(&to, size, Some(1_700_000_000), false).unwrap();
        let ids = [p.claim(4).unwrap(), p.claim(4).unwrap(), p.claim(4).unwrap()];
        for id in ids { let (at, n) = p.piece(id, M).unwrap(); p.put(at, &data[at as usize..(at + n) as usize]).unwrap(); }
        assert_eq!(p.done(), 3 * M);
        // One piece was asked for and never came.
        p.piece(ids[0], M).unwrap();
        drop(p);
        assert!(begun(&to, size, Some(1_700_000_000)));
        assert!(!begun(&to, size, Some(1_700_000_001)) && !begun(&to, size + 1, Some(1_700_000_000)));

        let mut p = Parts::open(&to, size, Some(1_700_000_000), false).unwrap();
        assert_eq!(p.done(), 3 * M);
        // The first worker takes everything it can, the others steal from it until nothing large is left.
        while let Some(id) = p.claim(1) {
            while let Some((at, n)) = p.piece(id, 100_000) {
                p.put(at, &data[at as usize..(at + n) as usize]).unwrap();
                if let Some(other) = p.claim(1) { let (at, n) = p.piece(other, 7).unwrap(); p.put(at, &data[at as usize..(at + n) as usize]).unwrap(); p.release(other); }
            }
            p.release(id);
        }
        assert!(p.complete());
        p.finish(true).unwrap();
        assert!(std::fs::read(&to).unwrap() == data);
        assert_eq!(std::fs::metadata(&to).unwrap().modified().unwrap(), UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_damaged_or_foreign_map_starts_over() {
        let d = tempfile::tempdir().unwrap();
        let to = d.path().join("y");
        std::fs::write(temp(&to), [1; 100]).unwrap();
        for bad in ["", "x", "RustGate download 1\n200 5\n0-101\n", "RustGate download 1\n200 5\n9-9\n", "RustGate download 1\n200 5\n0-1000\n", "RustGate download 1\n200 6\n0-50\n"] {
            std::fs::write(map(&to), bad).unwrap();
            assert!(!begun(&to, 200, Some(5)), "{bad}");
        }
        std::fs::remove_file(map(&to)).unwrap();
        // A file without a map is only trusted when asked to.
        assert_eq!(Parts::open(&to, 200, Some(5), true).unwrap().done(), 100);
        std::fs::remove_file(map(&to)).unwrap();
        std::fs::write(temp(&to), [1; 100]).unwrap();
        let p = Parts::open(&to, 200, Some(5), false).unwrap();
        assert_eq!(p.done(), 0);
        p.discard();
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
    }
}
