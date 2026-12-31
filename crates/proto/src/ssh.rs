//! SSH. One connection carries terminals, files and tunnels at the same time.

use std::{collections::HashMap, sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}}, time::Duration};

use anyhow::{Context as _, bail};
use russh::{
    ChannelMsg, Disconnect,
    client::{self, AuthResult, KeyboardInteractiveAuthResponse as Kbd},
    keys::{HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate, agent::{AgentIdentity, client::AgentClient}, load_secret_key},
};
use rustgate_core::{Connection, model::{Forward, ForwardKind}, trust::TrustStore};
use tokio::{io::{AsyncReadExt as _, AsyncWriteExt as _}, net::{TcpListener, TcpStream}, runtime, sync::{mpsc, oneshot}, task::JoinSet};

use crate::{mcp::Gate, Event, Events, Identity, Prompt, Task, files::{self, FilesSession}, net::Dialer, terminal::{self, Console, Input, Opened, Size}};

pub struct SshSession {
    requests: mpsc::UnboundedSender<Request>,
    /// What each tunnel of the connection is doing.
    pub tunnels: Arc<Mutex<Vec<Tunnel>>>,
    encoding: String,
    _task: Task,
}

#[derive(Clone, Debug)]
pub struct Tunnel {
    pub forward: Forward,
    /// Connections it carries now, or why it does not work.
    pub state: Result<usize, String>,
}

enum Request { Shell(Opened), Files(files::Server), Access(oneshot::Sender<Arc<Site>>) }

impl SshSession {
    pub fn open(rt: &runtime::Handle, c: Connection, trust: TrustStore, events: Events) -> Self {
        let (requests, rx) = mpsc::unbounded_channel();
        let tunnels = Arc::new(Mutex::new(c.ssh.forwards.iter().map(|f| Tunnel { forward: f.clone(), state: Ok(0) }).collect()));
        let shared = Arc::clone(&tunnels);
        let encoding = c.terminal.encoding.clone();
        let task = rt.spawn(async move {
            let end = run(&c, &trust, rx, &shared, &events).await;
            events.send(crate::closed(end));
        });
        Self { requests, tunnels, encoding, _task: Task(task) }
    }

    /// Whether the connection has ended.
    pub fn is_closed(&self) -> bool { self.requests.is_closed() }

    /// Opens a terminal. The session ends with the last terminal, unless files are open.
    pub fn shell(&self, size: Size) -> Console {
        let (console, opened) = Console::new(size, &self.encoding);
        let _ = self.requests.send(Request::Shell(opened));
        console
    }

    /// Runs commands for direct copies. Dropped without an answer if the session is over.
    pub fn access(&self) -> Access {
        let (tx, rx) = oneshot::channel();
        let _ = self.requests.send(Request::Access(tx));
        Access(rx)
    }

    /// Opens the server's files over the same connection, without signing in again.
    pub fn files(&self, options: files::Options) -> FilesSession {
        let (session, server) = FilesSession::new(options);
        let _ = self.requests.send(Request::Files(server));
        session
    }
}

/// A way to the server behind a session, once it is signed in.
pub struct Access(pub(crate) oneshot::Receiver<Arc<Site>>);

pub(crate) type Handle = client::Handle<Handler>;

/// A signed-in connection, and what it takes to open more of them.
pub(crate) struct Site { pub main: Arc<Handle>, pub c: Connection, /// As written in a list of known servers.
    pub host_key: String, seen: Arc<Mutex<Seen>>, trust: TrustStore, single: AtomicBool }

impl Site {
    /// Whether this is a computer. Routers and the like can react badly to programs being started.
    pub fn is_computer(&self) -> bool { self.seen.lock().expect("lock").computer }

    /// Sets what the agents on the server reach, and returns what it was.
    pub fn door(&self, d: Option<(String, Gate)>) -> Option<(String, Gate)> { std::mem::replace(&mut self.seen.lock().expect("lock").door, d) }

