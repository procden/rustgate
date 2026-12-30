#![cfg(unix)] // The server is that of Linux.
mod common;
use std::{fs, io::{Read as _, Write as _}, os::unix::fs::PermissionsExt as _, process::{Child, Command, Stdio}, sync::{Arc, Mutex, atomic::Ordering::Relaxed}};

use common::*;
use russh::{Channel, ChannelId, keys::{Algorithm, PrivateKey, ssh_key::LineEnding}, server::{self, Auth, Msg, Response, Session}};
use rustgate_core::{Connection, Protocol, Secret, model::{Forward, ForwardKind}, trust::TrustStore};
use rustgate_proto::{Event, Events, files::{Answer, Command as Command_, JobState}, ssh::SshSession, terminal::Size};

const SIZE: Size = Size { cols: 80, rows: 24 };

fn key() -> PrivateKey {
    PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap()
}

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Sshd { c: Connection, host: PrivateKey, dir: tempfile::TempDir, _kill: Kill }

/// The real OpenSSH server, on loopback with throwaway keys. `None` if it is not installed.
fn sshd() -> Option<Sshd> {
    if !std::path::Path::new("/usr/sbin/sshd").exists() {
        eprintln!("skipped: no sshd");
        return None;
    }
    let d = tempfile::tempdir().unwrap();
    let file = |n: &str| d.path().join(n);
    let write = |n: &str, s: &str| {
        fs::write(file(n), s).unwrap();
        fs::set_permissions(file(n), fs::Permissions::from_mode(0o600)).unwrap();
    };
    let (host, user) = (key(), key());
    write("host", &host.to_openssh(LineEnding::LF).unwrap());
    write("user", &user.encrypt(&mut rand::rng(), "phrase").unwrap().to_openssh(LineEnding::LF).unwrap());
    write("auth", &user.public_key().to_openssh().unwrap());
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    write("conf", &format!(
        "ListenAddress 127.0.0.1\nPort {port}\nHostKey {}\nAuthorizedKeysFile {}\nPidFile none\nStrictModes no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nUsePAM no\nPermitRootLogin prohibit-password\nSubsystem sftp internal-sftp\n",
        file("host").display(), file("auth").display()));
    let kill = Kill(Command::new("/usr/sbin/sshd").args(["-D", "-f"]).arg(file("conf")).stderr(Stdio::null()).spawn().unwrap());
    wait("sshd", || std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());

    let mut c = connection(Protocol::Ssh, port);
    c.username = String::from_utf8(Command::new("id").arg("-un").output().unwrap().stdout).unwrap().trim().into();
    c.password = Secret::default();
    c.ssh.key_path = file("user").display().to_string();
    c.ssh.key_passphrase = Secret::new("phrase");
    Some(Sshd { c, host, dir: d, _kill: kill })
}

fn trusted(c: &Connection, host: &PrivateKey) -> TrustStore {
    let mut t = TrustStore::default();
    t.pin(TrustStore::key("ssh", &c.host, c.port), host.public_key().fingerprint(Default::default()).to_string());
    t
}

#[test]
fn openssh_trust_key_login_shell_and_resize() {
    let Some(Sshd { c, host, .. }) = &sshd() else { return };
    let rt = runtime();
    let (events, rx) = Events::new(|| {});
    let _s = SshSession::open(rt.handle(), c.clone(), Default::default(), events);
    let identity = untrusted(&rx);
    assert_eq!(identity.fingerprint, host.public_key().fingerprint(Default::default()).to_string());

    let (events, rx) = Events::new(|| {});
    let mut c = c.clone();
    c.ssh.command = "echo first-$((1+1))".into();
    let session = SshSession::open(rt.handle(), c, pin(identity), events);
    let s = session.shell(SIZE);
    connected(&rx);
    wait("the first command", || s.terminal.lock().unwrap().screen_text().contains("first-2"));
    s.resize(Size { cols: 100, rows: 30 });
    s.send("stty size; echo mark-$((40+2))\n");
    let text = || s.terminal.lock().unwrap().screen_text();
    wait("shell output", || text().contains("mark-42"));
    assert!(text().contains("30 100"), "{}", text());
    // A second terminal shares the connection, and the session outlives the first.
    let two = session.shell(SIZE);
    two.send("echo two-$((40+2))\n");
    wait("second shell", || two.terminal.lock().unwrap().screen_text().contains("two-42"));
    s.send("exit\n");
    wait("the first to end", || s.is_closed());
    two.send("exit\n");
    assert!(matches!(next(&rx), Event::Closed(None)));
}

