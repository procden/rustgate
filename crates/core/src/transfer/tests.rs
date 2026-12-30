use super::*;
use crate::{model::WINBOX_PORT, transfer::mremoteng as mr};

fn conn(p: Protocol, name: &str, folder: &str, host: &str) -> Connection {
    let mut c = Connection::new(p);
    (c.name, c.folder, c.host, c.username) = (name.into(), folder.into(), host.into(), "amy".into());
    c.password = Secret::new("p@ss, \"w\"\n=1");
    c
}

fn samples() -> Vec<Connection> {
    let mut v = vec![
        conn(Protocol::Rdp, "Win <&\"1\">", "Office/Servers & co", "win1.example"),
        conn(Protocol::Ssh, "=cmd|' /C calc'!A0", "Office", "10.0.0.5"),
        conn(Protocol::Vnc, "kvm", "", "fe80::1"),
        conn(Protocol::Mikrotik, "Core", "Routers", "192.0.2.1"),
    ];
    v[0].rdp.gateway_host = "gw.example".into();
    v[1].port = 2222;
    v[1].ssh.key_path = "C:\\keys\\id".into();
    v[1].notes = "line 1\nline 2; سلام".into();
    v[3].mikrotik.winbox_port = 9999;
    v
}

fn all(p: &ExportProfile, password: &str, template: Option<&[u8]>) -> Vec<OutFile> {
    let s = samples();
    export(p, &p.select(&s), &Secret::new(password), template).unwrap()
}

fn read(name: &str, bytes: &[u8], password: &str) -> Parsed {
    parse(detect(name, bytes).unwrap(), name, bytes, &ParseOptions { password: Secret::new(password), csv: None }).unwrap()
}

/// Fields every full format keeps.
fn key(c: &Connection) -> (Protocol, &str, &str, &str, u16, &str, &str) { (c.protocol, &c.name, &c.folder, &c.host, c.port, &c.username, c.password.expose()) }

#[test]
fn rustgate_round_trip_plain_and_encrypted() {
    let p = ExportProfile { passwords: true, ..Default::default() };
    let f = all(&p, "a long password", None);
    assert_eq!(f[0].name, "rustgate-export.rgx");
    for needle in [&b"win1"[..], b"amy", b"p@ss"] { assert!(!f[0].bytes.windows(needle.len()).any(|w| w == needle)) }
    assert_eq!(read(&f[0].name, &f[0].bytes, "a long password").connections, samples_like(&read(&f[0].name, &f[0].bytes, "a long password").connections));
    let bad = parse(Format::RustGate, "x", &f[0].bytes, &ParseOptions { password: Secret::new("not the password"), csv: None });
    assert!(matches!(bad, Err(TransferError::WrongPassword)));
    assert!(matches!(parse(Format::RustGate, "x", &f[0].bytes, &ParseOptions::default()), Err(TransferError::NeedsPassword)));
    assert!(matches!(export(&p, &[], &Secret::default(), None), Err(TransferError::NeedsPassword)));
    assert!(export(&p, &[], &Secret::new("short"), None).is_err());

    let plain = all(&ExportProfile { encrypt: false, ..Default::default() }, "", None);
    assert!(!String::from_utf8_lossy(&plain[0].bytes).contains("p@ss"), "passwords are left out unless asked for");
    assert_eq!(read("a.json", &plain[0].bytes, "").connections.len(), 4);
}

/// The samples with the ids of `got`, which are random.
fn samples_like(got: &[Connection]) -> Vec<Connection> {
    let mut s = samples();
    for (s, g) in s.iter_mut().zip(got) { s.id.clone_from(&g.id) }
    s
}

