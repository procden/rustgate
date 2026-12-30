#![allow(dead_code)]
use std::{sync::{Arc, atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed}, mpsc::Receiver}, time::{Duration, Instant}};

use rustgate_core::{Connection, Protocol, Secret, trust::TrustStore};
use rustgate_proto::{Event, Identity, files::{Answer, Command, FilesSession, Job, JobState, Options}};
#[cfg(unix)]
use rustgate_proto::files::{Kind, Policy};

pub fn connection(protocol: Protocol, port: u16) -> Connection {
    let mut c = Connection::new(protocol);
    c.host = "127.0.0.1".into();
    c.port = port;
    c.username = "tester".into();
    c.password = Secret::new("s3cret-pass");
    c
}

/// Handles window messages, as the program's window does. The clipboard of Windows does nothing without it.
pub fn pump() {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW};
        let mut m = MSG::default();
        // SAFETY: `m` is valid for writes, and the messages belong to windows of this thread.
        unsafe { while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&m); } }
    }
}

/// A free port that no other test is given: those the system hands out itself may be taken again at once.
pub fn free_port() -> u16 {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let start = std::process::id() as usize * 37;
    loop {
        let port = (20_000 + (start + NEXT.fetch_add(1, Relaxed)) % 10_000) as u16;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() { return port }
    }
}

/// Next event that is not a status line.
pub fn next(rx: &Receiver<Event>) -> Event {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        pump();
        match rx.recv_timeout(Duration::from_millis(10)) {
            Ok(Event::Status(_)) => {}
            Ok(e) => return e,
            Err(e) => assert!(e == std::sync::mpsc::RecvTimeoutError::Timeout && Instant::now() < end, "no event in time: {e}"),
        }
    }
}

pub fn untrusted(rx: &Receiver<Event>) -> Identity {
    match next(rx) {
        Event::Untrusted(i) => i,
        e => panic!("expected an untrusted identity, got {e:?}"),
    }
}

pub fn pin(i: Identity) -> TrustStore {
    let mut t = TrustStore::default();
    t.pin(i.key, i.fingerprint);
    t
}

pub fn connected(rx: &Receiver<Event>) {
    let e = next(rx);
    assert!(matches!(e, Event::Connected), "{e:?}");
}

