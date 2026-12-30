//! Starts other programs for a connection. Passwords are never passed: any process of the same
//! user can read another's command line.

use std::process::Command;

use anyhow::{Context as _, bail};
use rustgate_core::{Connection, model::host_port, transfer::is_mac};

/// Refuses hosts and users that the started program could read as an option.
fn plain(s: &str) -> anyhow::Result<&str> {
    if s.starts_with(['-', '/']) || s.contains(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '\\' | '/')) {
        bail!("{s:?} is not a valid address or user name");
    }
    Ok(s)
}

fn address(host: &str, port: u16) -> anyhow::Result<String> {
    let host = plain(host)?;
    if host.is_empty() { bail!("the connection has no address") }
    Ok(host_port(host, port))
}

pub fn mstsc(c: &Connection) -> anyhow::Result<()> {
    Command::new("mstsc.exe").arg(format!("/v:{}", address(&c.host, c.port)?)).spawn().context("cannot start mstsc")?;
    Ok(())
}

/// What WinBox expects in its "Connect To" field.
pub fn winbox_address(c: &Connection) -> anyhow::Result<String> {
    if is_mac(&c.host) { Ok(c.host.clone()) } else { address(&c.host, c.mikrotik.winbox_port) }
}

pub fn winbox(c: &Connection, path: &str) -> anyhow::Result<()> {
    let mut cmd = Command::new(path);
    cmd.arg(winbox_address(c)?);
    if !c.username.is_empty() {
        cmd.arg(plain(&c.username)?);
    }
    cmd.spawn().with_context(|| format!("cannot start {path}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn option_injection_is_refused() {
        for bad in ["", "-x", "/admin", "a b", "a\"b", "a\\b"] {
            assert!(address(bad, 1).is_err(), "{bad:?}");
        }
        let mut c = Connection::new(rustgate_core::Protocol::Mikrotik);
        c.mikrotik.winbox_port = 9999;
        for (host, want) in [("fe80::1", "[fe80::1]:9999"), ("192.0.2.1", "192.0.2.1:9999"), ("48:A9:8A:00:00:01", "48:A9:8A:00:00:01")] {
            c.host = host.into();
            assert_eq!(winbox_address(&c).unwrap(), want);
        }
    }
}