#[test]
fn csv_round_trip_custom_columns_and_formula_guard() {
    let p = ExportProfile { format: Format::Csv, passwords: true, ..Default::default() };
    let f = all(&p, "", None);
    let text = decode_text(&f[0].bytes).unwrap();
    assert!(text.contains("'=cmd|"), "{text}");
    let (got, want) = (read("a.csv", &f[0].bytes, "").connections, samples());
    assert_eq!(got.iter().map(key).collect::<Vec<_>>(), want.iter().map(key).collect::<Vec<_>>());
    assert_eq!((got[1].notes.as_str(), got[3].mikrotik.winbox_port), (want[1].notes.as_str(), 9999));

    let csv = CsvLayout { delimiter: ';', columns: vec![Some(Field::Host), Some(Field::Username)], ..Default::default() };
    let f = all(&ExportProfile { format: Format::Csv, csv, protocols: vec![Protocol::Ssh], ..Default::default() }, "", None);
    assert_eq!(decode_text(&f[0].bytes).unwrap(), "Address;User name\r\n10.0.0.5;amy\r\n");
}

#[test]
fn formula_guard_is_reversible() {
    for v in ["=1", "'=1", "''=1", "'x", "", "-5", "@a", "plain", "'"] {
        let mut c = conn(Protocol::Ssh, v, "", "h");
        c.password = Secret::new(v);
        let f = export(&ExportProfile { format: Format::Csv, passwords: true, ..Default::default() }, &[&c], &Secret::default(), None).unwrap();
        let got = read("a.csv", &f[0].bytes, "").connections;
        assert_eq!((got[0].name.as_str(), got[0].password.expose()), (v, v));
    }
}

#[test]
fn csv_from_rdm_and_unknown_headers() {
    let t = "ConnectionType,Name,Group,Host,Port,CredentialUserName,CredentialDomain,CredentialPassword\n\
        SSH Shell,web,Prod\\Web,10.1.1.1,2200,root,,s3cret\nRDP (Microsoft Remote Desktop),dc,Prod,dc1,,adm,CORP,\nTelnet,old,,t,,,,\nICA,x,,t,,,,\n";
    let r = read("rdm.csv", t.as_bytes(), "");
    assert_eq!(r.connections.iter().map(key).collect::<Vec<_>>(), [
        (Protocol::Ssh, "web", "Prod/Web", "10.1.1.1", 2200, "root", "s3cret"), (Protocol::Rdp, "dc", "Prod", "dc1", 3389, "adm", ""), (Protocol::Telnet, "old", "", "t", 23, "", "")]);
    assert_eq!((r.connections[1].domain.as_str(), r.skipped.len()), ("CORP", 1));

    let t = "a;b;c\n1.1.1.1:9000;x;admin\n";
    assert!(matches!(parse(Format::Csv, "a.csv", t.as_bytes(), &ParseOptions::default()), Err(TransferError::Unsupported(_))));
    let layout = CsvLayout { delimiter: ';', header: true, columns: vec![Some(Field::Host), None, Some(Field::Username)], protocol: Protocol::Mikrotik };
    let r = parse(Format::Csv, "a.csv", t.as_bytes(), &ParseOptions { csv: Some(layout), ..Default::default() }).unwrap();
    // A port in a router's address is the WinBox port, not the API's.
    assert_eq!((r.connections[0].port, r.connections[0].mikrotik.winbox_port, r.connections[0].username.as_str()), (8729, 9000, "admin"));
    // The same holds for a port column, except for the two ports that only the API uses.
    let t = "protocol,host,port\nmikrotik,1.1.1.1,8419\nmikrotik,1.1.1.2,8728\nmikrotik,1.1.1.3,\nssh,1.1.1.4,2222\n";
    let r = parse(Format::Csv, "a.csv", t.as_bytes(), &ParseOptions::default()).unwrap();
    assert_eq!(r.connections.iter().map(|c| (c.used_port(), c.mikrotik.api)).collect::<Vec<_>>(), [(8419, false), (8728, true), (8291, false), (2222, false)]);
}

