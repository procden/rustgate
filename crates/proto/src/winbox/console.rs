//! Runs commands on a RouterOS terminal and reads structured results.
//!
//! The WinBox service offers a terminal but no documented way to read settings. A script typed
//! once into a hidden terminal therefore reads further requests silently, runs them and prints
//! results between control characters. It lives only in that terminal: nothing is saved on the
//! router, except that the typed line shows up in the account's console history.

use std::time::Duration;

use anyhow::bail;
use tokio::time::timeout;

use super::link::Channel;
use crate::routeros::{Row, get};

const MAX_OUTPUT: usize = 32 * 1024 * 1024;
/// Lists longer than this are cut, because the router builds them in memory first.
const MAX_ROWS: &str = "1000";

/// The script's functions. `P` prints the entries of `d`. `L` lists the menu `p`: the last entries
/// if `o` is 1, with counters if `t` is 1, with separately queried flags if `x` is 1.
const FUNCTIONS: &str = concat!(
    r#":local P do={:foreach i,r in=$d do={:if ([:typeof $i]="num") do={:local s "";:foreach f,v in=$r do={:if ([:typeof $v]="array") do={:set s "$s$f\1F\1C$[:tostr $v]\1E"} else={:set s "$s$f\1F$[:tostr $v]\1E"}};:put "\01$s\1D"} else={:put "\01$i\1F$[:tostr $r]\1E\1D"}}};"#,
    r#":local L do={:local c [[:parse "return [$p print count-only]"]];:local a "$p print detail as-value";:if ($c>$m) do={:if ($o="1") do={[$P d=[:pick [[:parse "return [$a]"]] ($c-$m) $c]]} else={[$P d=[[:parse "return [$a from=[:pick [$p find] 0 $m]]"]]]};:put "\04$c\1D"} else={[$P d=[[:parse "return [$a]"]]];:if ($t="1") do={:put "\11\1D";:do {[$P d=[[:parse "return [$p print stats as-value]"]]]} on-error={}};:if ($x="1") do={:foreach y in={"disabled";"running";"dynamic";"invalid";"active"} do={:do {:put "\0E$y=$[:tostr [[:parse "return [$p find where $y]"]]]\1D"} on-error={}}}}};"#,
    r#":local V "";:do {:set V [/system resource get version]} on-error={};"#,
);

fn escaped(c: char, plain: &str) -> String {
    if c.is_ascii_alphanumeric() || plain.contains(c) { c.into() } else { c.to_string().bytes().map(|b| format!("\\{b:02X}")).collect() }
}

/// A value as a RouterOS string. Only letters and digits are written as they are.
fn quoted(v: &str) -> String { format!("\"{}\"", v.chars().map(|c| escaped(c, "")).collect::<String>()) }

/// The line to type, and what to send once it runs. The line must be short: old versions repaint
/// all of it for every character.
fn loader() -> (String, Vec<u8>) {
    let ascii: String = (' '..='~').map(|c| escaped(c, " ")).collect();
    let script = format!(
        "{FUNCTIONS}:local T \"{ascii}\";:put \"\\05$V\\06\";:while (true) do={{:local s \"\";:local k 0;:while ($k!=13) do={{:set k [/terminal inkey];:if ($k>31) do={{:set s ($s.[:pick $T ($k-32)])}}}};[[:parse $s] P=$P L=$L]}}"
    );
    let mut used: Vec<char> = script.chars().collect();
    used.sort_unstable();
    used.dedup();
    let keys = script.chars().map(|c| 40 + used.binary_search(&c).expect("collected above") as u8).collect();
    let table: String = used.iter().map(|c| escaped(*c, " .,;:=()[]{}<>!+-/#")).collect();
    let line = format!(":local s \"\";:put \"\\06\";:while ([:len $s]<{}) do={{:set s ($s.[:pick \"{table}\" ([/terminal inkey]-40)])}};[[:parse $s]]\r", script.len());
    (line, keys)
}

