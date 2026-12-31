use std::{collections::BTreeMap, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::{secret::Secret, transfer::ExportProfile, trust::TrustStore};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Rdp,
    Ssh,
    Vnc,
    Mikrotik,
    Sftp,
    Ftp,
    Telnet,
    /// A page that opens in the browser. The address holds the whole URL.
    Web,
}

impl Protocol {
    pub const ALL: [Self; 8] = [Self::Rdp, Self::Ssh, Self::Vnc, Self::Mikrotik, Self::Sftp, Self::Ftp, Self::Telnet, Self::Web];

    pub fn label(self) -> &'static str {
        match self {
            Self::Rdp => "RDP",
            Self::Ssh => "SSH",
            Self::Vnc => "VNC",
            Self::Mikrotik => "MikroTik",
            Self::Sftp => "SFTP",
            Self::Ftp => "FTP",
            Self::Telnet => "Telnet",
            Self::Web => "Website",
        }
    }

    /// Default port. MikroTik defaults to the TLS API service, not the plaintext one.
    pub fn default_port(self) -> u16 {
        match self {
            Self::Rdp => 3389,
            Self::Ssh => 22,
            Self::Vnc => 5900,
            Self::Mikrotik => 8729,
            Self::Sftp => 22,
            Self::Ftp => 21,
            Self::Telnet => 23,
            Self::Web => 443,
        }
    }

    /// Runs over SSH, so terminal and files can share one connection.
    pub fn is_ssh(self) -> bool { matches!(self, Self::Ssh | Self::Sftp) }

    /// Shows a remote screen, which needs the keyboard for itself.
    pub fn is_screen(self) -> bool { matches!(self, Self::Rdp | Self::Vnc) }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RdpOptions {
    pub clipboard: bool,
    /// With `clipboard`: files can be copied both ways too.
    pub clipboard_files: bool,
    /// What the server may use of this computer's files.
    pub folders: Vec<SharedFolder>,
    pub sound: bool,
    /// Resize the remote desktop to follow the tab instead of scaling it.
    pub dynamic_resolution: bool,
    /// A fixed size of the remote desktop; 0 for that of the window when connecting.
    pub width: u16,
    pub height: u16,
    /// Size of text and icons in percent; 0 for that of this screen.
    pub scale: u32,
    /// Bits for each colour.
    pub colors: u32,
    pub speed: Speed,
    pub admin_session: bool,
    pub gateway_host: String,
    pub gateway_username: String,
    pub gateway_password: Secret,
}

impl Default for RdpOptions {
    fn default() -> Self {
        Self {
            clipboard: true,
            clipboard_files: true,
            folders: vec![],
            sound: true,
            dynamic_resolution: true,
            width: 0,
            height: 0,
            scale: 0,
            colors: 32,
            speed: Speed::Auto,
            admin_session: false,
            gateway_host: String::new(),
            gateway_username: String::new(),
            gateway_password: Secret::default(),
        }
    }
}

/// What a remote desktop leaves out to be quicker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Speed { #[default] Auto, Best, Balanced, Fast }

/// How the picture of a remote screen is put into its window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fit { #[default] Fit, Fill, Stretch, Zoom }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScreenOptions {
    pub fit: Fit,
    /// Percent, for `Fit::Zoom`.
    pub zoom: u32,
}

impl Default for ScreenOptions { fn default() -> Self { Self { fit: Fit::Fit, zoom: 100 } } }

/// A folder or drive of this computer that a remote desktop shows as `\\\\tsclient\\name`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SharedFolder { pub path: String, pub name: String, pub read_only: bool }

impl SharedFolder {
    /// The name the server sees: the chosen one, or the folder's own, without characters Windows does not allow there.
    pub fn shown(&self) -> String {
        let name = if self.name.trim().is_empty() { self.path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or_default() } else { self.name.trim() };
        let name: String = name.chars().filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')).take(60).collect();
        if name.trim().is_empty() { "Shared".into() } else { name.trim().into() }
    }
}

