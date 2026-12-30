//! RouterOS over the WinBox port: needs nothing but the address and port that WinBox uses.

mod console;
pub mod crypto;
pub mod link;
pub mod message;

use std::sync::atomic::Ordering;

use rustgate_core::{Connection, trust::TrustStore};
use tokio::{sync::mpsc, task::JoinSet};

use crate::{Event, Events, net::Dialer, routeros::{Reply, Request}, terminal::{Input, Opened, Size}};

pub(crate) async fn run(c: &Connection, trust: &TrustStore, mut rx: mpsc::UnboundedReceiver<Request>, tx: &std::sync::mpsc::Sender<Reply>, events: &Events) -> anyhow::Result<()> {
    let tcp = Dialer::new(c, trust, events).await?.connect(&c.host, c.mikrotik.winbox_port, events).await?;
    events.status("Signing in");
    let (link, opener) = link::Link::sign_in(tcp, &c.username, &c.password).await?;
    events.status("Opening the router's console");
    let mut shells = JoinSet::new();
    let work = async {
        let mut console = console::Console::start(opener.open(Size { cols: 200, rows: 50 }).await?).await?;
        events.send(Event::Connected);
        while let Some(request) = rx.recv().await {
            match request {
                Request::Terminal(t) => { shells.spawn(shell(opener.clone(), t, events.clone())); }
                Request::Call(id, words) => {
                    let result = console.call(&words).await?;
                    let total = result.as_ref().ok().and_then(|l| l.total);
                    if tx.send(Reply { id, total, result: result.map(|l| l.rows) }).is_err() { break }
                    events.wake();
                }
            }
        }
        Ok(())
    };
    tokio::select! { r = link.run() => r, r = work => r }
}

async fn shell(opener: link::Opener, mut t: Opened, events: Events) {
    let feed = |b: &[u8]| { t.terminal.lock().expect("lock").feed(b); events.wake(); };
    match opener.open(t.size).await {
        Err(e) => feed(format!("{e:#}\r\n").as_bytes()),
        Ok(mut c) => loop {
            tokio::select! {
                out = c.read() => match out { Some(d) => feed(&d), None => break },
                input = t.input.recv() => match input {
                    Some(Input::Data(d)) => c.write(&d),
                    Some(Input::Resize(s)) => c.resize(s),
                    None => return,
                },
            }
        },
    }
    t.closed.store(true, Ordering::Relaxed);
    events.wake();
}
