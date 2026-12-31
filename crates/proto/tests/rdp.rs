mod common;
use std::{num::{NonZeroU16, NonZeroUsize}, sync::{Arc, Mutex, mpsc}, time::Duration};

use common::*;
use ironrdp_cliprdr::{backend::{ClipboardMessage, CliprdrBackend, CliprdrBackendFactory}, pdu::*};
use ironrdp_displaycontrol::pdu::DisplayControlMonitorLayout;
use ironrdp_pdu::PduResult;
use ironrdp_rdpdr::{pdu::efs::*, server::{RdpdrServerBackend, RdpdrServerMessage}};
use ironrdp_server::{BitmapUpdate, CliprdrServerFactory, RdpdrServerFactory, ServerEvent, ServerEventSender, Credentials, DesktopSize, DisplayContext, DisplayUpdate, KeyboardEvent, MouseEvent, PixelFormat, RdpServer, RdpServerDisplay, RdpServerDisplayUpdates, RdpServerInputHandler, ServerResult, TlsIdentityCtx};
use rustgate_core::{Protocol, model::{SharedFolder, Speed}};
use rustgate_proto::{Event, Events, files::{Job, JobState}, framebuffer::Area, rdp::{RdpOperation, RdpSession, Scancode}};
use tokio::sync::mpsc::UnboundedSender;

/// A desktop that takes the size the client asks for.
struct Display { size: (u16, u16), change: Arc<Mutex<Option<UnboundedSender<DesktopSize>>>>, log: Arc<Mutex<Vec<String>>> }
struct Updates(bool, tokio::sync::mpsc::UnboundedReceiver<DesktopSize>);

#[async_trait::async_trait]
impl RdpServerDisplayUpdates for Updates {
    async fn next_update(&mut self) -> ServerResult<Option<DisplayUpdate>> {
        if std::mem::replace(&mut self.0, true) {
            return Ok(self.1.recv().await.map(DisplayUpdate::Resize));
        }
        let side = NonZeroU16::new(64).unwrap();
        Ok(Some(DisplayUpdate::Bitmap(BitmapUpdate {
            x: 64, y: 0, width: side, height: side, format: PixelFormat::BgrX32,
            data: [0u8, 0, 255, 0].repeat(64 * 64).into(), stride: NonZeroUsize::new(256).unwrap(),
        })))
    }
}

#[async_trait::async_trait]
impl RdpServerDisplay for Display {
    async fn size(&mut self) -> DesktopSize { DesktopSize { width: self.size.0, height: self.size.1 } }
    async fn updates(&mut self, _: DisplayContext) -> ServerResult<Box<dyn RdpServerDisplayUpdates>> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        *self.change.lock().unwrap() = Some(tx);
        Ok(Box::new(Updates(false, rx)))
    }
    fn request_layout(&mut self, l: DisplayControlMonitorLayout) {
        let m = &l.monitors()[0];
        let (w, h) = m.dimensions();
        self.log.lock().unwrap().push(format!("{w} x {h} at {:?}", m.desktop_scale_factor()));
        self.size = (w as u16, h as u16);
        if let Some(c) = &*self.change.lock().unwrap() { let _ = c.send(DesktopSize { width: w as u16, height: h as u16 }); }
    }
}

struct Input(Arc<Mutex<Vec<String>>>);
impl RdpServerInputHandler for Input {
    fn keyboard(&mut self, e: KeyboardEvent) { self.0.lock().unwrap().push(format!("{e:?}")); }
    fn mouse(&mut self, _: MouseEvent) {}
}

/// Files on the server's clipboard, and the drive the client shares.
#[derive(Clone, Default)]
struct Shared { files: Arc<Mutex<Vec<(String, Option<Vec<u8>>)>>>, events: Arc<Mutex<Option<UnboundedSender<ServerEvent>>>>, asked: Arc<Mutex<Vec<(u64, u32)>>>, drive: Arc<Mutex<Vec<String>>>,
    /// Whether the clipboard of the current session takes anything yet. What is copied earlier is dropped.
    ready: Arc<std::sync::atomic::AtomicBool>,
    /// The client's clipboard: the format of its files, their list, and what was read of them.
    theirs: Arc<Mutex<(Option<ClipboardFormatId>, Vec<FileDescriptor>, Vec<(u32, Option<Vec<u8>>)>)>> }