pub fn wait(what: &str, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !ok() {
        assert!(Instant::now() < end, "timed out: {what}");
        pump();
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap()
}

pub const OPTIONS: Options = Options { parallel: 2, connections: 4, keep_times: true };

pub fn ask(s: &mut FilesSession, c: Command) -> Result<Answer, String> {
    let id = s.send(c);
    loop {
        let r = s.replies.recv_timeout(Duration::from_secs(20)).expect("reply in time");
        if r.id == id { return r.result }
    }
}

/// Passes connections on to `to`, each at `rate` bytes per second towards the client. Returns its port, and
/// what counts the connections, counts the bytes and breaks all of them when set.
pub fn slow(to: u16, rate: u64) -> (u16, Arc<AtomicUsize>, Arc<AtomicU64>, Arc<AtomicBool>) {
    use std::{io::{Read as _, Write as _}, net::{Shutdown, TcpListener, TcpStream}};
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let out = (port, Arc::<AtomicUsize>::default(), Arc::<AtomicU64>::default(), Arc::<AtomicBool>::default());
    let (_, count, bytes, cut) = out.clone();
    std::thread::spawn(move || for near in l.incoming() {
        let (mut near, mut far) = (near.unwrap(), TcpStream::connect(("127.0.0.1", to)).unwrap());
        count.fetch_add(1, Relaxed);
        let (mut a, mut b, bytes, cut) = (near.try_clone().unwrap(), far.try_clone().unwrap(), bytes.clone(), cut.clone());
        std::thread::spawn(move || { let _ = std::io::copy(&mut a, &mut b); let _ = b.shutdown(Shutdown::Write); });
        std::thread::spawn(move || {
            let (mut buf, start, mut sent) = (vec![0; 16 * 1024], Instant::now(), 0);
            while let Ok(n @ 1..) = far.read(&mut buf) {
                if cut.load(Relaxed) || near.write_all(&buf[..n]).is_err() { break }
                sent += n as u64;
                bytes.fetch_add(n as u64, Relaxed);
                std::thread::sleep(Duration::from_secs_f64(sent as f64 / rate as f64).saturating_sub(start.elapsed()));
            }
            let _ = near.shutdown(Shutdown::Both);
            let _ = far.shutdown(Shutdown::Both);
        });
    });
    out
}

/// Passes connections on as if the server were far away: everything takes `delay` longer in each direction,
/// however much of it there is. All of them break when the flag is set.
pub fn far(to: u16, delay: Duration) -> (u16, Arc<AtomicBool>) {
    use std::{io::{Read as _, Write as _}, net::{Shutdown, TcpListener, TcpStream}, sync::mpsc};
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let (port, cut) = (l.local_addr().unwrap().port(), Arc::<AtomicBool>::default());
    let broken = cut.clone();
    std::thread::spawn(move || for near in l.incoming() {
        let (near, far) = (near.unwrap(), TcpStream::connect(("127.0.0.1", to)).unwrap());
        for s in [&near, &far] { s.set_nodelay(true).unwrap(); }
        for (mut a, mut b) in [(near.try_clone().unwrap(), far.try_clone().unwrap()), (far, near)] {
            let ((tx, rx), cut) = (mpsc::channel::<(Instant, Vec<u8>)>(), cut.clone());
            let mut end = (a.try_clone().unwrap(), b.try_clone().unwrap());
            std::thread::spawn(move || { let mut buf = vec![0; 64 * 1024]; while let Ok(n @ 1..) = a.read(&mut buf) { if tx.send((Instant::now() + delay, buf[..n].to_vec())).is_err() { break } } });
            std::thread::spawn(move || {
                while let Ok((at, d)) = rx.recv() {
                    std::thread::sleep(at.saturating_duration_since(Instant::now()));
                    if cut.load(Relaxed) || b.write_all(&d).is_err() { break }
                }
                let _ = (end.0.shutdown(Shutdown::Both), end.1.shutdown(Shutdown::Both));
                let _ = end.0.flush();
            });
        }
    });
    (port, broken)
}

pub fn job(s: &FilesSession, id: u64) -> Job { s.jobs().into_iter().find(|j| j.id == id).expect("job") }

/// Waits for a copy to end or to need a decision.
pub fn finished(s: &FilesSession, id: u64) -> Job {
    wait("the copy", || !matches!(job(s, id).state, JobState::Waiting | JobState::Running));
    job(s, id)
}

/// Everything the file view does, on any kind of server. `root` is the server's empty folder and
/// `disk` where the same folder is on this computer.
#[cfg(unix)]
pub fn exercise(s: &mut FilesSession, root: &str, disk: &std::path::Path) {
    use std::fs;
    let at = |n: &str| if root == "/" { format!("/{n}") } else { format!("{root}/{n}") };
    let local = tempfile::tempdir().unwrap();
    let here = |n: &str| local.path().join(n);
    let text = |n: &str| here(n).display().to_string();
    assert!(matches!(ask(s, Command::Home), Ok(Answer::Path(p)) if p.starts_with('/')));
    assert_eq!(ask(s, Command::List(root.into())), Ok(Answer::Entries(vec![])));

    // Names with blanks, quotes and other alphabets, and an old date.
    let big: Vec<u8> = (0..5_000_003u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    fs::create_dir_all(here("up/inner dir/empty")).unwrap();
    fs::write(here("up/big.bin"), &big).unwrap();
    fs::write(here("up/inner dir/it's \u{633}\u{644}\u{627}\u{645}.txt"), "salam").unwrap();
    fs::write(here("up/zero"), "").unwrap();
    let old = std::time::UNIX_EPOCH + Duration::from_secs(1_500_000_000);
    fs::File::options().write(true).open(here("up/big.bin")).unwrap().set_modified(old).unwrap();
    let id = s.copy(true, text("up"), at("up"), None);
    let j = finished(s, id);
    assert_eq!((&j.state, j.files, j.done, j.name.as_str()), (&JobState::Done, (3, 3), 5_000_008, "up"));
    assert!(fs::read(disk.join("up/big.bin")).unwrap() == big);
    let Ok(Answer::Entries(mut list)) = ask(s, Command::List(at("up"))) else { panic!() };
    list.sort_by(|a, b| a.name.cmp(&b.name));
    assert_eq!(list.iter().map(|e| (e.name.as_str(), e.kind, if e.kind == Kind::File { e.size } else { 0 })).collect::<Vec<_>>(),
        [("big.bin", Kind::File, 5_000_003), ("inner dir", Kind::Folder, 0), ("zero", Kind::File, 0)]);
    let dated = fs::metadata(disk.join("up/big.bin")).unwrap().modified().unwrap() == old;

    // Back again, into a place that does not exist yet.
    let id = s.copy(false, at("up"), text("down"), None);
    let j = finished(s, id);
    assert_eq!((&j.state, j.files), (&JobState::Done, (3, 3)));
    assert!(fs::read(here("down/big.bin")).unwrap() == big && !here("down/big.bin.part").exists());
    assert_eq!(fs::read(here("down/inner dir/it's \u{633}\u{644}\u{627}\u{645}.txt")).unwrap(), b"salam");
    assert!(here("down/inner dir/empty").is_dir());
    if dated { assert_eq!(fs::metadata(here("down/big.bin")).unwrap().modified().unwrap(), old) }

    // The original is only deleted if it still is what was copied.
    let id = s.copy(true, text("up/inner dir"), at("moved"), None);
    assert_eq!(finished(s, id).state, JobState::Done);
    let gone = |s: &mut FilesSession, n: (usize, u64)| ask(s, Command::RemoveCopied(vec![(at("moved"), true)], n));
    for wrong in [(1, 4), (2, 5), (0, 0)] { assert!(gone(s, wrong).is_err_and(|e| e.contains("were kept"))) }
    assert!(disk.join("moved/empty").is_dir());
    assert_eq!(gone(s, (1, 5)), Ok(Answer::Done));
    assert!(!disk.join("moved").exists());

    // Copies of one folder can be left out when the list is tidied, and be dropped.
    s.clear(&here("up/inner dir"));
    assert_eq!(s.jobs().len(), 1);
    s.forget(local.path());
    assert!(s.jobs().is_empty());

    // An existing file is never replaced without asking.
    fs::write(here("note"), "new").unwrap();
    fs::write(disk.join("note"), "old").unwrap();
    // The server may run as another user.
    let open = |n: &str| fs::set_permissions(disk.join(n), std::os::unix::fs::PermissionsExt::from_mode(0o666)).unwrap();
    open("note");
    let id = s.copy(true, text("note"), at("note"), None);
    assert!(matches!(finished(s, id).state, JobState::Conflict(p) if p.ends_with("/note")));
    assert_eq!(fs::read(disk.join("note")).unwrap(), b"old");
    s.decide(id, Policy::KeepBoth, false);
    wait("keeping both", || job(s, id).state == JobState::Done);
    assert_eq!((fs::read(disk.join("note")).unwrap(), fs::read(disk.join("note (2)")).unwrap()), (b"old".to_vec(), b"new".to_vec()));
    let id = s.copy(true, text("note"), at("note"), Some(Policy::Skip));
    assert_eq!(finished(s, id).skipped, 1);
    let id = s.copy(true, text("note"), at("note"), Some(Policy::Replace));
    assert_eq!((finished(s, id).state, fs::read(disk.join("note")).unwrap()), (JobState::Done, b"new".to_vec()));
    let id = s.copy(false, at("note"), text("note"), None);
    assert!(matches!(finished(s, id).state, JobState::Conflict(_)));
    s.cancel(id);
    wait("cancelling", || job(s, id).state == JobState::Cancelled);

    // Interrupted copies go on where they stopped, in both directions.
    fs::write(here("half.part"), &big[..3_000_000]).unwrap();
    let id = s.copy(false, at("up/big.bin"), text("half"), Some(Policy::Resume));
    assert_eq!((finished(s, id).state, fs::read(here("half")).unwrap() == big), (JobState::Done, true));
    fs::write(disk.join("half"), &big[..3_000_000]).unwrap();
    open("half");
    let id = s.copy(true, text("up/big.bin"), at("half"), Some(Policy::Resume));
    assert_eq!((finished(s, id).state, fs::read(disk.join("half")).unwrap() == big), (JobState::Done, true));

    // Small changes, reading and writing text, searching, deleting.
    assert_eq!(ask(s, Command::MakeFolder(at("made"))), Ok(Answer::Done));
    assert!(ask(s, Command::MakeFolder(at("made"))).is_err());
    assert_eq!(ask(s, Command::Rename(at("note"), at("made/moved note"))), Ok(Answer::Done));
    assert_eq!(ask(s, Command::Write(at("made/moved note"), b"line 1\nline 2\n".to_vec())), Ok(Answer::Done));
    assert!(matches!(ask(s, Command::Read(at("made/moved note"))), Ok(Answer::Content(c, Some(_))) if c == b"line 1\nline 2\n"));
    assert!(ask(s, Command::Read(at("up/big.bin"))).unwrap_err().contains("too large"));
    assert!(ask(s, Command::Read(at("nothing"))).is_err());
    assert_eq!(ask(s, Command::Write(at("made/mine"), b"x".to_vec())), Ok(Answer::Done));
    // Only anonymous accounts are commonly refused this.
    match ask(s, Command::Mode(at("made/mine"), 0o600)) { Ok(_) => {} Err(_) if root == "/w" => return, Err(e) => panic!("{e}") }
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(disk.join("made/mine")).unwrap().permissions()) & 0o777, 0o600);
    let Ok(Answer::Found(found, false)) = ask(s, Command::Find(root.into(), "MOVED".into())) else { panic!() };
    assert_eq!(found.iter().map(|f| f.0.clone()).collect::<Vec<_>>(), [at("made/moved note")]);
    assert_eq!(ask(s, Command::Remove(vec![(at("made"), true), (at("half"), false), (at("up"), true), (at("note (2)"), false)])), Ok(Answer::Done));
    assert_eq!(fs::read_dir(disk).unwrap().count(), 0);
    let id = s.copy(false, at("gone"), text("gone"), None);
    assert!(matches!(finished(s, id).state, JobState::Failed(_)));
}