#[test]
fn sftp_beside_a_terminal() {
    let Some(d) = &sshd() else { return };
    let rt = runtime();
    let (events, rx) = Events::new(|| {});
    let session = SshSession::open(rt.handle(), d.c.clone(), trusted(&d.c, &d.host), events);
    let shell = session.shell(SIZE);
    let mut files = session.files(OPTIONS);
    connected(&rx);
    let remote = d.dir.path().join("remote");
    fs::create_dir(&remote).unwrap();
    exercise(&mut files, remote.to_str().unwrap(), &remote);
    // Links are followed when copying files, and never when deleting.
    fs::create_dir(remote.join("keep")).unwrap();
    fs::write(remote.join("keep/x"), "x").unwrap();
    fs::create_dir(remote.join("links")).unwrap();
    std::os::unix::fs::symlink("../keep", remote.join("links/dir")).unwrap();
    std::os::unix::fs::symlink("../keep/x", remote.join("links/file")).unwrap();
    let at = |n: &str| remote.join(n).display().to_string();
    let local = tempfile::tempdir().unwrap();
    let id = files.copy(false, at("links"), local.path().join("links").display().to_string(), None);
    let job = finished(&files, id);
    assert_eq!((job.state, job.skipped, job.files), (JobState::Done, 1, (1, 1)));
    assert_eq!(fs::read(local.path().join("links/file")).unwrap(), b"x");
    assert_eq!(ask(&mut files, Command_::Remove(vec![(at("links"), true)])).unwrap(), Answer::Done);
    assert!(remote.join("keep/x").exists() && !remote.join("links").exists());
    // The files keep the session open after the terminal has ended.
    shell.send("exit\n");
    wait("the terminal to end", || shell.is_closed());
    assert!(matches!(ask(&mut files, Command_::List(at("keep"))), Ok(Answer::Entries(e)) if e.len() == 1));
}