/// Text without terminal control sequences.
fn plain(b: &[u8]) -> String {
    let text = String::from_utf8_lossy(b);
    let (mut out, mut chars) = (String::new(), text.chars());
    while let Some(c) = chars.next() {
        match c {
            '\x1B' => match chars.next() {
                Some('[') => { chars.by_ref().find(|c| ('@'..='~').contains(c)); }
                Some('(' | ')') => { chars.next(); }
                _ => {}
            },
            c => out.push(c),
        }
    }
    out
}

/// The unfinished last line, where a prompt would be.
fn last_line(out: &[u8]) -> String {
    let tail = plain(&out[out.len().saturating_sub(500)..]);
    tail.trim_end().rsplit(['\r', '\n']).next().unwrap_or_default().to_owned()
}

fn at_prompt(out: &[u8]) -> bool {
    let l = last_line(out);
    l.starts_with('[') && l.contains('@') && l.ends_with("] >")
}

/// What the router printed when a request failed.
fn problem(out: &str) -> String {
    let text = plain(out.as_bytes());
    let mut lines: Vec<&str> = text.split(['\r', '\n']).map(str::trim)
        .filter(|l| !l.is_empty() && !l.contains(char::is_control) && !l.contains(" echo: ")).collect();
    if lines.last().is_some_and(|l| l.ends_with("] >")) { lines.pop(); }
    let message = lines.last().copied().unwrap_or("the router refused the command");
    message.strip_prefix("failure: ").unwrap_or(message).split(" (line ").next().unwrap_or(message).to_owned()
}

pub struct Listing { pub rows: Vec<Row>, /// All entries of the list, if it was cut.
    pub total: Option<usize> }

fn listing(out: &str) -> Listing {
    let (mut rows, mut single, mut total, mut counters): (Vec<Row>, Row, _, _) = (vec![], vec![], None, false);
    for part in out.split_inclusive('\x1D') {
        // Text outside the markers, such as a log message shown on the terminal, is skipped.
        let Some(part) = part.strip_suffix('\x1D') else { continue };
        let Some(at) = part.find(['\x01', '\x04', '\x0E', '\x11']) else { continue };
        let body = &part[at + 1..];
        match part.as_bytes()[at] {
            1 => {
                let row: Row = body.split('\x1E').filter_map(|f| {
                    let (k, v) = f.split_once('\x1F')?;
                    let v = v.replace("\r\n", "\n");
                    Some((k.to_owned(), v.strip_prefix('\x1C').map(|l| l.replace(';', ",")).unwrap_or(v)))
                }).collect();
                let Some(id) = get(&row, ".id") else { single.extend(row); continue };
                if !counters { rows.push(row); continue }
                if let Some(old) = rows.iter_mut().find(|r| get(r, ".id") == Some(id)) {
                    for (k, v) in row { if get(old, &k).is_none() { old.push((k, v)) } }
                }
            }
            4 => total = body.parse().ok(),
            0x11 => counters = true,
            _ => if let Some((flag, ids)) = body.split_once('=') {
                for r in rows.iter_mut().filter(|r| get(r, flag).is_none()) {
                    let set = get(r, ".id").is_some_and(|id| ids.split(';').any(|i| i.eq_ignore_ascii_case(id)));
                    if set || flag == "disabled" { r.push((flag.into(), set.to_string())) }
                }
            },
        }
    }
    if !single.is_empty() { rows.push(single) }
    Listing { rows, total }
}

/// Splits an API path such as `/ip/address/print` into the menu, as the console writes it, and the
/// command. Only plain names pass, so no request can carry other commands along.
fn command(word: &str) -> Option<(String, &str)> {
    let (path, verb) = word.strip_prefix('/')?.rsplit_once('/')?;
    let ok = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    (path.split('/').all(ok) && ok(verb)).then(|| (format!("/{}", path.replace('/', " ")), verb))
}