/// How the terminal of one connection differs from the settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalOptions {
    /// Font family; empty for the one in the settings.
    pub font: String,
    /// 0 for the size in the settings.
    pub font_size: u32,
    /// Name of a colour scheme; empty for the one in the settings.
    pub scheme: String,
    /// Name of a text encoding for old servers; empty for UTF-8.
    pub encoding: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SshOptions {
    /// Path of a private key file. Empty means password authentication only.
    pub key_path: String,
    pub key_passphrase: Secret,
    /// Offer the keys held by Pageant or the OpenSSH agent.
    pub agent: bool,
    /// Typed into the terminal once it is open.
    pub command: String,
    pub forwards: Vec<Forward>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ForwardKind {
    /// A port on this computer leads to an address the server can reach.
    #[default]
    Local,
    /// A port on the server leads to an address this computer can reach.
    Remote,
    /// A SOCKS5 proxy on this computer.
    Socks,
}

/// An SSH tunnel. Ports on this computer listen on loopback only.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Forward { pub kind: ForwardKind, pub listen: u16, pub host: String, pub port: u16 }

impl Forward {
    pub fn describe(&self) -> String {
        match self.kind {
            ForwardKind::Local => format!("localhost:{} → {}", self.listen, host_port(&self.host, self.port)),
            ForwardKind::Remote => format!("server port {} → {}", self.listen, host_port(&self.host, self.port)),
            ForwardKind::Socks => format!("SOCKS5 proxy at localhost:{}", self.listen),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FtpSecurity {
    /// Upgrades the connection with AUTH TLS before signing in.
    #[default]
    Explicit,
    /// TLS from the first byte, usually on port 990.
    Implicit,
    /// Everything, the password included, crosses the network in clear text.
    Plain,
}

/// Settings of SFTP and FTP connections.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileOptions {
    pub security: FtpSecurity,
    /// Folders shown first; empty for the account's home and the default local folder.
    pub remote_dir: String,
    pub local_dir: String,
}

/// Where a connection's user name and password come from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LoginFrom {
    #[default]
    Own,
    /// The nearest folder above that has a login.
    Folder,
    /// A saved login, by id.
    Saved(String),
}

/// A user name and password shared by several connections.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Login {
    pub id: String,
    pub name: String,
    pub username: String,
    pub domain: String,
    pub password: Secret,
    pub key_path: String,
    pub key_passphrase: Secret,
    pub notes: String,
}

impl Login {
    pub fn new() -> Self { Self { id: new_id(), ..Self::default() } }

    pub fn display_name(&self) -> &str { if self.name.trim().is_empty() { &self.username } else { &self.name } }
}

/// Settings of a folder. Folders exist without this too, whenever a connection names them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Folder {
    /// Id of the saved login that connections below may use.
    pub login: Option<String>,
    /// Its place among the folders beside it, once somebody has moved them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VncOptions {
    pub view_only: bool,
}

pub const WINBOX_PORT: u16 = 8291;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MikrotikOptions {
    /// Use the RouterOS API on the connection's own port instead of the WinBox port.
    pub api: bool,
    /// With `api`: use its TLS service (8729). Off means credentials cross the network in clear text.
    pub tls: bool,
    /// Port of the router's WinBox service, for the built-in panel and for WinBox itself.
    pub winbox_port: u16,
    /// Open WinBox instead of the built-in panel.
    pub open_in_winbox: bool,
}

