//! WinBox's saved router list (`Addresses.cdb`).
//!
//! The format is not documented by MikroTik. This follows public reverse engineering: a magic
//! number, then length-prefixed records of tagged fields. Some fields are not understood, so
//! writing copies a record from the user's own list and changes only the known fields.

use super::{Parsed, TransferError, split_host_port};
use crate::{model::{Connection, Protocol, WINBOX_PORT, host_port}, secret::Secret};

const MAGIC: &[u8] = &[0x0D, 0xF0, 0x1D, 0xC0];
const EXPORT_MAGIC: &[u8] = &[0x0F, 0x10, 0xC0, 0xBE];

const ADDRESS: u32 = 1;
const LOGIN: u32 = 2;
const PASSWORD: u32 = 3;
const COMMENT: u32 = 4;
const KEEP_PASSWORD: u32 = 6;
/// Set on entries WinBox keeps below another one.
const CHILD: u32 = 7;
const GROUP: u32 = 8;

const TYPE_STRING: u8 = 0x20;
const SHORT: u8 = 0x01;

pub(super) fn is_winbox(b: &[u8]) -> bool { b.starts_with(MAGIC) || b.starts_with(EXPORT_MAGIC) }

/// One field: its number, its type byte and its value without the length.
#[derive(Clone, PartialEq, Debug)]
struct Item { id: u32, kind: u8, value: Vec<u8> }

type Record = Vec<Item>;

/// Decodes a record. `None` if any part is not understood, so that it is never rewritten wrongly.
fn decode(body: &[u8]) -> Option<Record> {
    let mut b = body.strip_prefix(b"M2")?;
    let mut out = vec![];
    while !b.is_empty() {
        let (tag, rest) = b.split_first_chunk::<4>()?;
        let (id, kind) = (u32::from_le_bytes([tag[0], tag[1], tag[2], 0]), tag[3]);
        let short = kind & SHORT != 0;
        let (skip, len) = match kind & 0xF8 {
            0x00 => (0, 0),
            0x08 => (0, if short { 1 } else { 4 }),
            0x10 => (0, 8),
            0x18 => (0, 16),
            0x20 | 0x28 | 0x30 => if short { (1, usize::from(*rest.first()?)) } else { (2, usize::from(u16::from_le_bytes(*rest.first_chunk()?))) },
            _ => return None,
        };
        let value = rest.get(skip..skip + len)?;
        out.push(Item { id, kind, value: value.into() });
        b = &rest[skip + len..];
    }
    Some(out)
}

fn encode(r: &Record) -> Vec<u8> {
    let mut out = b"M2".to_vec();
    for i in r {
        let id = i.id.to_le_bytes();
        out.extend([id[0], id[1], id[2], i.kind]);
        if matches!(i.kind & 0xF8, 0x20 | 0x28 | 0x30) {
            if i.kind & SHORT != 0 { out.push(i.value.len() as u8) } else { out.extend((i.value.len() as u16).to_le_bytes()) }
        }
        out.extend(&i.value);
    }
    out
}

fn records(bytes: &[u8]) -> Result<Vec<&[u8]>, TransferError> {
    if bytes.starts_with(EXPORT_MAGIC) {
        return Err(TransferError::Unsupported("this is an old .wbx export. Use the .cdb file instead: WinBox 3 keeps it in %APPDATA%\\Mikrotik\\Winbox\\Addresses.cdb"));
    }
    let bad = || TransferError::Invalid("WinBox", "it is damaged or encrypted".into());
    let mut b = bytes.strip_prefix(MAGIC).ok_or_else(bad)?;
    let mut out = vec![];
    while !b.is_empty() {
        let (len, rest) = b.split_first_chunk::<4>().ok_or_else(bad)?;
        let len = u32::from_le_bytes(*len) as usize;
        // Older lists end with an empty record.
        if len == 0 { break }
        out.push(rest.get(..len).ok_or_else(bad)?);
        b = &rest[len..];
    }
    Ok(out)
}

fn text(r: &Record, id: u32) -> String {
    r.iter().find(|i| i.id == id && i.kind & 0xF8 == TYPE_STRING).map(|i| match std::str::from_utf8(&i.value) {
        Ok(s) => s.into(),
        Err(_) => i.value.iter().map(|b| char::from(*b)).collect(),
    }).unwrap_or_default()
}

fn is_child(r: &Record) -> bool { r.iter().any(|i| i.id == CHILD && i.kind == 1) }

