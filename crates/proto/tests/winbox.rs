//! The WinBox port against a stand-in router, and against real ones where available.
mod common;
use std::sync::{Arc, Mutex};

use common::*;
use rustgate_core::{Connection, Protocol, Secret};
use rustgate_proto::{Event, Events, routeros::{Row, RouterSession, get}, terminal::Size, winbox::{crypto::{Host, Keys, random}, link::{self, Reader, frame, sealed}, message::{Incoming, Message}}};
use tokio::{io::{AsyncWriteExt as _, ReadHalf, WriteHalf, split}, net::{TcpListener, TcpStream}};

const PROMPT: &[u8] = b"\r\r\r\x1b[9999B\x1b[K[\x1b[m\x1b[36mtester\x1b[m@R1] > ";

type Log = Arc<Mutex<Vec<String>>>;

struct Peer { r: Reader<ReadHalf<TcpStream>>, w: WriteHalf<TcpStream>, send: Keys, receive: Keys }

impl Peer {
    async fn accept(s: TcpStream) -> Option<Self> {
        let (r, mut w) = split(s);
        let mut r = Reader::new(r);
        let hello = r.block().await.ok()?;
        let user = String::from_utf8(hello[..hello.len() - 34].to_vec()).unwrap();
        let host = Host::new(random().unwrap(), random().unwrap(), &user, "s3cret-pass").unwrap();
        w.write_all(&frame(&host.reply)).await.ok()?;
        let agreed = host.agree(hello[hello.len() - 33..].try_into().unwrap()).unwrap();
        if r.block().await.ok()? != agreed.client {
            w.write_all(&frame(b"invalid user name or password (6)")).await.ok()?;
            return None;
        }
        w.write_all(&frame(&agreed.server)).await.ok()?;
        let (send, receive) = agreed.host_keys();
        Some(Self { r, w, send, receive })
    }

    async fn say(&mut self, m: Message) { let b = sealed(&self.send, &m.finish()).unwrap(); let _ = self.w.write_all(&b).await; }
    async fn print(&mut self, id: u32, text: &[u8]) { for c in text.chunks(256) { self.say(Message::new(&[], link::DATA).object(id).data(c)).await; } }

    /// Behaves like a router's terminal as far as RustGate uses it.
    async fn serve(mut self, log: Log) -> Option<()> {
        let mut next = 40;
        let mut lines: std::collections::HashMap<u32, (Vec<u8>, u8)> = Default::default();
        let mut script = 0;
        loop {
            let m = Incoming::parse(&self.r.message(&self.receive).await.ok()?).unwrap();
            let id = m.object.unwrap_or(0);
            match m.command {
                Some(link::OPEN) => {
                    assert!(m.texts.contains(&(1, "s3cret-pass".into())), "the terminal needs the password");
                    next += 1;
                    // Output may overtake the answer that names the terminal.
                    self.print(next, b"\r\n  MikroTik RouterOS 7.99\r\n").await;
                    self.say(Message::new(&[0, 1], 0).object(next).number(0xFF_0006, m.request.unwrap())).await;
                    self.print(next, b"Do you want to see the software license? [Y/n]: ").await;
                    lines.insert(next, (vec![], 0));
                }
                Some(link::CLOSE) => { log.lock().unwrap().push(format!("closed {id}")); lines.remove(&id); }
                Some(link::DATA) if !m.data.is_empty() => {
                    let (line, state) = lines.get_mut(&id).unwrap();
                    line.extend(&m.data);
                    let (text, now) = (String::from_utf8_lossy(line).into_owned(), *state);
                    let mut say = Vec::new();
                    match now {
                        0 => { assert_eq!(text, "n"); *state = 1; say.extend(b"\r\nChange your password\r\n\r\nnew password> ") }
                        1 => { assert_eq!(text, "\x03"); *state = 2; say.extend(PROMPT) }
                        2 if !text.ends_with('\r') => continue,
                        // The first line with a loop is the script; anything else is what a user types.
                        2 if text.contains("inkey") => { *state = 3; script = text.split_once("[:len $s]<").unwrap().1.split(')').next().unwrap().parse().unwrap(); say.extend(b":local s \"\"...\r\n\x06\r\n") }
                        2 => { say.extend(format!("you typed {}\r\n", text.trim()).as_bytes()); say.extend(PROMPT) }
                        3 if line.len() < script => continue,
                        3 => { *state = 4; say.extend(b"\x057.99\x06\r\n") }
                        _ if !text.ends_with('\r') => continue,
                        _ => {
                            let n = text.split('"').nth(1).unwrap().trim_start_matches("\\02").to_owned();
                            let code = text.split_once(';').unwrap().1.rsplit_once(";:put").unwrap().0.to_owned();
                            log.lock().unwrap().push(code.clone());
                            let row = |i: u32| format!("\x01.id\x1F*{i}\x1Ename\x1Fether{i}\x1Ecomment\x1Fa=\x033\r{i}\x1E\x1D\r\n");
                            let out = match code.as_str() {
                                c if c.contains("p=\"/interface\"") => (1..=300).map(row).collect::<String>() + "\x04300\x1D\r\n",
                                c if c.contains("unset") || c.contains("disabled=\"yes\"") => String::new(),
                                _ => {
                                    *state = 2;
                                    say.extend(format!("\x02{n}\r\ninvalid value (line 1 column 9)\r\n\r\n").as_bytes());
                                    say.extend(PROMPT);
                                    lines.get_mut(&id).unwrap().0.clear();
                                    self.print(id, &say).await;
                                    continue;
                                }
                            };
                            say.extend(format!("\x02{n}\r\n{out}\x03{n}\r\n").as_bytes());
                        }
                    }
                    lines.get_mut(&id).unwrap().0.clear();
                    self.print(id, &say).await;
                    if text == "/quit\r" { self.say(Message::new(&[], link::CLOSE).object(id)).await; }
                }
                _ => {}
            }
        }
    }
}