    /// Signs in once more without asking the user anything. `None` if that is not possible, as with one-time codes.
    pub async fn another(&self) -> Option<Arc<Handle>> {
        if self.single.load(Ordering::Relaxed) { return None }
        // Nobody listens to these events, so every question counts as cancelled.
        let events = Events::new(|| {}).0;
        match tokio::time::timeout(Duration::from_secs(30), sign_in(&self.c, &self.trust, &events)).await {
            Ok(Ok(h)) => Some(Arc::new(h)),
            // Not tried again: repeated failures can get the user locked out.
            _ => { self.single.store(true, Ordering::Relaxed); None }
        }
    }
}

/// Where connections to the server's ports are passed on to.
type Remote = Arc<Mutex<HashMap<u32, (usize, Forward)>>>;

pub(crate) struct Handler { trust: TrustStore, key: String, refused: Arc<Mutex<Option<Identity>>>, seen: Arc<Mutex<Seen>>, remote: Remote, tunnels: Arc<Mutex<Vec<Tunnel>>> }

/// What the server says about itself.
#[derive(Default)]
struct Seen { host_key: String, /// It runs OpenSSH. Known once something has been opened there.
    computer: bool, /// Where AI agents reach this computer, if the user has opened it to them.
    door: Option<(String, Gate)> }

impl client::Handler for Handler {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let key = match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            PublicKeyOrCertificate::Certificate(c) => c.public_key().clone().into(),
        };
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        let identity = Identity::check(&self.trust, self.key.clone(), fingerprint, format!("key type {}", key.algorithm()));
        let ok = identity.is_none();
        self.seen.lock().expect("lock").host_key = key.to_openssh().map(|k| k.split(' ').take(2).collect::<Vec<_>>().join(" ")).unwrap_or_default();
        if !ok {
            *self.refused.lock().expect("lock") = identity;
        }
        Ok(ok)
    }

    async fn channel_open_confirmation(&mut self, _: russh::ChannelId, _: u32, _: u32, session: &mut client::Session) -> Result<(), Self::Error> {
        if session.remote_sshid().windows(7).any(|w| w == b"OpenSSH") { self.seen.lock().expect("lock").computer = true }
        Ok(())
    }

    async fn server_channel_open_forwarded_streamlocal(&mut self, channel: russh::Channel<client::Msg>, path: &str, reply: client::ChannelOpenHandle, _: &mut client::Session) -> Result<(), Self::Error> {
        let door = self.seen.lock().expect("lock").door.clone();
        if let Some((p, gate)) = door && p == path && !gate.is_closed() {
            reply.accept().await;
            tokio::spawn(gate.serve(channel.into_stream()));
        }
        Ok(())
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self, channel: russh::Channel<client::Msg>, _: &str, port: u32, _: &str, _: u32, reply: client::ChannelOpenHandle, _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        // Only ports the user asked for lead anywhere.
        let Some((i, f)) = self.remote.lock().expect("lock").get(&port).cloned() else { return Ok(()) };
        reply.accept().await;
        let tunnels = self.tunnels.clone();
        tokio::spawn(async move {
            let _open = Counted::new(&tunnels, i);
            if let Ok(mut near) = TcpStream::connect((f.host.as_str(), f.port)).await {
                let _ = tokio::io::copy_bidirectional(&mut near, &mut channel.into_stream()).await;
            }
        });
        Ok(())
    }
}

/// Connects and signs in, through other SSH servers if the connection says so.
pub(crate) async fn sign_in(c: &Connection, trust: &TrustStore, events: &Events) -> anyhow::Result<Handle> {
    sign_in_with(c, trust, events, Remote::default(), Arc::default(), Arc::default()).await
}

async fn sign_in_with(c: &Connection, trust: &TrustStore, events: &Events, remote: Remote, tunnels: Arc<Mutex<Vec<Tunnel>>>, seen: Arc<Mutex<Seen>>) -> anyhow::Result<Handle> {
    let stream = Dialer::new(c, trust, events).await?.connect(&c.host, c.port, events).await?;
    let mut config = client::Config::default();
    (config.keepalive_interval, config.nodelay) = (Some(Duration::from_secs(30)), true);
    let refused = Arc::<Mutex<Option<Identity>>>::default();
    let handler = Handler { trust: trust.clone(), key: TrustStore::key("ssh", &c.host, c.port), refused: refused.clone(), seen, remote, tunnels };
    let mut session = match client::connect_stream(Arc::new(config), stream, handler).await {
        Ok(s) => s,
        Err(e) => return Err(match refused.lock().expect("lock").take() {
            Some(identity) => identity.into(),
            None => anyhow::Error::new(e).context("SSH handshake failed"),
        }),
    };
    events.status(format!("Signing in to {}", c.host));
    authenticate(&mut session, c, events).await?;
    Ok(session)
}