impl Shared {
    /// What Ctrl+V does on the server.
    fn paste(&self) -> Vec<FileDescriptor> {
        wait("files on the clipboard", || self.theirs.lock().unwrap().0.is_some());
        let format = self.theirs.lock().unwrap().0.unwrap();
        self.theirs.lock().unwrap().1.clear();
        self.send(ServerEvent::Clipboard(ClipboardMessage::SendInitiatePaste(format)));
        wait("the list", || !self.theirs.lock().unwrap().1.is_empty());
        self.theirs.lock().unwrap().1.clone()
    }
    fn read(&self, index: i32, position: u64, requested_size: u32) -> Option<Vec<u8>> {
        static STREAM: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
        let stream_id = STREAM.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let flags = if requested_size == 0 { FileContentsFlags::SIZE } else { FileContentsFlags::RANGE };
        self.send(ServerEvent::Clipboard(ClipboardMessage::SendFileContentsRequest(FileContentsRequest { stream_id, index, flags, position, requested_size: if requested_size == 0 { 8 } else { requested_size }, data_id: None })));
        wait("content", || self.theirs.lock().unwrap().2.iter().any(|x| x.0 == stream_id));
        self.theirs.lock().unwrap().2.iter().find(|x| x.0 == stream_id).unwrap().1.clone()
    }

    fn send(&self, e: ServerEvent) { let _ = self.events.lock().unwrap().as_ref().expect("connected").send(e); }
    /// What Ctrl+C does on the server.
    fn copy(&self, files: &[(&str, Option<Vec<u8>>)]) {
        wait("the clipboard", || self.ready.load(std::sync::atomic::Ordering::Relaxed));
        *self.files.lock().unwrap() = files.iter().map(|(n, d)| (n.to_string(), d.clone())).collect();
        self.send(ServerEvent::Clipboard(ClipboardMessage::SendInitiateFileCopy(files.iter().map(|(n, d)| {
            let (path, name) = n.rsplit_once('\\').map_or((None, *n), |(p, n)| (Some(p.to_owned()), n));
            let mut f = FileDescriptor::new(name).with_last_write_time((1_700_000_000 + 11_644_473_600) * 10_000_000);
            f.relative_path = path;
            match d { Some(d) => f.with_file_size(d.len() as u64), None => f.with_attributes(ClipboardFileAttributes::DIRECTORY) }
        }).collect())));
    }
}

#[derive(Debug)]
struct Side(Shared);
impl std::fmt::Debug for Shared { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("Shared") } }
ironrdp_core::impl_as_any!(Side);

impl ServerEventSender for Side { fn set_sender(&mut self, s: UnboundedSender<ServerEvent>) { *self.0.events.lock().unwrap() = Some(s) } }
impl CliprdrBackendFactory for Side { fn build_cliprdr_backend(&self) -> Box<dyn CliprdrBackend> { self.0.ready.store(false, std::sync::atomic::Ordering::Relaxed); Box::new(Side(self.0.clone())) } }
impl CliprdrServerFactory for Side {}
impl RdpdrServerFactory for Side { fn build_backend(&self) -> Box<dyn RdpdrServerBackend> { Box::new(Side(self.0.clone())) } }

