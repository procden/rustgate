//! The finished program, twice on this computer, as RustGate starts it on two servers.
#![cfg(feature = "engine")]

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::{path::{Path, PathBuf}, process::{Child, Command}, time::{Duration, Instant}};

use rustgate_courier::{Existing, Folder, Job, Link, Phase, Role, Source, Status, Try, VERSION, Via, file, read, run::now, write};

const BIN: &str = env!("CARGO_BIN_EXE_rustgate-courier");

struct End(Child);
impl Drop for End { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }

fn mailbox(d: &Path, name: &str, role: Role) -> PathBuf {
    let m = d.join(name);
    std::fs::create_dir(&m).unwrap();
    write(&m, file::JOB, &Job { version: VERSION, id: "t1".into(), token: "f".repeat(32), role, until: now() + 600 }).unwrap();
    m
}

fn send(p: &[&Path]) -> Role { Role::Send(Source::Paths(p.iter().map(|p| p.display().to_string()).collect())) }
fn receive(p: &Path) -> Role { Role::Receive { folder: Folder::Path(p.display().to_string()), existing: None } }
fn run(m: &Path) -> End { End(Command::new(BIN).arg("run").arg(m).spawn().unwrap()) }
fn go(m: &Path, number: u32, link: Link) { write(m, file::LINK, &Try { number, link }).unwrap() }

