//! FTP against a small server that keeps real files, and optionally against any other server.
#![cfg(unix)] // The small server answers with permissions as Linux has them.

mod common;
use std::{io::{BufRead as _, BufReader, Read, Write}, net::{TcpListener, TcpStream}, path::{Path, PathBuf}, sync::{Arc, Mutex}};

use common::*;
use rustgate_core::{Protocol, model::FtpSecurity, trust::TrustStore};
use rustgate_proto::{Event, Events, files::{FilesSession, JobState}};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

trait Duplex: Read + Write + Send {}
impl<T: Read + Write + Send> Duplex for T {}

#[derive(Clone)]
struct Stand { root: PathBuf, tls: Option<Arc<ServerConfig>>, log: Arc<Mutex<Vec<String>>>, mlsd: bool }

impl Stand {
    fn start(self) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || for s in l.incoming() { let me = self.clone(); std::thread::spawn(move || { let _ = me.serve(s.unwrap()); }); });
        port
    }

    fn list(&self, dir: &Path) -> std::io::Result<Vec<u8>> {
        use std::os::unix::fs::MetadataExt as _;
        let mut out = String::new();
        for e in std::fs::read_dir(dir)? {
            let (e, name) = { let e = e?; (e.metadata()?, e.file_name().into_string().unwrap()) };
            out += &if self.mlsd {
                format!("type={};size={};modify={};UNIX.mode={:04o}; {name}\r\n", if e.is_dir() { "dir" } else { "file" }, e.len(), rustgate_proto::files::list::stamp(e.mtime()), e.mode() & 0o7777)
            } else {
                format!("{}rw-r--r--   1 amy      staff    {:>8} Jan 12  2024 {name}\r\n", if e.is_dir() { 'd' } else { '-' }, e.len())
            };
        }
        Ok(out.into_bytes())
    }

    fn serve(&self, s: TcpStream) -> std::io::Result<()> {
        let wrap = |s: TcpStream| -> Box<dyn Duplex> { match &self.tls { Some(c) => Box::new(StreamOwned::new(ServerConnection::new(c.clone()).unwrap(), s)), None => Box::new(s) } };
        let raw = s.try_clone()?;
        let mut s: BufReader<Box<dyn Duplex>> = BufReader::new(Box::new(s));
        let (mut cwd, mut data, mut rest, mut from): (String, Option<TcpListener>, u64, PathBuf) = ("/".into(), None, 0, PathBuf::new());
        s.get_mut().write_all(b"220-Hello\r\n 220 is not the end\r\n220 ready\r\n")?;
        loop {
            let mut line = String::new();
            if s.read_line(&mut line)? == 0 { return Ok(()) }
            let line = line.trim_end_matches(['\r', '\n']);
            self.log.lock().unwrap().push(line.into());
            let (verb, arg) = line.split_once(' ').unwrap_or((line, ""));
            let disk = |a: &str| self.root.join(if a.starts_with('/') { a.to_owned() } else { format!("{cwd}/{a}") }.trim_start_matches('/'));
            let ok = |r: std::io::Result<()>| match r { Ok(()) => "250 done".to_owned(), Err(e) => format!("550 {e}") };
            let reply = match verb {
                "AUTH" if self.tls.is_some() => {
                    s.get_mut().write_all(b"234 go\r\n")?;
                    s = BufReader::new(wrap(raw.try_clone()?));
                    continue;
                }
                "USER" => "331 password".into(),
                "PASS" => if arg == "s3cret-pass" { "230 welcome".into() } else { "530 no".into() },
                "PBSZ" | "PROT" | "TYPE" | "NOOP" | "OPTS" => "200 ok".into(),
                "FEAT" => if self.mlsd { "211-Features\r\n MLST type*;size*;\r\n REST STREAM\r\n MFMT\r\n UTF8\r\n211 End".into() } else { "502 no".into() },
                "SYST" => "215 UNIX Type: L8".into(),
                "PWD" => format!("257 \"{cwd}\" is current"),
                "CWD" => if disk(arg).is_dir() { cwd = arg.into(); "250 ok".into() } else { "550 no such folder".into() },
                "EPSV" if !self.mlsd => "500 unknown".into(),
                "EPSV" | "PASV" => {
                    let l = TcpListener::bind("127.0.0.1:0")?;
                    let p = l.local_addr()?.port();
                    data = Some(l);
                    // A wrong address, as behind address translation.
                    if verb == "EPSV" { format!("229 Extended (|||{p}|)") } else { format!("227 Passive (10,9,8,7,{},{})", p >> 8, p & 255) }
                }
                "REST" => { rest = arg.parse().unwrap(); "350 ok".into() }
                "LIST" | "MLSD" | "RETR" | "STOR" => {
                    let l = data.take().unwrap();
                    s.get_mut().write_all(b"150 here\r\n")?;
                    let mut d = wrap(l.accept()?.0);
                    let skip = std::mem::take(&mut rest);
                    let r = (|| { match verb {
                        "RETR" => { let b = std::fs::read(disk(arg))?; d.write_all(&b[skip as usize..])?; d.flush()? }
                        "STOR" => {
                            let mut b = vec![];
                            if let Err(e) = d.read_to_end(&mut b) && e.kind() != std::io::ErrorKind::UnexpectedEof { return Err(e) }
                            let mut old = if skip > 0 { std::fs::read(disk(arg))?[..skip as usize].to_vec() } else { vec![] };
                            old.extend(b);
                            std::fs::write(disk(arg), old)?;
                        }
                        _ => { d.write_all(&self.list(&disk(""))?)?; d.flush()? }
                    } Ok(()) })();
                    drop(d);
                    match r { Ok(()) => "226 sent".into(), Err(e) => format!("550 {e}") }
                }
                "SIZE" => std::fs::metadata(disk(arg)).map_or("550 no".into(), |m| format!("213 {}", m.len())),
                "MKD" => ok(std::fs::create_dir(disk(arg))).replace("250 done", "257 made"),
                "RMD" => ok(std::fs::remove_dir(disk(arg))),
                "DELE" => ok(std::fs::remove_file(disk(arg))),
                "RNFR" => { from = disk(arg); "350 to?".into() }
                "RNTO" => ok(std::fs::rename(&from, disk(arg))),
                "SITE" => { let (m, p) = arg.strip_prefix("CHMOD ").unwrap().split_once(' ').unwrap(); ok(std::fs::set_permissions(disk(p), std::os::unix::fs::PermissionsExt::from_mode(u32::from_str_radix(m, 8).unwrap()))) }
                _ => "502 not here".into(),
            };
            s.get_mut().write_all(format!("{reply}\r\n").as_bytes())?;
        }
    }
}

