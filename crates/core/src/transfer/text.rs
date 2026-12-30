//! `.rdp` files, PuTTY registry exports and OpenSSH client configuration.

use std::collections::HashSet;

use zeroize::Zeroizing;

use super::{OutFile, Parsed, TransferError, split_host_port};
use crate::model::{Connection, Protocol, host_port};

pub(super) fn parse_rdp(name: &str, text: &str) -> Result<Parsed, TransferError> {
    let mut c = Connection::new(Protocol::Rdp);
    c.name = name.into();
    let mut port = None;
    let mut out = Parsed::default();
    for line in text.lines() {
        let mut parts = line.trim().splitn(3, ':');
        let (Some(key), Some(_), Some(value)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let on = value.trim() == "1";
        match key.to_ascii_lowercase().as_str() {
            "full address" => {
                let (host, p) = split_host_port(value);
                c.host = host;
                port = port.or(p);
            }
            "server port" => port = value.trim().parse().ok(),
            "username" => match value.split_once('\\') {
                Some((d, u)) => (c.domain, c.username) = (d.into(), u.into()),
                None => c.username = value.into(),
            },
            "domain" => c.domain = value.into(),
            "redirectclipboard" => c.rdp.clipboard = on,
            "audiomode" => c.rdp.sound = value.trim() == "0",
            "administrative session" => c.rdp.admin_session = on,
            "gatewayhostname" => c.rdp.gateway_host = value.into(),
            // Encrypted for one Windows user on one computer.
            "password 51" => out.locked_passwords += 1,
            _ => {}
        }
    }
    c.port = port.unwrap_or(3389);
    out.connections.push(c);
    Ok(out)
}

/// One line of a settings file: a line break in a value would add settings of its own.
fn line(s: &str) -> String { s.chars().filter(|c| !c.is_control()).collect() }

pub(super) fn write_rdp(items: &[Connection]) -> Vec<OutFile> {
    let mut used = HashSet::new();
    items.iter().map(|c| {
        let user = if c.domain.is_empty() { c.username.clone() } else { format!("{}\\{}", c.domain, c.username) };
        let mut t = format!("full address:s:{}\r\n", line(&host_port(&c.host, c.port)));
        if !user.is_empty() { t += &format!("username:s:{}\r\n", line(&user)) }
        t += &format!("redirectclipboard:i:{}\r\naudiomode:i:{}\r\nadministrative session:i:{}\r\n", u8::from(c.rdp.clipboard), if c.rdp.sound { 0 } else { 2 }, u8::from(c.rdp.admin_session));
        t += &format!("dynamic resolution:i:{}\r\nauthentication level:i:2\r\n", u8::from(c.rdp.dynamic_resolution));
        t += &format!("session bpp:i:{}\r\n", c.rdp.colors);
        if !c.rdp.dynamic_resolution && c.rdp.width > 0 { t += &format!("desktopwidth:i:{}\r\ndesktopheight:i:{}\r\n", c.rdp.width, c.rdp.height) }
        if !c.rdp.gateway_host.is_empty() { t += &format!("gatewayhostname:s:{}\r\ngatewayusagemethod:i:1\r\ngatewayprofileusagemethod:i:1\r\n", line(&c.rdp.gateway_host)) }
        // UTF-16 with a mark, as mstsc writes it.
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(t.encode_utf16().flat_map(u16::to_le_bytes));
        let base = file_name(c.display_name());
        let mut name = format!("{base}.rdp");
        for n in 2.. { if used.insert(name.to_lowercase()) { break } name = format!("{base} ({n}).rdp") }
        OutFile { name, bytes: Zeroizing::new(bytes) }
    }).collect()
}

/// A name Windows accepts, that cannot lead to another folder.
fn file_name(s: &str) -> String {
    let s: String = s.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).take(100).collect();
    let s = s.trim().trim_end_matches(['.', ' ']);
    let device = s.split('.').next().unwrap_or_default().to_uppercase();
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL") || device.len() == 4 && (device.starts_with("COM") || device.starts_with("LPT"));
    if s.is_empty() { "connection".into() } else if reserved { format!("_{s}") } else { s.into() }
}

