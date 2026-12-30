mod common;
use std::sync::{Arc, Mutex};

use common::*;
use rustgate_core::Protocol;
use rustgate_proto::{Event, Events, framebuffer::Area, vnc::VncSession};
use tokio::{io::{AsyncReadExt as _, AsyncWriteExt as _}, net::{TcpListener, TcpStream}};

/// RFB 3.8 server without authentication: draws one red 2x1 block, records input messages.
async fn serve(mut s: TcpStream, log: Arc<Mutex<Vec<Vec<u8>>>>) -> std::io::Result<()> {
    s.write_all(b"RFB 003.008\n").await?;
    s.read_exact(&mut [0; 12]).await?;
    s.write_all(&[1, 1]).await?;
    s.read_u8().await?;
    s.write_all(&[0; 4]).await?;
    s.read_u8().await?;
    let mut init = vec![0, 8, 0, 4, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0, 0, 0, 0, 1];
    init.push(b't');
    s.write_all(&init).await?;
    let mut drawn = false;
    loop {
        let kind = s.read_u8().await?;
        let len = match kind { 0 => 19, 2 => 3, 3 => 9, 4 => 7, 5 => 5, _ => panic!("message {kind}") };
        let mut body = vec![0; len];
        s.read_exact(&mut body).await?;
        match kind {
            2 => {
                let n = u16::from_be_bytes([body[1], body[2]]);
                s.read_exact(&mut vec![0; usize::from(n) * 4]).await?;
            }
            3 if !drawn => {
                drawn = true;
                s.write_all(&[0, 0, 0, 1, 0, 1, 0, 2, 0, 2, 0, 1, 0, 0, 0, 0, 0, 0, 255, 0, 0, 0, 255, 0]).await?;
            }
            4 | 5 => log.lock().unwrap().push([vec![kind], body].concat()),
            _ => {}
        }
    }
}

#[test]
fn draws_and_sends_input_unless_view_only() {
    let rt = runtime();
    let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let port = listener.local_addr().unwrap().port();
    let log = Arc::<Mutex<Vec<Vec<u8>>>>::default();
    let server_log = log.clone();
    rt.spawn(async move { while let Ok((s, _)) = listener.accept().await { tokio::spawn(serve(s, server_log.clone())); } });

    let mut c = connection(Protocol::Vnc, port);
    c.username.clear();
    for view_only in [true, false] {
        c.vnc.view_only = view_only;
        let (events, rx) = Events::new(|| {});
        let s = VncSession::open(rt.handle(), c.clone(), Default::default(), events);
        let e = next(&rx);
        assert!(matches!(e, Event::Connected), "{e:?}");
        let red = Area { x: 1, y: 2, w: 2, h: 1 };
        wait("pixels", || { let f = s.screen.lock().unwrap(); f.size() == (8, 4) && f.crop(red) == [255, 0, 0, 255, 255, 0, 0, 255] });
        s.key(0xFF0D, true);
        s.pointer(3, 2, 1);
        if view_only {
            std::thread::sleep(std::time::Duration::from_millis(200));
            assert!(log.lock().unwrap().is_empty());
        } else {
            wait("input", || log.lock().unwrap().len() == 2);
            assert_eq!(*log.lock().unwrap(), [vec![4, 1, 0, 0, 0, 0, 0xFF, 0x0D], vec![5, 1, 0, 3, 0, 2]]);
        }
    }
}
