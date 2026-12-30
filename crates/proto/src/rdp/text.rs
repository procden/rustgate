//! Copied text goes both ways on Linux. On Windows its own clipboard does this, files included.

use std::{sync::{Arc, mpsc}, time::{Duration, Instant}};

use ironrdp_cliprdr::{backend::{ClipboardMessage, CliprdrBackend, CliprdrBackendFactory}, pdu::*};

/// How often this computer's clipboard is looked at, as nothing tells when it changes.
const LOOK: Duration = Duration::from_millis(500);
/// More than this is not worth holding up the picture.
const MOST: usize = 16 << 20;

type Send = Arc<dyn Fn(ClipboardMessage) + std::marker::Send + Sync>;

/// This computer's clipboard.
pub(super) trait Store: 'static { fn get(&mut self) -> Option<String>; fn set(&mut self, text: String); }

impl Store for arboard::Clipboard {
    fn get(&mut self) -> Option<String> { self.get_text().ok() }
    fn set(&mut self, text: String) { let _ = self.set_text(text); }
}

enum Msg { Announce, Wanted, Arrived(String) }

pub(super) struct Factory(mpsc::Sender<Msg>, Send);

impl Factory {
    /// `open` runs on the thread that keeps the clipboard, because copied text is lost with it.
    pub fn new<S: Store>(open: impl FnOnce() -> Option<S> + std::marker::Send + 'static, send: Send) -> Option<Self> {
        let (to, from) = mpsc::channel();
        let (ready, opened) = mpsc::channel();
        let out = send.clone();
        std::thread::Builder::new().name("clipboard".into()).spawn(move || {
            let Some(mut store) = open() else { return };
            let _ = ready.send(());
            serve(&mut store, &from, &out);
        }).ok()?;
        opened.recv_timeout(Duration::from_secs(3)).ok()?;
        Some(Self(to, send))
    }
}

fn serve(store: &mut impl Store, from: &mpsc::Receiver<Msg>, send: &Send) {
    let text = || ClipboardMessage::SendInitiateCopy(vec![ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)]);
    let usable = |t: Option<String>| t.filter(|t| !t.is_empty() && t.len() <= MOST);
    let mut known = None;
    let mut open = false;
    loop {
        match from.recv_timeout(LOOK) {
            Ok(Msg::Announce) => {
                // The channel opens only after an answer, even an empty one.
                open = true;
                known = usable(store.get());
                send(if known.is_some() { text() } else { ClipboardMessage::SendInitiateCopy(vec![]) });
            }
            Ok(Msg::Wanted) => send(ClipboardMessage::SendFormatData(match usable(store.get()) {
                Some(t) => OwnedFormatDataResponse::new_unicode_string(&t.replace("\r\n", "\n").replace('\n', "\r\n")),
                None => OwnedFormatDataResponse::new_error(),
            })),
            Ok(Msg::Arrived(t)) => { let t = t.replace("\r\n", "\n"); known = Some(t.clone()); store.set(t) }
            Err(mpsc::RecvTimeoutError::Timeout) if open => {
                let now = usable(store.get());
                if now.is_some() && now != known { send(text()); known = now }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

impl CliprdrBackendFactory for Factory {
    fn build_cliprdr_backend(&self) -> Box<dyn CliprdrBackend> { Box::new(Backend { to: self.0.clone(), send: self.1.clone(), since: Instant::now() }) }
}

struct Backend { to: mpsc::Sender<Msg>, send: Send, since: Instant }

impl std::fmt::Debug for Backend { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("Backend") } }

ironrdp_core::impl_as_any!(Backend);

impl CliprdrBackend for Backend {
    fn temporary_directory(&self) -> &str { ".cliprdr" }
    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags { ClipboardGeneralCapabilityFlags::empty() }
    fn on_ready(&mut self) {}
    fn on_request_format_list(&mut self) { let _ = self.to.send(Msg::Announce); }
    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}
    fn on_remote_copy(&mut self, formats: &[ClipboardFormat]) {
        if formats.iter().any(|f| f.id() == ClipboardFormatId::CF_UNICODETEXT) { (self.send)(ClipboardMessage::SendInitiatePaste(ClipboardFormatId::CF_UNICODETEXT)) }
    }
    fn on_format_data_request(&mut self, r: FormatDataRequest) {
        if r.format == ClipboardFormatId::CF_UNICODETEXT { let _ = self.to.send(Msg::Wanted); } else { (self.send)(ClipboardMessage::SendFormatData(OwnedFormatDataResponse::new_error())) }
    }
    fn on_format_data_response(&mut self, r: FormatDataResponse<'_>) {
        if !r.is_error() && r.data().len() <= 2 * MOST && let Ok(t) = r.to_unicode_string() { let _ = self.to.send(Msg::Arrived(t)); }
    }
    fn on_file_contents_request(&mut self, r: FileContentsRequest) { (self.send)(ClipboardMessage::SendFileContentsResponse(FileContentsResponse::new_error(r.stream_id))) }
    fn on_file_contents_response(&mut self, _: FileContentsResponse<'_>) {}
    fn on_lock(&mut self, _: LockDataId) {}
    fn on_unlock(&mut self, _: LockDataId) {}
    fn now_ms(&self) -> u64 { self.since.elapsed().as_millis() as u64 }
    fn elapsed_ms(&self, since: u64) -> u64 { self.now_ms().saturating_sub(since) }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<String>>);
    impl Store for Fake {
        fn get(&mut self) -> Option<String> { Some(self.0.lock().unwrap().clone()) }
        fn set(&mut self, text: String) { *self.0.lock().unwrap() = text }
    }

    #[test]
    fn text_goes_both_ways_without_an_echo() {
        let here = Fake::default();
        let (out, sent) = mpsc::channel();
        let out = Mutex::new(out);
        let store = here.clone();
        let f = Factory::new(move || Some(store), Arc::new(move |m| { let _ = out.lock().unwrap().send(m); })).unwrap();
        let mut b = f.build_cliprdr_backend();
        let next = || sent.recv_timeout(Duration::from_secs(3)).unwrap();
        b.on_request_format_list();
        assert!(matches!(next(), ClipboardMessage::SendInitiateCopy(f) if f.is_empty()));

        *here.0.lock().unwrap() = "سلام\nworld".into();
        assert!(matches!(next(), ClipboardMessage::SendInitiateCopy(f) if f[0].id() == ClipboardFormatId::CF_UNICODETEXT));
        b.on_format_data_request(FormatDataRequest { format: ClipboardFormatId::CF_UNICODETEXT });
        assert!(matches!(next(), ClipboardMessage::SendFormatData(d) if d.to_unicode_string().unwrap() == "سلام\r\nworld"));

        b.on_remote_copy(&[ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)]);
        assert!(matches!(next(), ClipboardMessage::SendInitiatePaste(f) if f == ClipboardFormatId::CF_UNICODETEXT));
        b.on_format_data_response(FormatDataResponse::new_unicode_string("from\r\nthere"));
        assert!(sent.recv_timeout(LOOK * 3).is_err(), "what came from the server is not offered to it again");
        assert_eq!(*here.0.lock().unwrap(), "from\nthere");
    }
}
