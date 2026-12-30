//! Small network tools.

use std::{process::Stdio, sync::{Arc, Mutex}, time::{Duration, Instant}};

use anyhow::{Context as _, bail};
use tokio::{io::{AsyncBufReadExt as _, BufReader}, net::{TcpStream, UdpSocket}, process::Command, runtime::Handle, task::JoinSet};

use crate::Task;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool { Ping, Trace, Ports, Lookup }

/// Ports people look for when the field is left empty.
pub const COMMON_PORTS: &str = "21-23, 25, 53, 80, 110, 143, 443, 445, 587, 993, 1433, 3306, 3389, 5432, 5900, 5985, 8080, 8291, 8443, 8728-8729";

#[derive(Default)]
pub struct Output { pub lines: Vec<String>, pub done: bool }

/// A tool at work. Dropping it stops the tool.
pub struct Running { pub output: Arc<Mutex<Output>>, _task: Task }

impl Running {
    pub fn start(rt: &Handle, tool: Tool, host: String, ports: String, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let output = Arc::<Mutex<Output>>::default();
        let out = output.clone();
        let task = rt.spawn(async move {
            let say = |line: String| { out.lock().expect("lock").lines.push(line); wake() };
            if let Err(e) = run(tool, host.trim(), &ports, &say).await { say(format!("{e:#}")) }
            out.lock().expect("lock").done = true;
            wake();
        });
        Self { output, _task: Task(task) }
    }
}

async fn run(tool: Tool, host: &str, ports: &str, say: &(impl Fn(String) + Sync)) -> anyhow::Result<()> {
    // The host becomes an argument of another program and must not read as an option.
    if host.is_empty() || host.starts_with(['-', '/']) || host.contains(|c: char| c.is_whitespace() || c.is_control()) { bail!("Enter a host name or an IP address") }
    match tool {
        Tool::Ping => program(if cfg!(windows) { &["ping", "-n", "5"] } else { &["ping", "-c", "5"] }, host, say).await,
        Tool::Trace => program(if cfg!(windows) { &["tracert", "-w", "1500"] } else { &["traceroute", "-w", "2"] }, host, say).await,
        Tool::Lookup => {
            let start = Instant::now();
            let mut found: Vec<String> = tokio::net::lookup_host((host, 0)).await.with_context(|| format!("{host} was not found"))?.map(|a| a.ip().to_string()).collect();
            found.dedup();
            for ip in &found { say(ip.clone()) }
            say(format!("{} in {} ms", if found.len() == 1 { "1 address".into() } else { format!("{} addresses", found.len()) }, start.elapsed().as_millis()));
            Ok(())
        }
        Tool::Ports => {
            let list = parse_ports(if ports.trim().is_empty() { COMMON_PORTS } else { ports })?;
            let ip = tokio::net::lookup_host((host, 0)).await.with_context(|| format!("{host} was not found"))?.next().context("no address")?.ip();
            say(format!("Checking {} on {ip}", if list.len() == 1 { "1 port".into() } else { format!("{} ports", list.len()) }));
            let (mut waiting, mut tasks, mut open) = (list.into_iter(), JoinSet::new(), 0);
            loop {
                while tasks.len() < 64 && let Some(p) = waiting.next() { tasks.spawn(async move { (p, tokio::time::timeout(Duration::from_secs(2), TcpStream::connect((ip, p))).await.is_ok_and(|r| r.is_ok())) }); }
                let Some(r) = tasks.join_next().await else { break };
                if let Ok((p, true)) = r { open += 1; say(format!("{p:>5}  open  {}", service(p))) }
            }
            say(if open == 0 { "No open ports found.".into() } else { format!("{open} open. The others are closed or did not answer.") });
            Ok(())
        }
    }
}

async fn program(command: &[&str], host: &str, say: &(impl Fn(String) + Sync)) -> anyhow::Result<()> {
    let mut c = Command::new(command[0]);
    c.args(&command[1..]).arg(host).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    // CREATE_NO_WINDOW: no console flashes up.
    #[cfg(windows)]
    c.creation_flags(0x0800_0000);
    let mut child = c.spawn().with_context(|| format!("{} is not installed", command[0]))?;
    let mut lines = BufReader::new(child.stdout.take().expect("piped")).split(b'\n');
    while let Some(l) = lines.next_segment().await? {
        let l = String::from_utf8_lossy(&l).trim_end().to_owned();
        if !l.is_empty() { say(l) }
    }
    child.wait().await?;
    Ok(())
}