impl Default for MikrotikOptions {
    fn default() -> Self {
        Self { api: false, tls: true, winbox_port: WINBOX_PORT, open_in_winbox: false }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Connection {
    pub id: String,
    pub name: String,
    /// `/`-separated folder path; empty for the root.
    pub folder: String,
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub domain: String,
    pub password: Secret,
    pub notes: String,
    pub favorite: bool,
    /// When it was last opened, in seconds since 1970; 0 if never.
    pub last_used: u64,
    pub rdp: RdpOptions,
    pub ssh: SshOptions,
    pub vnc: VncOptions,
    pub mikrotik: MikrotikOptions,
    pub files: FileOptions,
    pub terminal: TerminalOptions,
    pub screen: ScreenOptions,
    pub login: LoginFrom,
    /// Id of the SSH connection to go through; empty to connect directly.
    pub via: String,
    /// Words to search for, separated by commas.
    pub tags: String,
    /// Mark in lists and tabs: 0 for none, otherwise a place in the palette.
    pub color: u8,
    /// Network card address, to wake the computer up.
    pub mac: String,
    /// Its place among the connections of the folder, once somebody has moved them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<u32>,
    /// The connection named by `via`, filled in just before connecting. Never saved.
    #[serde(skip)]
    pub route: Option<Box<Connection>>,
}

impl Default for Connection {
    fn default() -> Self {
        Self::new(Protocol::default())
    }
}

impl Connection {
    pub fn new(protocol: Protocol) -> Self {
        Self {
            id: new_id(),
            name: String::new(),
            folder: String::new(),
            protocol,
            host: String::new(),
            port: protocol.default_port(),
            username: String::new(),
            domain: String::new(),
            password: Secret::default(),
            notes: String::new(),
            favorite: false,
            last_used: 0,
            rdp: RdpOptions::default(),
            ssh: SshOptions::default(),
            vnc: VncOptions::default(),
            mikrotik: MikrotikOptions::default(),
            files: FileOptions::default(),
            terminal: TerminalOptions::default(),
            screen: ScreenOptions::default(),
            login: LoginFrom::Own,
            via: String::new(),
            tags: String::new(),
            color: 0,
            mac: String::new(),
            position: None,
            route: None,
        }
    }

    /// Takes over how another copy of this connection is shown.
    pub fn show_like(&mut self, o: &Self) {
        (self.terminal, self.screen) = (o.terminal.clone(), o.screen.clone());
        let (a, b) = (&mut self.rdp, &o.rdp);
        (a.dynamic_resolution, a.width, a.height, a.scale, a.colors, a.speed) = (b.dynamic_resolution, b.width, b.height, b.scale, b.colors, b.speed);
    }

    /// Drops every secret this copy holds.
    pub fn forget_secrets(&mut self) {
        (self.password, self.ssh.key_passphrase, self.rdp.gateway_password, self.route) = Default::default();
    }

    /// The address as people write it.
    pub fn address(&self) -> String {
        if self.protocol == Protocol::Web || self.host.is_empty() { self.host.clone() } else { host_port(&self.host, self.used_port()) }
    }

    pub fn display_name(&self) -> &str {
        if self.name.trim().is_empty() { &self.host } else { &self.name }
    }

    /// The port RustGate itself connects to.
    pub fn used_port(&self) -> u16 {
        if self.protocol == Protocol::Mikrotik && !self.mikrotik.api { self.mikrotik.winbox_port } else { self.port }
    }

    /// Changes protocol, moving the port along unless the user customised it.
    pub fn set_protocol(&mut self, protocol: Protocol) {
        if self.port == self.protocol.default_port() {
            self.port = protocol.default_port();
        }
        self.protocol = protocol;
    }

    /// Case-insensitive match of every whitespace-separated term. Never searches secrets.
    pub fn matches(&self, query: &str) -> bool {
        let hay = format!(
            "{} {} {} {} {} {} {}",
            self.name, self.host, self.folder, self.username, self.notes, self.tags, self.protocol.label()
        )
        .to_lowercase();
        query.to_lowercase().split_whitespace().all(|t| hay.contains(t))
    }
}

pub fn new_id() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("operating system random generator");
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// Address as other programs write it: `host:port`, with IPv6 in brackets.
pub fn host_port(host: &str, port: u16) -> String {
    if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") }
}

/// A folder path without empty or padded segments.
pub fn clean_folder(path: &str) -> String {
    path.split('/').map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("/")
}

/// Whether `folder` is `parent` or lies below it. Everything lies below the root.
pub fn in_folder(folder: &str, parent: &str) -> bool {
    parent.is_empty() || folder.strip_prefix(parent).is_some_and(|r| r.is_empty() || r.starts_with('/'))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    System,
    Dark,
    Light,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Cursor {
    #[default]
    Block,
    Bar,
    Underline,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalSettings {
    /// Name of a colour scheme; an unknown one shows the standard colours.
    pub scheme: String,
    /// Font family; empty for the built-in one.
    pub font: String,
    /// Font for Persian, Arabic and Hebrew; empty for the built-in one.
    pub rtl_font: String,
    /// Puts right-to-left text in reading order. Off for programs that already do so themselves.
    pub rtl: bool,
    /// Puts lines that run from right to left at the right edge.
    pub rtl_align: bool,
    /// Lets programs on the server use the mouse, as tmux and htop do.
    pub mouse: bool,
    pub cursor: Cursor,
    pub scrollback: u32,
    pub copy_on_select: bool,
    /// Right-click pastes instead of opening a menu.
    pub right_click_paste: bool,
    /// Ask before pasting several lines, which could run at once.
    pub warn_multiline_paste: bool,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self { scheme: String::new(), font: String::new(), rtl_font: String::new(), rtl: true, rtl_align: false, mouse: true, cursor: Cursor::Block, scrollback: 10_000, copy_on_select: false, right_click_paste: false, warn_multiline_paste: true }
    }
}

/// What to tell about AI agents on servers. Nothing, unless the user wants it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentSettings {
    /// Tell when one needs an answer.
    pub waiting: bool,
    /// Tell when one has finished.
    pub done: bool,
    /// Mark the tab in both cases.
    pub marks: bool,
}

impl Default for AgentSettings { fn default() -> Self { Self { waiting: false, done: false, marks: true } } }

impl AgentSettings {
    /// Whether the desktop tells of them.
    pub fn any(self) -> bool { self.waiting || self.done }

    /// Whether agents have to be watched on every server, also before their list is opened.
    pub fn watched(self) -> bool { self.any() || self.marks }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileSettings {
    /// Folder on this computer shown first; empty for the user's own.
    pub local_dir: String,
    pub show_hidden: bool,
    /// How many files are copied at the same time.
    pub parallel: u32,
    /// Connections that download the parts of one large file.
    pub connections: u32,
    pub keep_times: bool,
    /// Files between two servers go straight from one to the other if possible, and not through this computer.
    pub direct: bool,
    /// Public relays may help two servers that do not reach each other. They only see encrypted data.
    pub relay: bool,
}

impl Default for FileSettings {
    fn default() -> Self { Self { local_dir: String::new(), show_hidden: true, parallel: 2, connections: 4, keep_times: true, direct: true, relay: true } }
}

/// Text sent to a terminal with one click.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Snippet { pub name: String, pub text: String, pub enter: bool }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpenIn {
    #[default]
    Tab,
    Window,
    FullScreen,
}

/// One time a connection was opened.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Visit {
    /// Id of the connection, which may have been deleted since.
    pub id: String,
    pub name: String,
    pub address: String,
    pub protocol: Protocol,
    /// Seconds since 1970, and how long it lasted.
    pub at: u64,
    pub seconds: u64,
    /// Why it failed or ended, if not normally.
    pub error: Option<String>,
}

/// How much AI agents may do on this computer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Trust {
    /// Reads in the chosen folders.
    Read,
    /// The user agrees to every change and every command.
    #[default]
    Ask,
    /// Asks only before commands that look dangerous.
    Auto,
    /// Never asks, and is not bound to folders.
    Full,
}

