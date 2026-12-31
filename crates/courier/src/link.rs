//! The two ways from one server to the other.

use std::{path::Path, process::Stdio, time::Duration};

use anyhow::{Context as _, Result, bail, ensure};
use iroh::{Endpoint, EndpointAddr, RelayMode, endpoint::{Connection, presets}};
use tokio::{io::{AsyncRead, AsyncReadExt as _, AsyncWrite}, process::{Child, Command}};

use crate::{Via, copy::Shared, file};

const NAME: &[u8] = b"rustgate/copy/1";
/// Comes before everything else, as the shell of an account may greet first.
pub const START: &[u8] = b"\x01rustgate-copy\x02";
/// The name under which the only known server is listed.
pub const PEER: &str = "rustgate-peer";

pub type Reader = Box<dyn AsyncRead + Unpin + Send>;
pub type Writer = Box<dyn AsyncWrite + Unpin + Send>;

/// An open connection, and what must be kept or ended with it.
pub struct Open { pub r: Reader, pub w: Writer, pub keep: Keep }

pub enum Keep { Ssh(Box<Child>), Quic(Connection), Nothing }

impl Keep {
    /// Leaves the last words time to arrive.
    pub async fn end(self, gave: bool, well: bool) {
        match self {
            Keep::Ssh(mut c) => { let _ = tokio::time::timeout(Duration::from_secs(5), c.wait()).await; let _ = c.kill().await; }
            Keep::Quic(c) => {
                // The one that gave the files hears last that all is done, so it hangs up.
                if !(gave && well) { let _ = tokio::time::timeout(Duration::from_secs(if well { 5 } else { 1 }), c.closed()).await; }
                c.close(0u32.into(), b"");
            }
            Keep::Nothing => {}
        }
    }
}

fn ssh() -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new("ssh");
    // No black window.
    #[cfg(windows)]
    c.creation_flags(0x0800_0000);
    c
}

pub async fn has_ssh() -> bool { ssh().arg("-V").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().await.is_ok_and(|s| s.success()) }

/// Signs in with the temporary key in `work`, to that one server only.
pub async fn over_ssh(work: &Path, host: &str, port: u16, user: &str) -> Result<Open> {
    ensure!(!host.is_empty() && !host.starts_with('-') && !user.is_empty() && !user.starts_with('-'), "not a server");
    let option = |k: &str, v: &str| format!("{k}={v}");
    // Paths with spaces are written in quotes, and with `/` everywhere.
    let hosts = format!("\"{}\"", work.join(file::HOSTS).display().to_string().replace('\\', "/"));
    let mut c = ssh();
    c.args(["-F", "none", "-T", "-a", "-x"]).arg("-i").arg(work.join(file::KEY)).args(["-l", user, "-p", &port.to_string()]);
    for o in [
        option("UserKnownHostsFile", &hosts), option("HostKeyAlias", PEER), option("StrictHostKeyChecking", "yes"), option("GlobalKnownHostsFile", "none"), option("CheckHostIP", "no"), option("UpdateHostKeys", "no"),
        option("BatchMode", "yes"), option("IdentitiesOnly", "yes"), option("IdentityAgent", "none"), option("PreferredAuthentications", "publickey"),
        option("ConnectTimeout", "10"), option("ServerAliveInterval", "15"), option("ServerAliveCountMax", "3"), option("LogLevel", "ERROR"),
    ] { c.arg("-o").arg(o); }
    let mut child = c.arg("--").arg(host).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn().context("this server has no program for SSH")?;
    let (w, mut r, mut e) = (child.stdin.take().context("no input")?, child.stdout.take().context("no output")?, child.stderr.take().context("no messages")?);
    match tokio::time::timeout(Duration::from_secs(25), until_start(&mut r)).await {
        Ok(Ok(())) => {}
        Ok(Err(_)) => {
            let mut why = String::new();
            let _ = tokio::time::timeout(Duration::from_secs(2), (&mut e).take(2000).read_to_string(&mut why)).await;
            bail!("{}", why.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("the other server hung up"));
        }
        Err(_) => bail!("the other server does not answer"),
    }
    // Messages must be read, or the program would wait at some point.
    tokio::spawn(async move { let _ = tokio::io::copy(&mut e, &mut tokio::io::sink()).await; });
    Ok(Open { r: Box::new(r), w: Box::new(w), keep: Keep::Ssh(Box::new(child)) })
}

async fn until_start(r: &mut (impl AsyncRead + Unpin)) -> Result<()> {
    let mut seen = 0;
    for _ in 0..64 * 1024 {
        let b = r.read_u8().await?;
        seen = if b == START[seen] { seen + 1 } else { usize::from(b == START[0]) };
        if seen == START.len() { return Ok(()) }
    }
    bail!("the other server answers with something else")
}

/// Nothing about this computer is published: the address only goes to RustGate.
pub async fn endpoint(relay: bool, waits: bool) -> Result<Endpoint> {
    let b = Endpoint::builder(presets::Minimal).relay_mode(if relay { RelayMode::Default } else { RelayMode::Disabled });
    let e = if waits { b.alpns(vec![NAME.to_vec()]) } else { b }.bind().await.map_err(|e| anyhow::anyhow!("{e:#}"))?;
    if relay { let _ = tokio::time::timeout(Duration::from_secs(10), e.online()).await; }
    Ok(e)
}

pub fn address(e: &Endpoint) -> Result<String> { Ok(serde_json::to_string(&e.addr())?) }

pub async fn dial(e: &Endpoint, address: &str) -> Result<Open> {
    let to: EndpointAddr = serde_json::from_str(address)?;
    let c = tokio::time::timeout(Duration::from_secs(25), e.connect(to, NAME)).await.context("no way between the two servers was found")?.map_err(|e| anyhow::anyhow!("{e:#}"))?;
    let (w, r) = c.open_bi().await?;
    Ok(Open { r: Box::new(r), w: Box::new(w), keep: Keep::Quic(c) })
}

pub async fn accept(e: &Endpoint) -> Result<Open> {
    let c = e.accept().await.context("closed")?.await.map_err(|e| anyhow::anyhow!("{e:#}"))?;
    let (w, r) = tokio::time::timeout(Duration::from_secs(20), c.accept_bi()).await??;
    Ok(Open { r: Box::new(r), w: Box::new(w), keep: Keep::Quic(c) })
}

/// Keeps telling whether the data goes straight or through a relay, which can change at any time.
pub fn watch(k: &Keep, s: &Shared) -> Option<tokio::task::JoinHandle<()>> {
    let Keep::Quic(c) = k else { s.with(|s| s.via = Via::Ssh); return None };
    let (c, s) = (c.clone(), s.clone());
    Some(tokio::spawn(async move {
        loop {
            let relay = c.paths().iter().find(|p| p.is_selected()).map(|p| p.is_relay());
            if let Some(r) = relay { s.with(|s| s.via = if r { Via::Relay } else { Via::Direct }) }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }))
}
