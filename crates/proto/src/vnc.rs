use std::sync::{Arc, Mutex};

use rustgate_core::{Connection, trust::TrustStore};
use tokio::{runtime::Handle, sync::mpsc};
use vnc::{PixelFormat, VncConnector, VncEncoding, VncError, VncEvent, X11Event};

use crate::{Event, Events, Framebuffer, Task, framebuffer::Area, net::Dialer};

pub struct VncSession {
    pub screen: Arc<Mutex<Framebuffer>>,
    input: mpsc::UnboundedSender<X11Event>,
    view_only: bool,
    _task: Task,
}

impl VncSession {
    pub fn open(rt: &Handle, c: Connection, trust: TrustStore, events: Events) -> Self {
        let screen = Arc::<Mutex<Framebuffer>>::default();
        let (input, rx) = mpsc::unbounded_channel();
        let view_only = c.vnc.view_only;
        let fb = screen.clone();
        let task = rt.spawn(async move {
            let end = run(&c, &trust, &fb, rx, &events).await;
            events.send(crate::closed(end));
        });
        Self { screen, input, view_only, _task: Task(task) }
    }

    /// `buttons` is the RFB mask: 1 left, 2 middle, 4 right, 8/16 wheel up/down.
    pub fn pointer(&self, x: u16, y: u16, buttons: u8) {
        self.send(X11Event::PointerEvent((x, y, buttons).into()));
    }
    /// `keysym` is an X11 key symbol.
    pub fn key(&self, keysym: u32, down: bool) {
        self.send(X11Event::KeyEvent((keysym, down).into()));
    }
    pub fn clipboard(&self, text: String) {
        self.send(X11Event::CopyText(text));
    }
    fn send(&self, e: X11Event) {
        if !self.view_only {
            let _ = self.input.send(e);
        }
    }
}

async fn run(c: &Connection, trust: &TrustStore, fb: &Mutex<Framebuffer>, mut input: mpsc::UnboundedReceiver<X11Event>, events: &Events) -> anyhow::Result<()> {
    let tcp = Dialer::new(c, trust, events).await?.connect(&c.host, c.port, events).await?;
    let password = c.password.clone();
    let mut connector = VncConnector::new(tcp)
        .set_auth_method(async move { Ok::<_, VncError>(password.expose().to_owned()) })
        .set_pixel_format(PixelFormat::bgra())
        .allow_shared(true);
    if !c.username.is_empty() {
        connector = connector.set_ard_credentials(c.username.as_str(), c.password.expose());
    }
    for e in [VncEncoding::Zrle, VncEncoding::Trle, VncEncoding::CopyRect, VncEncoding::Raw, VncEncoding::DesktopSizePseudo] {
        connector = connector.add_encoding(e);
    }
    let client = connector.build()?.try_start().await?.finish()?;
    events.send(Event::Connected);
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(16));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            e = client.recv_event() => {
                match e? {
                    VncEvent::SetResolution(s) => fb.lock().expect("lock").resize(s.width.into(), s.height.into()),
                    VncEvent::RawImage(r, data) => fb.lock().expect("lock").blit(area(&r), &data, [2, 1, 0]),
                    VncEvent::Copy(to, from) => fb.lock().expect("lock").copy(area(&to), from.x.into(), from.y.into()),
                    VncEvent::Text(t) => events.send(Event::ClipboardText(t)),
                    VncEvent::Error(e) => anyhow::bail!(e),
                    _ => continue,
                }
                events.wake();
            }
            i = input.recv() => match i {
                Some(i) => client.input(i).await?,
                None => break,
            },
            _ = tick.tick() => client.input(X11Event::Refresh).await?,
        }
    }
    client.close().await?;
    Ok(())
}

fn area(r: &vnc::Rect) -> Area {
    Area { x: r.x.into(), y: r.y.into(), w: r.width.into(), h: r.height.into() }
}