fn list_code(menu: &str, old: bool) -> String {
    if menu == "/system resource" { return format!("[$P d=[{menu} print as-value]]") }
    let counters = ["/interface", "/ip firewall filter", "/ip firewall nat", "/ip firewall mangle", "/queue simple"].contains(&menu);
    let flags = old && !["/log", "/file", "/system package", "/ip neighbor", "/ip firewall connection", "/ppp active"].contains(&menu);
    format!("[$L p=\"{menu}\" P=$P m={MAX_ROWS} o={} t={} x={}]", u8::from(menu == "/log"), u8::from(counters), u8::from(flags))
}

/// The scripts for one change, to be run in order. Each has an alternative for when it fails:
/// some properties cannot be set to nothing and must be unset instead.
fn change_code(menu: &str, verb: &str, words: &[String]) -> Result<Vec<(String, Option<String>)>, String> {
    let mut id = None;
    let (mut set, mut clear) = (String::new(), Vec::new());
    for w in words {
        let Some((k, v)) = w.strip_prefix('=').and_then(|w| w.split_once('=')) else { return Err(format!("{w:?} is not a property")) };
        if k == ".id" {
            if !v.strip_prefix('*').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_hexdigit())) { return Err("this entry cannot be changed".into()) }
            id = Some(v);
            continue;
        }
        if k.is_empty() || !k.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.')) { return Err(format!("{k:?} is not a property name")) }
        // Lists show true and false, but the console takes only yes and no.
        let v = match v { "true" if !free_text(k) => "yes", "false" if !free_text(k) => "no", v => v };
        if v.is_empty() && verb == "set" { clear.push(k) } else { set += &format!(" {k}={}", quoted(v)) }
    }
    let one = |c: String| Ok(vec![(c, None)]);
    match (verb, id) {
        ("add", None) => one(format!("{menu} add{set}")),
        ("remove", Some(id)) => one(format!("{menu} remove {id}")),
        ("set", Some(id)) => {
            let mut out = Vec::new();
            if !set.is_empty() { out.push((format!("{menu} set {id}{set}"), None)) }
            out.extend(clear.iter().map(|k| (format!("{menu} set {id} {k}=\"\""), Some(format!("{menu} unset {id} {k}")))));
            Ok(out)
        }
        _ => Err(format!("{verb:?} is not supported over the WinBox port")),
    }
}

fn free_text(key: &str) -> bool { matches!(key, "comment" | "name" | "password" | "secret" | "host-name" | "content" | "text") }

pub struct Console { channel: Channel, out: Vec<u8>, count: u32, old: bool }

impl Console {
    pub async fn start(channel: Channel) -> anyhow::Result<Self> {
        let mut s = Self { channel, out: Vec::new(), count: 0, old: false };
        // A new router first asks about its license and wants a password. Neither is answered
        // here: the first is declined and the second skipped, as WinBox users do with Ctrl+C.
        loop {
            let l = last_line(&s.out);
            if at_prompt(&s.out) { break }
            if plain(&s.out).contains("incorrect username or password") { bail!("the router refused to open a terminal for this account") }
            let answer: &[u8] = if l.contains("[Y/n]") { b"n" } else if l.ends_with("new password>") { b"\x03" } else { b"" };
            if !answer.is_empty() {
                s.out.clear();
                s.channel.write(answer);
            }
            if !s.more(Duration::from_secs(20)).await? {
                bail!("the router's terminal did not become ready{}", if l.is_empty() { String::new() } else { format!(". It shows: {l}") });
            }
        }
        s.load().await?;
        Ok(s)
    }

    /// Waits for output. `false` if none came in time.
    async fn more(&mut self, limit: Duration) -> anyhow::Result<bool> {
        let Ok(d) = timeout(limit, self.channel.read()).await else { return Ok(false) };
        let Some(d) = d else { bail!("the router ended the session") };
        self.out.extend(d);
        if self.out.len() > MAX_OUTPUT { bail!("the router sent an oversized reply") }
        Ok(true)
    }