async fn run(c: &Connection, trust: &TrustStore, mut rx: mpsc::UnboundedReceiver<Request>, tunnels: &Arc<Mutex<Vec<Tunnel>>>, events: &Events) -> anyhow::Result<()> {
    let remote = Remote::default();
    let seen = Arc::<Mutex<Seen>>::default();
    let session = Arc::new(sign_in_with(c, trust, events, remote.clone(), tunnels.clone(), seen.clone()).await?);
    let host_key = seen.lock().expect("lock").host_key.clone();
    events.send(Event::Connected);
    let site = Arc::new(Site { main: session.clone(), c: c.clone(), host_key, seen, trust: trust.clone(), single: AtomicBool::new(false) });
    let mut forwards = JoinSet::new();
    for (i, f) in c.ssh.forwards.iter().cloned().enumerate() {
        let (session, tunnels, remote, events) = (session.clone(), tunnels.clone(), remote.clone(), events.clone());
        forwards.spawn(async move {
            if let Err(e) = forward(&session, i, &f, &remote, &tunnels).await {
                events.send(Event::Notice(format!("Tunnel {} does not work: {e:#}", f.describe())));
                tunnels.lock().expect("lock")[i].state = Err(format!("{e:#}"));
            }
        });
    }
    let (mut shells, mut files) = (JoinSet::new(), JoinSet::new());
    let mut check = tokio::time::interval(Duration::from_secs(1));
    let utf8 = terminal::is_utf8(&c.terminal.encoding);
    let mut command = if c.ssh.command.trim().is_empty() { vec![] } else { terminal::typed(&c.terminal.encoding, format!("{}\n", c.ssh.command.trim())) };
    loop {
        tokio::select! {
            r = rx.recv() => match r {
                Some(Request::Shell(t)) => { shells.spawn(shell(session.clone(), t, std::mem::take(&mut command), utf8, events.clone())); }
                Some(Request::Files(s)) => { files.spawn(s.serve(files::Source::Ssh(site.clone()), events.clone())); }
                Some(Request::Access(tx)) => { let _ = tx.send(site.clone()); }
                None => break,
            },
            Some(end) = shells.join_next() => {
                if let Ok(Err(e)) = end { return Err(e) }
                if shells.is_empty() && files.is_empty() { break }
            }
            Some(_) = files.join_next() => {}
            _ = check.tick() => if session.is_closed() { bail!("the server closed the connection") },
        }
    }
    let _ = session.disconnect(Disconnect::ByApplication, "", "").await;
    Ok(())
}

/// Runs one terminal. An error means that the connection broke; refusals are shown in the terminal.
async fn shell(session: Arc<Handle>, mut t: Opened, command: Vec<u8>, utf8: bool, events: Events) -> anyhow::Result<()> {
    let (mut size, mut typed) = (t.size, vec![]);
    while let Ok(i) = t.input.try_recv() {
        match i { Input::Resize(s) => size = s, Input::Data(d) => typed.extend(d) }
    }
    let feed = |b: &[u8]| { t.terminal.lock().expect("lock").feed(b); events.wake(); };
    // Lets the server delete whole letters instead of single bytes.
    let modes: &[(russh::Pty, u32)] = if utf8 { &[(russh::Pty::IUTF8, 1)] } else { &[] };
    let end = async {
        let mut channel = match session.channel_open_session().await {
            Ok(c) => c,
            Err(e) if session.is_closed() => return Err(e.into()),
            Err(_) => { feed(b"The server does not offer a terminal to this account.\r\n"); return Ok(()) }
        };
        channel.request_pty(true, "xterm-256color", size.cols as u32, size.rows as u32, 0, 0, modes).await?;
        channel.request_shell(true).await?;
        if !command.is_empty() { channel.data(&command[..]).await? }
        // Nothing typed while the terminal was opening gets lost.
        if !typed.is_empty() { channel.data(&typed[..]).await? }
        let mut finished = false;
        loop {
            tokio::select! {
                msg = channel.wait() => match msg {
                    Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => feed(&data),
                    Some(ChannelMsg::Failure) => { feed(b"The server does not offer a terminal to this account.\r\n"); return Ok(()) }
                    Some(ChannelMsg::ExitStatus { .. } | ChannelMsg::ExitSignal { .. } | ChannelMsg::Eof) => finished = true,
                    Some(ChannelMsg::Close) => return Ok(()),
                    None => return if finished { Ok(()) } else { Err(anyhow::anyhow!("the connection broke")) },
                    Some(_) => {}
                },
                i = t.input.recv() => match i {
                    Some(Input::Data(d)) => channel.data(&d[..]).await?,
                    Some(Input::Resize(s)) => channel.window_change(s.cols as u32, s.rows as u32, 0, 0).await?,
                    None => return Ok(()),
                },
            }
        }
    }.await;
    t.closed.store(true, Ordering::Relaxed);
    events.wake();
    end
}