#[test]
fn mremoteng_round_trip_with_and_without_password() {
    for (encrypt, pw) in [(false, ""), (true, "file password")] {
        let p = ExportProfile { format: Format::MRemoteNg, passwords: true, encrypt, ..Default::default() };
        let f = all(&p, pw, None);
        assert!(!String::from_utf8_lossy(&f[0].bytes).contains("p@ss"));
        let r = read("confCons.xml", &f[0].bytes, pw);
        let mut want: Vec<_> = samples();
        want.pop();
        let sort = |v: &[Connection]| { let mut k: Vec<_> = v.iter().map(|c| format!("{:?}", key(c))).collect(); k.sort(); k };
        assert_eq!(sort(&r.connections), sort(&want));
        assert_eq!(r.locked_passwords, 0);
        if encrypt {
            assert!(matches!(parse(Format::MRemoteNg, "", &f[0].bytes, &ParseOptions::default()), Err(TransferError::NeedsPassword)));
            let wrong = ParseOptions { password: Secret::new("wrong"), csv: None };
            assert!(matches!(parse(Format::MRemoteNg, "", &f[0].bytes, &wrong), Err(TransferError::WrongPassword)));
        }
    }
}

/// `Protected` values written by mRemoteNG 1.76 itself.
#[test]
fn mremoteng_accepts_values_from_the_real_program() {
    let doc = |rounds: u32, check: &str| format!(r#"<Connections EncryptionEngine="AES" BlockCipherMode="GCM" KdfIterations="{rounds}" FullFileEncryption="False" Protected="{check}" ConfVersion="2.6"/>"#);
    let open = |d: String, p: &str| mr::parse(&d, &Secret::new(p)).map(|_| ());
    open(doc(1000, "8LmIO3+MWBY0zTmfjfOEdCGxhTAwnlohb1veTGNZFt6lAYvY2UOzWyjVzkx6V93smpbP0ZOuexN15u7rvwJEjawC"), "").unwrap();
    open(doc(5000, "Z1IOT8h7neJ5V7es5Iv63A2WsDG6QWl10F/Rb9ljKxvCseEITty1BfMNgiaVPfm7w61uabQKqu2waDCXUpLo1OZW"), "").unwrap();
    let own = "e/T6ajrPtNNlHreSeD4QBqToTuiqtNACKiPJv7vU+l6TWCu9JNsmL+Y8lJ4aTl5YVcstXpQjxsZ9i8+YV4Gs";
    assert!(matches!(open(doc(1000, own), ""), Err(TransferError::NeedsPassword)));
    open(doc(1000, own), "Password").unwrap();
    assert!(open(doc(u32::MAX, own), "Password").is_err(), "hostile iteration count");
}

/// Thousands of attributes on one element made older XML parsers take quadratic time.
#[test]
fn hostile_xml_is_handled_quickly() {
    let start = std::time::Instant::now();
    let attrs: String = (0..50_000).map(|i| format!(" a{i}='x'")).collect();
    let _ = mr::parse(&format!("<Connections><Node{attrs}/></Connections>"), &Secret::default());
    let deep = "<a>".repeat(200_000);
    assert!(parse(Format::Rdm, "", deep.as_bytes(), &ParseOptions::default()).is_err());
    assert!(parse(Format::Rdm, "", "[".repeat(200_000).as_bytes(), &ParseOptions::default()).is_err());
    assert!(start.elapsed().as_secs() < 5);
}

const RDM: &str = r#"<?xml version="1.0"?><RDMExport><Version>6</Version><Connections>
  <Connection><ConnectionType>Group</ConnectionType><Group>Prod</Group><Name>Prod</Name></Connection>
  <Connection><RDP><Domain>CORP</Domain><UserName>amy</UserName><SafePassword>AAA=</SafePassword></RDP><ConnectionType>RDPConfigured</ConnectionType>
    <Group>Prod\Windows</Group><ID>1</ID><Name>DC &amp; files</Name><Url>dc1.example:3390</Url><Description>Main</Description></Connection>
  <Connection><ConnectionType>SSHShell</ConnectionType><Group>Prod</Group><Name>web</Name><CredentialConnectionID>C-9</CredentialConnectionID>
    <Terminal><Host>10.0.0.9</Host><HostPort>2222</HostPort></Terminal></Connection>
  <Connection><ConnectionType>Credential</ConnectionType><ID>c-9</ID><Name>cred</Name><Credentials><UserName>deploy</UserName><Password>pw</Password></Credentials></Connection>
  <Connection><ConnectionType>VNC</ConnectionType><Name>kvm</Name><VNC><Host>k</Host><Port>5901</Port></VNC></Connection>
  <Connection><ConnectionType>CommandLine</ConnectionType><Name>rb</Name><CommandLine>"C:\Tools\winbox64.exe" 192.0.2.7:9999 admin</CommandLine></Connection>
  <Connection><ConnectionType>WebBrowser</ConnectionType><Name>wiki</Name><Url>https://w/a?b=1</Url></Connection>
  <Connection><ConnectionType>SFTP</ConnectionType><Name>files</Name><SFTP><Host>f</Host><Port>2022</Port><UserName>u</UserName></SFTP></Connection>
  <Connection><ConnectionType>FTP</ConnectionType><Name>old files</Name><FTP><Host>g</Host><Password>p</Password></FTP></Connection>
  <Connection><ConnectionType>Citrix</ConnectionType><Name>ica</Name><Url>w</Url></Connection>
</Connections></RDMExport>"#;

#[test]
fn rdm_xml_and_json() {
    let r = read("export.rdm", RDM.as_bytes(), "");
    assert_eq!(r.connections.iter().map(key).collect::<Vec<_>>(), [
        (Protocol::Rdp, "DC & files", "Prod/Windows", "dc1.example", 3390, "amy", ""),
        (Protocol::Ssh, "web", "Prod", "10.0.0.9", 2222, "deploy", "pw"),
        (Protocol::Vnc, "kvm", "", "k", 5901, "", ""),
        (Protocol::Mikrotik, "rb", "", "192.0.2.7", 8729, "admin", ""),
        (Protocol::Web, "wiki", "", "https://w/a?b=1", 443, "", ""),
        (Protocol::Sftp, "files", "", "f", 2022, "u", ""),
        (Protocol::Ftp, "old files", "", "g", 21, "", "p"),
    ]);
    assert_eq!((r.connections[0].domain.as_str(), r.connections[0].notes.as_str(), r.connections[3].mikrotik.winbox_port), ("CORP", "Main", 9999));
    assert_eq!((r.locked_passwords, r.skipped.as_slice()), (1, ["ica: Citrix is not supported".to_string()].as_slice()));

    let j = r#"{"Connections":[{"ConnectionType":77,"Name":"a","Group":"X\\Y","Terminal":{"Host":"h","HostPort":"23","Username":"u"}},{"ConnectionType":"RDPConfigured","Name":"b","Url":"w"}]}"#;
    let r = read("export.json", j.as_bytes(), "");
    assert_eq!(r.connections.iter().map(key).collect::<Vec<_>>(), [(Protocol::Ssh, "a", "X/Y", "h", 23, "u", ""), (Protocol::Rdp, "b", "", "w", 3389, "", "")]);

    let locked = parse(Format::Rdm, "x.rdm", b"<RDMExport><Data>AAAA</Data></RDMExport>", &ParseOptions::default());
    assert!(locked.unwrap_err().to_string().contains("master key"));
}

/// A list as public reverse engineering describes it, with fields RustGate does not know.
fn winbox_list() -> Vec<u8> {
    let s = |id: [u8; 3], v: &str| [&id[..], &[0x21, v.len() as u8], v.as_bytes()].concat();
    let first = [&b"M2\x05\0\0\0"[..], &[6, 0, 0, 1], &[0x0A, 0, 0, 0x09, 3], &s([9, 0, 0xFE], "own"), &s([1, 0, 0], "192.0.2.1:9999"), &s([2, 0, 0], "amy"), &s([3, 0, 0], "old!"), &s([4, 0, 0], "Label"), &s([8, 0, 0], "HQ")].concat();
    let child = [&b"M2\x07\0\0\x01"[..], &s([1, 0, 0], "192.0.2.1")].concat();
    let mac = [&b"M2\x05\0\0\0"[..], &s([1, 0, 0], "48:A9:8A:00:00:01"), &s([2, 0, 0], "admin")].concat();
    let strange = b"M2\x05\0\0\0\x01\0\0\xF8\x01\x02".to_vec();
    let mut out = vec![0x0D, 0xF0, 0x1D, 0xC0];
    for r in [first, child, mac, strange] { out.extend((r.len() as u32).to_le_bytes()); out.extend(r) }
    out
}

#[test]
fn winbox_import_reads_the_port() {
    let r = read("Addresses.cdb", &winbox_list(), "");
    assert_eq!(r.connections.iter().map(key).collect::<Vec<_>>(), [
        (Protocol::Mikrotik, "Label", "HQ", "192.0.2.1", 8729, "amy", "old!"), (Protocol::Mikrotik, "", "", "48:A9:8A:00:00:01", 8729, "admin", "")]);
    assert_eq!(r.connections.iter().map(|c| (c.mikrotik.winbox_port, c.mikrotik.open_in_winbox)).collect::<Vec<_>>(), [(9999, false), (WINBOX_PORT, true)]);
    assert_eq!(r.skipped.len(), 1);
    let cut = &winbox_list()[..40];
    assert!(parse(Format::Winbox, "", cut, &ParseOptions::default()).is_err());
}

#[test]
fn winbox_export_merges_into_the_users_list() {
    let p = ExportProfile { format: Format::Winbox, passwords: false, ..Default::default() };
    let mut new = conn(Protocol::Mikrotik, "Branch", "Sites", "198.51.100.4");
    new.mikrotik.winbox_port = 18291;
    let known = samples().pop().unwrap();
    let old = winbox_list();
    let f = export(&p, &[&new, &known], &Secret::default(), Some(&old)).unwrap();
    let r = read("a.cdb", &f[0].bytes, "").connections;
    assert_eq!(r.iter().map(|c| (c.name.as_str(), c.host.as_str(), c.mikrotik.winbox_port, c.password.expose())).collect::<Vec<_>>(), [
        // Updated in place, keeping the password WinBox had.
        ("Core", "192.0.2.1", 9999, "old!"),
        ("", "48:A9:8A:00:00:01", WINBOX_PORT, ""),
        // New, and without anything copied from the example record.
        ("Branch", "198.51.100.4", 18291, ""),
    ]);
    // The record that is not understood is still there, byte for byte.
    assert!(f[0].bytes.windows(12).any(|w| w == b"M2\x05\0\0\0\x01\0\0\xF8\x01\x02"));
    // Nothing to change means an identical file.
    assert_eq!(export(&p, &[], &Secret::default(), Some(&old)).unwrap()[0].bytes.as_slice(), old);
    assert_eq!(read("a.cdb", &all(&p, "", None)[0].bytes, "").connections[0].mikrotik.winbox_port, 9999);
}

#[test]
fn rdp_files() {
    let f = all(&ExportProfile { format: Format::Rdp, passwords: true, ..Default::default() }, "", None);
    assert_eq!(f[0].name, "Win _&_1__.rdp");
    let r = read(&f[0].name, &f[0].bytes, "").connections;
    assert_eq!((r[0].host.as_str(), r[0].username.as_str(), r[0].rdp.gateway_host.as_str(), r[0].password.is_empty()), ("win1.example", "amy", "gw.example", true));
    let mut evil = conn(Protocol::Rdp, "../../CON", "", "h\r\nalternate shell:s:calc");
    evil.name = "CON".into();
    let f = export(&ExportProfile { format: Format::Rdp, ..Default::default() }, &[&evil, &evil], &Secret::default(), None).unwrap();
    assert_eq!([&f[0].name, &f[1].name], ["_CON.rdp", "_CON (2).rdp"]);
    assert_eq!(decode_text(&f[0].bytes).unwrap().lines().filter(|l| l.starts_with("alternate")).count(), 0);
}

#[test]
fn putty_and_ssh_config() {
    let reg = "Windows Registry Editor Version 5.00\r\n\r\n[HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\Default%20Settings]\r\n\"HostName\"=\"\"\r\n\r\n\
        [HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\Web%20one]\r\n\"HostName\"=\"root@web1\"\r\n\"PortNumber\"=dword:000008ae\r\n\"Protocol\"=\"ssh\"\r\n\"PublicKeyFile\"=\"C:\\\\k\\\\id.ppk\"\r\n\
        [HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\com]\r\n\"Protocol\"=\"serial\"\r\n";
    let r = read("putty.reg", reg.as_bytes(), "");
    assert_eq!(r.connections.iter().map(key).collect::<Vec<_>>(), [(Protocol::Ssh, "Web one", "", "web1", 2222, "root", "")]);
    assert_eq!((r.connections[0].ssh.key_path.as_str(), r.skipped.len()), ("C:\\k\\id.ppk", 1));

    let cfg = "Host *\n  User nobody\nHost web db\n  HostName %h.example\n  Port=2200\n  User amy\n\nHost jump\n";
    let r = read("config", cfg.as_bytes(), "").connections;
    assert_eq!(r.iter().map(|c| (c.host.as_str(), c.port, c.username.as_str())).collect::<Vec<_>>(), [("web.example", 2200, "amy"), ("db.example", 2200, "amy"), ("jump", 22, "")]);
    let f = all(&ExportProfile { format: Format::SshConfig, ..Default::default() }, "", None);
    let r = read("ssh_config", &f[0].bytes, "").connections;
    assert_eq!((r.len(), r[0].host.as_str(), r[0].port, r[0].ssh.key_path.as_str()), (1, "10.0.0.5", 2222, "C:\\keys\\id"));
}

#[test]
fn merging() {
    let mut db = samples();
    let item = || { let mut c = conn(Protocol::Ssh, "", "", "10.0.0.5"); c.port = 2222; c.password = Secret::default(); c.notes = "new".into(); c };
    let o = MergeOptions::default();
    assert_eq!(merge(&mut db, vec![item(), conn(Protocol::Ssh, "n", "Sub", "10.0.0.5")], &MergeOptions { folder: "/In / x/".into(), ..o.clone() }), Merged { added: 1, updated: 0, skipped: 1 });
    assert_eq!(db[4].folder, "In/x/Sub");
    let id = db[1].id.clone();
    assert_eq!(merge(&mut db, vec![item()], &MergeOptions { duplicates: Duplicates::Update, ..o.clone() }).updated, 1);
    assert_eq!((db[1].id == id, db[1].password.is_empty(), db[1].notes.as_str(), db[1].folder.as_str()), (true, false, "new", "Office"));
    assert_eq!(merge(&mut db, vec![item()], &MergeOptions { duplicates: Duplicates::KeepBoth, ..o.clone() }).added, 1);
    merge(&mut db, vec![conn(Protocol::Vnc, "v", "A", "zz")], &MergeOptions { passwords: false, keep_folders: false, ..o });
    assert!(db.last().is_some_and(|c| c.password.is_empty() && c.folder.is_empty()));
    // A file that lists one server twice adds it once.
    assert_eq!(merge(&mut vec![], vec![item(), item()], &MergeOptions::default()), Merged { added: 1, updated: 0, skipped: 1 });
}

#[test]
fn profiles_select_and_warn() {
    let s = samples();
    let p = ExportProfile { folder: "Office".into(), ..Default::default() };
    assert_eq!(p.select(&s).len(), 2);
    assert_eq!(ExportProfile { folder: "Off".into(), ..Default::default() }.select(&s).len(), 0);
    assert_eq!(ExportProfile { format: Format::Winbox, ..Default::default() }.select(&s).len(), 1);
    let risky = |format, encrypt| ExportProfile { format, encrypt, passwords: true, ..Default::default() }.exposes_passwords();
    assert_eq!([risky(Format::RustGate, true), risky(Format::RustGate, false), risky(Format::Csv, true), risky(Format::MRemoteNg, false), risky(Format::Winbox, true)], [false, true, true, true, true]);
}

#[test]
fn unknown_files_are_refused() {
    assert_eq!(detect("a.bin", &[0, 1, 2, 0xFF]), None);
    assert_eq!(detect("a.exe", b"MZ"), None);
}
