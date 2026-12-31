//! Import from and export to other programs.
//!
//! Importing has two steps: [`parse`] reads a file without touching the vault, so the user can
//! review the result, and [`merge`] applies the chosen entries.

mod csv;
mod mremoteng;
mod rdm;
mod text;
mod winbox;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

pub use self::winbox::is_mac;
pub use self::csv::{CsvLayout, Field, preview as csv_preview};
use crate::{model::{Connection, LoginFrom, Protocol, clean_folder}, secret::Secret, vault::{self, VaultError}};

#[derive(Debug, thiserror::Error)]
pub enum TransferError {
    #[error("the file is protected; enter its password")]
    NeedsPassword,
    #[error("the password is wrong, or the file is damaged")]
    WrongPassword,
    #[error("RustGate does not recognise this file")]
    Unknown,
    #[error("the file is not in a supported text encoding")]
    Encoding,
    #[error("not a valid {0} file: {1}")]
    Invalid(&'static str, String),
    #[error("{0}")]
    Unsupported(&'static str),
    #[error(transparent)]
    Vault(#[from] VaultError),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    RustGate,
    Csv,
    Rdm,
    MRemoteNg,
    Winbox,
    Rdp,
    Putty,
    SshConfig,
}

impl Format {
    pub const IMPORT: [Self; 8] = [Self::RustGate, Self::Rdm, Self::MRemoteNg, Self::Winbox, Self::Rdp, Self::Putty, Self::SshConfig, Self::Csv];
    pub const EXPORT: [Self; 6] = [Self::RustGate, Self::Csv, Self::MRemoteNg, Self::Winbox, Self::Rdp, Self::SshConfig];

    pub fn label(self) -> &'static str {
        match self {
            Self::RustGate => "RustGate",
            Self::Csv => "CSV table",
            Self::Rdm => "Remote Desktop Manager",
            Self::MRemoteNg => "mRemoteNG",
            Self::Winbox => "WinBox",
            Self::Rdp => "RDP files",
            Self::Putty => "PuTTY",
            Self::SshConfig => "OpenSSH config",
        }
    }

    /// Protocols the format can hold.
    pub fn supports(self, p: Protocol) -> bool {
        match self {
            Self::Winbox => p == Protocol::Mikrotik,
            Self::Rdp => p == Protocol::Rdp,
            Self::Putty | Self::SshConfig => p == Protocol::Ssh,
            Self::MRemoteNg => !matches!(p, Protocol::Mikrotik | Protocol::Sftp | Protocol::Ftp),
            _ => true,
        }
    }
}

/// What a file contained.
#[derive(Debug, Default)]
pub struct Parsed {
    pub connections: Vec<Connection>,
    /// Entries left out, as `name: reason`.
    pub skipped: Vec<String>,
    /// Entries whose password is in the file but cannot be read.
    pub locked_passwords: usize,
}

#[derive(Default)]
pub struct ParseOptions {
    pub password: Secret,
    /// How to read a CSV file; `None` guesses from its header.
    pub csv: Option<CsvLayout>,
}

/// Decodes text as Windows tools write it: UTF-16 with a BOM (mstsc, regedit) or UTF-8.
pub fn decode_text(bytes: &[u8]) -> Result<String, TransferError> {
    let wide = |rest: &[u8], f: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| f([c[0], c[1]])).collect();
        String::from_utf16(&units).map_err(|_| TransferError::Encoding)
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => wide(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => wide(rest, u16::from_be_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8(rest.into()).map_err(|_| TransferError::Encoding),
        _ => String::from_utf8(bytes.into()).map_err(|_| TransferError::Encoding),
    }
}

/// Splits `host`, `host:port`, `[v6]:port`, a bare IPv6 address or a MAC address.
pub fn split_host_port(s: &str) -> (String, Option<u16>) {
    let s = s.trim();
    if let Some((host, rest)) = s.strip_prefix('[').and_then(|r| r.split_once(']')) {
        return (host.into(), rest.strip_prefix(':').and_then(|p| p.parse().ok()));
    }
    match s.split_once(':') {
        Some((host, port)) if !port.contains(':') => (host.into(), port.parse().ok()),
        _ => (s.into(), None),
    }
}

/// Recognises a file from its name and content.
pub fn detect(name: &str, bytes: &[u8]) -> Option<Format> {
    if vault::is_sealed(bytes) {
        return Some(Format::RustGate);
    }
    if winbox::is_winbox(bytes) {
        return Some(Format::Winbox);
    }
    let text = decode_text(bytes).ok()?;
    let (ext, head) = (name.rsplit('.').next().unwrap_or_default().to_ascii_lowercase(), text.trim_start());
    let start: String = head.chars().take(4096).collect();
    if head.starts_with('<') {
        return if mremoteng::is_mremoteng(&start) { Some(Format::MRemoteNg) } else { Some(Format::Rdm) };
    }
    if head.starts_with(['{', '[']) && ext != "csv" {
        return Some(if start.contains("\"rustgate\"") { Format::RustGate } else { Format::Rdm });
    }
    if start.contains("PuTTY\\Sessions") {
        return Some(Format::Putty);
    }
    match ext.as_str() {
        "rdp" => Some(Format::Rdp),
        "rdm" | "rdx" => Some(Format::Rdm),
        "csv" | "tsv" | "txt" => Some(Format::Csv),
        _ if start.to_ascii_lowercase().contains("full address:s:") => Some(Format::Rdp),
        _ if head.lines().any(|l| l.trim_start().to_ascii_lowercase().starts_with("host ")) => Some(Format::SshConfig),
        _ => None,
    }
}

/// Reads a file. `name` is its file name without the folder.
pub fn parse(format: Format, name: &str, bytes: &[u8], options: &ParseOptions) -> Result<Parsed, TransferError> {
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    let mut out = match format {
        Format::RustGate => rustgate(bytes, &options.password),
        Format::Winbox => winbox::parse(bytes),
        Format::Csv => csv::parse(&decode_text(bytes)?, options.csv.as_ref()),
        Format::Rdm => rdm::parse(&decode_text(bytes)?),
        Format::MRemoteNg => mremoteng::parse(&decode_text(bytes)?, &options.password),
        Format::Rdp => text::parse_rdp(stem, &decode_text(bytes)?),
        Format::Putty => text::parse_putty(&decode_text(bytes)?),
        Format::SshConfig => text::parse_ssh_config(&decode_text(bytes)?),
    }?;
    for c in &mut out.connections {
        c.host = c.host.trim().to_owned();
        c.folder = clean_folder(&c.folder);
        if c.port == 0 { c.port = c.protocol.default_port() }
    }
    let (good, bad): (Vec<_>, Vec<_>) = std::mem::take(&mut out.connections).into_iter().partition(|c| !c.host.is_empty());
    out.connections = good;
    out.skipped.extend(bad.iter().map(|c| format!("{}: no address", if c.name.is_empty() { "Unnamed" } else { &c.name })));
    Ok(out)
}

#[derive(Serialize, Deserialize)]
struct NativeFile {
    /// File version; also what identifies the format.
    #[serde(default)]
    rustgate: u32,
    connections: Vec<Connection>,
}

fn rustgate(bytes: &[u8], password: &Secret) -> Result<Parsed, TransferError> {
    let plain = if vault::is_sealed(bytes) {
        if password.is_empty() { return Err(TransferError::NeedsPassword) }
        vault::unseal_any(bytes, password.expose()).map_err(|e| match e { VaultError::Decrypt => TransferError::WrongPassword, e => e.into() })?
    } else { Zeroizing::new(decode_text(bytes)?.into_bytes()) };
    let file: NativeFile = serde_json::from_slice(&plain).map_err(|e| TransferError::Invalid("RustGate", e.to_string()))?;
    if file.rustgate > 1 { return Err(TransferError::Unsupported("the file was made by a newer version of RustGate")) }
    Ok(Parsed { connections: file.connections, ..Default::default() })
}

/// What to do with an entry that is already in the vault.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Duplicates {
    #[default]
    Skip,
    Update,
    KeepBoth,
}

#[derive(Clone, Debug)]
pub struct MergeOptions {
    pub duplicates: Duplicates,
    /// Folder that receives the entries; empty for the top level.
    pub folder: String,
    /// Keep the file's own folders below it.
    pub keep_folders: bool,
    pub passwords: bool,
}

impl Default for MergeOptions {
    fn default() -> Self {
        Self { duplicates: Duplicates::Skip, folder: String::new(), keep_folders: true, passwords: true }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Merged { pub added: usize, pub updated: usize, pub skipped: usize }

/// The existing entry for the same account on the same server.
pub fn duplicate_of(existing: &[Connection], c: &Connection) -> Option<usize> {
    // Routers are compared by both ports, because either may be the only one that was set.
    existing.iter().position(|x| {
        x.protocol == c.protocol && x.host.eq_ignore_ascii_case(&c.host) && x.port == c.port && x.username == c.username
            && (c.protocol != Protocol::Mikrotik || x.mikrotik.winbox_port == c.mikrotik.winbox_port)
    })
}

/// Adds parsed entries to the vault's connections.
pub fn merge(db: &mut Vec<Connection>, items: Vec<Connection>, o: &MergeOptions) -> Merged {
    let mut out = Merged::default();
    for mut c in items {
        let own = if o.keep_folders { c.folder.as_str() } else { "" };
        c.folder = clean_folder(&format!("{}/{own}", o.folder));
        // These point into the vault the file came from.
        if matches!(c.login, LoginFrom::Saved(_)) { c.login = LoginFrom::Own }
        c.via.clear();
        if !o.passwords {
            (c.password, c.ssh.key_passphrase, c.rdp.gateway_password) = Default::default();
        }
        let known = if o.duplicates == Duplicates::KeepBoth { None } else { duplicate_of(db, &c) };
        match known {
            Some(_) if o.duplicates == Duplicates::Skip => out.skipped += 1,
            Some(i) => {
                let old = &mut db[i];
                // What the file does not say must not erase what the vault knows.
                let keep = |new: &mut Secret, old: &Secret| if new.is_empty() { *new = old.clone() };
                keep(&mut c.password, &old.password);
                keep(&mut c.ssh.key_passphrase, &old.ssh.key_passphrase);
                keep(&mut c.rdp.gateway_password, &old.rdp.gateway_password);
                if c.name.is_empty() { c.name.clone_from(&old.name) }
                if c.notes.is_empty() { c.notes.clone_from(&old.notes) }
                if c.folder.is_empty() { c.folder.clone_from(&old.folder) }
                (c.id, c.favorite, c.last_used, c.position) = (old.id.clone(), old.favorite || c.favorite, old.last_used, old.position);
                *old = c;
                out.updated += 1;
            }
            None => {
                c.id = crate::model::new_id();
                db.push(c);
                out.added += 1;
            }
        }
    }
    out
}

/// A saved way to export. Holds no secrets: a file password is asked for each time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportProfile {
    pub name: String,
    pub format: Format,
    /// Only this folder and those below it; empty for everything.
    pub folder: String,
    pub protocols: Vec<Protocol>,
    pub usernames: bool,
    pub passwords: bool,
    pub notes: bool,
    pub folders: bool,
    /// Protect the file with a password, where the format can.
    pub encrypt: bool,
    pub csv: CsvLayout,
}

impl Default for ExportProfile {
    fn default() -> Self {
        Self {
            name: String::new(), format: Format::RustGate, folder: String::new(), protocols: Protocol::ALL.to_vec(),
            usernames: true, passwords: false, notes: true, folders: true, encrypt: true, csv: CsvLayout::default(),
        }
    }
}

impl ExportProfile {
    /// Whether the resulting file would hold passwords that anyone with the file can read.
    pub fn exposes_passwords(&self) -> bool {
        self.passwords && match self.format {
            Format::RustGate | Format::MRemoteNg => !self.encrypt,
            Format::Csv => self.csv.columns.contains(&Some(Field::Password)),
            Format::Winbox => true,
            _ => false,
        }
    }