/// Counts a connection for as long as it is open.
struct Counted(Arc<Mutex<Vec<Tunnel>>>, usize);

impl Counted {
    fn new(tunnels: &Arc<Mutex<Vec<Tunnel>>>, i: usize) -> Self { let c = Self(tunnels.clone(), i); c.add(1); c }
    fn add(&self, n: isize) { if let Some(Tunnel { state: Ok(open), .. }) = self.0.lock().expect("lock").get_mut(self.1) { *open = open.saturating_add_signed(n) } }
}

impl Drop for Counted { fn drop(&mut self) { self.add(-1) } }

async fn forward(session: &Arc<Handle>, i: usize, f: &Forward, remote: &Remote, tunnels: &Arc<Mutex<Vec<Tunnel>>>) -> anyhow::Result<()> {
    if f.kind == ForwardKind::Remote {
        // Registered first: a connection can arrive before the answer does.
        remote.lock().expect("lock").insert(f.listen.into(), (i, f.clone()));
        session.tcpip_forward("localhost", f.listen.into()).await.context("the server refused to listen on this port")?;
        return Ok(());
    }
    let listener = TcpListener::bind(("127.0.0.1", f.listen)).await.with_context(|| format!("port {} on this computer cannot be used", f.listen))?;
    let mut open = JoinSet::new();
    loop {
        let (mut near, from) = listener.accept().await?;
        while open.try_join_next().is_some() {}
        let (session, f, tunnels) = (session.clone(), f.clone(), tunnels.clone());
        open.spawn(async move {
            let _open = Counted::new(&tunnels, i);
            let (host, port) = match f.kind { ForwardKind::Socks => match socks(&mut near).await { Ok(t) => t, Err(_) => return }, _ => (f.host.clone(), f.port) };
            let channel = session.channel_open_direct_tcpip(host, port.into(), from.ip().to_string(), from.port().into()).await;
            if f.kind == ForwardKind::Socks {
                // Success, or "host unreachable", with an address no one reads.
                let reply = [5, if channel.is_ok() { 0 } else { 4 }, 0, 1, 0, 0, 0, 0, 0, 0];
                if near.write_all(&reply).await.is_err() { return }
            }
            if let Ok(c) = channel { let _ = tokio::io::copy_bidirectional(&mut near, &mut c.into_stream()).await; }
        });
    }
}

/// Reads a SOCKS5 request to connect and returns its target.
async fn socks(s: &mut TcpStream) -> anyhow::Result<(String, u16)> {
    let read = async {
        anyhow::ensure!(s.read_u8().await? == 5, "not SOCKS5");
        let mut methods = vec![0; s.read_u8().await?.into()];
        s.read_exact(&mut methods).await?;
        anyhow::ensure!(methods.contains(&0), "asks for a password");
        s.write_all(&[5, 0]).await?;
        let mut head = [0; 4];
        s.read_exact(&mut head).await?;
        let host = match head[3] {
            1 => { let mut b = [0; 4]; s.read_exact(&mut b).await?; std::net::Ipv4Addr::from(b).to_string() }
            4 => { let mut b = [0; 16]; s.read_exact(&mut b).await?; std::net::Ipv6Addr::from(b).to_string() }
            3 => { let mut b = vec![0; s.read_u8().await?.into()]; s.read_exact(&mut b).await?; String::from_utf8(b)? }
            _ => bail!("unknown kind of address"),
        };
        let port = s.read_u16().await?;
        if head[1] != 1 { s.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?; bail!("only connecting is supported") }
        Ok((host, port))
    };
    tokio::time::timeout(Duration::from_secs(10), read).await?
}

