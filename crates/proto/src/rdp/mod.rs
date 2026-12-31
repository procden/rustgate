mod copied;
mod desk;
mod offer;
#[cfg(not(windows))]
mod folders;
#[cfg(not(windows))]
mod text;

use std::sync::{Arc, Mutex};

use ironrdp_client::{
    config::{ClipboardType, Config, ConfigBuilder, Destination, TransportKind},
    output_channel::output_channel,
    rdp::{RdpClient, RdpInputEvent, RdpdrBackendFactory, RdpInputSender, RdpOutputEvent},
};
use ironrdp_input::{Database, Operation};
use rustgate_core::{Connection, model::{SharedFolder, Speed}, trust::TrustStore};
use tokio::runtime::Handle;

use crate::{Event, Events, Framebuffer, framebuffer::Area, net::Dialer, tls};

pub use copied::{Copied, Downloads, Left};
pub use desk::Desk;
pub(crate) use desk::{NAME as DESK_NAME, Shared as DeskShare};
pub use offer::{Offered, Offers};
pub use ironrdp_input::{MouseButton, MousePosition, Operation as RdpOperation, Scancode, WheelRotations};

pub struct RdpSession {
    pub screen: Arc<Mutex<Framebuffer>>,
    /// Downloads of files copied on the server, unless the clipboard is not shared.
    pub downloads: Option<Downloads>,
    /// Puts files on the server's clipboard, under the same condition.
    pub offers: Option<Offers>,
    /// Starts direct copies there, if that was allowed.
    pub desk: Option<Desk>,
    /// Size of text and icons in percent, sent with the next change of size.
    pub scale: u32,
    keys: Database,
    input: RdpInputSender,
    #[cfg(windows)]
    _clipboard: Option<UiThread<ironrdp_cliprdr_native::WinClipboard>>,
}

impl RdpSession {
    /// On Windows this must run on the UI thread, which pumps messages for the clipboard window.
    pub fn open(rt: &Handle, c: &Connection, trust: TrustStore, size: (u16, u16), direct: bool, events: Events) -> anyhow::Result<Self> {
        // The endpoint is `host:port` of whichever server is being verified: gateway, target or redirection target.
        // Through an SSH server the client talks to a port on this computer, which says nothing about the target.
        let through = c.route.is_some().then(|| format!("{}:{}", c.host, c.port));
        let (callback, refused) = tls::pin_callback(trust.clone(), move |endpoint| format!("rdp://{}", through.as_deref().unwrap_or(endpoint).to_lowercase()));
        let relay = match &c.route {
            Some(_) if !c.rdp.gateway_host.is_empty() => anyhow::bail!("use either an RD Gateway or an SSH connection to go through, not both"),
            Some(_) => { let l = std::net::TcpListener::bind("127.0.0.1:0")?; l.set_nonblocking(true)?; Some(l) }
            None => None,
        };
        let at = match &relay { Some(l) => ("127.0.0.1", l.local_addr()?.port()), None => (c.host.as_str(), c.port) };
        let config = config(c, at, size, direct, callback)?;
        let (tx, mut rx) = output_channel(64);
        let client = RdpClient::new(config, tx).with_desktop_updates().with_auto_reconnect(5);
        let input = client.input_sender();
        let mut client = client;
        let link = copied::Link::new(input.clone());
        // The library registers a window class on first use, which fails if two threads do so at once.
        #[cfg(windows)]
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        #[cfg(windows)]
        let registering = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(windows)]
        let clipboard = if c.rdp.clipboard { Some(UiThread(ironrdp_cliprdr_native::WinClipboard::with_file_transfer(link.clone(), c.rdp.clipboard_files)?)) } else { None };
        #[cfg(windows)]
        drop(registering);
        #[cfg(windows)]
        let system = clipboard.as_ref().map(|c| c.0.backend_factory());
        #[cfg(not(windows))]
        let system = if c.rdp.clipboard {
            let to = link.clone();
            text::Factory::new(|| arboard::Clipboard::new().ok(), Arc::new(move |m| to.send(m, false))).map(|f| Box::new(f) as Box<dyn ironrdp_client::rdp::CliprdrBackendFactory + Send>)
        } else { None };
        let (mut downloads, mut offers) = (None, None);
        if c.rdp.clipboard && c.rdp.clipboard_files {
            let o = Offers::new(link.clone(), events.clone());
            let (d, mut factory) = Downloads::new(link, events.clone(), o.clone());
            factory.system = system;
            (client, downloads, offers) = (client.with_cliprdr_backend_factory(Box::new(factory)), Some(d), Some(o));
        } else if let Some(s) = system { client = client.with_cliprdr_backend_factory(s) }
        let desk = if direct { Desk::new(input.clone()).ok() } else { None };
        if let Some(f) = shared_folders(c, desk.as_ref(), &events) { client = client.with_rdpdr_backend_factory(f) }
        let screen = Arc::<Mutex<Framebuffer>>::default();
        let fb = screen.clone();
        events.status(format!("Connecting to {}:{}", c.host, c.port));

