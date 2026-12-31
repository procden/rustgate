//! Connects one session of an AI agent on this server with RustGate, which opens a socket beside this program.
//!
//! The session is known by a file with a key that RustGate has put here. RustGate comes and goes with its
//! connection, while the agent goes on: then this program stays, says so when it is asked, and connects again.

use std::{collections::HashMap, fs, io::{BufRead, BufReader, Read as _, Write}, os::unix::net::UnixStream, path::PathBuf, sync::{Arc, Condvar, Mutex}, time::Duration};

use anyhow::{Result, ensure};
use serde_json::{Value, json};

/// The longest message.
const MESSAGE: u64 = 16 << 20;
const AWAY: &str = "RustGate is not connected to this server at the moment, or its user has ended the access to their computer. Ask the user to connect RustGate again, or go on without it.";
const ABOUT: &str = "These tools reach the computer that the user sits at, which is not the server you run on, through the user's remote connection program RustGate. The user has given this access to this session only. allowed_folders says what you may do. The user may have to agree to a change or a command: if they say no, ask what they want instead of trying again. Without a connection the list of tools is empty.";

#[derive(Default)]
struct Shared {
    link: Option<UnixStream>,
    /// Requests that RustGate has not answered yet, by their number, and whether they ask for the list of tools.
    open: HashMap<String, bool>,
    /// Whether the first attempt to connect is over, and whether the agent has seen a list of tools.
    tried: bool,
    listed: bool,
}

pub struct Bridge<W> { dir: PathBuf, id: String, out: Mutex<W>, shared: Mutex<Shared>, change: Condvar, pause: Duration }

/// This program and those that started it, by which RustGate finds the session in its list.
fn line_of_programs() -> Vec<u32> {
    let mut all = vec![std::process::id()];
    while all.len() < 8 {
        // The name in brackets may hold anything, so what follows is counted from its end.
        let Some(p) = fs::read_to_string(format!("/proc/{}/stat", all[all.len() - 1])).ok().and_then(|t| t.rsplit_once(')')?.1.split_ascii_whitespace().nth(1)?.parse().ok()) else { break };
        if p <= 1 { break }
        all.push(p);
    }
    all
}

fn failed(id: &Value, text: &str) -> Value { json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": text}], "isError": true}}) }
fn nothing(id: &Value) -> Value { json!({"jsonrpc": "2.0", "id": id, "result": {"tools": []}}) }

impl<W: Write + Send + 'static> Bridge<W> {
    pub fn new(dir: PathBuf, id: String, out: W, pause: Duration) -> Arc<Self> { Arc::new(Self { dir, id, out: Mutex::new(out), shared: Mutex::default(), change: Condvar::new(), pause }) }

    fn say(&self, line: &str) { let mut o = self.out.lock().expect("lock"); let _ = o.write_all(line.as_bytes()).and_then(|()| o.write_all(b"\n")).and_then(|()| o.flush()); }

    /// Says who this is, and waits until RustGate agrees.
    fn connect(&self) -> Option<(UnixStream, BufReader<UnixStream>)> {
        let told = fs::read_to_string(self.dir.join(format!("{}.key", self.id))).ok()?;
        let (way, key) = told.trim().split_once('\n')?;
        // RustGate opens another socket each time, and names it here.
        let socket = fs::read_to_string(self.dir.join(format!("{way}.way"))).ok()?;
        let mut s = UnixStream::connect(self.dir.join(socket.trim())).ok()?;
        writeln!(s, "{}", json!({"rustgate": {"id": self.id, "key": key, "programs": line_of_programs()}})).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(10))).ok()?;
        let (mut r, mut l) = (BufReader::new(s.try_clone().ok()?), String::new());
        (&mut r).take(1000).read_line(&mut l).ok()?;
        (serde_json::from_str::<Value>(&l).ok()?["rustgate"] == "welcome").then_some(())?;
        s.set_read_timeout(None).ok()?;
        Some((s, r))
    }

    /// Keeps up the connection for as long as the agent runs.
    fn keep(&self) {
        loop {
            let link = self.connect();
            let listed = { let mut s = self.shared.lock().expect("lock"); (s.link, s.tried) = (link.as_ref().and_then(|l| l.0.try_clone().ok()), true); s.listed };
            self.change.notify_all();
            if let Some((_, mut r)) = link {
                if listed { self.say(r#"{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}"#) }
                let mut l = vec![];
                while (&mut r).take(MESSAGE).read_until(b'\n', &mut l).is_ok_and(|n| n > 0) && l.ends_with(b"\n") {
                    if let Ok(v) = serde_json::from_slice::<Value>(&l) {
                        if let Some(id) = v.get("id") { self.shared.lock().expect("lock").open.remove(&id.to_string()); }
                        self.say(&v.to_string());
                    }
                    l.clear();
                }
                let open = { let mut s = self.shared.lock().expect("lock"); s.link = None; std::mem::take(&mut s.open) };
                for (id, list) in open { let id = serde_json::from_str(&id).unwrap_or_default(); self.say(&if list { nothing(&id) } else { failed(&id, &format!("The connection ended before there was an answer. {AWAY}")) }.to_string()) }
            }
            std::thread::sleep(self.pause);
        }
    }

    fn hear(&self, line: &str) {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return };
        // Without a number nobody waits for an answer.
        let Some(id) = v.get("id").filter(|i| i.is_string() || i.is_number()) else { return };
        let ok = |r: Value| self.say(&json!({"jsonrpc": "2.0", "id": id, "result": r}).to_string());
        let list = match v["method"].as_str().unwrap_or("") {
            "initialize" => {
                let asked = v["params"]["protocolVersion"].as_str().unwrap_or("");
                let version = if ["2024-11-05", "2025-03-26", "2025-06-18"].contains(&asked) { asked } else { "2025-06-18" };
                return ok(json!({"protocolVersion": version, "capabilities": {"tools": {"listChanged": true}}, "serverInfo": {"name": "rustgate", "version": env!("CARGO_PKG_VERSION")}, "instructions": ABOUT}));
            }
            "ping" => return ok(json!({})),
            "tools/list" => true,
            "tools/call" => false,
            _ => return self.say(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}}).to_string()),
        };
        let mut s = self.shared.lock().expect("lock");
        // The agent asks at once, while the connection may still be on its way.
        if !s.tried { s = self.change.wait_timeout_while(s, Duration::from_secs(5), |s| !s.tried).expect("lock").0 }
        s.listed |= list;
        let sent = s.link.as_ref().and_then(|l| l.try_clone().ok());
        if sent.is_some() { s.open.insert(id.to_string(), list); }
        drop(s);
        // One write at a time, as this runs in a single thread.
        if let Some(mut l) = sent { if l.write_all(format!("{v}\n").as_bytes()).is_err() { let _ = l.shutdown(std::net::Shutdown::Both); } return }
        self.say(&if list { nothing(id) } else { failed(id, AWAY) }.to_string());
    }

    /// Runs until the agent leaves.
    pub fn run(self: Arc<Self>, input: impl std::io::Read) {
        let s = self.clone();
        std::thread::spawn(move || s.keep());
        let (mut r, mut l) = (BufReader::new(input), vec![]);
        while (&mut r).take(MESSAGE).read_until(b'\n', &mut l).is_ok_and(|n| n > 0) {
            if let Ok(t) = std::str::from_utf8(&l) { self.hear(t) }
            l.clear();
        }
    }
}