/// One session of an agent that may use this computer. It is known by its key.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Guest {
    pub id: String,
    pub key: String,
    pub name: String,
    /// As the agent itself counts its conversations. Empty until it is seen.
    pub conversation: String,
}

/// The access of agents to this computer that comes back with each connection to a server.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reach {
    /// Name of the socket on the server.
    pub socket: String,
    pub folders: Vec<PathBuf>,
    pub trust: Trust,
    /// Goes on while RustGate is locked.
    pub unattended: bool,
    pub guests: Vec<Guest>,
}

/// What an AI agent on a server did on this computer, or wanted to do.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Deed {
    pub at: u64,
    /// Name of the connection it came through.
    pub server: String,
    pub text: String,
    /// It only looked at something.
    pub look: bool,
    /// The user said no, or it was not possible.
    pub refused: bool,
    pub failed: bool,
}

/// A deleted connection that can still be restored.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Deleted { pub at: u64, pub connection: Connection }

pub const MAX_HISTORY: usize = 1000;
pub const MAX_DEEDS: usize = 500;

/// Everything RustGate persists. Only ever written to disk encrypted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Database {
    pub connections: Vec<Connection>,
    pub logins: Vec<Login>,
    /// Folder settings by path, and folders kept although they are empty.
    pub folders: BTreeMap<String, Folder>,
    pub trash: Vec<Deleted>,
    /// Newest last.
    pub history: Vec<Visit>,
    /// What AI agents did on this computer, newest last.
    pub deeds: Vec<Deed>,
    /// What agents may do here for good, by the connection.
    pub reach: BTreeMap<String, Reach>,
    /// Starting values for new connections of each kind.
    pub templates: BTreeMap<Protocol, Connection>,
    /// Connections open when the program was last used.
    pub open: Vec<String>,
    pub trust: TrustStore,
    pub settings: Settings,
}

/// The folder above, or `None` at the top level.
pub fn parent(folder: &str) -> Option<&str> {
    if folder.is_empty() { None } else { Some(folder.rsplit_once('/').map_or("", |(p, _)| p)) }
}

/// Swaps an entry with the one above or below it.
fn step(list: &mut [String], what: &str, up: bool) -> bool {
    let Some(i) = list.iter().position(|x| x == what) else { return false };
    let Some(j) = (if up { i.checked_sub(1) } else { Some(i + 1).filter(|j| *j < list.len()) }) else { return false };
    list.swap(i, j);
    true
}

impl Database {
    pub fn find(&self, id: &str) -> Option<&Connection> { self.connections.iter().find(|c| c.id == id) }

