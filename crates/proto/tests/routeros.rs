mod common;
use std::sync::{Arc, Mutex};

use common::*;
use rustgate_core::Protocol;
use rustgate_proto::{Event, Events, routeros::{RouterSession, get}};
use tokio::{io::{AsyncReadExt as _, AsyncWriteExt as _}, net::TcpListener};

/// Minimal router: understands /login, /interface/print and answers anything else with a trap.
async fn router(mut s: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin, log: Arc<Mutex<Vec<String>>>) -> std::io::Result<()> {
    let say = |words: &[&str]| words.iter().flat_map(|w| [&[w.len() as u8][..], w.as_bytes()].concat()).chain([0]).collect::<Vec<u8>>();
    loop {
        let mut words = Vec::new();
        loop {
            let n = s.read_u8().await?;
            if n == 0 { break }
            let mut w = vec![0; n.into()];
            s.read_exact(&mut w).await?;
            words.push(String::from_utf8(w).unwrap());
        }
        log.lock().unwrap().push(words.join(" "));
        let out = match words[0].as_str() {
            "/login" if words[2] == "=password=s3cret-pass" => say(&["!done"]),
            "/interface/print" => [say(&["!re", "=.id=*1", "=name=ether1", "=comment=a=b"]), say(&["!re", "=.id=*2", "=name=wlan1"]), say(&["!done"])].concat(),
            _ => [say(&["!trap", "=message=no such command"]), say(&["!done"])].concat(),
        };
        s.write_all(&out).await?;
        s.flush().await?;
    }
}

#[test]
fn tls_trust_login_and_queries() {
    let rt = runtime();
    let cert = rcgen::generate_simple_self_signed(["router".to_owned()]).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der()).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider).with_safe_default_protocol_versions().unwrap()
        .with_no_client_auth().with_single_cert(vec![cert.cert.der().clone()], key).unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let port = listener.local_addr().unwrap().port();
    let log = Arc::<Mutex<Vec<String>>>::default();
    let server_log = log.clone();
    rt.spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            if let Ok(s) = acceptor.accept(tcp).await { tokio::spawn(router(s, server_log.clone())); }
        }
    });

    let mut c = connection(Protocol::Mikrotik, port);
    c.mikrotik.api = true;
    let (events, rx) = Events::new(|| {});
    let _s = RouterSession::open(rt.handle(), c.clone(), Default::default(), events);
    let trust = pin(untrusted(&rx));
    assert!(log.lock().unwrap().is_empty(), "sent data to an untrusted router");

    let (events, rx) = Events::new(|| {});
    let mut s = RouterSession::open(rt.handle(), c.clone(), trust.clone(), events);
    connected(&rx);
    let id = s.send(vec!["/interface/print".into()]);
    let r = s.replies.recv().unwrap();
    let rows = r.result.unwrap();
    assert_eq!((r.id, rows.len(), get(&rows[0], "name"), get(&rows[0], "comment")), (id, 2, Some("ether1"), Some("a=b")));
    s.send(vec!["/nope".into()]);
    assert_eq!(s.replies.recv().unwrap().result.unwrap_err(), "no such command");

    let mut bad = c;
    bad.password = rustgate_core::Secret::new("wrong");
    let (events, rx) = Events::new(|| {});
    let _s = RouterSession::open(rt.handle(), bad, trust, events);
    let e = next(&rx);
    assert!(matches!(&e, Event::Closed(Some(m)) if m.contains("sign-in failed") && !m.contains("wrong")), "{e:?}");
}
