//! Starts the helper for direct copies on a remote desktop, and shares the folder it gets its orders from.
//!
//! The folder shows up on the server only while a copy needs it, and holds nothing but that copy's notes.

use std::{io, path::{Path, PathBuf}, sync::{Arc, Mutex}, time::Duration};

use ironrdp_client::rdp::{RdpInputEvent, RdpInputSender};
use ironrdp_input::{Database, Operation, Scancode};

/// Far from the numbers of the folders the user shares.
pub(super) const ID: u32 = 900;
pub(crate) const NAME: &str = "RustGate";

#[derive(Clone)]
pub struct Desk(Arc<Inner>);

struct Inner { dir: PathBuf, input: RdpInputSender, copies: Mutex<usize> }

impl Drop for Inner { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.dir); } }

impl Desk {
    pub(super) fn new(input: RdpInputSender) -> io::Result<Self> {
        let mut n = [0; 8];
        getrandom::fill(&mut n).map_err(io::Error::other)?;
        let dir = std::env::temp_dir().join(format!("rustgate-{:016x}", u64::from_ne_bytes(n)));
        #[allow(unused_mut)]
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b.create(&dir)?;
        Ok(Self(Arc::new(Inner { dir, input, copies: Mutex::new(0) })))
    }

    pub fn dir(&self) -> &Path { &self.0.dir }

    /// Whether the connection can share a folder at all.
    pub fn available(&self) -> bool { self.0.input.rdpdr_drive_hotplug_available() }

    fn announce(&self) { let _ = self.0.input.try_send(RdpInputEvent::AddRdpdrDrive { device_id: ID, name: NAME.into() }); }

    /// Shares the folder until the value is dropped.
    pub(crate) fn share(&self) -> Shared {
        let mut n = self.0.copies.lock().expect("lock");
        *n += 1;
        if *n == 1 { self.announce() }
        Shared(self.clone())
    }

    /// After a reconnect the server knows nothing of the folder.
    pub(super) fn again(&self) { if *self.0.copies.lock().expect("lock") > 0 { self.announce() } }

    /// Starts a program through the Run window of the desktop.
    pub async fn start(&self, command: &str) {
        // A state of its own: what the user holds down is not known here.
        let mut keys = Database::new();
        let mut send = |ops: &[Operation]| { let e = keys.apply(ops.iter().cloned()); let _ = self.0.input.try_send(RdpInputEvent::FastPath(e)); };
        let key = |c| (Operation::KeyPressed(Scancode::from_u16(c)), Operation::KeyReleased(Scancode::from_u16(c)));
        let ((win, no_win), (r, no_r), (enter, no_enter)) = (key(0xE05B), key(0x13), key(0x1C));
        send(&[win, r, no_r, no_win]);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        // As characters, so that the keyboard layout there does not matter. Slowly, as some servers lose what comes all at once.
        for c in command.chars() {
            send(&[Operation::UnicodeKeyPressed(c), Operation::UnicodeKeyReleased(c)]);
            tokio::time::sleep(Duration::from_millis(12)).await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        send(&[enter, no_enter]);
    }
}

pub(crate) struct Shared(Desk);
impl Drop for Shared {
    fn drop(&mut self) {
        let mut n = self.0.0.copies.lock().expect("lock");
        *n -= 1;
        if *n == 0 { let _ = self.0.0.input.try_send(RdpInputEvent::RemoveRdpdrDrive { device_id: ID }); }
    }
}
