//! Files exported by Devolutions Remote Desktop Manager (`.rdm`, `.xml`, `.json`).
//!
//! Devolutions does not publish the schema and settings moved between versions, so entries are
//! read as flat lists of settings and each value is looked for in every place it is known to be.

use std::collections::HashMap;

use quick_xml::{Reader, events::Event};
use serde_json::Value;

use super::{Parsed, TransferError, csv, split_host_port};
use crate::{model::{Connection, Protocol}, secret::Secret};

/// Settings of one entry: lower-case path below the entry (`rdp/username`) and text.
type Entry = Vec<(String, String)>;

const MAX_DEPTH: usize = 64;

pub(super) fn parse(text: &str) -> Result<Parsed, TransferError> {
    let text = text.trim_start();
    let entries = if text.starts_with('<') { xml(text)? } else if text.starts_with(['{', '[']) {
        let v: Value = serde_json::from_str(text).map_err(invalid)?;
        let mut out = vec![];
        json(&v, 0, &mut out);
        out
    } else { vec![] };
    if entries.is_empty() {
        return Err(TransferError::Unsupported(
            "no Remote Desktop Manager entries found. If the file was exported with a master key, export it again without one",
        ));
    }
    let mut credentials = HashMap::new();
    for e in &entries {
        if kind(e).contains("credential") && let Some(id) = get(e, &["id"]) { credentials.insert(id.to_lowercase(), e); }
    }
    let mut out = Parsed::default();
    for e in &entries { entry(e, &credentials, &mut out) }
    Ok(out)
}

fn invalid(e: impl std::fmt::Display) -> TransferError { TransferError::Invalid("Remote Desktop Manager", e.to_string()) }

fn xml(text: &str) -> Result<Vec<Entry>, TransferError> {
    let mut reader = Reader::from_str(text);
    let (mut path, mut out, mut current): (Vec<String>, Vec<Entry>, Option<(usize, Entry)>) = (vec![], vec![], None);
    let mut value = String::new();
    loop {
        match reader.read_event().map_err(invalid)? {
            Event::Start(e) => {
                path.push(e.local_name().as_ref().to_lowercase());
                if path.len() > MAX_DEPTH { return Err(invalid("too deeply nested")) }
                value.clear();
                if current.is_none() && path.last().is_some_and(|p| p == "connection") { current = Some((path.len(), vec![])) }
            }
            Event::Text(t) => value.push_str(&t),
            Event::CData(t) => value.push_str(&t),
            // Entities such as &amp; arrive on their own.
            Event::GeneralRef(r) => match r.resolve_char_ref().map_err(invalid)? {
                Some(c) => value.push(c),
                None => value.push_str(quick_xml::escape::resolve_predefined_entity(&r).unwrap_or_default()),
            },
            Event::End(_) => {
                if let Some((depth, entry)) = &mut current {
                    if path.len() == *depth {
                        out.push(std::mem::take(entry));
                        current = None;
                    } else if !value.trim().is_empty() { entry.push((path[*depth..].join("/"), value.trim().to_owned())) }
                }
                value.clear();
                path.pop();
            }
            Event::Eof => return Ok(out),
            _ => {}
        }
    }
}

fn json(v: &Value, depth: usize, out: &mut Vec<Entry>) {
    if depth > MAX_DEPTH { return }
    match v {
        Value::Array(a) => a.iter().for_each(|v| json(v, depth + 1, out)),
        Value::Object(o) if o.keys().any(|k| k.eq_ignore_ascii_case("ConnectionType")) => {
            let mut e = vec![];
            flatten(v, "", depth, &mut e);
            out.push(e);
        }
        Value::Object(o) => o.values().for_each(|v| json(v, depth + 1, out)),
        _ => {}
    }
}

fn flatten(v: &Value, path: &str, depth: usize, out: &mut Entry) {
    if depth > MAX_DEPTH { return }
    let text = match v {
        Value::Object(o) => {
            for (k, v) in o { flatten(v, &if path.is_empty() { k.to_lowercase() } else { format!("{path}/{}", k.to_lowercase()) }, depth + 1, out) }
            return;
        }
        Value::Array(a) => return a.iter().for_each(|v| flatten(v, path, depth + 1, out)),
        Value::String(s) => s.trim().to_owned(),
        Value::Null => return,
        other => other.to_string(),
    };
    if !text.is_empty() { out.push((path.into(), text)) }
}