impl CliprdrBackend for Side {
    fn temporary_directory(&self) -> &str { "" }
    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags { ClipboardGeneralCapabilityFlags::all() }
    fn on_ready(&mut self) { self.0.ready.store(true, std::sync::atomic::Ordering::Relaxed) }
    fn on_request_format_list(&mut self) {}
    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}
    fn on_remote_copy(&mut self, f: &[ClipboardFormat]) { self.0.theirs.lock().unwrap().0 = f.iter().find(|f| f.name().is_some_and(|n| n.value() == ClipboardFormatName::FILE_LIST.value())).map(|f| f.id()) }
    fn on_remote_file_list(&mut self, files: &[FileDescriptor], _: Option<u32>) { self.0.theirs.lock().unwrap().1 = files.to_vec() }
    fn on_format_data_request(&mut self, _: FormatDataRequest) {}
    fn on_format_data_response(&mut self, _: FormatDataResponse<'_>) {}
    fn on_file_contents_request(&mut self, r: FileContentsRequest) {
        self.0.asked.lock().unwrap().push((r.position, r.requested_size));
        let files = self.0.files.lock().unwrap();
        let answer = match &files[r.index as usize].1 {
            Some(d) if files[r.index as usize].0 != "locked" => { let at = r.position as usize; FileContentsResponse::new_data_response(r.stream_id, d[at..(at + r.requested_size as usize).min(d.len())].to_vec()) }
            _ => FileContentsResponse::new_error(r.stream_id),
        };
        self.0.send(ServerEvent::Clipboard(ClipboardMessage::SendFileContentsResponse(answer)));
    }
    fn on_file_contents_response(&mut self, r: FileContentsResponse<'_>) { self.0.theirs.lock().unwrap().2.push((r.stream_id(), (!r.is_error()).then(|| r.data().to_vec()))) }
    fn on_lock(&mut self, _: LockDataId) {}
    fn on_unlock(&mut self, _: LockDataId) {}
}

macro_rules! ignore { ($($n:ident: $t:ty),*) => { $(fn $n(&mut self, _: &$t) -> PduResult<()> { Ok(()) })* } }

impl RdpdrServerBackend for Side {
    fn on_device_announce(&mut self, devices: &[DeviceAnnounceHeader]) -> Vec<(u32, bool)> {
        self.0.drive.lock().unwrap().push(format!("{devices:?}"));
        self.0.send(ServerEvent::Rdpdr(RdpdrServerMessage::Create { device_id: 1, path: "\\in\\hello.txt".into(), desired_access: DesiredAccess::FILE_READ_DATA_OR_FILE_LIST_DIRECTORY, create_disposition: CreateDisposition::FILE_OPEN, create_options: CreateOptions::FILE_NON_DIRECTORY_FILE }));
        // Writing: refused in the first folder, which is read-only, and allowed in the second.
        for id in 1..=devices.len() as u32 {
            self.0.send(ServerEvent::Rdpdr(RdpdrServerMessage::Create { device_id: id, path: "\\new.txt".into(), desired_access: DesiredAccess::GENERIC_WRITE, create_disposition: CreateDisposition::FILE_OVERWRITE_IF, create_options: CreateOptions::FILE_NON_DIRECTORY_FILE }));
        }
        (1..=devices.len() as u32).map(|id| (id, true)).collect()
    }
    fn on_device_remove(&mut self, _: &[u32]) {}
    fn on_client_name(&mut self, _: &str) {}
    fn on_create_complete(&mut self, r: &DeviceCreateResponse) -> PduResult<()> {
        let reply = &r.device_io_reply;
        self.0.drive.lock().unwrap().push(format!("open {}: {}", reply.device_id, reply.io_status == NtStatus::SUCCESS));
        if reply.io_status != NtStatus::SUCCESS || reply.device_id != 1 { return Ok(()) }
        self.0.send(ServerEvent::Rdpdr(RdpdrServerMessage::Read { device_id: 1, file_id: r.file_id, length: 100, offset: 0 }));
        Ok(())
    }
    fn on_read_complete(&mut self, r: &DeviceReadResponse) -> PduResult<()> { self.0.drive.lock().unwrap().push(String::from_utf8_lossy(&r.read_data).into_owned()); Ok(()) }
    ignore! { on_close_complete: DeviceCloseResponse, on_write_complete: DeviceWriteResponse, on_flush_buffers_complete: DeviceFlushBuffersResponse, on_device_control_complete: DeviceControlResponse,
        on_query_information_complete: ClientDriveQueryInformationResponse, on_set_information_complete: ClientDriveSetInformationResponse, on_query_directory_complete: ClientDriveQueryDirectoryResponse,
        on_notify_change_directory_complete: ClientDriveNotifyChangeDirectoryResponse, on_query_volume_information_complete: ClientDriveQueryVolumeInformationResponse,
        on_lock_control_complete: ClientDriveLockControlResponse, on_query_security_complete: ClientDriveQuerySecurityResponse, on_set_security_complete: ClientDriveSetSecurityResponse }
}

fn server(log: Arc<Mutex<Vec<String>>>, shared: Shared) -> u16 {
    let d = tempfile::tempdir().unwrap();
    let cert = rcgen::generate_simple_self_signed(["rdp-test".to_owned()]).unwrap();
    std::fs::write(d.path().join("c.pem"), cert.cert.pem()).unwrap();
    std::fs::write(d.path().join("k.pem"), cert.signing_key.serialize_pem()).unwrap();
    let id = TlsIdentityCtx::init_from_paths(&d.path().join("c.pem"), &d.path().join("k.pem")).unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        tokio::task::LocalSet::new().block_on(&rt, async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap().port()).unwrap();
            // NLA: the server proves nothing and shows nothing until CredSSP succeeds.
            let mut s = RdpServer::builder().with_addr(([127, 0, 0, 1], 0)).with_hybrid(id.make_acceptor().unwrap(), id.pub_key.clone())
                .with_input_handler(Input(log.clone())).with_display_handler(Display { size: (640, 480), change: Arc::default(), log }).with_cliprdr_factory(Some(Box::new(Side(shared.clone())))).with_rdpdr_factory(Some(Box::new(Side(shared)))).build();
            s.set_credentials(Some(Credentials { username: "tester".into(), password: "s3cret-pass".into(), domain: None }));
            while let Ok((tcp, _)) = listener.accept().await {
                let _ = s.run_connection(tcp).await;
            }
        });
    });
    rx.recv().unwrap()
}

