//! mRemoteNG's `confCons.xml`, including its password encryption: AES-256-GCM with a 16-byte
//! nonce, keyed by PBKDF2-HMAC-SHA1. Unless the user set a password, the key is a public constant.

use std::collections::BTreeMap;

use aes_gcm::{AesGcm, KeyInit as _, aead::{Aead as _, Payload, consts::U16}, aes::Aes256};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use quick_xml::{Reader, XmlVersion, escape::escape, events::{BytesStart, Event}};
use zeroize::Zeroizing;

use super::{Parsed, TransferError};
use crate::{model::{Connection, Protocol}, secret::Secret};

const DEFAULT_PASSWORD: &str = "mR3m";
/// More than any real file uses; stops a hostile one from hanging the program.
const MAX_ITERATIONS: u32 = 2_000_000;

pub(super) fn is_mremoteng(start: &str) -> bool { start.contains("Connections") && (start.contains("ConfVersion") || start.contains("mremoteng")) }

fn invalid(e: impl std::fmt::Display) -> TransferError { TransferError::Invalid("mRemoteNG", e.to_string()) }

fn key(password: &str, salt: &[u8], rounds: u32) -> Zeroizing<[u8; 32]> {
    Zeroizing::new(pbkdf2::pbkdf2_hmac_array::<sha1::Sha1, 32>(password.as_bytes(), salt, rounds))
}

fn decrypt(text: &str, password: &str, rounds: u32) -> Option<Zeroizing<String>> {
    let b = BASE64_STANDARD.decode(text.trim()).ok()?;
    let (salt, rest) = b.split_at_checked(16)?;
    let (nonce, body) = rest.split_at_checked(16)?;
    let cipher = AesGcm::<Aes256, U16>::new((&*key(password, salt, rounds)).into());
    let nonce: [u8; 16] = nonce.try_into().ok()?;
    let plain = cipher.decrypt(&nonce.into(), Payload { msg: body, aad: salt }).ok()?;
    String::from_utf8(plain).ok().map(Zeroizing::new)
}

fn encrypt(text: &str, password: &str, rounds: u32) -> String {
    if text.is_empty() { return String::new() }
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("operating system random generator");
    let (salt, nonce) = b.split_at(16);
    let cipher = AesGcm::<Aes256, U16>::new((&*key(password, salt, rounds)).into());
    let n: [u8; 16] = nonce.try_into().expect("16 bytes");
    let body = cipher.encrypt(&n.into(), Payload { msg: text.as_bytes(), aad: salt }).expect("AES-GCM of a short text");
    BASE64_STANDARD.encode([salt, nonce, &body].concat())
}

/// How passwords in the file are protected.
struct Crypto { password: Zeroizing<String>, rounds: u32, supported: bool }

pub(super) fn parse(text: &str, password: &Secret) -> Result<Parsed, TransferError> {
    let mut out = Parsed::default();
    let mut crypto = None;
    nodes(text, password, &mut crypto, &mut out)?;
    if crypto.is_none() { return Err(invalid("no Connections element")) }
    Ok(out)
}

fn nodes(text: &str, password: &Secret, crypto: &mut Option<Crypto>, out: &mut Parsed) -> Result<(), TransferError> {
    let mut reader = Reader::from_str(text);
    let mut folders: Vec<String> = Vec::new();
    let mut full = false;
    loop {
        let (e, open) = match reader.read_event().map_err(invalid)? {
            Event::Start(e) => (e, true),
            Event::Empty(e) => (e, false),
            Event::End(e) if e.local_name().as_ref() == "Node" => { folders.pop(); continue }
            // With full-file encryption the nodes themselves are one encrypted text.
            Event::Text(t) if full && !t.trim().is_empty() => {
                let c = crypto.as_ref().expect("set by the Connections element");
                let inner = decrypt(&t, &c.password, c.rounds).ok_or(TransferError::WrongPassword)?;
                return nodes(&inner, password, crypto, out);
            }
            Event::Eof => return Ok(()),
            _ => continue,
        };
        match e.local_name().as_ref() {
            "Connections" if crypto.is_none() => {
                full = attr(&e, "FullFileEncryption")?.eq_ignore_ascii_case("true");
                let supported = attr(&e, "EncryptionEngine")? == "AES" && attr(&e, "BlockCipherMode")? == "GCM";
                let rounds = attr(&e, "KdfIterations")?.parse().unwrap_or(1000);
                if rounds == 0 || rounds > MAX_ITERATIONS { return Err(invalid("unreasonable encryption settings")) }
                let check = attr(&e, "Protected")?;
                let works = |p: &str| check.is_empty() || decrypt(&check, p, rounds).is_some_and(|t| t.starts_with("ThisIs"));
                let own = if !supported || works(DEFAULT_PASSWORD) { DEFAULT_PASSWORD }
                    else if password.is_empty() { return Err(TransferError::NeedsPassword) }
                    else if works(password.expose()) { password.expose() }
                    else { return Err(TransferError::WrongPassword) };
                if full && !supported { return Err(TransferError::Unsupported("this old kind of full-file encryption is not supported; save the file without it in mRemoteNG")) }
                *crypto = Some(Crypto { password: Zeroizing::new(own.into()), rounds, supported });
            }
            "Node" => {
                let name = attr(&e, "Name")?;
                if attr(&e, "Type")? != "Container" { node(&e, &name, &folders, crypto.as_ref(), out)? }
                if open { folders.push(name.replace('/', "-")) }
            }
            _ => {}
        }
    }
}