    /// A new connection with the user's own starting values.
    pub fn blank(&self, protocol: Protocol) -> Connection {
        let mut c = self.templates.get(&protocol).cloned().unwrap_or_else(|| Connection::new(protocol));
        c.id = new_id();
        c
    }

    /// The login that connections in `folder` inherit.
    pub fn folder_login(&self, folder: &str) -> Option<&Login> {
        let mut at = Some(folder);
        while let Some(path) = at {
            if let Some(id) = self.folders.get(path).and_then(|f| f.login.as_ref()) { return self.logins.iter().find(|l| l.id == *id) }
            at = parent(path);
        }
        None
    }

    /// The saved login a connection uses, if it does not have its own.
    pub fn login_of(&self, c: &Connection) -> Option<&Login> {
        match &c.login {
            LoginFrom::Own => None,
            LoginFrom::Folder => self.folder_login(&c.folder),
            LoginFrom::Saved(id) => self.logins.iter().find(|l| l.id == *id),
        }
    }

    /// The connection with its login filled in, as needed to show or copy it.
    pub fn with_login(&self, c: &Connection) -> Connection {
        let mut c = c.clone();
        if c.login != LoginFrom::Own {
            let l = self.login_of(&c).cloned().unwrap_or_default();
            (c.username, c.password) = (l.username.clone(), l.password.clone());
            if !l.domain.is_empty() { c.domain.clone_from(&l.domain) }
            if !l.key_path.is_empty() { (c.ssh.key_path, c.ssh.key_passphrase) = (l.key_path.clone(), l.key_passphrase.clone()) }
        }
        c
    }

    /// Ready to connect: with its login, and with the servers it goes through.
    pub fn resolve(&self, c: &Connection) -> Result<Connection, String> { self.resolve_below(c, &mut vec![]) }

    fn resolve_below(&self, c: &Connection, seen: &mut Vec<String>) -> Result<Connection, String> {
        let mut out = self.with_login(c);
        out.route = None;
        if c.via.is_empty() { return Ok(out) }
        if c.via == c.id || seen.contains(&c.via) || seen.len() > 8 { return Err("the connections it goes through lead back to each other".into()) }
        seen.push(c.via.clone());
        let next = self.find(&c.via).ok_or("the SSH connection it goes through was deleted. Choose another one under Network")?;
        if !next.protocol.is_ssh() { return Err("it can only go through an SSH connection".into()) }
        out.route = Some(Box::new(self.resolve_below(next, seen)?));
        Ok(out)
    }

    /// Every folder, including those that only contain others.
    pub fn all_folders(&self) -> Vec<String> {
        let mut out = std::collections::BTreeSet::new();
        for f in self.connections.iter().map(|c| c.folder.as_str()).chain(self.folders.keys().map(String::as_str)) {
            let mut at = Some(f);
            while let Some(p) = at { if !p.is_empty() { out.insert(p.to_owned()); } at = parent(p); }
        }
        out.into_iter().collect()
    }

    /// Sorts connections of one folder: in the order somebody gave them, and by name behind that.
    pub fn order(c: &Connection) -> (u32, String) { (c.position.unwrap_or(u32::MAX), c.display_name().to_lowercase()) }

    /// The same for a folder, by its path.
    pub fn folder_order(&self, path: &str) -> (u32, String) { (self.folders.get(path).and_then(|f| f.position).unwrap_or(u32::MAX), path.to_lowercase()) }

    /// The folders right below another one, in order.
    pub fn folders_in(&self, folder: &str) -> Vec<String> {
        let mut v: Vec<String> = self.all_folders().into_iter().filter(|f| parent(f) == Some(folder)).collect();
        v.sort_by_cached_key(|f| self.folder_order(f));
        v
    }

    fn number(&mut self, ids: &[String]) { for (i, id) in ids.iter().enumerate() { if let Some(c) = self.connections.iter_mut().find(|c| c.id == *id) { c.position = Some(i as u32) } } }

    fn number_folders(&mut self, paths: Vec<String>) { for (i, p) in paths.into_iter().enumerate() { self.folders.entry(p).or_default().position = Some(i as u32) } }

    fn ids_in(&self, folder: &str) -> Vec<String> {
        let mut v: Vec<&Connection> = self.connections.iter().filter(|c| c.folder == folder).collect();
        v.sort_by_cached_key(|c| Self::order(c));
        v.into_iter().map(|c| c.id.clone()).collect()
    }