#[test]
fn nla_login_after_trust_draws_and_takes_input() {
    let log = Arc::<Mutex<Vec<String>>>::default();
    let port = server(log.clone(), Shared::default());
    let rt = runtime();
    let c = connection(Protocol::Rdp, port);

    let (events, rx) = Events::new(|| {});
    let s = RdpSession::open(rt.handle(), &c, Default::default(), (640, 480), false, events).unwrap();
    let identity = untrusted(&rx);
    assert_eq!(identity.key, format!("rdp://127.0.0.1:{port}"));
    let trust = pin(identity);
    drop(s);

    let (events, rx) = Events::new(|| {});
    let mut s = RdpSession::open(rt.handle(), &c, trust.clone(), (640, 480), true, events).unwrap();
    connected(&rx);
    // Although nothing is shared yet, a direct copy can share its folder later.
    assert!(s.desk.as_ref().unwrap().available());
    wait("pixels", || {
        let f = s.screen.lock().unwrap();
        f.size() == (640, 480) && { let p = f.crop(Area { x: 96, y: 32, w: 1, h: 1 }); p[0] > 240 && p[1] < 15 && p[2] < 15 }
    });
    s.input([RdpOperation::KeyPressed(Scancode::from_u16(0x1E))]);
    s.release_all();
    wait("keys", || log.lock().unwrap().len() >= 2);
    let keys = log.lock().unwrap().join(" ");
    assert!(keys.contains("Pressed") && keys.contains("Released") && keys.contains("30"), "{keys}");
    drop(s);

    let mut bad = c;
    bad.password = rustgate_core::Secret::new("wrong-pass");
    let (events, rx) = Events::new(|| {});
    let _s = RdpSession::open(rt.handle(), &bad, trust, (640, 480), false, events).unwrap();
    let e = next(&rx);
    assert!(matches!(&e, Event::Closed(Some(_))), "{e:?}");
}

fn big(n: u32) -> Vec<u8> { (0..n).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect() }