fn open(rt: &tokio::runtime::Runtime, c: &Connection) -> (RouterSession, std::sync::mpsc::Receiver<Event>) {
    let (events, rx) = Events::new(|| {});
    (RouterSession::open(rt.handle(), c.clone(), Default::default(), events), rx)
}

fn ask(s: &mut RouterSession, words: &[&str]) -> (Option<usize>, Result<Vec<Row>, String>) {
    let id = s.send(words.iter().map(|w| (*w).to_owned()).collect());
    let r = s.replies.recv_timeout(std::time::Duration::from_secs(20)).unwrap();
    assert_eq!(r.id, id);
    (r.total, r.result)
}

fn closed(rx: &std::sync::mpsc::Receiver<Event>) -> String {
    match next(rx) { Event::Closed(Some(m)) => m, e => panic!("{e:?}") }
}

#[test]
fn only_the_winbox_port_is_needed() {
    let rt = runtime();
    let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let mut c = connection(Protocol::Mikrotik, 1);
    c.mikrotik.winbox_port = listener.local_addr().unwrap().port();
    let log = Log::default();
    let server_log = log.clone();
    rt.spawn(async move {
        while let Ok((s, _)) = listener.accept().await {
            let log = server_log.clone();
            tokio::spawn(async move { if let Some(p) = Peer::accept(s).await { p.serve(log).await; } });
        }
    });

    let (mut s, rx) = open(&rt, &c);
    connected(&rx);
    let (total, rows) = ask(&mut s, &["/interface/print"]);
    let rows = rows.unwrap();
    assert_eq!((total, rows.len(), get(&rows[299], "name"), get(&rows[2], "comment")), (Some(300), 300, Some("ether300"), Some("a=\x033\r3")));
    // A failure ends the script on the router; the next request must work all the same.
    assert_eq!(ask(&mut s, &["/ip/address/add", "=address=x"]).1.unwrap_err(), "invalid value");
    assert_eq!(ask(&mut s, &["/ip/address/set", "=.id=*1", "=disabled=true", "=network="]).1, Ok(vec![]));
    assert!(ask(&mut s, &["/ip/address/set", "=.id=*1;x", "=a=b"]).1.is_err());
    assert_eq!(log.lock().unwrap()[1..], [r#"/ip address add address="x""#, r#"/ip address set *1 disabled="yes""#, r#"/ip address set *1 network="""#, "/ip address unset *1 network"]);

    let t = s.terminal(Size { cols: 80, rows: 24 });
    let shows = |what: &str| t.shell.terminal.lock().unwrap().screen_text().contains(what);
    for (seen, typed) in [("[Y/n]", "n"), ("new password>", "\x03"), ("R1] >", "/quit\r"), ("you typed /quit", "")] { wait(seen, || shows(seen)); if !typed.is_empty() { t.shell.send(typed) } }
    wait("the terminal's end", || t.is_closed());
    assert_eq!(ask(&mut s, &["/interface/print"]).1.unwrap().len(), 300);

    c.password = Secret::new("wrong");
    assert_eq!(closed(&open(&rt, &c).1), "sign-in failed: invalid user name or password");
}

#[test]
fn other_services_and_impostors_are_recognised() {
    let rt = runtime();
    let answers: [(&[u8], &str); 4] = [(b"HTTP/1.0 400 Bad Request\r\n", "not a WinBox port"), (b"", "closed the connection"), (b"\x05\x06\x01\x02\x03\x04\x05", "unknown way"), (&[&[49, 6][..], &[7; 49], &[32, 6], &[1; 32]].concat().leak()[..], "could not prove")];
    for (answer, want) in answers {
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let mut c = connection(Protocol::Mikrotik, 1);
        c.mikrotik.winbox_port = listener.local_addr().unwrap().port();
        rt.spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let _ = s.write_all(answer).await;
            let _ = s.shutdown().await;
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        });
        let (_s, rx) = open(&rt, &c);
        let m = closed(&rx);
        assert!(m.contains(want) || want == "could not prove" && m.contains("unusable key"), "{want}: {m}");
    }
}