fn until(m: &Path, what: &str, f: impl Fn(&Status) -> bool) -> Status {
    let start = Instant::now();
    loop {
        let s: Option<Status> = read(m, file::STATUS);
        if let Some(s) = s.clone().filter(&f) { return s }
        assert!(start.elapsed() < Duration::from_secs(40), "{what}: {s:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn data(d: &Path, n: usize) -> PathBuf {
    let f = d.join("big.bin");
    std::fs::write(&f, (0..n / 4).flat_map(|i| (i as u32).wrapping_mul(2_654_435_761).to_le_bytes()).collect::<Vec<u8>>()).unwrap();
    f
}

#[test]
fn straight_after_a_failed_way_and_with_a_question() {
    let d = tempfile::tempdir().unwrap();
    let from = data(d.path(), 30_000_000);
    let to = d.path().join("to");
    std::fs::create_dir(&to).unwrap();
    std::fs::write(to.join("big.bin"), "old").unwrap();
    let (a, b) = (mailbox(d.path(), "a", send(&[&from])), mailbox(d.path(), "b", receive(&to)));
    let (_a, _b) = (run(&a), run(&b));
    assert_eq!(until(&a, "start", |s| s.phase == Phase::Ready && !s.name.is_empty()).name, "big.bin");
    // Nothing listens there, so it asks for another way.
    for f in [file::KEY, file::HOSTS] { std::fs::write(a.join(f), "").unwrap() }
    go(&a, 1, Link::Ssh { host: "127.0.0.1".into(), port: 1, user: "x".into() });
    until(&a, "no way", |s| matches!(&s.phase, Phase::Unreachable(w) if !w.is_empty()));
    go(&b, 1, Link::Listen { relay: false });
    let address = until(&b, "address", |s| s.address.is_some()).address.unwrap();
    go(&a, 2, Link::Dial { address, relay: false });
    let s = until(&b, "question", |s| matches!(s.phase, Phase::Conflict(_)));
    assert_eq!(s.phase, Phase::Conflict(to.join("big.bin").display().to_string()));
    write(&b, file::ANSWER, &Existing::KeepBoth).unwrap();
    let s = until(&b, "end", |s| s.phase.over());
    assert_eq!((s.phase, s.via, s.files, s.folder), (Phase::Done, Via::Direct, (1, 1), to.display().to_string()));
    assert_eq!(until(&a, "end", |s| s.phase.over()).phase, Phase::Done);
    assert!(std::fs::read(to.join("big (2).bin")).unwrap() == std::fs::read(&from).unwrap());
    assert!(!a.join(file::KEY).exists() && !a.join(file::LINK).exists());
}

#[test]
fn stops_and_leaves_nothing_half_done() {
    let d = tempfile::tempdir().unwrap();
    let from = data(d.path(), 200_000_000);
    let to = d.path().join("to");
    let (a, b) = (mailbox(d.path(), "a", send(&[&from])), mailbox(d.path(), "b", receive(&to)));
    let (_a, _b) = (run(&a), run(&b));
    go(&b, 1, Link::Listen { relay: false });
    let address = until(&b, "address", |s| s.address.is_some()).address.unwrap();
    go(&a, 1, Link::Dial { address, relay: false });
    until(&b, "some", |s| s.done > 1_000_000);
    for m in [&a, &b] { std::fs::write(m.join(file::STOP), "").unwrap() }
    for m in [&a, &b] { assert_eq!(until(m, "stop", |s| s.phase.over()).phase, Phase::Stopped) }
    assert_eq!(std::fs::read_dir(&to).unwrap().count(), 0);
}

#[cfg(unix)]
/// An SSH server of its own, whose home folder is in `d`.
fn server(d: &Path) -> Option<(End, u16, String)> {
    let sshd = Path::new("/usr/sbin/sshd");
    if !sshd.exists() || Command::new("id").arg("-u").output().ok()?.stdout != b"0\n" { eprintln!("needs sshd and root"); return None }
    let home = d.join("home");
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::set_permissions(home.join(".ssh"), std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(home.join(".ssh/authorized_keys"), "# mine\n").unwrap();
    assert!(Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-f"]).arg(d.join("host")).status().unwrap().success());
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    std::fs::write(d.join("conf"), format!("Port {port}\nListenAddress 127.0.0.1\nHostKey {0}/host\nPidFile none\nStrictModes no\nUsePAM no\nPermitRootLogin yes\nAuthorizedKeysFile {0}/home/.ssh/authorized_keys\nSetEnv HOME={0}/home\n", d.display())).unwrap();
    let _ = std::fs::create_dir_all("/run/sshd");
    let c = End(Command::new(sshd).arg("-D").arg("-f").arg(d.join("conf")).stderr(std::process::Stdio::null()).spawn().unwrap());
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() { std::thread::sleep(Duration::from_millis(30)) }
    Some((c, port, std::fs::read_to_string(d.join("host.pub")).unwrap()))
}

#[cfg(unix)]
/// Signs in with a key for this copy only, in both directions, with a break on the way.
#[test]
fn signs_in_with_a_key_that_can_do_nothing_else() {
    for active_sends in [true, false] {
        let d = tempfile::tempdir().unwrap();
        let Some((_server, port, host_key)) = server(d.path()) else { return };
        let from = data(d.path(), 120_000_000);
        let to = d.path().join("to dir");
        let (give, take) = (send(&[&from]), receive(&to));
        let (near, far) = if active_sends { (give, take) } else { (take, give) };
        let (near, far) = (mailbox(d.path(), "near", near), mailbox(d.path(), "far", far));
        assert!(Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-C", "", "-f"]).arg(near.join(file::KEY)).status().unwrap().success());
        std::fs::rename(near.join("key.pub"), far.join(file::ALLOW)).unwrap();
        let words: Vec<_> = host_key.split(' ').take(2).collect();
        std::fs::write(near.join(file::HOSTS), format!("rustgate-peer {}\n", words.join(" "))).unwrap();
        let keys = d.path().join("home/.ssh/authorized_keys");
        assert!(Command::new(BIN).arg("allow").arg(&far).env("HOME", d.path().join("home")).status().unwrap().success());
        assert!(std::fs::read_to_string(&keys).unwrap().starts_with("# mine\nrestrict,expiry-time=\""));
        // Whatever else is asked for, the key only ever starts this copy.
        let mut other = End(Command::new("ssh").args(["-F", "none", "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null", "-o", "LogLevel=ERROR", "-o", "IdentitiesOnly=yes", "-i"]).arg(near.join(file::KEY)).args(["-p", &port.to_string(), "root@127.0.0.1", "touch"]).arg(d.path().join("touched")).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).spawn().unwrap());
        assert!(!other.0.wait().unwrap().success() || !d.path().join("touched").exists());
        assert!(!d.path().join("touched").exists());
        let _near = run(&near);
        go(&near, 1, Link::Ssh { host: "127.0.0.1".into(), port, user: "root".into() });
        let taker = if active_sends { &far } else { &near };
        until(taker, "some", |s| s.done > 5_000_000 && s.phase == Phase::Copying);
        // The connection breaks: the program at the other end is gone.
        let turn = std::fs::read_to_string(far.join("turn")).unwrap();
        assert!(Command::new("kill").arg(turn.split(' ').next().unwrap()).status().unwrap().success());
        let s = until(taker, "end", |s| s.phase.over());
        assert_eq!((s.phase, s.via, s.files), (Phase::Done, Via::Ssh, (1, 1)));
        assert_eq!(until(&near, "end", |s| s.phase.over()).phase, Phase::Done);
        // Nothing secret is left by the time the end is told.
        assert!(!near.join(file::KEY).exists());
        assert_eq!(until(&far, "end", |s| s.phase.over()).phase, Phase::Done);
        assert!(Command::new("cmp").arg(&from).arg(to.join("big.bin")).status().unwrap().success());
        // The way in is closed again.
        let start = Instant::now();
        while std::fs::read_to_string(&keys).unwrap() != "# mine\n" { assert!(start.elapsed() < Duration::from_secs(5)); std::thread::sleep(Duration::from_millis(50)) }
    }
}