#[test]
fn copied_files_arrive_fast_from_far_away_and_survive_a_break() {
    let shared = Shared::default();
    let (port, cut) = far(server(Arc::default(), shared.clone()), Duration::from_millis(50));
    let rt = runtime();
    let c = connection(Protocol::Rdp, port);
    let (events, rx) = Events::new(|| {});
    let _s = RdpSession::open(rt.handle(), &c, Default::default(), (640, 480), false, events).unwrap();
    let trust = pin(untrusted(&rx));
    let open = || {
        let (events, rx) = Events::new(|| {});
        let s = RdpSession::open(rt.handle(), &c, trust.clone(), (640, 480), false, events).unwrap();
        connected(&rx);
        // The first picture means that input arrives too.
        wait("pixels", || s.screen.lock().unwrap().crop(Area { x: 96, y: 32, w: 1, h: 1 })[0] > 240);
        (s, rx)
    };
    let (s, _rx) = open();
    let d = s.downloads.as_ref().unwrap();
    let local = tempfile::tempdir().unwrap();
    let at = |n: &str| local.path().join(n);
    let last = |d: &rustgate_proto::rdp::Downloads| -> Job { d.shown().jobs.last().expect("a download").clone() };
    let ended = |d: &rustgate_proto::rdp::Downloads| { wait("the download", || d.shown().jobs.last().is_some_and(|j| !j.active())); last(d) };
    let fetch = |d: &rustgate_proto::rdp::Downloads| { let n = d.shown().jobs.len(); d.download(local.path().into()); wait("a new download", || d.shown().jobs.len() > n) };
    assert!(!d.shown().offered);

    // Asking for one 64 KiB part after the other would take 0.1 s each: half a minute.
    let data = big(20_000_123);
    shared.copy(&[("big.bin", Some(data.clone()))]);
    wait("the offer", || d.shown().offered);
    let start = std::time::Instant::now();
    fetch(d);
    let j = ended(d);
    let took = start.elapsed().as_secs_f64();
    println!("20 MB in {took:.1} s, {} requests", shared.asked.lock().unwrap().len());
    assert_eq!((&j.state, j.done, j.name.as_str()), (&JobState::Done, 20_000_123, "big.bin"));
    assert!(std::fs::read(at("big.bin")).unwrap() == data);
    assert!(took < 10.0, "{took}");
    assert_eq!(std::fs::metadata(at("big.bin")).unwrap().modified().unwrap(), std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000));

    // A folder, with names that must not lead anywhere else, and one file that cannot be read.
    let names: Vec<String> = (0..60).map(|n| format!("dir\\small {n}.txt")).collect();
    let mut all: Vec<(&str, Option<Vec<u8>>)> = vec![("dir", None), ("dir\\empty", None), ("dir\\zero", Some(vec![])), ("..\\..\\evil.txt", Some(b"x".to_vec())), ("locked", Some(b"secret".to_vec()))];
    all.extend(names.iter().map(|n| (n.as_str(), Some(n.as_bytes().to_vec()))));
    shared.copy(&all);
    wait("the offer", || d.shown().offered);
    fetch(d);
    let j = ended(d);
    assert!(matches!(&j.state, JobState::Paused(m) if m.starts_with("1 of 63 files")), "{j:?}");
    assert_eq!(j.files, (62, 63));
    assert!(at("dir/empty").is_dir() && at("evil.txt").is_file() && !at("../evil.txt").exists());
    for n in &names { assert_eq!(std::fs::read(at(&n.replace('\\', "/"))).unwrap(), n.as_bytes()) }
    d.cancel(j.id);

    // An existing file is kept, and the same file is not fetched twice.
    std::fs::write(at("note.txt"), "mine").unwrap();
    shared.copy(&[("note.txt", Some(b"theirs".to_vec())), ("big.bin", Some(data.clone()))]);
    wait("the offer", || d.shown().offered);
    let before = shared.asked.lock().unwrap().len();
    fetch(d);
    assert_eq!(ended(d).state, JobState::Done);
    assert_eq!((std::fs::read(at("note.txt")).unwrap(), std::fs::read(at("note (2).txt")).unwrap()), (b"mine".to_vec(), b"theirs".to_vec()));
    assert_eq!(shared.asked.lock().unwrap().len() - before, 1);

    // The connection breaks in the middle. Once the file is copied again in a new session, it goes on by itself.
    let data = big(60_000_000);
    shared.copy(&[("huge.bin", Some(data.clone()))]);
    wait("the offer", || d.shown().offered);
    fetch(d);
    wait("half of it", || last(d).done > 20_000_000);
    let left = d.leave();
    assert!(!left.is_empty());
    cut.store(true, std::sync::atomic::Ordering::Relaxed);
    drop(s);
    std::thread::sleep(Duration::from_millis(300));
    cut.store(false, std::sync::atomic::Ordering::Relaxed);
    let (s, _rx) = open();
    let d = s.downloads.as_ref().unwrap();
    d.restore(left);
    wait("the reminder", || matches!(d.shown().jobs.last().map(|j| j.state.clone()), Some(JobState::Paused(m)) if m.contains("again")));
    shared.asked.lock().unwrap().clear();
    // Another file is not mistaken for it.
    shared.copy(&[("huge.bin", Some(data[..50_000_000].to_vec()))]);
    std::thread::sleep(Duration::from_millis(500));
    assert!(matches!(last(d).state, JobState::Paused(_)));
    shared.copy(&[("huge.bin", Some(data.clone()))]);
    wait("going on", || last(d).active() || last(d).state == JobState::Done);
    let j = ended(d);
    assert_eq!((j.state, j.done), (JobState::Done, 60_000_000));
    assert!(std::fs::read(at("huge.bin")).unwrap() == data);
    let again: u64 = shared.asked.lock().unwrap().iter().map(|a| u64::from(a.1)).sum();
    assert!(again < 40_100_000, "{again}");
    assert!(std::fs::read_dir(local.path()).unwrap().all(|f| !f.unwrap().file_name().to_string_lossy().contains(".part")));
}