    /// Waits until the script prints `mark`.
    async fn until(&mut self, mark: u8) -> anyhow::Result<()> {
        while !self.out.contains(&mark) {
            if !self.more(Duration::from_secs(30)).await? { bail!("the router's terminal does not respond as expected: {}", problem(&String::from_utf8_lossy(&self.out))) }
        }
        Ok(())
    }

    /// Starts the script. Needed again after every failed request, which ends it.
    async fn load(&mut self) -> anyhow::Result<()> {
        let (line, keys) = loader();
        self.out.clear();
        self.channel.write(line.as_bytes());
        self.until(6).await?;
        self.out.clear();
        self.channel.write(&keys);
        self.until(6).await?;
        let version = String::from_utf8_lossy(&self.out);
        self.old = version.split('\x05').nth(1).is_some_and(|v| v.starts_with('6'));
        self.out.clear();
        Ok(())
    }

    /// Runs console code. The outer error is a broken connection, the inner one the router's message.
    async fn run(&mut self, code: &str) -> anyhow::Result<Result<String, String>> {
        self.count += 1;
        // Numbered, so that a value containing a control character cannot end the answer early.
        let (start, end) = (format!("\x02{}\r\n", self.count), format!("\x03{}\r", self.count));
        self.out.clear();
        self.channel.write(format!(":put \"\\02{0}\";{code};:put \"\\03{0}\"\r", self.count).as_bytes());
        let mut searched = 0;
        loop {
            let find = |b: &[u8], what: &str| b.windows(what.len()).position(|w| w == what.as_bytes());
            if let Some(n) = find(&self.out[searched..], &end) {
                let done = &self.out[..searched + n];
                let from = find(done, &start).map_or(0, |n| n + start.len());
                return Ok(Ok(String::from_utf8_lossy(&done[from..]).into_owned()));
            }
            searched = self.out.len().saturating_sub(end.len());
            // A prompt followed by silence means that the script has ended.
            let stopped = at_prompt(&self.out);
            if !self.more(if stopped { Duration::from_millis(250) } else { Duration::from_secs(60) }).await? {
                if !stopped { bail!("the router did not answer within a minute") }
                let message = problem(&String::from_utf8_lossy(&self.out));
                self.load().await?;
                return Ok(Err(message));
            }
        }
    }