    /// Puts connections before or after another one, also into its folder.
    pub fn place(&mut self, ids: &[String], next_to: &str, after: bool) {
        let Some(folder) = self.find(next_to).map(|c| c.folder.clone()) else { return };
        if ids.iter().any(|i| i == next_to) && ids.len() == 1 { return }
        let mut moved: Vec<&Connection> = self.connections.iter().filter(|c| ids.contains(&c.id)).collect();
        moved.sort_by_cached_key(|c| (c.folder.clone(), Self::order(c)));
        let moved: Vec<String> = moved.into_iter().map(|c| c.id.clone()).collect();
        let all = self.ids_in(&folder);
        // Next to one of its own, the place is that of the closest one that stays.
        let at = all.iter().position(|i| i == next_to).map_or(all.len(), |i| i + usize::from(after));
        let mut list: Vec<String> = all[..at].iter().filter(|i| !moved.contains(i)).cloned().collect();
        list.extend(moved.iter().cloned());
        list.extend(all[at..].iter().filter(|i| !moved.contains(i)).cloned());
        for c in self.connections.iter_mut().filter(|c| moved.contains(&c.id) && c.folder != folder) {
            // The folder they leave stays, even if it is empty now.
            if !c.folder.is_empty() { self.folders.entry(c.folder.clone()).or_default(); }
            c.folder.clone_from(&folder);
        }
        self.number(&list);
    }