#[test]
fn files_from_here_can_be_pasted_on_the_server() {
    let shared = Shared::default();
    let port = server(Arc::default(), shared.clone());
    let rt = runtime();
    let c = connection(Protocol::Rdp, port);
    let (events, rx) = Events::new(|| {});
    let _s = RdpSession::open(rt.handle(), &c, Default::default(), (640, 480), false, events).unwrap();
    let trust = pin(untrusted(&rx));
    let (events, rx) = Events::new(|| {});
    let s = RdpSession::open(rt.handle(), &c, trust, (640, 480), false, events).unwrap();
    let o = s.offers.as_ref().unwrap();

    let local = tempfile::tempdir().unwrap();
    let data = big(3_000_123);
    std::fs::create_dir(local.path().join("dir")).unwrap();
    std::fs::write(local.path().join("dir/گزارش.bin"), &data).unwrap();
    std::fs::write(local.path().join("empty"), "").unwrap();
    // Offered before the connection is ready, so it has to wait.
    let id = o.offer(vec![local.path().join("dir"), local.path().join("empty")]);
    connected(&rx);
    let list = shared.paste();
    let seen: Vec<_> = list.iter().map(|f| (f.relative_path.clone().unwrap_or_default(), f.name.clone(), f.file_size)).collect();
    assert_eq!(seen, [(String::new(), "dir".into(), None), ("dir".into(), "گزارش.bin".into(), Some(3_000_123)), (String::new(), "empty".into(), Some(0))]);
    let now = o.state(id).unwrap();
    assert_eq!((now.files, now.total, now.sent, now.done, now.alive, now.name.as_str()), (2, 3_000_123, 0, false, true, "dir and 1 more"));

    assert_eq!(shared.read(1, 0, 0).unwrap(), 3_000_123u64.to_le_bytes());
    let mut got = vec![];
    while got.len() < data.len() { got.extend(shared.read(1, got.len() as u64, (data.len() - got.len()).min(1_000_000) as u32).unwrap()) }
    assert!(got == data);
    assert!(!o.state(id).unwrap().done);
    shared.read(2, 0, 0).unwrap();
    assert!(o.state(id).unwrap().done);
    // A folder has no content, and nothing else on this computer can be asked for.
    assert_eq!((shared.read(0, 0, 10), shared.read(3, 0, 10)), (None, None));

    // A later offer takes its place, and a copy on the server ends that one.
    std::fs::write(local.path().join("second"), "2").unwrap();
    // The server must know of the new list before it asks, or it means the old one.
    shared.theirs.lock().unwrap().0 = None;
    let second = o.offer(vec![local.path().join("second")]);
    wait("the second", || o.current().is_some_and(|c| c.id == second));
    wait("its list", || shared.paste()[0].name == "second");
    assert_eq!(shared.read(0, 0, 1).unwrap(), b"2");
    shared.copy(&[("theirs", Some(vec![1]))]);
    wait("the end", || o.current().is_none());
    assert!(o.state(second).unwrap().done);

    // Taking an offer back empties the clipboard there.
    shared.theirs.lock().unwrap().0 = None;
    wait("the other side's files", || s.downloads.as_ref().unwrap().shown().offered);
    let third = o.offer(vec![local.path().join("second")]);
    wait("the third", || shared.theirs.lock().unwrap().0.is_some() && o.current().is_some_and(|c| c.id == third));
    assert!(!s.downloads.as_ref().unwrap().shown().offered);
    o.withdraw(third);
    wait("nothing to paste", || shared.theirs.lock().unwrap().0.is_none());
    assert!(!o.state(third).unwrap().alive);

    // What cannot be offered says so.
    let bad = o.offer(vec![local.path().join("none")]);
    wait("the error", || o.state(bad).unwrap().error.is_some());
    assert_eq!(o.state(u64::MAX), None);
}