        // The client's future is not `Send`, so it gets its own thread; `Drop` asks it to close.
        let handle = rt.clone();
        let failed = Arc::<Mutex<Option<anyhow::Error>>>::default();
        let (route, report, says) = (c.clone(), failed.clone(), events.clone());
        let again = desk.clone();
        std::thread::Builder::new().name("rdp".into()).spawn(move || handle.block_on(async move {
            let mut relays = tokio::task::JoinSet::new();
            if let Some(l) = relay {
                let l = tokio::net::TcpListener::from_std(l).expect("a listening socket");
                match Dialer::new(&route, &trust, &says).await {
                    Ok(d) => { relays.spawn(pass_on(l, d, route.host.clone(), route.port, says, report)); }
                    Err(e) => { *report.lock().expect("lock") = Some(e); return }
                }
            }
            client.run().await;
        }))?;
        rt.spawn(async move {
            let mut end = None;
            while let Some(event) = rx.recv().await {
                match event {
                    RdpOutputEvent::Connected => events.send(Event::Connected),
                    RdpOutputEvent::DesktopSize(s) => fb.lock().expect("lock").resize(s.width.into(), s.height.into()),
                    RdpOutputEvent::Image { buffer, width, height } => {
                        let (w, h) = (usize::from(width.get()), usize::from(height.get()));
                        let mut fb = fb.lock().expect("lock");
                        fb.resize(w, h);
                        fb.blit(Area { x: 0, y: 0, w, h }, &bytes(&buffer), [2, 1, 0]);
                    }
                    RdpOutputEvent::DesktopUpdate(u) => {
                        let (buffer, w, h, r) = u.into_parts();
                        let mut fb = fb.lock().expect("lock");
                        fb.resize(w.get().into(), h.get().into());
                        let a = Area { x: r.left.into(), y: r.top.into(), w: usize::from(r.right - r.left) + 1, h: usize::from(r.bottom - r.top) + 1 };
                        fb.blit(a, &bytes(&buffer), [2, 1, 0]);
                    }
                    RdpOutputEvent::AutoReconnecting { .. } => events.status("Connection lost, reconnecting"),
                    RdpOutputEvent::AutoReconnected => { if let Some(d) = &again { d.again() } events.send(Event::Connected) }
                    RdpOutputEvent::ConnectionFailure(e) => {
                        end = Some(format!("{:#}", anyhow::Error::new(e)));
                        break;
                    }
                    RdpOutputEvent::Terminated(r) => {
                        end = r.err().map(|e| format!("{:#}", anyhow::Error::new(e)));
                        break;
                    }
                    _ => continue,
                }
                events.wake();
            }
            let refused = refused.lock().expect("lock").take();
            let failed = failed.lock().expect("lock").take();
            events.send(match (refused, failed) {
                (Some(identity), _) => Event::Untrusted(identity),
                (_, Some(e)) => crate::closed(Err(e)),
                _ => Event::Closed(end),
            });
        });
        Ok(Self {
            screen, input, downloads, offers, desk, scale: c.rdp.scale.clamp(100, 500), keys: Database::new(),
            #[cfg(windows)]
            _clipboard: clipboard,
        })
    }

    pub fn input(&mut self, ops: impl IntoIterator<Item = Operation>) {
        let events = self.keys.apply(ops);
        self.send(events);
    }

    /// Releases everything held down, e.g. when the tab loses focus.
    pub fn release_all(&mut self) {
        let events = self.keys.release_all();
        self.send(events);
    }

    pub fn resize(&self, width: u16, height: u16) {
        let (width, height) = clamp(width, height);
        let _ = self.input.try_send(RdpInputEvent::Resize { width, height, scale_factor: self.scale, physical_size: None });
    }

    fn send(&self, events: smallvec::SmallVec<[ironrdp_pdu::input::fast_path::FastPathInputEvent; 2]>) {
        if !events.is_empty() {
            let _ = self.input.try_send(RdpInputEvent::FastPath(events));
        }
    }
}