    /// Moves a folder into another one, and before or after one of those in it. Returns its new path.
    pub fn place_folder(&mut self, from: &str, into: &str, next_to: Option<(&str, bool)>) -> Result<String, &'static str> {
        if in_folder(into, from) && !from.is_empty() { return Err("A folder cannot be moved into itself") }
        let name = from.rsplit('/').next().unwrap_or(from);
        let to = clean_folder(&format!("{into}/{name}"));
        if to != from {
            if self.all_folders().contains(&to) { return Err("There is already a folder with this name") }
            if let Some(p) = parent(from).filter(|p| !p.is_empty()) { self.folders.entry(p.to_owned()).or_default(); }
            self.rename_folder(from, &to);
            // It has no place here yet.
            self.folders.entry(to.clone()).or_default().position = None;
        }
        if let Some((other, after)) = next_to && other != from {
            let mut list: Vec<String> = self.folders_in(into).into_iter().filter(|f| *f != to).collect();
            let at = list.iter().position(|f| f == other).map_or(list.len(), |i| i + usize::from(after));
            list.insert(at, to.clone());
            self.number_folders(list);
        }
        Ok(to)
    }

    /// Moves a connection one place up or down in its folder.
    pub fn shift(&mut self, id: &str, up: bool) {
        let Some(c) = self.find(id) else { return };
        let mut list = self.ids_in(&c.folder);
        if step(&mut list, id, up) { self.number(&list) }
    }

    /// Moves a folder one place up or down among those beside it.
    pub fn shift_folder(&mut self, path: &str, up: bool) {
        let mut list = self.folders_in(parent(path).unwrap_or_default());
        if step(&mut list, path, up) { self.number_folders(list) }
    }

    /// Goes back to the order by name for what is right in a folder.
    pub fn sort_by_name(&mut self, folder: &str) {
        for c in self.connections.iter_mut().filter(|c| c.folder == folder) { c.position = None }
        for (_, f) in self.folders.iter_mut().filter(|(k, _)| parent(k) == Some(folder)) { f.position = None }
    }

    /// Whether somebody arranged what is right in a folder.
    pub fn is_arranged(&self, folder: &str) -> bool { self.connections.iter().any(|c| c.folder == folder && c.position.is_some()) || self.folders.iter().any(|(k, f)| parent(k) == Some(folder) && f.position.is_some()) }

    /// Renames or moves a folder with everything below it.
    pub fn rename_folder(&mut self, from: &str, to: &str) {
        let moved = |f: &str| clean_folder(&format!("{to}{}", &f[from.len()..]));
        for c in self.connections.iter_mut().filter(|c| in_folder(&c.folder, from)) { c.folder = moved(&c.folder) }
        self.folders = std::mem::take(&mut self.folders).into_iter().filter_map(|(k, v)| {
            let k = if in_folder(&k, from) { moved(&k) } else { k };
            (!k.is_empty()).then_some((k, v))
        }).collect();
    }

    /// Moves connections to the recycle bin.
    pub fn delete(&mut self, ids: &[String], now: u64) {
        let (gone, kept) = std::mem::take(&mut self.connections).into_iter().partition(|c| ids.contains(&c.id));
        self.connections = kept;
        let gone: Vec<Connection> = gone;
        self.trash.extend(gone.into_iter().map(|connection| Deleted { at: now, connection }));
    }

    /// Forgets what has been in the recycle bin for longer than the settings keep it.
    pub fn purge(&mut self, now: u64) -> bool {
        let keep = u64::from(self.settings.trash_days) * 86_400;
        let before = self.trash.len();
        self.trash.retain(|d| now.saturating_sub(d.at) <= keep);
        // Whoever deletes a connection does not want agents to come through it when it is restored.
        let open = self.reach.len();
        self.reach.retain(|id, _| self.connections.iter().any(|c| c.id == *id));
        before != self.trash.len() || open != self.reach.len()
    }

    pub fn remember(&mut self, v: Visit) {
        self.history.push(v);
        let extra = self.history.len().saturating_sub(MAX_HISTORY);
        self.history.drain(..extra);
    }

    /// Drops what was only read first, so that nobody can push out a change by reading a lot.
    pub fn record(&mut self, d: Deed) {
        self.deeds.push(d);
        while self.deeds.len() > MAX_DEEDS { let old = self.deeds.iter().position(|d| d.look).unwrap_or(0); self.deeds.remove(old); }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Lock the vault after this many idle minutes; 0 disables it.
    pub auto_lock_minutes: u32,
    pub lock_on_minimize: bool,
    /// Seconds until a copied password leaves the clipboard.
    pub clipboard_seconds: u32,
    pub winbox_path: String,
    pub terminal_font_size: u32,
    pub theme: Theme,
    /// Interface size in percent.
    pub zoom: u32,
    pub export_profiles: Vec<ExportProfile>,
    pub terminal: TerminalSettings,
    pub files: FileSettings,
    pub agents: AgentSettings,
    pub snippets: Vec<Snippet>,
    pub open_in: OpenIn,
    /// Opening a connection that is already open goes to it instead of opening a second one.
    pub reuse_tabs: bool,
    pub confirm_close: bool,
    /// Open the connections of the last time again after unlocking.
    pub reopen: bool,
    /// Connect again on its own when a working connection breaks.
    pub reconnect: bool,
    pub keep_history: bool,
    pub trash_days: u32,
    /// Smaller lines in the list of connections.
    pub compact: bool,
    /// How many daily copies of the vault are kept; 0 for none.
    pub backups: u32,
    /// Look for new versions of RustGate once a day.
    pub check_updates: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_lock_minutes: 15, lock_on_minimize: false, clipboard_seconds: 30, winbox_path: String::new(), terminal_font_size: 14, theme: Theme::default(), zoom: 100,
            export_profiles: vec![], terminal: TerminalSettings::default(), files: FileSettings::default(), agents: AgentSettings::default(), snippets: vec![], open_in: OpenIn::Tab, reuse_tabs: true,
            confirm_close: true, reopen: false, reconnect: true, keep_history: true, trash_days: 30, compact: false, backups: 7, check_updates: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(folder: &str) -> Connection { let mut c = Connection::new(Protocol::Ssh); c.folder = folder.into(); c }

    #[test]
    fn logins_come_from_the_nearest_folder() {
        let mut db = Database::default();
        for (name, user) in [("top", "root"), ("inner", "deploy")] { db.logins.push(Login { name: name.into(), username: user.into(), password: Secret::new("pw"), ..Login::new() }) }
        db.folders.insert("A".into(), Folder { login: Some(db.logins[0].id.clone()), ..Folder::default() });
        db.folders.insert("A/B".into(), Folder { login: Some(db.logins[1].id.clone()), ..Folder::default() });
        let user = |f: &str| { let mut c = at(f); c.username = "own".into(); c.login = LoginFrom::Folder; db.with_login(&c).username };
        assert_eq!([user("A"), user("A/x/y"), user("A/B/C"), user("AB"), user("")], ["root", "root", "deploy", "", ""].map(String::from));
        let mut c = at("A");
        c.username = "own".into();
        assert_eq!(db.with_login(&c).username, "own");
        c.login = LoginFrom::Saved("gone".into());
        assert_eq!(db.with_login(&c).username, "");
    }

    #[test]
    fn routes_are_followed_but_never_in_circles() {
        let mut db = Database::default();
        let (mut a, mut b, c) = (at(""), at(""), at(""));
        a.via.clone_from(&b.id);
        b.via.clone_from(&c.id);
        db.connections = vec![a.clone(), b.clone(), c.clone()];
        let r = db.resolve(&a).unwrap();
        assert_eq!(r.route.unwrap().route.unwrap().id, c.id);
        db.connections[2].via.clone_from(&a.id);
        assert!(db.resolve(&a).is_err());
        a.via = "gone".into();
        assert!(db.resolve(&a).is_err());
        assert!(!serde_json::to_string(&db.resolve(&b).unwrap_or(b)).unwrap().contains("route"));
    }

    #[test]
    fn renaming_folders_keeps_the_ones_below() {
        let mut db = Database { connections: ["A", "A/B", "AB", ""].map(at).to_vec(), ..Default::default() };
        db.folders.insert("A/Empty".into(), Folder::default());
        let list = |db: &Database| db.connections.iter().map(|c| c.folder.clone()).collect::<Vec<_>>();
        db.rename_folder("A", "X/Y");
        assert_eq!(list(&db), ["X/Y", "X/Y/B", "AB", ""]);
        assert_eq!(db.all_folders(), ["AB", "X", "X/Y", "X/Y/B", "X/Y/Empty"]);
        db.rename_folder("X/Y", "");
        assert_eq!(list(&db), ["", "B", "AB", ""]);
        assert_eq!(db.all_folders(), ["AB", "B", "Empty"]);
    }

    #[test]
    fn deleted_connections_wait_in_the_bin() {
        let mut db = Database { connections: vec![at(""), at("")], ..Default::default() };
        let id = db.connections[0].id.clone();
        db.delete(std::slice::from_ref(&id), 1000);
        assert_eq!((db.connections.len(), db.trash[0].connection.id.as_str()), (1, id.as_str()));
        assert!(!db.purge(1000 + 30 * 86_400));
        assert!(db.purge(1001 + 30 * 86_400) && db.trash.is_empty());
    }

    #[test]
    fn people_arrange_their_list() {
        let mut db = Database::default();
        for (name, folder) in [("b", "X"), ("a", "X"), ("c", "X"), ("d", ""), ("e", "Y/Z")] { db.connections.push(Connection { id: name.into(), name: name.into(), folder: folder.into(), ..Connection::default() }) }
        let ids = |db: &Database, f: &str| db.ids_in(f).concat();
        assert_eq!(ids(&db, "X"), "abc");
        db.place(&["c".into()], "a", false);
        assert_eq!(ids(&db, "X"), "cab");
        // Several at once, from other folders, next to one that is moved too.
        db.place(&["d".into(), "c".into(), "e".into()], "c", true);
        assert_eq!((ids(&db, "X"), ids(&db, "")), ("dceab".into(), String::new()));
        assert!(db.folders.contains_key("Y/Z"), "the empty folder stays");
        db.shift("a", true);
        db.shift("d", true);
        assert_eq!(ids(&db, "X"), "dcaeb");
        // A new one comes behind those with a place.
        db.connections.push(Connection { id: "0".into(), name: "0".into(), folder: "X".into(), ..Connection::default() });
        assert_eq!(ids(&db, "X"), "dcaeb0");
        assert_eq!((db.is_arranged("X"), db.is_arranged("Y")), (true, false));
        db.sort_by_name("X");
        assert_eq!(ids(&db, "X"), "0abcde");

        assert_eq!(db.folders_in(""), ["X", "Y"]);
        assert_eq!(db.place_folder("Y", "", Some(("X", false))).as_deref(), Ok("Y"));
        assert_eq!(db.folders_in(""), ["Y", "X"]);
        assert_eq!(db.place_folder("X", "Y", Some(("Y/Z", false))).as_deref(), Ok("Y/X"));
        assert_eq!((db.folders_in("Y"), ids(&db, "Y/X")), (vec!["Y/X".to_owned(), "Y/Z".into()], "0abcde".into()));
        db.shift_folder("Y/X", false);
        assert_eq!(db.folders_in("Y"), ["Y/Z", "Y/X"]);
        assert!(db.place_folder("Y", "Y/Z", None).is_err());
        db.folders.insert("Z".into(), Folder::default());
        assert!(db.place_folder("Z", "Y", None).is_err(), "nothing is merged by accident");
        assert_eq!(db.place_folder("Y/X", "", None).as_deref(), Ok("X"));
        assert_eq!(serde_json::from_str::<Database>(&serde_json::to_string(&db).unwrap()).unwrap(), db);
    }

    #[test]
    fn older_vaults_still_open() {
        let db: Database = serde_json::from_str(r#"{"connections":[{"id":"1","protocol":"ssh","host":"h","ssh":{"key_path":"k"}}],"settings":{"zoom":110}}"#).unwrap();
        assert_eq!((db.connections[0].login.clone(), db.settings.zoom, db.settings.reuse_tabs), (LoginFrom::Own, 110, true));
    }
}