#[test]
fn the_resolution_can_be_chosen_and_changed() {
    let log = Arc::<Mutex<Vec<String>>>::default();
    let rt = runtime();
    let mut c = connection(Protocol::Rdp, server(log.clone(), Shared::default()));
    (c.rdp.scale, c.rdp.colors, c.rdp.speed) = (150, 16, Speed::Fast);
    let (events, rx) = Events::new(|| {});
    let _s = RdpSession::open(rt.handle(), &c, Default::default(), (1280, 720), false, events).unwrap();
    let trust = pin(untrusted(&rx));
    let (events, rx) = Events::new(|| {});
    let mut s = RdpSession::open(rt.handle(), &c, trust, (1280, 720), false, events).unwrap();
    connected(&rx);
    let size = |s: &RdpSession| s.screen.lock().unwrap().size();
    wait("a picture", || size(&s) != (0, 0));
    s.scale = 200;
    wait("the new size", || { if size(&s) != (1600, 900) { s.resize(1600, 900); std::thread::sleep(Duration::from_millis(200)) } size(&s) == (1600, 900) });
    assert!(log.lock().unwrap().contains(&"1600 x 900 at Some(200)".to_owned()), "{log:?}");
}

#[test]
fn shared_folders_can_be_read_and_written_only_where_allowed() {
    let shared = Shared::default();
    let local = tempfile::tempdir().unwrap();
    std::fs::create_dir(local.path().join("in")).unwrap();
    std::fs::write(local.path().join("in/hello.txt"), "from here").unwrap();
    let rt = runtime();
    let mut c = connection(Protocol::Rdp, server(Arc::default(), shared.clone()));
    let folder = |p: &std::path::Path, read_only| SharedFolder { path: p.display().to_string(), name: "My: files".into(), read_only };
    let second = tempfile::tempdir().unwrap();
    c.rdp.folders = vec![folder(&local.path().join("gone"), true), folder(local.path(), true), folder(second.path(), false)];
    let (events, rx) = Events::new(|| {});
    let _s = RdpSession::open(rt.handle(), &c, Default::default(), (640, 480), false, events).unwrap();
    assert!(matches!(next(&rx), Event::Notice(m) if m.contains("gone is not shared")));
    let trust = pin(untrusted(&rx));
    let (events, _rx) = Events::new(|| {});
    let _s = RdpSession::open(rt.handle(), &c, trust, (640, 480), false, events).unwrap();
    wait("the file", || shared.drive.lock().unwrap().iter().any(|l| l == "from here"));
    assert!(shared.drive.lock().unwrap().iter().any(|l| l.contains("Filesystem")));
    let answers = || shared.drive.lock().unwrap().iter().filter(|l| l.starts_with("open")).cloned().collect::<std::collections::BTreeSet<_>>();
    wait("all answers", || answers().len() == 3);
    assert_eq!(answers().into_iter().collect::<Vec<_>>(), ["open 1: false", "open 1: true", "open 2: true"]);
    assert!(!local.path().join("new.txt").exists() && second.path().join("new.txt").exists());
}