    pub fn can_encrypt(&self) -> bool { matches!(self.format, Format::RustGate | Format::MRemoteNg) }

    pub fn can_hold_passwords(&self) -> bool { matches!(self.format, Format::RustGate | Format::MRemoteNg | Format::Csv | Format::Winbox) }

    /// Suggested file name; `None` if the export is several files.
    pub fn file_name(&self) -> Option<&'static str> {
        Some(match self.format {
            Format::RustGate if self.encrypt => "rustgate-export.rgx",
            Format::RustGate => "rustgate-export.json",
            Format::Csv => "rustgate-export.csv",
            Format::MRemoteNg => "confCons.xml",
            Format::Winbox => "winbox-addresses.cdb",
            Format::SshConfig => "ssh_config",
            _ => return None,
        })
    }

    /// The entries this profile covers.
    pub fn select<'a>(&self, all: &'a [Connection]) -> Vec<&'a Connection> {
        all.iter().filter(|c| self.protocols.contains(&c.protocol) && self.format.supports(c.protocol) && crate::model::in_folder(&c.folder, &self.folder)).collect()
    }
}

/// An exported file. The name is relative to the folder the user chose.
pub struct OutFile { pub name: String, pub bytes: Zeroizing<Vec<u8>> }

/// Writes entries in the profile's format. `template` is an existing WinBox list to add to.
pub fn export(p: &ExportProfile, items: &[&Connection], password: &Secret, template: Option<&[u8]>) -> Result<Vec<OutFile>, TransferError> {
    let items: Vec<Connection> = items.iter().map(|c| {
        let mut c = (*c).clone();
        if !p.passwords { (c.password, c.ssh.key_passphrase, c.rdp.gateway_password) = Default::default() }
        if !p.usernames { (c.username, c.domain, c.rdp.gateway_username) = Default::default() }
        if !p.notes { c.notes.clear() }
        if !p.folders { c.folder.clear() }
        c.last_used = 0;
        c.login = LoginFrom::Own;
        c.via.clear();
        c
    }).collect();
    let encrypt = p.encrypt && p.can_encrypt();
    if encrypt && password.is_empty() { return Err(TransferError::NeedsPassword) }
    let one = |bytes: Vec<u8>| vec![OutFile { name: p.file_name().unwrap_or("export").into(), bytes: Zeroizing::new(bytes) }];
    Ok(match p.format {
        Format::RustGate => {
            let file = NativeFile { rustgate: 1, connections: items };
            let plain = Zeroizing::new(serde_json::to_vec_pretty(&file).map_err(VaultError::from)?);
            one(if encrypt { vault::seal_export(password.expose(), &plain)? } else { plain.to_vec() })
        }
        Format::Csv => one(csv::write(&items, &p.csv)?),
        Format::MRemoteNg => one(mremoteng::write(&items, encrypt.then_some(password))),
        Format::Winbox => one(winbox::write(&items, template)?),
        Format::SshConfig => one(text::write_ssh_config(&items)),
        Format::Rdp => text::write_rdp(&items),
        Format::Rdm | Format::Putty => return Err(TransferError::Unsupported("this format can only be imported")),
    })
}

#[cfg(test)]
mod tests;
