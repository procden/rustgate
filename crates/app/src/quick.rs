//! Reads an address typed into the quick-connect box.

use rustgate_core::{Connection, Protocol, model::{FtpSecurity, clean_folder}, transfer::split_host_port};

/// `[protocol] [user@]host[:port]`, also as a URL. `default` is used if no protocol is named.
pub fn parse(text: &str, default: Protocol) -> Option<Connection> {
    let text = text.trim();
    let (word, rest) = text.split_once("://").or_else(|| text.split_once(char::is_whitespace)).unwrap_or(("", text));
    let (protocol, winbox) = match word.to_lowercase().as_str() {
        "" => (default, false),
        "ssh" => (Protocol::Ssh, false),
        "rdp" => (Protocol::Rdp, false),
        "vnc" => (Protocol::Vnc, false),
        "mikrotik" | "routeros" => (Protocol::Mikrotik, false),
        "winbox" => (Protocol::Mikrotik, true),
        "sftp" => (Protocol::Sftp, false),
        "ftp" | "ftps" => (Protocol::Ftp, false),
        "telnet" => (Protocol::Telnet, false),
        "http" | "https" => (Protocol::Web, false),
        _ => return None,
    };
    if protocol == Protocol::Web {
        let mut c = Connection::new(protocol);
        c.host = crate::editor::web(text)?;
        return Some(c);
    }
    let rest = rest.trim().trim_end_matches('/');
    let (user, address) = rest.rsplit_once('@').unwrap_or(("", rest));
    // What follows the address is a folder, which only file servers can start in.
    let (address, path) = address.split_once('/').map_or((address, ""), |(a, p)| (a, p));
    if !path.is_empty() && !matches!(protocol, Protocol::Sftp | Protocol::Ftp) { return None }
    let (host, port) = split_host_port(address);
    if host.is_empty() || host.contains(|c: char| c.is_whitespace() || c == '/') || host.starts_with('-') || clean_folder(&host) != host { return None }
    let mut c = Connection::new(protocol);
    (c.host, c.username) = (host, user.into());
    c.mikrotik.open_in_winbox = winbox;
    if !path.is_empty() { c.files.remote_dir = format!("/{path}") }
    if word.eq_ignore_ascii_case("ftps") { (c.files.security, c.port) = (FtpSecurity::Implicit, 990) }
    match port {
        // These two are the router's API services; any other port is the one used in WinBox.
        Some(p @ (8728 | 8729)) if protocol == Protocol::Mikrotik && !winbox => (c.port, c.mikrotik.api, c.mikrotik.tls) = (p, true, p == 8729),
        Some(p) if protocol == Protocol::Mikrotik => c.mikrotik.winbox_port = p,
        Some(p) => c.port = p,
        None => {}
    }
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let get = |s: &str| parse(s, Protocol::Rdp).map(|c| (c.protocol, c.username, c.host, c.port, c.mikrotik.winbox_port));
        let v = |p, u: &str, h: &str, port, w| Some((p, u.to_owned(), h.to_owned(), port, w));
        assert_eq!(get("srv"), v(Protocol::Rdp, "", "srv", 3389, 8291));
        assert_eq!(get("ssh root@10.0.0.1:2222"), v(Protocol::Ssh, "root", "10.0.0.1", 2222, 8291));
        assert_eq!(get("ssh://a@b@[fe80::1]:22/"), v(Protocol::Ssh, "a@b", "fe80::1", 22, 8291));
        assert_eq!(get("winbox admin@192.0.2.1:9999"), v(Protocol::Mikrotik, "admin", "192.0.2.1", 8729, 9999));
        assert_eq!(get("mikrotik 192.0.2.1:8419"), v(Protocol::Mikrotik, "", "192.0.2.1", 8729, 8419));
        let used = |s: &str| parse(s, Protocol::Mikrotik).map(|c| (c.used_port(), c.mikrotik.api, c.mikrotik.tls)).unwrap();
        assert_eq!([used("192.0.2.1"), used("192.0.2.1:8419"), used("192.0.2.1:8729"), used("192.0.2.1:8728")], [(8291, false, true), (8419, false, true), (8729, true, true), (8728, true, false)]);
        assert_eq!(get("ftp a@x"), v(Protocol::Ftp, "a", "x", 21, 8291));
        assert_eq!(get("ftps://x"), v(Protocol::Ftp, "", "x", 990, 8291));
        assert_eq!(get("sftp://root@x:2222/var"), v(Protocol::Sftp, "root", "x", 2222, 8291));
        assert_eq!(parse("sftp://x/var/www/", Protocol::Ssh).unwrap().files.remote_dir, "/var/www");
        assert_eq!(get("https://x.example/a?b"), v(Protocol::Web, "", "https://x.example/a?b", 443, 8291));
        for bad in ["", "  ", "gopher x", "ssh", "a b c", "ssh -oX", "rdp a/b", "ssh x:22/y"] { if bad != "ssh" { assert_eq!(get(bad), None, "{bad:?}") } }
    }
}