fn tls(versions: &[&'static rustls::SupportedProtocolVersion]) -> Arc<ServerConfig> {
    let k = rcgen::generate_simple_self_signed(["127.0.0.1".to_owned()]).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::try_from(k.signing_key.serialize_der()).unwrap();
    Arc::new(ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider())).with_protocol_versions(versions).unwrap().with_no_client_auth().with_single_cert(vec![k.cert.der().clone()], key).unwrap())
}

#[test]
fn plain_with_old_listings() {
    let d = tempfile::tempdir().unwrap();
    let server = Stand { root: d.path().into(), tls: None, log: Arc::default(), mlsd: false };
    let mut c = connection(Protocol::Ftp, server.clone().start());
    c.files.security = FtpSecurity::Plain;
    let rt = runtime();
    let (events, rx) = Events::new(|| {});
    let mut s = FilesSession::open_ftp(rt.handle(), c.clone(), TrustStore::default(), OPTIONS, events);
    connected(&rx);
    exercise(&mut s, "/", d.path());
    // A line break in a name must not become a second command.
    assert!(ask(&mut s, rustgate_proto::files::Command::MakeFolder("/a\r\nDELE /b".into())).is_err());
    assert!(!server.log.lock().unwrap().iter().any(|l| l == "DELE /b"));

    c.password = rustgate_core::Secret::new("wrong");
    let (events, rx) = Events::new(|| {});
    let _s = FilesSession::open_ftp(rt.handle(), c.clone(), TrustStore::default(), OPTIONS, events);
    assert!(matches!(next(&rx), Event::Closed(Some(m)) if m.contains("rejected")));

    // No encryption offered: nothing about the account is sent, not even the user name.
    c.files.security = FtpSecurity::Explicit;
    server.log.lock().unwrap().clear();
    let (events, rx) = Events::new(|| {});
    let _s = FilesSession::open_ftp(rt.handle(), c, TrustStore::default(), OPTIONS, events);
    assert!(matches!(next(&rx), Event::Closed(Some(m)) if m.contains("does not offer encryption")));
    assert_eq!(*server.log.lock().unwrap(), ["AUTH TLS"]);
}