fn node(e: &BytesStart<'_>, name: &str, folders: &[String], crypto: Option<&Crypto>, out: &mut Parsed) -> Result<(), TransferError> {
    let kind = attr(e, "Protocol")?;
    let protocol = match kind.as_str() {
        "RDP" => Protocol::Rdp,
        "SSH1" | "SSH2" => Protocol::Ssh,
        "VNC" | "ARD" => Protocol::Vnc,
        "Telnet" => Protocol::Telnet,
        "HTTP" | "HTTPS" => Protocol::Web,
        _ => { out.skipped.push(format!("{name}: {kind} is not supported")); return Ok(()) }
    };
    let mut secret = |field: &str| -> Result<Secret, TransferError> {
        let v = attr(e, field)?;
        if v.is_empty() { return Ok(Secret::default()) }
        Ok(match crypto.filter(|c| c.supported).and_then(|c| decrypt(&v, &c.password, c.rounds)) {
            Some(p) => Secret::new(p.as_str()),
            None => { out.locked_passwords += 1; Secret::default() }
        })
    };
    let mut c = Connection::new(protocol);
    c.password = secret("Password")?;
    c.rdp.gateway_password = secret("RDGatewayPassword")?;
    c.name = name.into();
    c.folder = folders.join("/");
    c.host = attr(e, "Hostname")?;
    if protocol == Protocol::Web && !c.host.contains("://") { c.host = format!("{}://{}", kind.to_lowercase(), c.host) }
    c.port = attr(e, "Port")?.parse().unwrap_or(protocol.default_port());
    c.username = attr(e, "Username")?;
    c.domain = attr(e, "Domain")?;
    c.notes = attr(e, "Descr")?;
    if attr(e, "RDGatewayUsageMethod")? != "Never" {
        c.rdp.gateway_host = attr(e, "RDGatewayHostname")?;
        c.rdp.gateway_username = attr(e, "RDGatewayUsername")?;
    }
    c.rdp.admin_session = attr(e, "ConnectToConsole")?.eq_ignore_ascii_case("true");
    c.vnc.view_only = attr(e, "VNCViewOnly")?.eq_ignore_ascii_case("true");
    out.connections.push(c);
    Ok(())
}

fn attr(e: &BytesStart<'_>, name: &str) -> Result<String, TransferError> {
    match e.try_get_attribute(name).map_err(invalid)? {
        Some(a) => Ok(a.normalized_value(XmlVersion::default()).map_err(invalid)?.into_owned()),
        None => Ok(String::new()),
    }
}

#[derive(Default)]
struct Folder<'a> { folders: BTreeMap<&'a str, Folder<'a>>, items: Vec<&'a Connection> }

impl<'a> Folder<'a> {
    fn insert(&mut self, path: &'a str, c: &'a Connection) {
        let (head, rest) = path.split_once('/').unwrap_or((path, ""));
        if head.is_empty() { self.items.push(c) } else { self.folders.entry(head).or_default().insert(rest, c) }
    }

    fn write(&self, out: &mut String, depth: usize, secret: &impl Fn(&Secret) -> String) {
        use std::fmt::Write as _;
        let pad = "    ".repeat(depth);
        for (name, f) in &self.folders {
            let _ = writeln!(out, "{pad}<Node Name=\"{}\" Type=\"Container\" Expanded=\"true\" Id=\"{}\">", escape(*name), guid());
            f.write(out, depth + 1, secret);
            let _ = writeln!(out, "{pad}</Node>");
        }
        for c in &self.items {
            let protocol = match c.protocol { Protocol::Ssh => "SSH2", Protocol::Vnc => "VNC", Protocol::Telnet => "Telnet", Protocol::Web => if c.host.starts_with("http://") { "HTTP" } else { "HTTPS" }, _ => "RDP" };
            let _ = writeln!(out,
                "{pad}<Node Name=\"{}\" Type=\"Connection\" Descr=\"{}\" Id=\"{}\" Username=\"{}\" Domain=\"{}\" Password=\"{}\" Hostname=\"{}\" Protocol=\"{protocol}\" Port=\"{}\" ConnectToConsole=\"{}\" VNCViewOnly=\"{}\" RDGatewayUsageMethod=\"{}\" RDGatewayHostname=\"{}\" RDGatewayUsername=\"{}\" RDGatewayPassword=\"{}\" />",
                escape(c.display_name()), escape(c.notes.as_str()), guid(), escape(c.username.as_str()), escape(c.domain.as_str()), secret(&c.password),
                escape(c.host.as_str()), c.port, c.rdp.admin_session, c.vnc.view_only, if c.rdp.gateway_host.is_empty() { "Never" } else { "Always" },
                escape(c.rdp.gateway_host.as_str()), escape(c.rdp.gateway_username.as_str()), secret(&c.rdp.gateway_password));
        }
    }
}

fn guid() -> String {
    let s = crate::model::new_id();
    format!("{}-{}-{}-{}-{}", &s[..8], &s[8..12], &s[12..16], &s[16..20], &s[20..])
}

pub(super) fn write(items: &[Connection], password: Option<&Secret>) -> Vec<u8> {
    let mut root = Folder::default();
    for c in items { root.insert(&c.folder, c) }
    // One key derivation per password in the file, so the count is a compromise with file size.
    let (rounds, key, check) = match password { Some(p) => (10_000, p.expose(), "ThisIsProtected"), None => (1000, DEFAULT_PASSWORD, "ThisIsNotProtected") };
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<mrng:Connections xmlns:mrng=\"http://mremoteng.org\" Name=\"Connections\" Export=\"false\" EncryptionEngine=\"AES\" BlockCipherMode=\"GCM\" KdfIterations=\"{rounds}\" FullFileEncryption=\"false\" Protected=\"{}\" ConfVersion=\"2.6\">\n",
        encrypt(check, key, rounds));
    root.write(&mut out, 1, &|s| encrypt(s.expose(), key, rounds));
    out.push_str("</mrng:Connections>\n");
    out.into_bytes()
}