pub(super) fn parse_putty(text: &str) -> Result<Parsed, TransferError> {
    let mut out = Parsed::default();
    let mut current: Option<(Connection, String)> = None;
    let mut finish = |c: Option<(Connection, String)>| if let Some((c, kind)) = c {
        if kind != "ssh" { out.skipped.push(format!("{}: {kind} is not supported", c.name)) }
        else if !(c.host.is_empty() && c.name == "Default Settings") { out.connections.push(c) }
    };
    for l in text.lines().map(str::trim) {
        if let Some(key) = l.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            finish(current.take());
            if let Some((_, name)) = key.split_once("PuTTY\\Sessions\\") {
                let mut c = Connection::new(Protocol::Ssh);
                c.name = percent_decode(name);
                current = Some((c, "ssh".into()));
            }
            continue;
        }
        let (Some((c, kind)), Some((k, v))) = (&mut current, l.split_once('=')) else { continue };
        let text = v.trim_matches('"').replace("\\\\", "\\").replace("\\\"", "\"");
        match k.trim_matches('"') {
            "HostName" => match text.rsplit_once('@') {
                Some((u, h)) => (c.username, c.host) = (u.into(), h.into()),
                None => c.host = text,
            },
            "PortNumber" => if let Some(p) = v.strip_prefix("dword:").and_then(|h| u16::from_str_radix(h.trim_start_matches('0'), 16).ok()) { c.port = p },
            "UserName" if !text.is_empty() => c.username = text,
            "PublicKeyFile" => c.ssh.key_path = text,
            "Protocol" if !text.is_empty() => *kind = text,
            _ => {}
        }
    }
    finish(current);
    Ok(out)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (vec![], 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).unwrap_or_else(|e| e.into_bytes().iter().map(|b| char::from(*b)).collect())
}

pub(super) fn parse_ssh_config(text: &str) -> Result<Parsed, TransferError> {
    let mut out = Parsed::default();
    let mut current: Vec<Connection> = vec![];
    for l in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let (k, v) = l.split_once(|c: char| c.is_whitespace() || c == '=').unwrap_or((l, ""));
        let v = v.trim_start_matches(|c: char| c.is_whitespace() || c == '=').trim().trim_matches('"');
        match k.to_ascii_lowercase().as_str() {
            "host" => {
                out.connections.append(&mut current);
                // Patterns set defaults for other entries; they are not servers.
                current = v.split_whitespace().filter(|h| !h.contains(['*', '?', '!'])).map(|h| {
                    let mut c = Connection::new(Protocol::Ssh);
                    (c.name, c.host) = (h.into(), h.into());
                    c
                }).collect();
            }
            "match" => out.connections.append(&mut current),
            "hostname" => for c in &mut current { c.host = v.replace("%h", &c.name) },
            "user" => for c in &mut current { c.username = v.into() },
            "port" => for c in &mut current { if let Ok(p) = v.parse() { c.port = p } },
            "identityfile" => for c in &mut current { if c.ssh.key_path.is_empty() { c.ssh.key_path = v.into() } },
            _ => {}
        }
    }
    out.connections.append(&mut current);
    Ok(out)
}

pub(super) fn write_ssh_config(items: &[Connection]) -> Vec<u8> {
    let mut used = HashSet::new();
    let mut out = String::new();
    for c in items {
        let base: String = line(c.display_name()).chars().map(|c| if c.is_whitespace() || "*?!,\"#".contains(c) { '-' } else { c }).collect();
        let mut name = base.clone();
        for n in 2.. { if used.insert(name.clone()) { break } name = format!("{base}-{n}") }
        out += &format!("Host {name}\n    HostName {}\n    Port {}\n", line(&c.host), c.port);
        if !c.username.is_empty() { out += &format!("    User {}\n", line(&c.username)) }
        if !c.ssh.key_path.is_empty() { out += &format!("    IdentityFile \"{}\"\n", line(&c.ssh.key_path).replace('"', "")) }
        out.push('\n');
    }
    out.into_bytes()
}