fn get<'a>(e: &'a Entry, paths: &[&str]) -> Option<&'a str> {
    paths.iter().find_map(|p| e.iter().find(|(k, _)| k == p)).map(|(_, v)| v.as_str())
}

fn kind(e: &Entry) -> String { get(e, &["connectiontype"]).unwrap_or_default().to_lowercase() }

fn on(e: &Entry, paths: &[&str]) -> bool { get(e, paths).is_some_and(|v| v.eq_ignore_ascii_case("true")) }

fn entry(e: &Entry, credentials: &HashMap<String, &Entry>, out: &mut Parsed) {
    let name = get(e, &["name"]).unwrap_or_default();
    let kind = kind(e);
    if ["group", "folder", "credential", "document", "contact", "information", "template"].iter().any(|k| kind.contains(k)) { return }

    // WinBox has no entry type of its own: people store it as an add-on or a command line.
    let command = e.iter().map(|(_, v)| v.as_str()).find(|v| v.to_lowercase().contains("winbox"));
    let section = |s: &str| e.iter().any(|(k, _)| k.starts_with(s));
    let protocol = if command.is_some() || kind.contains("mikrotik") { Some(Protocol::Mikrotik) }
        else if kind.contains("tunnel") || kind.contains("portforward") { None }
        else if let Some(p) = csv::protocol(&kind) { Some(p) }
        else if kind.contains("putty") { (!get(e, &["putty/protocol"]).is_some_and(|p| p.to_lowercase().contains("telnet"))).then_some(Protocol::Ssh).or(Some(Protocol::Telnet)) }
        // JSON may give the type as a number; the section that holds its settings tells it apart.
        else if kind.is_empty() || kind.bytes().all(|b| b.is_ascii_digit()) {
            if section("terminal/") { Some(Protocol::Ssh) } else if section("vnc/") { Some(Protocol::Vnc) } else if section("rdp/") { Some(Protocol::Rdp) } else { None }
        } else { None };
    let Some(protocol) = protocol else {
        let kind = get(e, &["connectiontype"]).unwrap_or("unknown type");
        out.skipped.push(format!("{}: {kind} is not supported", if name.is_empty() { "Unnamed" } else { name }));
        return;
    };

    let mut c = Connection::new(protocol);
    c.name = name.into();
    c.folder = get(e, &["group"]).unwrap_or_default().replace('/', "-").replace('\\', "/");
    c.notes = get(e, &["description"]).unwrap_or_default().into();
    c.tags = get(e, &["keywords", "tags"]).unwrap_or_default().into();
    c.mac = get(e, &["mac", "macaddress", "metainformation/mac"]).unwrap_or_default().into();
    if protocol == Protocol::Ftp { c.files.security = crate::model::FtpSecurity::Plain }
    c.favorite = on(e, &["isfavorite", "favorite"]);

    let own: &[&str] = match protocol {
        Protocol::Rdp => &["rdp/host", "rdp/hostname"],
        Protocol::Ssh => &["terminal/host", "terminal/hostname", "ssh/host", "sshshell/host", "putty/host", "putty/hostname"],
        Protocol::Vnc => &["vnc/host", "vnc/hostname", "vnc/url"],
        Protocol::Sftp => &["sftp/host", "sftp/hostname"],
        Protocol::Ftp => &["ftp/host", "ftp/hostname"],
        Protocol::Telnet => &["terminal/host", "terminal/hostname", "telnet/host", "putty/host"],
        Protocol::Web => &["web/url", "webbrowser/url", "webbrowserurl"],
        Protocol::Mikrotik => &[],
    };
    let address = get(e, own).or_else(|| get(e, &["url", "host", "hostname"])).or_else(|| {
        // Somewhere else, but not the address of a gateway, proxy or VPN.
        e.iter().find(|(k, _)| k.rsplit('/').next().is_some_and(|l| matches!(l, "host" | "hostname" | "computername" | "server" | "ipaddress"))
            && !["gateway", "proxy", "vpn", "tunnel", "metainformation"].iter().any(|w| k.contains(w))).map(|(_, v)| v.as_str())
    });
    let (host, port) = if protocol == Protocol::Web { (address.unwrap_or_default().to_owned(), None) } else { split_host_port(address.unwrap_or_default().trim_start_matches("ssh://").trim_start_matches("vnc://").trim_start_matches("rdp://").trim_start_matches("sftp://").trim_start_matches("ftp://").trim_end_matches('/')) };
    c.host = host;
    let section_port: &[&str] = match protocol {
        Protocol::Rdp => &["rdp/port"],
        Protocol::Ssh => &["terminal/hostport", "terminal/port", "ssh/port", "putty/port"],
        Protocol::Vnc => &["vnc/port", "vnc/hostport"],
        Protocol::Sftp => &["sftp/port"],
        Protocol::Ftp => &["ftp/port"],
        Protocol::Telnet => &["terminal/hostport", "terminal/port", "telnet/port", "putty/port"],
        Protocol::Web => &[],
        Protocol::Mikrotik => &["addon/port"],
    };
    let port = port.or_else(|| get(e, section_port).or_else(|| get(e, &["hostport", "port"])).and_then(|p| p.parse().ok()).filter(|p| *p != 0));
    match port {
        Some(p) if protocol == Protocol::Mikrotik => c.mikrotik.winbox_port = p,
        Some(p) => c.port = p,
        None => {}
    }

    const USER: &[&str] = &["username", "rdp/username", "terminal/username", "vnc/username", "ssh/username", "putty/username", "sftp/username", "ftp/username", "telnet/username", "web/username", "credentials/username", "addon/username"];
    const DOMAIN: &[&str] = &["domain", "rdp/domain", "credentials/domain"];
    const PASSWORD: &[&str] = &["password", "rdp/password", "terminal/password", "vnc/password", "ssh/password", "sftp/password", "ftp/password", "web/password", "credentials/password"];
    let linked = get(e, &["credentialconnectionid"]).and_then(|id| credentials.get(&id.to_lowercase()).copied());
    let find = |paths: &[&str]| get(e, paths).or_else(|| linked.and_then(|l| get(l, paths))).unwrap_or_default().to_owned();
    (c.username, c.domain) = (find(USER), find(DOMAIN));
    c.password = Secret::new(find(PASSWORD));
    if protocol == Protocol::Mikrotik && let Some(line) = command { winbox_command(line, &mut c) }
    if c.domain.is_empty() && protocol == Protocol::Rdp && let Some((d, u)) = c.username.clone().split_once('\\') { (c.domain, c.username) = (d.into(), u.into()) }
    // RDM encrypts saved passwords with its own key.
    let locked = |e: &Entry| e.iter().any(|(k, _)| k.ends_with("safepassword"));
    if c.password.is_empty() && (locked(e) || linked.is_some_and(locked)) { out.locked_passwords += 1 }

    c.rdp.gateway_host = get(e, &["rdp/gatewayhostname", "gatewayhostname"]).unwrap_or_default().into();
    c.rdp.admin_session = on(e, &["rdp/console", "console"]);
    c.vnc.view_only = on(e, &["vnc/viewonly"]);
    c.ssh.key_path = get(e, &["terminal/privatekeyfilename", "privatekeyfilename"]).unwrap_or_default().into();
    out.connections.push(c);
}

/// Reads `winbox.exe address user password`.
fn winbox_command(line: &str, c: &mut Connection) {
    let lower = line.to_lowercase();
    let Some(at) = lower.rfind("winbox") else { return };
    // The two texts can differ in length for unusual letters; then the position means nothing.
    let Some(rest) = (lower.len() == line.len()).then(|| line.get(at..)).flatten() else { return };
    let mut words = rest.split_whitespace().skip(1).map(|w| w.trim_matches('"')).filter(|w| !w.is_empty());
    // Skip variables such as $HOST$: RDM fills them in from settings already read.
    let mut next = || words.next().filter(|w| !w.contains('$') && !w.starts_with('-'));
    if c.host.is_empty() && let Some(a) = next() {
        let (host, port) = split_host_port(a);
        if !host.contains('.') && !host.contains(':') { return }
        c.host = host;
        if let Some(p) = port { c.mikrotik.winbox_port = p }
        if c.username.is_empty() && let Some(u) = next() { c.username = u.into() }
        if c.password.is_empty() && let Some(p) = next() { c.password = Secret::new(p) }
    }
}