#[test]
fn encrypted_after_the_certificate_is_approved() {
    let d = tempfile::tempdir().unwrap();
    let server = Stand { root: d.path().into(), tls: Some(tls(rustls::DEFAULT_VERSIONS)), log: Arc::default(), mlsd: true };
    let c = connection(Protocol::Ftp, server.clone().start());
    let rt = runtime();
    let (events, rx) = Events::new(|| {});
    let _s = FilesSession::open_ftp(rt.handle(), c.clone(), TrustStore::default(), OPTIONS, events);
    let i = untrusted(&rx);
    assert!(i.key.starts_with("ftp://"));
    assert_eq!(*server.log.lock().unwrap(), ["AUTH TLS"], "sent before the server was approved");
    let (events, rx) = Events::new(|| {});
    let mut s = FilesSession::open_ftp(rt.handle(), c, pin(i), OPTIONS, events);
    connected(&rx);
    exercise(&mut s, "/", d.path());
    server.log.lock().unwrap().clear();
    large_file(&mut s, "/", d.path());
    assert!(server.log.lock().unwrap().iter().filter(|l| l.starts_with("REST")).count() >= 3);
}

#[test]
fn servers_with_only_the_newest_encryption() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("a"), "x").unwrap();
    let server = Stand { root: d.path().into(), tls: Some(tls(&[&rustls::version::TLS13])), log: Arc::default(), mlsd: true };
    let c = connection(Protocol::Ftp, server.start());
    let rt = runtime();
    let (events, rx) = Events::new(|| {});
    let _s = FilesSession::open_ftp(rt.handle(), c.clone(), TrustStore::default(), OPTIONS, events);
    let i = untrusted(&rx);
    let (events, rx) = Events::new(|| {});
    let mut s = FilesSession::open_ftp(rt.handle(), c, pin(i), OPTIONS, events);
    connected(&rx);
    assert!(matches!(ask(&mut s, rustgate_proto::files::Command::List("/".into())), Ok(rustgate_proto::files::Answer::Entries(e)) if e.len() == 1));
}

/// Downloads one large file over several connections, twice: the second time an interruption came first.
fn large_file(s: &mut FilesSession, root: &str, disk: &Path) {
    let big: Vec<u8> = (0..20_000_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    std::fs::write(disk.join("large"), &big).unwrap();
    std::fs::set_permissions(disk.join("large"), std::os::unix::fs::PermissionsExt::from_mode(0o666)).unwrap();
    let local = tempfile::tempdir().unwrap();
    let from = format!("{}/large", root.trim_end_matches('/'));
    for name in ["a", "b"] {
        let to = local.path().join(name);
        let id = s.copy(false, from.clone(), to.display().to_string(), None);
        if name == "b" {
            wait("the start", || job(s, id).done > 0 || job(s, id).state == JobState::Done);
            s.pause(id);
            wait("the stop", || !job(s, id).active());
            s.retry(id);
        }
        let j = finished(s, id);
        assert_eq!((j.state, j.done), (JobState::Done, big.len() as u64));
        assert!(std::fs::read(&to).unwrap() == big);
    }
    assert_eq!(std::fs::read_dir(local.path()).unwrap().count(), 2);
    assert!(ask(s, rustgate_proto::files::Command::Remove(vec![(from, false)])).is_ok());
}

/// `RUSTGATE_TEST_FTP=port,user,password,plain|explicit|implicit,/server/folder,/same/folder/here`
#[test]
#[ignore = "needs a server"]
fn real_server() {
    let v = std::env::var("RUSTGATE_TEST_FTP").unwrap();
    let [port, user, password, security, root, disk] = v.split(',').collect::<Vec<_>>()[..] else { panic!() };
    let mut c = connection(Protocol::Ftp, port.parse().unwrap());
    (c.username, c.password) = (user.into(), rustgate_core::Secret::new(password));
    c.files.security = match security { "plain" => FtpSecurity::Plain, "implicit" => FtpSecurity::Implicit, _ => FtpSecurity::Explicit };
    let rt = runtime();
    let mut trust = TrustStore::default();
    if security != "plain" {
        let (events, rx) = Events::new(|| {});
        let _s = FilesSession::open_ftp(rt.handle(), c.clone(), TrustStore::default(), OPTIONS, events);
        trust = pin(untrusted(&rx));
    }
    let (events, rx) = Events::new(|| {});
    let mut s = FilesSession::open_ftp(rt.handle(), c, trust, OPTIONS, events);
    connected(&rx);
    exercise(&mut s, root, Path::new(disk));
    if root != "/w" { large_file(&mut s, root, Path::new(disk)) }
}