/// Runs against a disposable router: `RUSTGATE_TEST_ROUTER=host:port,user,password cargo test -p
/// rustgate-proto --test winbox -- --ignored`. It adds and removes an address list entry.
#[test]
#[ignore = "needs a RouterOS test machine"]
fn real_router() {
    let spec = std::env::var("RUSTGATE_TEST_ROUTER").expect("RUSTGATE_TEST_ROUTER");
    let v: Vec<&str> = spec.splitn(3, ',').collect();
    let (host, port) = v[0].rsplit_once(':').unwrap();
    let mut c = Connection::new(Protocol::Mikrotik);
    (c.host, c.mikrotik.winbox_port, c.username, c.password) = (host.into(), port.parse().unwrap(), v[1].into(), Secret::new(v[2]));
    let rt = runtime();
    let begin = std::time::Instant::now();
    let (mut s, rx) = open(&rt, &c);
    connected(&rx);
    println!("connected after {:?}", begin.elapsed());
    let resource = ask(&mut s, &["/system/resource/print"]).1.unwrap();
    println!("{:?}", get(&resource[0], "version"));
    assert_eq!(resource.len(), 1);

    let path = "/ip/firewall/address-list";
    let print = format!("{path}/print");
    // Several of these may run against the same router.
    let address = format!("192.0.2.{}", std::process::id() % 250 + 1);
    let nasty = "é \"q\" $x [:put 1]; a=b\n\\ } ] >";
    let begin = std::time::Instant::now();
    assert_eq!(ask(&mut s, &[&format!("{path}/add"), "=list=rustgate-test", &format!("=address={address}"), &format!("=comment={nasty}")]).1, Ok(vec![]));
    let find = |s: &mut RouterSession| ask(s, &[&print]).1.unwrap().into_iter().find(|r| get(r, "list") == Some("rustgate-test") && get(r, "address") == Some(&address));
    let row = find(&mut s).unwrap();
    println!("add and list took {:?}: {row:?}", begin.elapsed());
    assert_eq!((get(&row, "comment"), get(&row, "disabled")), (Some(nasty), Some("false")));
    let id = format!("=.id={}", get(&row, ".id").unwrap());
    assert_eq!(ask(&mut s, &[&format!("{path}/set"), &id, "=disabled=true", "=comment="]).1, Ok(vec![]));
    let row = find(&mut s).unwrap();
    assert_eq!((get(&row, "comment").unwrap_or_default(), get(&row, "disabled")), ("", Some("true")));
    let e = ask(&mut s, &[&format!("{path}/set"), &id, "=address=not an address"]).1.unwrap_err();
    println!("refused: {e}");
    assert_eq!(ask(&mut s, &[&format!("{path}/remove"), &id]).1, Ok(vec![]));
    assert!(find(&mut s).is_none());
    println!("missing: {:?}", ask(&mut s, &["/no/such/print"]).1);

    let t = s.terminal(Size { cols: 90, rows: 20 });
    let text = || t.shell.terminal.lock().unwrap().screen_text();
    let mut answered = 0;
    wait("a prompt", || {
        let now = text();
        if now.contains("[Y/n]") && answered == 0 { t.shell.send("n"); answered = 1 }
        if now.contains("new password>") && answered < 2 { t.shell.send("\x03"); answered = 2 }
        now.trim_end().ends_with("] >")
    });
    t.shell.send(":put (6*7)\r");
    wait("an answer", || text().contains("\n42"));
    t.shell.resize(Size { cols: 60, rows: 10 });
    t.shell.send("/quit\r");
    wait("the terminal's end", || t.is_closed());
    assert_eq!(ask(&mut s, &["/system/resource/print"]).1.unwrap().len(), 1);
    c.password = Secret::new("certainly wrong");
    assert_eq!(closed(&open(&rt, &c).1), "sign-in failed: invalid user name or password");
}
