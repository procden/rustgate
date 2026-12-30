//! CSV with columns the user chooses.

use serde::{Deserialize, Serialize};

use super::{Parsed, TransferError, split_host_port};
use crate::model::{Connection, Protocol};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field { Name, Folder, Protocol, Host, Port, WinboxPort, Username, Domain, Password, KeyFile, Gateway, Notes, Favorite, Tags }

impl Field {
    pub const ALL: [Self; 14] = [
        Self::Name, Self::Folder, Self::Protocol, Self::Host, Self::Port, Self::WinboxPort, Self::Username, Self::Domain,
        Self::Password, Self::KeyFile, Self::Gateway, Self::Notes, Self::Favorite, Self::Tags,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "Name", Self::Folder => "Folder", Self::Protocol => "Protocol", Self::Host => "Address", Self::Port => "Port",
            Self::WinboxPort => "WinBox port", Self::Username => "User name", Self::Domain => "Domain", Self::Password => "Password",
            Self::KeyFile => "Private key file", Self::Gateway => "RD Gateway", Self::Notes => "Notes", Self::Favorite => "Favorite", Self::Tags => "Tags",
        }
    }

    /// Guesses a column's meaning from its title. Covers RDM's documented names and common spreadsheets.
    pub fn guess(title: &str) -> Option<Self> {
        let t: String = title.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
        Some(match t.as_str() {
            "name" | "displayname" | "title" | "label" | "sessionname" | "identity" => Self::Name,
            "folder" | "group" | "path" | "category" | "site" => Self::Folder,
            "protocol" | "type" | "connectiontype" | "service" => Self::Protocol,
            "address" | "host" | "hostname" | "ip" | "ipaddress" | "server" | "url" | "computer" | "dnsname" => Self::Host,
            "port" | "hostport" | "apiport" => Self::Port,
            "winboxport" => Self::WinboxPort,
            "username" | "user" | "login" | "credentialusername" | "account" => Self::Username,
            "domain" | "credentialdomain" => Self::Domain,
            "password" | "pass" | "credentialpassword" => Self::Password,
            "privatekeyfile" | "privatekey" | "keyfile" | "identityfile" => Self::KeyFile,
            "rdgateway" | "gateway" | "gatewayhostname" => Self::Gateway,
            "notes" | "note" | "description" | "comment" | "comments" | "remarks" => Self::Notes,
            "favorite" | "favourite" => Self::Favorite,
            "tags" | "tag" | "keywords" => Self::Tags,
            _ => return None,
        })
    }

    fn get(self, c: &Connection) -> String {
        match self {
            Self::Name => c.name.clone(),
            Self::Folder => c.folder.clone(),
            Self::Protocol => c.protocol.label().into(),
            Self::Host => c.host.clone(),
            Self::Port => c.port.to_string(),
            Self::WinboxPort => if c.protocol == Protocol::Mikrotik { c.mikrotik.winbox_port.to_string() } else { String::new() },
            Self::Username => c.username.clone(),
            Self::Domain => c.domain.clone(),
            Self::Password => c.password.expose().into(),
            Self::KeyFile => c.ssh.key_path.clone(),
            Self::Gateway => c.rdp.gateway_host.clone(),
            Self::Notes => c.notes.clone(),
            Self::Tags => c.tags.clone(),
            Self::Favorite => if c.favorite { "yes".into() } else { String::new() },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CsvLayout {
    pub delimiter: char,
    pub header: bool,
    /// Meaning of each column, in order; `None` ignores it when importing.
    pub columns: Vec<Option<Field>>,
    /// Protocol of rows that do not name one.
    pub protocol: Protocol,
}

impl Default for CsvLayout {
    fn default() -> Self {
        Self { delimiter: ',', header: true, columns: Field::ALL.map(Some).to_vec(), protocol: Protocol::Rdp }
    }
}

fn rows(text: &str, delimiter: char) -> Result<Vec<Vec<String>>, TransferError> {
    csv::ReaderBuilder::new().has_headers(false).flexible(true).delimiter(u8::try_from(delimiter).unwrap_or(b',')).from_reader(text.as_bytes()).records()
        .map(|r| r.map(|r| r.iter().map(str::to_owned).collect()).map_err(|e| TransferError::Invalid("CSV", e.to_string()))).collect()
}

/// Guesses the layout of a file and returns its rows, header included, for a mapping table.
pub fn preview(text: &str, layout: Option<&CsvLayout>) -> Result<(CsvLayout, Vec<Vec<String>>), TransferError> {
    if let Some(l) = layout { return Ok((l.clone(), rows(text, l.delimiter)?)) }
    let first = text.lines().next().unwrap_or_default();
    let delimiter = [',', ';', '\t', '|'].into_iter().max_by_key(|d| (first.matches(*d).count(), *d == ',')).unwrap_or(',');
    let rows = rows(text, delimiter)?;
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut columns: Vec<Option<Field>> = rows.first().map(|r| r.iter().map(|t| Field::guess(t)).collect()).unwrap_or_default();
    // A field can be filled from one column only.
    for i in 0..columns.len() { if columns[i].is_some() && columns[..i].contains(&columns[i]) { columns[i] = None } }
    let header = columns.iter().any(Option::is_some);
    columns.resize(width, None);
    Ok((CsvLayout { delimiter, header, columns, protocol: Protocol::Rdp }, rows))
}

/// Reads a protocol name as RustGate, RDM or a person would write it.
pub(super) fn protocol(s: &str) -> Option<Protocol> {
    let s = s.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| s.contains(w));
    if has(&["mikrotik", "winbox", "routeros"]) { Some(Protocol::Mikrotik) }
    else if has(&["rdp", "remote desktop"]) { Some(Protocol::Rdp) }
    else if has(&["sftp"]) { Some(Protocol::Sftp) }
    else if has(&["ssh"]) { Some(Protocol::Ssh) }
    else if has(&["vnc"]) { Some(Protocol::Vnc) }
    else if has(&["ftp"]) { Some(Protocol::Ftp) }
    else if has(&["telnet"]) { Some(Protocol::Telnet) }
    else if has(&["http", "web"]) { Some(Protocol::Web) }
    else { None }
}

pub(super) fn parse(text: &str, layout: Option<&CsvLayout>) -> Result<Parsed, TransferError> {
    let (layout, rows) = preview(text, layout)?;
    if !layout.columns.contains(&Some(Field::Host)) {
        return Err(TransferError::Unsupported("choose which column holds the address"));
    }
    let mut out = Parsed::default();
    for row in rows.iter().skip(usize::from(layout.header)) {
        let cell = |f: Field| layout.columns.iter().position(|c| *c == Some(f)).and_then(|i| row.get(i)).map(|v| unguard(v).trim()).unwrap_or_default();
        if row.iter().all(|v| v.trim().is_empty()) { continue }
        let kind = cell(Field::Protocol);
        let p = match protocol(kind) {
            Some(p) => p,
            None if kind.is_empty() => layout.protocol,
            None => { out.skipped.push(format!("{}: {kind} is not supported", cell(Field::Name))); continue }
        };
        let mut c = Connection::new(p);
        let (host, port) = if p == Protocol::Web { (cell(Field::Host).to_owned(), None) } else { split_host_port(cell(Field::Host)) };
        c.host = host;
        // A port written into a router's address is WinBox's, as WinBox itself writes it.
        match port {
            Some(port) if p == Protocol::Mikrotik => c.mikrotik.winbox_port = port,
            Some(port) => c.port = port,
            None => {}
        }
        match (cell(Field::Port).parse(), cell(Field::WinboxPort).parse()) {
            // A list with one port per router means WinBox's, unless it is one of the API's own.
            (Ok(v), Err(_)) if p == Protocol::Mikrotik && !matches!(v, 8728 | 8729) => c.mikrotik.winbox_port = v,
            (port, winbox) => {
                c.mikrotik.api = p == Protocol::Mikrotik && port.is_ok() && winbox.is_err();
                if let Ok(v) = port { c.port = v }
                if let Ok(v) = winbox { c.mikrotik.winbox_port = v }
            }
        }
        if p == Protocol::Mikrotik && c.port == 8728 { c.mikrotik.tls = false }
        c.name = cell(Field::Name).into();
        c.folder = cell(Field::Folder).replace('\\', "/");
        c.username = cell(Field::Username).into();
        c.domain = cell(Field::Domain).into();
        // Spaces can be part of a password.
        c.password = crate::Secret::new(layout.columns.iter().position(|c| *c == Some(Field::Password)).and_then(|i| row.get(i)).map(|v| unguard(v)).unwrap_or_default());
        c.ssh.key_path = cell(Field::KeyFile).into();
        c.rdp.gateway_host = cell(Field::Gateway).into();
        c.notes = cell(Field::Notes).into();
        c.tags = cell(Field::Tags).into();
        c.favorite = matches!(cell(Field::Favorite).to_lowercase().as_str(), "yes" | "true" | "1" | "x");
        out.connections.push(c);
    }
    Ok(out)
}

pub(super) fn write(items: &[Connection], l: &CsvLayout) -> Result<Vec<u8>, TransferError> {
    let bad = |e: &dyn std::fmt::Display| TransferError::Invalid("CSV", e.to_string());
    let fields: Vec<Field> = l.columns.iter().flatten().copied().collect();
    if fields.is_empty() { return Err(TransferError::Unsupported("choose at least one column")) }
    // The mark lets Excel recognise UTF-8.
    let mut w = csv::WriterBuilder::new().delimiter(u8::try_from(l.delimiter).unwrap_or(b',')).terminator(csv::Terminator::CRLF).from_writer(b"\xEF\xBB\xBF".to_vec());
    if l.header { w.write_record(fields.iter().map(|f| f.label())).map_err(|e| bad(&e))? }
    for c in items { w.write_record(fields.iter().map(|f| guard(f.get(c)))).map_err(|e| bad(&e))? }
    w.into_inner().map_err(|e| bad(&e))
}

const FORMULA: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];

/// Spreadsheets run cells that look like formulas, so those get a leading apostrophe.
fn guard(s: String) -> String {
    // A value that already looks guarded is guarded too, so reading it back is exact.
    if s.trim_start_matches('\'').starts_with(FORMULA) { format!("'{s}") } else { s }
}

fn unguard(s: &str) -> &str {
    match s.strip_prefix('\'') { Some(r) if r.trim_start_matches('\'').starts_with(FORMULA) => r, _ => s }
}