#[test]
fn large_files_use_several_connections_and_survive_a_break() {
    let Some(d) = &sshd() else { return };
    let rt = runtime();
    let big: Vec<u8> = (0..24_000_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let from = d.dir.path().join("big");
    fs::write(&from, &big).unwrap();
    let from = from.display().to_string();
    let local = tempfile::tempdir().unwrap();
    let to = |n: &str| local.path().join(n).display().to_string();
    let (port, count, bytes, cut) = slow(d.c.port, 4_000_000);
    let mut c = d.c.clone();
    c.port = port;
    let open = |connections| {
        let (events, rx) = Events::new(|| {});
        let session = SshSession::open(rt.handle(), c.clone(), trusted(&c, &d.host), events);
        let files = session.files(rustgate_proto::files::Options { connections, ..OPTIONS });
        connected(&rx);
        (session, files, rx)
    };
    let time = |connections, name| {
        let (_s, mut files, _rx) = open(connections);
        let start = std::time::Instant::now();
        let id = files.copy(false, from.clone(), to(name), None);
        assert_eq!(finished(&files, id).state, JobState::Done);
        assert!(fs::read(to(name)).unwrap() == big);
        start.elapsed().as_secs_f64()
    };
    let (one, before) = (time(1, "one"), count.load(Relaxed));
    let four = time(4, "four");
    println!("one connection {one:.1} s, four {four:.1} s");
    assert_eq!((before, count.load(Relaxed)), (1, 5));
    assert!(four < one * 0.6, "{one} {four}");

    // Everything breaks in the middle. A new session goes on with what is there.
    let (s, mut files, rx) = open(4);
    let id = files.copy(false, from.clone(), to("cut"), None);
    wait("half of it", || job(&files, id).done > 12_000_000);
    cut.store(true, Relaxed);
    assert!(matches!(next(&rx), Event::Closed(Some(_))));
    let left = files.unfinished();
    assert_eq!((left.len(), left[0].to.clone(), left[0].upload), (1, to("cut"), false));
    drop((files, s));
    cut.store(false, Relaxed);
    let before = bytes.load(Relaxed);
    let (_s, mut files, _rx) = open(4);
    let id = files.copy(false, from.clone(), to("cut"), None);
    assert_eq!(finished(&files, id).state, JobState::Done);
    assert!(fs::read(to("cut")).unwrap() == big);
    let again = bytes.load(Relaxed) - before;
    assert!(again < 13_000_000, "{again}");
    assert_eq!(fs::read_dir(local.path()).unwrap().count(), 3);

    // Paused, and gone on with in the same session.
    let id = files.copy(false, from.clone(), to("pause"), None);
    wait("some of it", || job(&files, id).done > 4_000_000);
    files.pause(id);
    std::thread::sleep(std::time::Duration::from_millis(300));
    let j = job(&files, id);
    assert!(matches!(j.state, JobState::Paused(_)) && j.done < 20_000_000, "{j:?}");
    files.retry(id);
    assert_eq!(finished(&files, id).state, JobState::Done);
    assert!(fs::read(to("pause")).unwrap() == big);
}

#[test]
fn tunnels_and_going_through_another_server() {
    let Some(d) = &sshd() else { return };
    let rt = runtime();
    // The target greets everyone who connects, then echoes one line.
    let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let to = target.local_addr().unwrap().port();
    std::thread::spawn(move || for s in target.incoming() {
        let mut s = s.unwrap();
        std::thread::spawn(move || { let mut b = [0; 64]; let n = s.read(&mut b).unwrap(); s.write_all(&[b"hi ", &b[..n]].concat()).unwrap() });
    });
    let free = || std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let (local, remote, socks, taken) = (free(), free(), free(), std::net::TcpListener::bind("127.0.0.1:0").unwrap());
    let f = |kind, listen| Forward { kind, listen, host: "127.0.0.1".into(), port: to };
    let mut c = d.c.clone();
    c.ssh.forwards = vec![f(ForwardKind::Local, local), f(ForwardKind::Remote, remote), f(ForwardKind::Socks, socks), f(ForwardKind::Local, taken.local_addr().unwrap().port())];
    let (events, rx) = Events::new(|| {});
    let session = SshSession::open(rt.handle(), c.clone(), trusted(&c, &d.host), events);
    connected(&rx);
    assert!(matches!(next(&rx), Event::Notice(m) if m.contains("cannot be used")));
    let talk = |port, hello: &[u8]| {
        let mut s = None;
        wait("the tunnel", || { s = std::net::TcpStream::connect(("127.0.0.1", port)).ok(); s.is_some() });
        let mut s = s.unwrap();
        for part in hello.split(|b| *b == b'|').filter(|p| !p.is_empty()) { s.write_all(part).unwrap(); let mut b = [0; 10]; let n = if part.len() == 3 { 2 } else { 10 }; s.read_exact(&mut b[..n]).unwrap(); assert_eq!(b[1], 0, "SOCKS refused") }
        s.write_all(b"there").unwrap();
        let mut b = String::new();
        s.read_to_string(&mut b).unwrap();
        b
    };
    assert_eq!([talk(local, b""), talk(remote, b"")], ["hi there"; 2]);
    let request = [&[5, 1, 0, b'|', 5, 1, 0, 3, 9][..], b"127.0.0.1", &to.to_be_bytes()].concat();
    if !to.to_be_bytes().contains(&b'|') { assert_eq!(talk(socks, &request), "hi there") }
    wait("all to close", || session.tunnels.lock().unwrap()[..3].iter().all(|t| t.state == Ok(0)));
    assert!(session.tunnels.lock().unwrap()[3].state.is_err());

    // The same server again, reached through itself: both are checked against the pinned key.
    let mut inner = d.c.clone();
    inner.route = Some(Box::new(d.c.clone()));
    let (events, rx) = Events::new(|| {});
    let _s = SshSession::open(rt.handle(), inner.clone(), TrustStore::default(), events);
    assert!(untrusted(&rx).key.starts_with("ssh://"));
    let (events, rx) = Events::new(|| {});
    let s = SshSession::open(rt.handle(), inner, trusted(&d.c, &d.host), events);
    let shell = s.shell(SIZE);
    connected(&rx);
    shell.send("echo via-$((1+2))\n");
    wait("the inner shell", || shell.terminal.lock().unwrap().screen_text().contains("via-3"));
}

#[derive(Clone, Default)]
struct Server { log: Arc<Mutex<Vec<String>>> }

impl server::Handler for Server {
    type Error = russh::Error;
    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.log.lock().unwrap().push(format!("{user}/{password}"));
        Ok(Auth::reject())
    }
    async fn auth_keyboard_interactive<'a>(&'a mut self, _: &str, _: &str, response: Option<Response<'a>>) -> Result<Auth, Self::Error> {
        let answer = response.and_then(|mut r| r.next());
        Ok(match answer.as_deref() {
            None => Auth::Partial { name: "".into(), instructions: "".into(), prompts: vec![("Password: ".into(), false)].into() },
            Some(b"s3cret-pass") => Auth::Partial { name: "2FA".into(), instructions: "".into(), prompts: vec![("Code: ".into(), true)].into() },
            Some(b"123456") => Auth::Accept,
            Some(_) => Auth::reject(),
        })
    }
    async fn channel_open_session(&mut self, _: Channel<Msg>, reply: server::ChannelOpenHandle, _: &mut Session) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }
    async fn pty_request(&mut self, c: ChannelId, _: &str, _: u32, _: u32, _: u32, _: u32, _: &[(russh::Pty, u32)], s: &mut Session) -> Result<(), Self::Error> {
        s.channel_success(c)
    }
    async fn shell_request(&mut self, c: ChannelId, s: &mut Session) -> Result<(), Self::Error> {
        s.channel_success(c)
    }
}

