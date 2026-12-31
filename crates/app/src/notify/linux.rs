//! Messages through the notification service that every common desktop on Linux has.

use std::collections::HashMap;

use tokio::sync::mpsc;
use tokio_stream::StreamExt as _;
use zbus::zvariant::Value;

use super::{Back, Notice, escaped};

pub type To = mpsc::UnboundedSender<Notice>;

const NAME: &str = "org.freedesktop.Notifications";

pub fn start(rt: &tokio::runtime::Handle, back: Back) -> To {
    let (tx, mut rx) = mpsc::unbounded_channel();
    rt.spawn(async move {
        // Without a service the next message tries again.
        while let Some(first) = rx.recv().await { if let Err(e) = async { serve(&zbus::Connection::session().await?, first, &mut rx, &back).await }.await { back.end(Err(e)) } }
    });
    tx
}

async fn serve(bus: &zbus::Connection, first: Notice, rx: &mut mpsc::UnboundedReceiver<Notice>, back: &Back) -> zbus::Result<()> {
    let service = zbus::Proxy::new(bus, NAME, "/org/freedesktop/Notifications", NAME).await?;
    let html = service.call::<_, _, Vec<String>>("GetCapabilities", &()).await?.iter().any(|c| c == "body-markup");
    let mut clicks = service.receive_signal("ActionInvoked").await?;
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../../res/icon.png")).ok();
    // The number the desktop gave to each message, and where it leads.
    let mut sent: HashMap<String, (u32, u64)> = HashMap::new();
    let mut next = Some(first);
    loop {
        if let Some(n) = next.take() {
            let mut hints = HashMap::from([("desktop-entry", Value::from("rustgate"))]);
            if let Some(i) = &icon { hints.insert("image-data", Value::from((i.width as i32, i.height as i32, i.width as i32 * 4, true, 8i32, 4i32, i.rgba.as_slice()))); }
            let text = if html { escaped(&n.text) } else { n.text };
            let id: u32 = service.call("Notify", &("RustGate", sent.get(&n.key).map_or(0, |s| s.0), "", n.title.as_str(), text.as_str(), ["default", "Open"].as_slice(), hints, -1i32)).await?;
            sent.insert(n.key, (id, n.tab));
            back.end(Ok::<_, zbus::Error>(()));
        }
        tokio::select! {
            n = rx.recv() => match n { Some(n) => next = Some(n), None => return Ok(()) },
            m = clicks.next() => match m {
                Some(m) => if let Ok((id, _)) = m.body().deserialize::<(u32, String)>() && let Some((_, tab)) = sent.values().find(|s| s.0 == id) { back.click(*tab) },
                None => return Err(zbus::Error::Failure("the notification service went away".into())),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{io::BufRead as _, process::{Command, Stdio}, sync::{Arc, Mutex}, time::Duration};

    use zbus::object_server::SignalEmitter;

    use super::*;

    type Shown = (String, u32, String, String, String, Vec<String>, Vec<String>);

    /// A desktop that notes what it is asked to show, and whose user clicks everything at once.
    struct Desktop(Arc<Mutex<Vec<Shown>>>);

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl Desktop {
        fn get_capabilities(&self) -> Vec<String> { vec!["actions".into(), "body-markup".into()] }

        #[expect(clippy::too_many_arguments, reason = "the desktop wants them all")]
        async fn notify(&self, #[zbus(signal_emitter)] e: SignalEmitter<'_>, app: String, replaces: u32, icon: String, title: String, text: String, actions: Vec<String>, hints: HashMap<String, zbus::zvariant::OwnedValue>, _expire: i32) -> u32 {
            let mut hints: Vec<_> = hints.into_keys().collect();
            hints.sort();
            self.0.lock().unwrap().push((app, replaces, icon, title, text, actions, hints));
            let e = e.to_owned();
            tokio::spawn(async move { tokio::time::sleep(Duration::from_millis(200)).await; Desktop::action_invoked(&e, 7, "default").await.unwrap() });
            7
        }

        #[zbus(signal)]
        async fn action_invoked(e: &SignalEmitter<'_>, id: u32, key: &str) -> zbus::Result<()>;
    }

    #[test]
    fn a_click_on_a_message_leads_back() {
        let d = tempfile::tempdir().unwrap();
        let Ok(mut bus) = Command::new("dbus-daemon").args(["--session", "--nofork", "--print-address"]).arg(format!("--address=unix:path={}/bus", d.path().display())).stdout(Stdio::piped()).spawn() else { eprintln!("needs dbus-daemon"); return };
        let mut address = String::new();
        std::io::BufReader::new(bus.stdout.take().unwrap()).read_line(&mut address).unwrap();
        let shown = Arc::<Mutex<Vec<Shown>>>::default();
        let back = Back { wake: Arc::new(|| {}), clicked: Arc::default(), problem: Arc::default() };
        let done = tokio::runtime::Runtime::new().unwrap().block_on(async { tokio::time::timeout(Duration::from_secs(20), async {
            let connect = || zbus::connection::Builder::address(address.trim()).unwrap();
            let _desktop = connect().name(NAME).unwrap().serve_at("/org/freedesktop/Notifications", Desktop(shown.clone())).unwrap().build().await.unwrap();
            let mine = connect().build().await.unwrap();
            let (tx, mut rx) = mpsc::unbounded_channel();
            let notice = |title: &str| Notice { title: title.into(), text: "Codex on <web>".into(), key: "5 a".into(), tab: 5 };
            tx.send(notice("One <needs> you")).unwrap();
            let serves = serve(&mine, notice("One has finished"), &mut rx, &back);
            let clicked = async { loop { if let Some(t) = back.clicked.lock().unwrap().take() { break t } tokio::time::sleep(Duration::from_millis(30)).await } };
            tokio::select! { r = serves => panic!("{r:?}"), t = clicked => t }
        }).await });
        let _ = (bus.kill(), bus.wait());
        assert_eq!(done, Ok(5));
        let shown = shown.lock().unwrap();
        assert_eq!((shown.len(), shown[0].1, shown[1].1), (2, 0, 7));
        // Only the text below the title is read as HTML.
        assert_eq!((shown[1].3.as_str(), shown[1].4.as_str()), ("One <needs> you", "Codex on &lt;web&gt;"));
        assert_eq!((&shown[0].5[..], &shown[0].6[..]), (&["default".to_owned(), "Open".into()][..], &["desktop-entry".to_owned(), "image-data".into()][..]));
        assert_eq!(*back.problem.lock().unwrap(), None);
    }
}