/// Reads `22, 80, 8000-8010`.
pub fn parse_ports(text: &str) -> anyhow::Result<Vec<u16>> {
    let mut out = vec![];
    for part in text.split([',', ' ', ';']).filter(|p| !p.is_empty()) {
        let (a, b) = part.split_once('-').unwrap_or((part, part));
        let port = |s: &str| s.trim().parse::<u16>().ok().filter(|p| *p > 0).with_context(|| format!("{part} is not a port"));
        out.extend(port(a)?..=port(b)?);
    }
    out.sort_unstable();
    out.dedup();
    if out.is_empty() { bail!("Enter at least one port") }
    if out.len() > 4096 { bail!("Check at most 4096 ports at once") }
    Ok(out)
}

fn service(p: u16) -> &'static str {
    match p {
        21 => "FTP", 22 => "SSH", 23 => "Telnet", 25 | 587 => "mail (SMTP)", 53 => "DNS", 80 | 8080 => "web", 110 => "mail (POP3)", 143 | 993 => "mail (IMAP)", 443 | 8443 => "web (TLS)",
        445 => "Windows file sharing", 1433 => "SQL Server", 3306 => "MySQL", 3389 => "Remote Desktop", 5432 => "PostgreSQL", 5900 => "VNC", 5985 => "WinRM", 8291 => "WinBox", 8728 | 8729 => "RouterOS API", _ => "",
    }
}

/// How long the server takes to accept a connection.
pub async fn reach(host: &str, port: u16) -> Result<Duration, String> {
    let start = Instant::now();
    match tokio::time::timeout(Duration::from_secs(4), TcpStream::connect((host, port))).await {
        Ok(Ok(_)) => Ok(start.elapsed()),
        Ok(Err(e)) => Err(if e.kind() == std::io::ErrorKind::ConnectionRefused { "Refused".into() } else { e.to_string() }),
        Err(_) => Err("No answer".into()),
    }
}

pub fn parse_mac(text: &str) -> Option<[u8; 6]> {
    let hex: String = text.trim().chars().filter(|c| !matches!(c, ':' | '-' | '.' | ' ')).collect();
    if hex.len() != 12 || !hex.is_ascii() { return None }
    let mut out = [0; 6];
    for (i, b) in out.iter_mut().enumerate() { *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()? }
    Some(out)
}

/// Asks a sleeping computer in the local network to start.
pub async fn wake(mac: [u8; 6]) -> anyhow::Result<()> {
    let packet = [vec![0xFF; 6], mac.repeat(16)].concat();
    let s = UdpSocket::bind("0.0.0.0:0").await?;
    s.set_broadcast(true)?;
    for port in [9, 7] { s.send_to(&packet, ("255.255.255.255", port)).await?; }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_and_macs() {
        assert_eq!(parse_ports("80, 22 20-22").unwrap(), [20, 21, 22, 80]);
        assert!(parse_ports(COMMON_PORTS).is_ok());
        for bad in ["", "0", "x", "70000", "1-5000", "5-1"] { assert!(parse_ports(bad).is_err(), "{bad}") }
        let mac = Some([0x48, 0xA9, 0x8A, 0, 0, 1]);
        assert_eq!([parse_mac("48:a9:8A:00:00:01"), parse_mac("48-A9-8A-00-00-01"), parse_mac("48a98a000001")], [mac, mac, mac]);
        assert_eq!([parse_mac("48:A9"), parse_mac("zz:zz:zz:zz:zz:zz"), parse_mac("")], [None; 3]);
    }

    #[test]
    fn finds_an_open_port() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let r = Running::start(rt.handle(), Tool::Ports, "127.0.0.1".into(), port.to_string(), || {});
        while !r.output.lock().unwrap().done { std::thread::sleep(Duration::from_millis(5)) }
        assert!(r.output.lock().unwrap().lines[1].starts_with(&format!("{port:>5}  open")));
        assert!(rt.block_on(reach("127.0.0.1", port)).is_ok());
        let r = Running::start(rt.handle(), Tool::Ping, "-f".into(), String::new(), || {});
        while !r.output.lock().unwrap().done { std::thread::sleep(Duration::from_millis(5)) }
        assert!(r.output.lock().unwrap().lines[0].contains("Enter a host"));
    }
}