#[test]
fn no_password_before_trust_then_one_time_code() {
    let rt = runtime();
    let server = Server::default();
    let mut config = server::Config::default();
    config.keys.push(key());
    config.auth_rejection_time = std::time::Duration::ZERO;
    let config = Arc::new(config);
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let port = listener.local_addr().unwrap().port();
    let handler = server.clone();
    rt.spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let (config, handler) = (config.clone(), handler.clone());
            tokio::spawn(async move { if let Ok(s) = server::run_stream(config, tcp, handler).await { let _ = s.await; } });
        }
    });
    let c = connection(Protocol::Ssh, port);

    let mut wrong = rustgate_core::trust::TrustStore::default();
    wrong.pin(format!("ssh://127.0.0.1:{port}"), "SHA256:something-else".into());
    for (trust, previous) in [(Default::default(), None), (wrong, Some("SHA256:something-else"))] {
        let (events, rx) = Events::new(|| {});
        let _s = SshSession::open(rt.handle(), c.clone(), trust, events);
        assert_eq!(untrusted(&rx).previous.as_deref(), previous);
    }
    assert!(server.log.lock().unwrap().is_empty(), "password sent to an untrusted server");

    let (events, rx) = Events::new(|| {});
    let _s = SshSession::open(rt.handle(), c.clone(), Default::default(), events);
    let trust = pin(untrusted(&rx));
    let (events, rx) = Events::new(|| {});
    let _s = SshSession::open(rt.handle(), c, trust, events);
    match next(&rx) {
        Event::Prompt(p) => {
            assert_eq!((p.title.as_str(), &p.fields[..]), ("2FA", &[("Code: ".to_owned(), true)][..]));
            p.reply.send(vec!["123456".into()]).unwrap();
        }
        e => panic!("{e:?}"),
    }
    connected(&rx);
    assert_eq!(*server.log.lock().unwrap(), ["tester/s3cret-pass"]);
}