pub fn is_mac(s: &str) -> bool { s.len() == 17 && s.split([':', '-']).count() == 6 && s.split([':', '-']).all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit())) }

pub(super) fn parse(bytes: &[u8]) -> Result<Parsed, TransferError> {
    let mut out = Parsed::default();
    for body in records(bytes)? {
        let Some(r) = decode(body) else { out.skipped.push("An entry in a form RustGate does not know".into()); continue };
        let address = text(&r, ADDRESS);
        if is_child(&r) || address.is_empty() { continue }
        let mut c = Connection::new(Protocol::Mikrotik);
        let (host, port) = split_host_port(&address);
        // Only WinBox can reach a router by its MAC address.
        c.mikrotik.open_in_winbox = is_mac(&host);
        (c.host, c.mikrotik.winbox_port) = (host, port.unwrap_or(WINBOX_PORT));
        c.name = text(&r, COMMENT);
        c.folder = text(&r, GROUP).replace('/', "-");
        c.username = text(&r, LOGIN);
        c.password = Secret::new(text(&r, PASSWORD));
        out.connections.push(c);
    }
    Ok(out)
}

fn set(r: &mut Record, id: u32, value: &str) {
    // WinBox stores these with a one-byte length.
    let mut end = value.len().min(254);
    while !value.is_char_boundary(end) { end -= 1 }
    let item = Item { id, kind: TYPE_STRING | SHORT, value: value.as_bytes()[..end].into() };
    match r.iter_mut().find(|i| i.id == id) { Some(i) => *i = item, None => r.push(item) }
}

fn address(c: &Connection) -> String {
    if is_mac(&c.host) || c.mikrotik.winbox_port == WINBOX_PORT { c.host.clone() } else { host_port(&c.host, c.mikrotik.winbox_port) }
}

/// Adds routers to an existing list, or starts a new one.
pub(super) fn write(items: &[Connection], template: Option<&[u8]>) -> Result<Vec<u8>, TransferError> {
    let old = template.map(records).transpose()?.unwrap_or_default();
    let decoded: Vec<Option<Record>> = old.iter().map(|b| decode(b)).collect();
    let model = decoded.iter().flatten().find(|r| !is_child(r) && !text(r, ADDRESS).is_empty()).cloned();
    if template.is_some() && model.is_none() {
        return Err(TransferError::Unsupported("the WinBox list has no saved router to use as an example. Save one in WinBox first"));
    }
    let fill = |r: &mut Record, c: &Connection| {
        set(r, ADDRESS, &address(c));
        set(r, LOGIN, &c.username);
        set(r, COMMENT, &c.name);
        set(r, GROUP, &c.folder);
        if !c.password.is_empty() {
            set(r, PASSWORD, c.password.expose());
            match r.iter_mut().find(|i| i.id == KEEP_PASSWORD && i.kind & 0xF8 == 0) { Some(i) => i.kind = 1, None => r.push(Item { id: KEEP_PASSWORD, kind: 1, value: vec![] }) }
        }
    };
    let mut done = vec![false; items.len()];
    let mut bodies: Vec<Vec<u8>> = vec![];
    for (raw, r) in old.iter().zip(decoded) {
        let known = r.as_ref().filter(|r| !is_child(r)).and_then(|r| items.iter().position(|c| address(c).eq_ignore_ascii_case(&text(r, ADDRESS)) && c.username == text(r, LOGIN)));
        match (known, r) {
            (Some(i), Some(mut r)) if !done[i] => {
                done[i] = true;
                fill(&mut r, &items[i]);
                bodies.push(encode(&r));
            }
            // Everything else stays exactly as it was.
            _ => bodies.push(raw.to_vec()),
        }
    }
    for (c, _) in items.iter().zip(done).filter(|(_, d)| !d) {
        let mut r = model.clone().unwrap_or_else(|| vec![Item { id: 5, kind: 0, value: vec![] }]);
        // The example's own values must not leak into other entries.
        for i in &mut r { if i.kind & 0xF8 == TYPE_STRING { i.value.clear(); } }
        if let Some(i) = r.iter_mut().find(|i| i.id == KEEP_PASSWORD && i.kind & 0xF8 == 0) { i.kind = 0 }
        fill(&mut r, c);
        bodies.push(encode(&r));
    }
    let mut out = MAGIC.to_vec();
    for b in bodies {
        out.extend((b.len() as u32).to_le_bytes());
        out.extend(b);
    }
    Ok(out)
}
