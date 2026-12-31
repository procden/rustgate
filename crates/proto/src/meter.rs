//! How much of a plan is used, for each agent on a server.
//!
//! Codex notes it down by itself. Claude Code tells it only to its status line, so a small script goes there if the
//! user wants that. No sign-in data is read, and nobody but the user's own server is asked.

use std::collections::HashMap;

use anyhow::{Context as _, Result, bail, ensure};
use serde_json::{Value, json};

use crate::{agents::Kind, direct::{quoted, sh}, ssh::Site};

#[derive(Clone, Debug, PartialEq)]
pub struct Limit {
    /// How long the window is; 0 for a limit on spending.
    pub minutes: u64,
    pub percent: f64,
    /// Seconds since 1970.
    pub resets: Option<i64>,
    /// Dollars spent and allowed.
    pub money: Option<(f64, f64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Told {
    Known,
    /// It could tell once RustGate's script is its status line.
    Off,
    /// It will tell with its next answer.
    Soon,
    /// It does not tell this to other programs.
    Never,
}

/// What an agent's account has used of its plan.
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub kind: Kind,
    pub plan: Option<String>,
    pub limits: Vec<Limit>,
    /// When this was true, in seconds since 1970.
    pub at: Option<i64>,
    pub told: Told,
    /// RustGate's script is in place.
    pub meter: bool,
}

/// The name of a window in what Claude Code says, and its minutes.
const WINDOWS: [(&str, u64); 3] = [("five_hour", 300), ("seven_day", 10_080), ("spend_limit", 0)];

/// What every session of Claude Code was last told, one line for each: the time and the limits.
pub(crate) fn claude(lines: &[&str]) -> (Vec<Limit>, Option<i64>) {
    let told: Vec<(i64, Value)> = lines.iter().filter_map(|l| { let (at, v) = l.split_once(' ')?; Some((at.parse().ok()?, serde_json::from_str(v).ok()?)) }).collect();
    let mut at = None;
    let limits = WINDOWS.iter().filter_map(|(name, minutes)| {
        // A session that rests repeats old numbers, so the time alone does not tell which are right. Within one window they only grow.
        let all = told.iter().filter_map(|(at, v)| {
            let w = &v[name];
            let money = w["used_usd"].as_f64().zip(w["limit_usd"].as_f64());
            Some((*at, Limit { minutes: *minutes, percent: w["used_percentage"].as_f64()?, resets: w["resets_at"].as_i64(), money }))
        });
        let (t, l) = all.max_by(|(s, a), (t, b)| a.resets.cmp(&b.resets).then(a.percent.total_cmp(&b.percent)).then(s.cmp(t)))?;
        at = at.max(Some(t));
        Some(l)
    }).collect();
    (limits, at)
}

/// The limits in a note of Codex.
pub(crate) fn codex(v: &Value) -> Option<Account> {
    let r = &v["payload"]["rate_limits"];
    let limits: Vec<_> = ["primary", "secondary"].iter().filter_map(|k| { let l = &r[k]; Some(Limit { percent: l["used_percent"].as_f64()?, minutes: l["window_minutes"].as_u64().unwrap_or(0), resets: l["resets_at"].as_i64(), money: None }) }).collect();
    if limits.is_empty() { return None }
    Some(Account { kind: Kind::Codex, plan: r["plan_type"].as_str().filter(|p| p.len() < 30 && p.chars().all(|c| c.is_ascii_alphanumeric() || "_- ".contains(c))).map(str::to_owned), limits, at: v["timestamp"].as_str().and_then(seconds), told: Told::Known, meter: false })
}

/// `2026-12-31T19:15:44.123Z` in seconds since 1970.
fn seconds(t: &str) -> Option<i64> {
    let n = |a: usize, b: usize| t.get(a..b)?.parse::<i64>().ok();
    let (y, m, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    // Counted from March, so that a leap day is the last of its year.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 1 - 719_468;
    Some(days * 86_400 + n(11, 13)? * 3600 + n(14, 16)? * 60 + n(17, 19)?)
}

const OURS: &str = "rustgate/claude/status.sh";

/// The settings of Claude Code with RustGate's script in them or without it, and the command it stands in front of.
/// Everything else stays as it is.
fn settings(text: &str, before: &str, dir: &str, on: bool) -> Result<(String, String)> {
    let mut v: Value = if text.trim().is_empty() { json!({}) } else { serde_json::from_str(text).context("the settings of Claude Code on this server cannot be read")? };
    let all = v.as_object_mut().context("the settings of Claude Code on this server cannot be read")?;
    let now = all.get("statusLine").and_then(|s| s["command"].as_str()).unwrap_or("").to_owned();
    let before = if now.contains(OURS) { before.to_owned() } else { now.clone() };
    if on {
        let command = format!("sh {}", quoted(&format!("{dir}/status.sh")));
        match all.get_mut("statusLine").and_then(Value::as_object_mut) {
            Some(s) => { s.insert("type".into(), "command".into()); s.insert("command".into(), command.into()); }
            None => { all.insert("statusLine".into(), json!({ "type": "command", "command": command })); }
        }
    } else if now.contains(OURS) {
        if before.is_empty() { all.shift_remove("statusLine"); } else { all["statusLine"]["command"] = before.clone().into() }
    }
    Ok((serde_json::to_string_pretty(&v)? + "\n", before))
}

const READ: &str = r#"export LC_ALL=C
f="${CLAUDE_CONFIG_DIR:-$HOME/.claude}/settings.json"; f=$(readlink -f "$f" 2>/dev/null || echo "$f")
d="${XDG_DATA_HOME:-$HOME/.local/share}/rustgate/claude"
echo "$f"; echo "$d"; cksum < "$f" 2>/dev/null || echo none
echo "RG:before"; cat "$d/before" 2>/dev/null; echo; echo "RG:settings"; cat "$f" 2>/dev/null; echo; echo "RG:end""#;

/// What to run, and what to give it, once `READ` has answered.
fn change(told: &str, on: bool) -> Result<(String, String)> {
    let odd = "the server answers with something else";
    let (head, rest) = told.split_once("RG:before\n").context(odd)?;
    let (before, rest) = rest.split_once("\nRG:settings\n").context(odd)?;
    let text = rest.strip_suffix("\nRG:end\n").context(odd)?;
    let mut head = head.lines();
    let (file, dir, sum) = (head.next().context(odd)?, head.next().context(odd)?, head.next().context(odd)?);
    ensure!(file.starts_with('/') && dir.starts_with('/') && dir.ends_with("/rustgate/claude"), odd);
    let (new, before) = settings(text, before.trim_end(), dir, on)?;
    let (f, d) = (quoted(file), quoted(dir));
    let first = if on { format!(r#"mkdir -p {d} "$(dirname {f})" && printf '%s' {} > {d}/status.sh && printf '%s' {} > {d}/before || exit 1"#, quoted(include_str!("meter.sh")), quoted(&before)) } else { String::new() };
    let last = if on { String::new() } else { format!("rm -rf {d}") };
    // Someone else may have saved the file in the meantime, and then nothing is written.
    Ok((format!(r#"export LC_ALL=C; umask 077; now=$(cksum < {f} 2>/dev/null || echo none)
[ "$now" = {sum} ] || {{ echo RG:changed; exit 0; }}
{first}
t={f}.rustgate; if [ -e {f} ]; then cp -p {f} "$t" || exit 1; fi
cat > "$t" && mv -f "$t" {f} || exit 1
{last}
echo RG:done"#, sum = quoted(sum)), new))
}

/// Lets Claude Code on this server tell its limits, or stops that and puts everything back.
pub(crate) async fn set(site: &Site, on: bool) -> Result<()> {
    let gone = "the connection broke";
    for _ in 0..3 {
        let told = sh(site, READ, &[]).await?.context(gone)?;
        let (script, new) = change(&told, on)?;
        if sh(site, &script, new.as_bytes()).await?.context(gone)?.contains("RG:done") { return Ok(()) }
    }
    bail!("the settings of Claude Code are being changed by someone else right now")
}

/// One account for each kind of agent that is there.
pub(crate) fn accounts(kinds: &[Kind], known: &HashMap<Kind, Account>) -> Vec<Account> {
    kinds.iter().map(|k| known.get(k).cloned().unwrap_or(Account { kind: *k, plan: None, limits: vec![], at: None, told: match k { Kind::Claude => Told::Off, Kind::Codex => Told::Soon, _ => Told::Never }, meter: false })).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_right_numbers() {
        let l = |p: f64, r: i64| format!(r#"{{"five_hour":{{"used_percentage":{p},"resets_at":{r}}}}}"#);
        // The newest line comes from a session that has rested since before the others.
        let lines = [format!("100 {}", l(20.0, 5000)), format!("90 {}", l(35.5, 5000)), format!("95 {}", l(90.0, 4000)), "x".into(), "7 {".into()];
        let lines: Vec<_> = lines.iter().map(String::as_str).collect();
        assert_eq!(claude(&lines), (vec![Limit { minutes: 300, percent: 35.5, resets: Some(5000), money: None }], Some(90)));
        let (l, _) = claude(&[r#"5 {"seven_day":{"used_percentage":1},"spend_limit":{"used_percentage":62.8,"resets_at":9,"used_usd":314.12,"limit_usd":500,"period":"monthly"}}"#]);
        assert_eq!((l.len(), l[1].money), (2, Some((314.12, 500.0))));
        assert_eq!([seconds("1970-01-01T00:00:00Z"), seconds("2024-02-29T12:30:05.9Z"), seconds("2026-12-31T19:15:44.123Z"), seconds("soon")], [Some(0), Some(1_709_209_805), Some(1_798_744_544), None]);
    }

    #[test]
    fn leaves_other_settings_alone() {
        let mine = "{\"z\":1,\"statusLine\":{\"type\":\"command\",\"command\":\"~/my line.sh | cat\",\"padding\":2},\"a\":[true]}";
        let (on, before) = settings(mine, "", "/h/x/rustgate/claude", true).unwrap();
        assert_eq!(before, "~/my line.sh | cat");
        assert!(on.find("\"z\"") < on.find("statusLine") && on.find("statusLine") < on.find("\"a\"") && on.contains("\"padding\": 2") && on.contains("sh '/h/x/rustgate/claude/status.sh'"));
        // A second time changes nothing and does not put the script in front of itself.
        assert_eq!(settings(&on, &before, "/h/x/rustgate/claude", true).unwrap(), (on.clone(), before.clone()));
        let (off, _) = settings(&on, &before, "/h/x/rustgate/claude", false).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&off).unwrap(), serde_json::from_str::<Value>(mine).unwrap());
        assert_eq!(settings(&settings("", "", "/d", true).unwrap().0.replace("/d/", "/rustgate/claude/"), "", "/d", false).unwrap().0, "{}\n");
        // Changed by hand since: that is not undone.
        assert_eq!(serde_json::from_str::<Value>(&settings(mine, "old", "/d", false).unwrap().0).unwrap(), serde_json::from_str::<Value>(mine).unwrap());
        assert!(settings("{ // a comment\n}", "", "/d", true).is_err() && settings("[]", "", "/d", true).is_err());
    }

    /// The scripts themselves, in a home folder of their own.
    #[cfg(target_os = "linux")]
    #[test]
    fn turns_on_tells_and_turns_off() {
        use std::{io::Write as _, process::{Command, Stdio}};
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("it's home");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        let file = home.join(".claude/settings.json");
        let mine = "{\n  \"model\": \"x\",\n  \"statusLine\": {\n    \"type\": \"command\",\n    \"command\": \"echo \\\"mine $(wc -c)\\\"\"\n  }\n}\n";
        std::fs::write(&file, mine).unwrap();
        let run = |script: &str, input: &str| {
            let mut c = Command::new("sh").arg("-c").arg(script).env("HOME", &home).env_remove("XDG_DATA_HOME").env_remove("CLAUDE_CONFIG_DIR").env_remove("CODEX_HOME").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            let _ = c.stdin.take().unwrap().write_all(input.as_bytes());
            String::from_utf8(c.wait_with_output().unwrap().stdout).unwrap()
        };
        let set = |on| { let (script, new) = change(&run(READ, ""), on).unwrap(); run(&script, &new) };
        let usage = || run(include_str!("usage.sh"), "");
        assert_eq!((set(true).trim(), set(true).trim()), ("RG:done", "RG:done"));
        assert!(usage().contains("RG:meter"));
        let command = serde_json::from_str::<Value>(&std::fs::read_to_string(&file).unwrap()).unwrap()["statusLine"]["command"].as_str().unwrap().to_owned();
        let said = r#"{"session_id":"ab-1","model":{"id":"m"},"note":"\"rate_limits\":{}","rate_limits":{"five_hour":{"used_percentage":23.5,"resets_at":1738425600},
            "seven_day":{"used_percentage":41.2,"resets_at":1738857600}},"cwd":"/secret/place"}"#;
        // The line that was there before still gets everything and still shows what it did.
        assert_eq!(run(&command, said).trim(), format!("mine {}", said.len()));
        run(&command, r#"{"session_id":"ab-2","model":{"id":"m"}}"#);
        let told = usage();
        assert!(!told.contains("secret"));
        let lines: Vec<_> = told.lines().filter(|l| !l.starts_with("RG:")).collect();
        assert_eq!((lines.len(), claude(&lines).0.iter().map(|l| l.percent).collect::<Vec<_>>()), (1, vec![23.5, 41.2]), "{told}");
        // Someone else saves the file at the same moment.
        let (script, new) = change(&run(READ, ""), false).unwrap();
        std::fs::write(&file, std::fs::read_to_string(&file).unwrap().replace("\"x\"", "\"yy\"")).unwrap();
        assert_eq!(run(&script, &new).trim(), "RG:changed");
        assert_eq!(set(false).trim(), "RG:done");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), mine.replace("\"x\"", "\"yy\""));
        assert!(!home.join(".local/share/rustgate/claude").exists() && !usage().contains("RG:meter"));
    }
}
