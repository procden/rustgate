//! Copies between two SSH servers of our own, which this process only arranges.
//! Needs root, sshd and the helper: `RUSTGATE_HELPER=<path of rustgate-courier>`.
#![cfg(unix)]

mod common;

use std::{path::{Path, PathBuf}, process::{Child, Command, Stdio}, sync::{Arc, Mutex, mpsc::Receiver}, time::{Duration, Instant}};

use rustgate_core::{Connection, Protocol};
use rustgate_proto::{Event, Events, agents::Pass, door::{Door, Reaching, Stage, admit, dismiss}, mcp::{Gate, Guest, Rules, Trust}, direct::{Direct, End, Existing, Folder, Machine, Phase, Plan, Source, Step, Via, View}, ssh::SshSession};

struct Kill(Child);
impl Drop for Kill { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }

struct Server { _run: Kill, home: PathBuf, c: Connection }

fn server(d: &Path, name: &str) -> Server {
    let d = d.join(name);
    let home = d.join("home");
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    for k in ["host", "me"] { assert!(Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-C", k, "-f"]).arg(d.join(k)).status().unwrap().success()) }
    std::fs::copy(d.join("me.pub"), home.join(".ssh/authorized_keys")).unwrap();
    let port = common::free_port();
    // This account greets everyone, which must not confuse anything.
    std::fs::write(home.join("hello"), "echo Welcome\n").unwrap();
    std::fs::write(d.join("conf"), format!("Port {port}\nListenAddress 127.0.0.1\nHostKey {0}/host\nPidFile none\nStrictModes no\nUsePAM no\nPermitRootLogin yes\nAuthorizedKeysFile {0}/home/.ssh/authorized_keys\nSetEnv HOME={0}/home BASH_ENV={0}/home/hello\n", d.display())).unwrap();
    let _ = std::fs::create_dir_all("/run/sshd");
    let run = Kill(Command::new("/usr/sbin/sshd").arg("-D").arg("-f").arg(d.join("conf")).stderr(Stdio::null()).spawn().unwrap());
    common::wait("sshd", || std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
    let mut c = common::connection(Protocol::Ssh, port);
    c.username = "root".into();
    c.ssh.key_path = d.join("me").display().to_string();
    Server { _run: run, home, c }
}

fn open(rt: &tokio::runtime::Runtime, c: &Connection) -> (SshSession, Receiver<Event>) {
    let (events, rx) = Events::new(|| {});
    let s = SshSession::open(rt.handle(), c.clone(), Default::default(), events);
    let trust = common::pin(common::untrusted(&rx));
    drop(s);
    let (events, rx) = Events::new(|| {});
    let s = SshSession::open(rt.handle(), c.clone(), trust, events);
    common::connected(&rx);
    (s, rx)
}

/// Passes connections on, each at `rate` bytes per second towards the server.
fn brake(to: u16, rate: u64) -> u16 {
    use std::{io::{Read as _, Write as _}, net::{Shutdown, TcpListener, TcpStream}};
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || for near in l.incoming() {
        let (mut near, mut far) = (near.unwrap(), TcpStream::connect(("127.0.0.1", to)).unwrap());
        let (mut a, mut b) = (near.try_clone().unwrap(), far.try_clone().unwrap());
        std::thread::spawn(move || { let _ = std::io::copy(&mut b, &mut a); let _ = a.shutdown(Shutdown::Both); });
        std::thread::spawn(move || {
            let mut d = vec![0; 16 * 1024];
            while let Ok(n @ 1..) = near.read(&mut d) {
                if far.write_all(&d[..n]).is_err() { break }
                std::thread::sleep(Duration::from_secs_f64(n as f64 / rate as f64));
            }
            let _ = far.shutdown(Shutdown::Write);
        });
    });
    port
}

type Session = Arc<Mutex<Option<SshSession>>>;
fn end(s: &Session) -> End { let s = s.clone(); End::Server(Arc::new(move || s.lock().unwrap().as_ref().map(SshSession::access))) }

fn until(d: &Direct, what: &str, f: impl Fn(&View) -> bool) -> View {
    let start = Instant::now();
    loop { let v = d.view(); if f(&v) { return v } assert!(start.elapsed() < Duration::from_secs(80), "{what}: {v:?}"); std::thread::sleep(Duration::from_millis(50)) }
}

fn helper() -> Option<Vec<u8>> {
    let Some(p) = std::env::var_os("RUSTGATE_HELPER") else { eprintln!("skipped: RUSTGATE_HELPER is not set"); return None };
    Some(std::fs::read(p).expect("the helper"))
}

fn plan(from: End, to: End, file: &Path, folder: &Path, h: &[u8]) -> Plan {
    let h = h.to_vec();
    Plan { from, to, source: Source::Paths(vec![file.display().to_string()]), folder: Folder::Path(folder.display().to_string()), relay: false, helpers: Arc::new(move |m| (m != Machine::Windows).then(|| h.clone())) }
}

fn mailboxes(s: &Server) -> usize { std::fs::read_dir(s.home.join(".cache/rustgate-copy")).map_or(0, |d| d.filter(|e| e.as_ref().unwrap().path().is_dir()).count()) }
fn keys(s: &Server) -> usize { std::fs::read_to_string(s.home.join(".ssh/authorized_keys")).unwrap().lines().count() }

fn big(p: &Path, n: usize) { std::fs::write(p, (0..n / 4).flat_map(|i| (i as u32).wrapping_mul(2_654_435_761).to_le_bytes()).collect::<Vec<u8>>()).unwrap() }

#[test]
fn from_server_to_server() {
    let Some(h) = helper() else { return };
    let d = tempfile::tempdir().unwrap();
    let rt = common::runtime();
    let (a, mut b) = (server(d.path(), "a"), server(d.path(), "b"));
    // Slow enough to see what happens on the way.
    b.c.port = brake(b.c.port, 12_000_000);
    let ((sa, _ra), (sb, _rb)) = (open(&rt, &a.c), open(&rt, &b.c));
    let (sa, sb): (Session, Session) = (Arc::new(Mutex::new(Some(sa))), Arc::new(Mutex::new(Some(sb))));
    let file = a.home.join("it's a file.bin");
    big(&file, 60_000_000);
    let to = b.home.join("in $here");
    std::fs::create_dir(&to).unwrap();
    std::fs::write(to.join("it's a file.bin"), "old").unwrap();
    let c = Direct::start(rt.handle(), plan(end(&sa), end(&sb), &file, &to, &h), || {});
    let v = until(&c, "question", |v| v.step.over() || matches!(v.status.phase, Phase::Conflict(_)));
    assert_eq!((&v.step, v.status.phase), (&Step::Copy, Phase::Conflict(to.join("it's a file.bin").display().to_string())));
    c.answer(Existing::Replace);
    // The sessions from here are closed on the way. Nobody notices there.
    until(&c, "start", |v| v.status.done > 0 || v.step.over());
    (*sa.lock().unwrap(), *sb.lock().unwrap()) = (None, None);
    let start = Instant::now();
    while std::fs::read(to.join("it's a file.bin")).unwrap() != std::fs::read(&file).unwrap() { assert!(start.elapsed() < Duration::from_secs(60), "{:?}", c.view()); std::thread::sleep(Duration::from_millis(200)) }
    assert!(until(&c, "unseen", |v| v.unseen).step == Step::Copy);
    // Back again, the end is noticed and everything is cleared away.
    let ((na, _ra), (nb, _rb)) = (open(&rt, &a.c), open(&rt, &b.c));
    (*sa.lock().unwrap(), *sb.lock().unwrap()) = (Some(na), Some(nb));
    let v = until(&c, "end", |v| v.step.over());
    assert_eq!((v.step, v.status.via, v.status.files, v.status.name.as_str()), (Step::Done, Via::Ssh, (1, 1), "it's a file.bin"));
    assert_eq!([mailboxes(&a), mailboxes(&b), keys(&a), keys(&b)], [0, 0, 1, 1]);

    // A second one finds the helper in place, and is stopped.
    big(&file, 1_000_000);
    let c = Direct::start(rt.handle(), plan(end(&sa), end(&sb), &file, &to, &h), || {});
    until(&c, "question", |v| v.step.over() || matches!(v.status.phase, Phase::Conflict(_)));
    c.stop();
    assert_eq!(until(&c, "stop", |v| v.step.over()).step, Step::Stopped);
    assert_eq!([mailboxes(&a), mailboxes(&b), keys(&a), keys(&b)], [0, 0, 1, 1]);
    assert_eq!((std::fs::read_dir(&to).unwrap().count(), to.join("it's a file.bin").metadata().unwrap().len()), (1, 60_000_000));

    // A file that is not there fails for good, which going through this computer could not change.
    let c = Direct::start(rt.handle(), plan(end(&sa), end(&sb), &a.home.join("no such file"), &to, &h), || {});
    assert!(matches!(until(&c, "failure", |v| v.step.over()).step, Step::Failed(w) if w.contains("no such file cannot be read")));
}

#[test]
fn other_ways() {
    let Some(h) = helper() else { return };
    let d = tempfile::tempdir().unwrap();
    let rt = common::runtime();
    // Neither lets a key in from the other, so they meet in the middle.
    let (a, b) = (server(d.path(), "a"), server(d.path(), "b"));
    let ((sa, _ra), (sb, _rb)) = (open(&rt, &a.c), open(&rt, &b.c));
    let (sa, sb): (Session, Session) = (Arc::new(Mutex::new(Some(sa))), Arc::new(Mutex::new(Some(sb))));
    for s in [&a, &b] { let k = s.home.join(".ssh/authorized_keys"); let own = std::fs::read_to_string(&k).unwrap(); std::fs::remove_file(&k).unwrap(); std::fs::create_dir(&k).unwrap(); std::fs::write(s.home.join("own"), own).unwrap() }
    let file = a.home.join("f.bin");
    big(&file, 20_000_000);
    let to = b.home.join("in");
    let c = Direct::start(rt.handle(), plan(end(&sa), end(&sb), &file, &to, &h), || {});
    let v = until(&c, "end", |v| v.step.over());
    assert_eq!((v.step, v.status.via), (Step::Done, Via::Direct));
    assert!(std::fs::read(to.join("f.bin")).unwrap() == std::fs::read(&file).unwrap());

    // Without a helper for it, nothing happens there and the reason is told.
    let mut p = plan(end(&sa), end(&sb), &file, &to, &h);
    p.helpers = Arc::new(|_| None);
    let c = Direct::start(rt.handle(), p, || {});
    assert!(matches!(until(&c, "unfit", |v| v.step.over()).step, Step::Unfit(w) if w.contains("no helper")));
    // One that does not run there is noticed as well.
    let mut p = plan(end(&sa), end(&sb), &file, &to, &h);
    p.helpers = Arc::new(|_| Some(b"#!/bin/sh\nexit 1\n".to_vec()));
    let c = Direct::start(rt.handle(), p, || {});
    assert!(matches!(until(&c, "unfit", |v| v.step.over()).step, Step::Unfit(_)));
    assert_eq!([mailboxes(&a), mailboxes(&b)], [0, 0]);
}

/// An agent on the server reads a file of this computer, until the user ends that.
#[test]
fn agents_reach_this_computer_through_the_connection() {
    use std::io::Write as _;
    let Some(h) = helper() else { return };
    let (rt, d) = (common::runtime(), tempfile::tempdir().unwrap());
    let a = server(d.path(), "a");
    let mine = d.path().join("mine");
    std::fs::create_dir(&mine).unwrap();
    std::fs::write(mine.join("a.txt"), "from my computer").unwrap();
    // Stands for the program that keeps the list of tools.
    let claude = a.home.join(".local/bin/claude");
    std::fs::create_dir_all(claude.parent().unwrap()).unwrap();
    std::fs::write(&claude, "#!/bin/sh\necho \"$*\" >> \"$HOME/told\"\n").unwrap();
    std::fs::set_permissions(&claude, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let (s, _rx) = open(&rt, &a.c);
    let s = Arc::new(s);
    let gate = Gate::new(Rules { folders: vec![mine.clone()], trust: Trust::Read, ..Rules::default() }, vec![], || {});
    // As if version 0.7.14 had been here.
    let place = a.home.join(".local/share/rustgate/mcp");
    let _ = std::fs::create_dir_all(&place);
    std::fs::write(a.home.join(".claude.json"), "rustgate/mcp/rustgate-mcp").unwrap();
    let weak = Arc::downgrade(&s);
    let access: Reaching = Arc::new(move || weak.upgrade().map(|s| s.access()));
    let bring = move |m| (m != Machine::Windows).then(|| h.clone());
    let begin = |name: &str| { let d = Door::open(rt.handle(), access.clone(), bring.clone(), gate.clone(), name.into(), || {}); common::wait("the door", || d.stage() != Stage::Opening); assert_eq!(d.stage(), Stage::Open(place.display().to_string())); d };
    let sockets = || std::fs::read_dir(&place).unwrap().flatten().filter(|f| f.path().extension().is_some_and(|e| e == "sock")).count();
    let door = begin("abc1");
    assert_eq!(sockets(), 1);
    assert_eq!(std::fs::read_to_string(a.home.join("told")).unwrap(), "mcp remove --scope user rustgate\n");
    let guest = Guest { id: "g1".into(), key: "k1".into(), name: "Shop".into(), conversation: String::new() };
    gate.admit(guest.clone());
    let pass = rt.block_on(admit(access(), &place.display().to_string(), "abc1", &guest)).unwrap();
    assert_eq!(pass, Pass { dir: place.display().to_string(), id: "g1".into() });
    use std::os::unix::fs::PermissionsExt as _;
    for f in [place.clone(), place.join("abc1.way"), place.join("g1.key")] { assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o077, 0, "{}", f.display()) }
    let agent = |id: &str| Kill(Command::new(place.join("rustgate-mcp")).args(["mcp", id]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap());
    let ask = |p: &mut Kill, t: &str| {
        writeln!(p.0.stdin.as_mut().unwrap(), "{t}").unwrap();
        // Unbuffered, as each answer is read by itself.
        let (mut l, mut b) = (vec![], [0]);
        loop { let o = p.0.stdout.as_mut().unwrap(); if std::io::Read::read(o, &mut b).unwrap() == 0 { break } if b[0] != b'\n' { l.push(b[0]); continue } let t = String::from_utf8(std::mem::take(&mut l)).unwrap(); if t.contains("\"id\"") { return t } }
        String::new()
    };
    let read = |f: &Path| format!(r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"read_file","arguments":{{"path":"{}"}}}}}}"#, f.display());
    let tools = r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#;
    let mut p = agent("g1");
    assert!(ask(&mut p, r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#).contains("rustgate"));
    assert!(ask(&mut p, tools).contains("read_file"));
    assert!(ask(&mut p, &read(&mine.join("a.txt"))).contains("from my computer"));
    assert!(ask(&mut p, &read(Path::new("/etc/hostname"))).contains("outside the folders"));
    assert_eq!((gate.deeds().1, gate.deeds().0[0].who.as_str()), (2, "Shop"));
    assert!(gate.here()[0].1.contains(&p.0.id()));
    // Another session finds nothing, and does not get in with a key of its own making.
    std::fs::write(place.join("g2.key"), "abc1\nk2\n").unwrap();
    let mut other = agent("g2");
    assert!(ask(&mut other, tools).contains("\"tools\":[]"));
    assert!(ask(&mut other, &read(&mine.join("a.txt"))).contains("not connected"));
    // The way is closed and opened again, while the agent goes on.
    drop(door);
    common::wait("cleared away", || sockets() == 0);
    let door = begin("abc1");
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !ask(&mut p, &read(&mine.join("a.txt"))).contains("from my computer") { assert!(std::time::Instant::now() < end); std::thread::sleep(std::time::Duration::from_millis(300)) }
    gate.close();
    assert!(!ask(&mut p, &read(&mine.join("a.txt"))).contains("from my computer"));
    drop(door);
    rt.block_on(dismiss(access(), &["g1".into()]));
    common::wait("cleared away", || sockets() == 0 && !place.join("g1.key").exists());
}