pub fn run(id: &str) -> Result<()> {
    ensure!(!id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric()), "RustGate gives the session, which this is not");
    let dir = std::env::current_exe()?.parent().map(PathBuf::from).unwrap_or_default();
    Bridge::new(dir, id.into(), std::io::stdout(), Duration::from_secs(4)).run(std::io::stdin());
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{os::unix::net::UnixListener, sync::mpsc};

    use super::*;

    struct Out(mpsc::Sender<Value>);
    impl Write for Out {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> { if b != b"\n" { let _ = self.0.send(serde_json::from_slice(b).unwrap()); } Ok(b.len()) }
        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }

    #[test]
    fn goes_on_when_rustgate_comes_and_goes() {
        let d = tempfile::tempdir().unwrap();
        let (to, from) = mpsc::channel();
        let (input, mut agent) = UnixStream::pair().unwrap();
        let b = Bridge::new(d.path().into(), "a1".into(), Out(to), Duration::from_millis(20));
        std::thread::spawn(move || b.run(input));
        let hear = || from.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut ask = |id: u32, method: &str| writeln!(agent, "{}", json!({"jsonrpc": "2.0", "id": id, "method": method, "params": {}})).unwrap();
        ask(1, "initialize");
        assert_eq!(hear()["result"]["capabilities"]["tools"]["listChanged"], true);
        ask(2, "tools/list");
        assert_eq!(hear()["result"]["tools"], json!([]));
        ask(3, "tools/call");
        assert_eq!(hear()["result"]["isError"], true);

        let l = UnixListener::bind(d.path().join("s.sock")).unwrap();
        fs::write(d.path().join("a1.key"), "w\nsecret\n").unwrap();
        fs::write(d.path().join("w.way"), "s.sock\n").unwrap();
        // The first one is refused, as with a wrong key.
        drop(l.accept().unwrap());
        let (mut s, mut r, mut line) = { let s = l.accept().unwrap().0; let r = BufReader::new(s.try_clone().unwrap()); (s, r, String::new()) };
        r.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!((&v["rustgate"]["key"], &v["rustgate"]["programs"][0]), (&json!("secret"), &json!(std::process::id())));
        s.write_all(b"{\"rustgate\":\"welcome\"}\n").unwrap();
        assert_eq!(hear()["method"], "notifications/tools/list_changed");
        ask(4, "tools/call");
        line.clear();
        r.read_line(&mut line).unwrap();
        assert!(line.contains("\"id\":4"));
        s.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":4,\"result\":{}}\n").unwrap();
        assert_eq!(hear()["id"], 4);
        // What is still open when RustGate leaves gets an answer, too.
        ask(5, "tools/call");
        line.clear();
        r.read_line(&mut line).unwrap();
        drop((s, r));
        let v = hear();
        assert_eq!((&v["id"], &v["result"]["isError"]), (&json!(5), &json!(true)));
    }
}