    /// Runs one command written as for the API.
    pub async fn call(&mut self, words: &[String]) -> anyhow::Result<Result<Listing, String>> {
        let Some((menu, verb)) = words.first().and_then(|w| command(w)) else { return Ok(Err("this is not a RouterOS command".into())) };
        if verb == "print" {
            return Ok(self.run(&list_code(&menu, self.old)).await?.map(|o| listing(&o)).map_err(|e| {
                let missing = ["bad command name", "bad parameter", "syntax error", "expected"].iter().any(|p| e.starts_with(p));
                if missing { "This router does not have this section.".into() } else { e }
            }));
        }
        let steps = match change_code(&menu, verb, &words[1..]) { Ok(s) => s, Err(e) => return Ok(Err(e)) };
        for (code, other) in steps {
            let Err(first) = self.run(&code).await? else { continue };
            let Some(other) = other else { return Ok(Err(first)) };
            if self.run(&other).await?.is_err() { return Ok(Err(first)) }
        }
        Ok(Ok(Listing { rows: vec![], total: None }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(w: &[&str]) -> Vec<String> { w.iter().map(|w| (*w).to_owned()).collect() }

    #[test]
    fn values_cannot_carry_commands() {
        assert_eq!(quoted("a\"; /system reboot; $x é\n"), r#""a\22\3B\20\2Fsystem\20reboot\3B\20\24x\20\C3\A9\0A""#);
        assert_eq!(command("/ip/dhcp-server/lease/print"), Some(("/ip dhcp-server lease".into(), "print")));
        for bad in ["", "/", "/print", "ip/print", "/ip//print", "/ip;x/print", "/ip address/print", "/ip/print;", "/ip/PRINT"] { assert_eq!(command(bad), None, "{bad}"); }
        let code = |w: &[&str]| change_code("/ip address", "set", &words(w));
        for bad in [&["=.id=1"][..], &["=.id=*"], &["=.id=*1 x"], &["=.id=*1", "=a b=1"], &["=.id=*1", "==1"], &["=.id=*1", "x"], &["=comment=x"]] { assert!(code(bad).is_err(), "{bad:?}"); }
    }

    #[test]
    fn changes_become_console_commands() {
        let got = change_code("/ip address", "set", &words(&["=.id=*A", "=disabled=true", "=comment=true", "=network="])).unwrap();
        assert_eq!(got, [
            (r#"/ip address set *A disabled="yes" comment="true""#.into(), None),
            (r#"/ip address set *A network="""#.into(), Some("/ip address unset *A network".into())),
        ]);
        assert_eq!(change_code("/ip arp", "remove", &words(&["=.id=*1F"])).unwrap()[0].0, "/ip arp remove *1F");
        assert_eq!(change_code("/ip arp", "add", &words(&["=address=10.0.0.1"])).unwrap()[0].0, r#"/ip arp add address="10\2E0\2E0\2E1""#);
        assert!(change_code("/ip arp", "remove", &[]).is_err() && change_code("/system", "reboot", &[]).is_err());
    }

    #[test]
    fn lists_are_read_past_unrelated_text() {
        let out = "\r\n12:00:01 echo: system,error x\r\n\x01.id\x1F*1\x1Ename\x1Fa=b\r\nc\x1Elist\x1F\x1Cx;y\x1E\x1D\r\n\x01.id\x1F*2\x1Ename\x1Fe;f\x1E\x1D\r\n\x11\x1D\r\n\
            \x01.id\x1F*2\x1Ename\x1Fother\x1Ebytes\x1F7\x1E\x1D\r\n\x0Edisabled=*1;*3\x1D\r\n\x0Erunning=*2\x1D\r\n";
        let l = listing(out);
        let row = |p: &[(&str, &str)]| -> Row { p.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect() };
        assert_eq!(l.rows, [
            row(&[(".id", "*1"), ("name", "a=b\nc"), ("list", "x,y"), ("disabled", "true")]),
            row(&[(".id", "*2"), ("name", "e;f"), ("bytes", "7"), ("disabled", "false"), ("running", "true")]),
        ]);
        // RouterOS 6 writes ids in lower case here.
        assert_eq!(get(&listing("\x01.id\x1F*5E1\x1E\x1D\x0Edisabled=*5e1\x1D").rows[0], "disabled"), Some("true"));
        let single = listing("\x01uptime\x1F1d\x1E\x1D\r\n\x01version\x1F7.1\x1E\x1D\r\n\x041502\x1D\r\n");
        assert_eq!((single.rows, single.total), (vec![row(&[("uptime", "1d"), ("version", "7.1")])], Some(1502)));
    }

    #[test]
    fn prompts_and_errors() {
        assert!(at_prompt(b"x\r\n\r\r\r\x1b[9999B\x1b[K[\x1b[m\x1b[36mamy\x1b[m@\x1b[m\x1b[32mCHR\x1b[m] > "));
        assert!(!at_prompt(b"[admin@CHR] > :put 1") && !at_prompt(b"comment] > ") && !at_prompt(b""));
        assert_eq!(problem("\x021\r\ninvalid value for argument address\r\n17:38:43 echo: system,error,critical login failure\r\n\r\r\r[a@b] > "), "invalid value for argument address");
        assert_eq!(problem("\x021\r\nbad command name wireguard (line 1 column 91)\n\r[a@b] > "), "bad command name wireguard");
        let (line, keys) = loader();
        assert!(line.len() < 250 && keys.iter().all(|k| (40..127).contains(k)), "{}", line.len());
    }
}