#[cfg(windows)]
async fn agent() -> anyhow::Result<AgentClient<Box<dyn russh::keys::agent::client::AgentStream + Send + Unpin>>> {
    if let Ok(a) = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await { return Ok(a.dynamic()) }
    Ok(AgentClient::connect_pageant().await.context("neither the OpenSSH agent nor Pageant is running")?.dynamic())
}

#[cfg(not(windows))]
async fn agent() -> anyhow::Result<AgentClient<Box<dyn russh::keys::agent::client::AgentStream + Send + Unpin>>> {
    Ok(AgentClient::connect_env().await.context("no SSH agent is running")?.dynamic())
}

async fn authenticate(session: &mut Handle, c: &Connection, events: &Events) -> anyhow::Result<()> {
    if c.username.is_empty() {
        bail!("no user name is set for this connection");
    }
    if !c.ssh.key_path.is_empty() {
        let pass = (!c.ssh.key_passphrase.is_empty()).then(|| c.ssh.key_passphrase.expose());
        let key = load_secret_key(&c.ssh.key_path, pass).with_context(|| format!("cannot use private key {}", c.ssh.key_path))?;
        let hash = session.best_supported_rsa_hash().await?.flatten();
        let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
        if session.authenticate_publickey(&c.username, key).await?.success() {
            return Ok(());
        }
    }
    if c.ssh.agent {
        match with_agent(session, c).await {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            // The password may still do.
            Err(e) => events.send(Event::Notice(format!("The SSH agent could not be used: {e:#}"))),
        }
    }
    if !c.password.is_empty()
        && let AuthResult::Success = session.authenticate_password(&c.username, c.password.expose()).await? {
            return Ok(());
        }
    // Keyboard-interactive covers one-time codes and servers that only offer PAM.
    let mut step = session.authenticate_keyboard_interactive_start(&c.username, None).await?;
    let mut password_used = false;
    loop {
        match step {
            Kbd::Success => return Ok(()),
            Kbd::Failure { .. } => bail!("the server rejected the user name, password or key"),
            Kbd::InfoRequest { name, instructions, prompts } => {
                let is_password = prompts.len() == 1 && !prompts[0].echo && prompts[0].prompt.to_lowercase().contains("password");
                let answers = if prompts.is_empty() {
                    Vec::new()
                } else if is_password && !password_used && !c.password.is_empty() {
                    password_used = true;
                    vec![c.password.expose().to_owned()]
                } else {
                    let (reply, answer) = oneshot::channel();
                    let title = if name.is_empty() { format!("{} asks", c.host) } else { name };
                    let fields = prompts.into_iter().map(|p| (p.prompt, p.echo)).collect();
                    events.send(Event::Prompt(Prompt { title, instructions, fields, reply }));
                    answer.await.map_err(|_| anyhow::anyhow!("sign-in cancelled"))?
                };
                step = session.authenticate_keyboard_interactive_respond(answers).await?;
            }
        }
    }
}

/// Offers the agent's keys, but not so many that the server gives up before a password is tried.
async fn with_agent(session: &mut Handle, c: &Connection) -> anyhow::Result<bool> {
    let mut agent = agent().await?;
    let hash = session.best_supported_rsa_hash().await?.flatten();
    for identity in agent.request_identities().await?.into_iter().take(4) {
        let AgentIdentity::PublicKey { key, .. } = identity else { continue };
        let hash = if key.algorithm().is_rsa() { hash } else { None };
        if session.authenticate_publickey_with(&c.username, key, hash, &mut agent).await?.success() { return Ok(true) }
    }
    Ok(false)
}