/// A value that stays on the UI thread although the tab holding it must be `Send` to be shown in a window of its own.
#[cfg(windows)]
struct UiThread<T>(#[allow(dead_code, reason = "kept until the session ends")] T);

// SAFETY: every window of the program is drawn by the one UI thread, which also creates and drops tabs. Nothing reads the value.
#[cfg(windows)]
unsafe impl<T> Send for UiThread<T> {}

impl Drop for RdpSession {
    fn drop(&mut self) {
        self.input.request_close();
    }
}

/// Sizes the display-control channel accepts: 200..=8192 and an even width.
fn clamp(w: u16, h: u16) -> (u16, u16) {
    (w.clamp(200, 8192) & !1, h.clamp(200, 8192))
}

fn bytes(px: &[u32]) -> Vec<u8> {
    px.iter().flat_map(|p| p.to_le_bytes()).collect()
}

/// Carries the client's connections to the target through the SSH server.
async fn pass_on(l: tokio::net::TcpListener, d: Dialer, host: String, port: u16, events: Events, failed: Arc<Mutex<Option<anyhow::Error>>>) {
    let mut running = tokio::task::JoinSet::new();
    while let Ok((mut near, _)) = l.accept().await {
        match d.connect(&host, port, &events).await {
            Ok(mut far) => { running.spawn(async move { let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await; }); }
            Err(e) => *failed.lock().expect("lock") = Some(e),
        }
    }
}

fn config(c: &Connection, at: (&str, u16), size: (u16, u16), direct: bool, callback: ironrdp_tls::CertificateValidationCallback) -> anyhow::Result<Config> {
    use ironrdp_pdu::rdp::{capability_sets::MajorPlatformType, client_info::PerformanceFlags};
    let (w, h) = clamp(size.0, size.1);
    let mut b = ConfigBuilder::new()
        .with_destination(Destination::from_parts(at.0, at.1))
        .with_username(c.username.as_str())
        .with_password(c.password.expose())
        .with_desktop_width(w)
        .with_desktop_height(h)
        .with_client_build(1)
        .with_client_dir("C:\\Program Files\\RustGate")
        .with_client_name("RustGate")
        .with_platform(MajorPlatformType::WINDOWS)
        // Strict plus the pin callback; the library's default accepts any certificate.
        .with_certificate_validation(ironrdp_tls::CertificateValidation::Strict)
        .with_certificate_validation_callback(callback)
        .with_credssp(true)
        .with_autologon(true)
        // Decided at sign-in: without it, no folder can be shared later for a direct copy either.
        .with_rdpdr(direct || !c.rdp.folders.is_empty())
        .with_administrative_session(c.rdp.admin_session)
        .with_clipboard(if c.rdp.clipboard && (cfg!(windows) || c.rdp.clipboard_files) { ClipboardType::Enable } else { ClipboardType::Disable });
    let scale = c.rdp.scale.clamp(100, 500);
    // The second value may only be one of three; it is for old programs from the store.
    b = b.with_desktop_scale_factor(scale).with_device_scale_factor(if scale >= 180 { 180 } else if scale >= 140 { 140 } else { 100 });
    b = b.with_color_depth(if c.rdp.colors == 16 { 16 } else { 32 });
    type P = PerformanceFlags;
    let less = P::DISABLE_WALLPAPER | P::DISABLE_FULLWINDOWDRAG | P::DISABLE_MENUANIMATIONS;
    match c.rdp.speed {
        Speed::Auto => {}
        Speed::Best => b = b.with_performance_flags(P::ENABLE_FONT_SMOOTHING | P::ENABLE_DESKTOP_COMPOSITION).with_lossy_compression(false),
        Speed::Balanced => b = b.with_performance_flags(less | P::ENABLE_FONT_SMOOTHING),
        Speed::Fast => b = b.with_performance_flags(less | P::DISABLE_THEMING | P::DISABLE_CURSOR_SHADOW).with_lossy_compression(true),
    }
    if !c.domain.is_empty() {
        b = b.with_domain(c.domain.as_str());
    }
    b = b.with_sound(c.rdp.sound);
    #[cfg(windows)]
    {
        if !media_foundation() {
            b = b.with_h264_decoder(None);
        }
    }
    if !c.rdp.gateway_host.is_empty() {
        let (host, port) = rustgate_core::transfer::split_host_port(&c.rdp.gateway_host);
        let port = port.unwrap_or(443);
        let own = !c.rdp.gateway_username.is_empty();
        b = b
            .with_transport(TransportKind::Gateway { endpoint: format!("{host}:{port}"), prefer_direct: false })
            .with_gateway_username(if own { &c.rdp.gateway_username } else { &c.username }.as_str())
            .with_gateway_password(if own { &c.rdp.gateway_password } else { &c.password }.expose());
    }
    b.build()
}

/// Whether H.264 decoding is installed. Windows N editions and many servers lack it, and because the
/// program loads the library on demand, calling it there would crash.
#[cfg(windows)]
fn media_foundation() -> bool {
    use windows::{Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW}, core::w};
    // SAFETY: loads a system library, from the system folder only, and keeps it loaded.
    unsafe { LoadLibraryExW(w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.is_ok()
}

/// What the server may use of this computer. Folders that cannot be shared are reported and left out.
fn shared_folders(c: &Connection, desk: Option<&Desk>, events: &Events) -> Option<Box<dyn RdpdrBackendFactory + Send>> {
    let mut names: Vec<String> = vec![];
    let mut found = vec![];
    for f in &c.rdp.folders {
        let mut name = f.shown();
        let mut n = 2;
        while names.iter().any(|x| x.eq_ignore_ascii_case(&name)) { name = format!("{} {n}", f.shown()); n += 1 }
        let id = names.len() as u32 + 1;
        match share(id, &name, f) { Ok(d) => { names.push(name); found.push(d) } Err(e) => events.send(Event::Notice(format!("{} is not shared: {e}", f.path))) }
    }
    // Only announced to the server while a copy needs it.
    let desk = desk.and_then(|d| share(desk::ID, desk::NAME, &SharedFolder { path: d.dir().display().to_string(), ..Default::default() }).ok());
    if found.is_empty() && desk.is_none() { None } else { factory(found, desk) }
}

#[cfg(windows)]
fn share(id: u32, name: &str, f: &SharedFolder) -> Result<ironrdp_rdpdr_native::RedirectedDrive, String> {
    let path = f.path.trim().replace('/', "\\");
    // "D:" means the current folder of that drive, "D:\" all of it.
    let path = if path.len() == 2 && path.ends_with(':') { path + "\\" } else if path.len() > 3 { path.trim_end_matches('\\').to_owned() } else { path };
    // The library only looks at how the path is written.
    if !std::path::Path::new(&path).is_dir() { return Err("there is no such folder".into()) }
    ironrdp_rdpdr_native::RedirectedDrive::new(id, name, path, f.read_only).map_err(|_| "choose a folder that exists on a drive of this computer".into())
}

#[cfg(windows)]
fn factory(mut found: Vec<ironrdp_rdpdr_native::RedirectedDrive>, desk: Option<ironrdp_rdpdr_native::RedirectedDrive>) -> Option<Box<dyn RdpdrBackendFactory + Send>> {
    let shown = found.iter().map(|d| d.device_id()).collect();
    let later = desk.is_some();
    found.extend(desk);
    Some(Box::new(ironrdp_rdpdr_native::WindowsRdpdrBackendFactory::from_drive_configuration(found, shown).ok()?.with_dynamic_drives(later)))
}

#[cfg(not(windows))]
fn share(id: u32, name: &str, f: &SharedFolder) -> Result<folders::Folder, String> {
    if std::path::Path::new(&f.path).is_dir() { Ok(folders::Folder { id, name: name.into(), path: f.path.clone(), read_only: f.read_only }) } else { Err("there is no such folder".into()) }
}

#[cfg(not(windows))]
fn factory(found: Vec<folders::Folder>, desk: Option<folders::Folder>) -> Option<Box<dyn RdpdrBackendFactory + Send>> { Some(Box::new(folders::Factory(found, desk))) }
