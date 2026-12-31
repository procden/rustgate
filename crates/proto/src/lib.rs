//! Protocol engines. Each session runs on the shared Tokio runtime, reports through
//! [`Events`], and shares screen state with the UI behind a mutex.
//!
//! Server identity: engines are given the trust store. An unpinned or changed identity ends the attempt *before credentials are sent* with [`Event::Untrusted`]; the UI asks
//! the user, pins the fingerprint and connects again. MikroTik's WinBox port has no such identity:
//! there the router proves during sign-in that it knows the password.

pub mod agents;
pub mod desktop;
pub mod direct;
pub mod door;
pub mod files;
pub mod framebuffer;
pub mod mcp;
pub mod meter;
mod net;
pub(crate) mod parts;
pub mod rdp;
pub mod routeros;
pub mod ssh;
pub mod telnet;
pub mod terminal;
pub mod tls;
pub mod tools;
pub mod vnc;
pub mod winbox;
pub mod work;

use std::sync::{Arc, mpsc};

use rustgate_core::trust::{TrustStore, Verdict};
use tokio::sync::oneshot;

pub use framebuffer::Framebuffer;

#[derive(Debug)]
pub enum Event {
    Status(String),
    Connected,
    /// The server's identity is not the pinned one. The connection was dropped.
    Untrusted(Identity),
    /// The server asks the user something, such as a one-time code.
    Prompt(Prompt),
    /// Something worth telling that does not end the session.
    Notice(String),
    /// Text the remote side placed on its clipboard.
    ClipboardText(String),
    /// The session is over. `None` means it ended normally.
    Closed(Option<String>),
}

/// Also an error, so that it travels up from wherever a connection was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the server's identity has not been approved")]
pub struct Identity {
    /// Trust store key to pin the fingerprint under. An RDP gateway and its target have separate keys.
    pub key: String,
    /// The fingerprint pinned until now, if this one replaces it: possible interception.
    pub previous: Option<String>,
    /// Key type or certificate problem, for display.
    pub detail: String,
    /// `SHA256:...`
    pub fingerprint: String,
}

impl Identity {
    /// `None` if the fingerprint is the pinned one.
    pub(crate) fn check(trust: &TrustStore, key: String, fingerprint: String, detail: String) -> Option<Self> {
        let previous = match trust.check(&key, &fingerprint) {
            Verdict::Trusted => return None,
            Verdict::Unknown => None,
            Verdict::Changed { pinned } => Some(pinned),
        };
        Some(Self { key, previous, detail, fingerprint })
    }
}

#[derive(Debug)]
pub struct Prompt {
    pub title: String,
    pub instructions: String,
    /// Label and whether typed text may be shown.
    pub fields: Vec<(String, bool)>,
    /// Dropping this cancels the login.
    pub reply: oneshot::Sender<Vec<String>>,
}

/// Sends events to the UI and wakes it.
#[derive(Clone)]
pub struct Events {
    tx: mpsc::Sender<Event>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Events {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> (Self, mpsc::Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        (Self { tx, wake: Arc::new(wake) }, rx)
    }
    pub fn send(&self, event: Event) {
        // A closed receiver means the tab is gone; the session is being torn down.
        let _ = self.tx.send(event);
        self.wake();
    }
    pub fn status(&self, text: impl Into<String>) {
        self.send(Event::Status(text.into()));
    }
    pub fn wake(&self) {
        (self.wake)();
    }
}

/// Aborts the session task when the owning tab is dropped.
pub(crate) struct Task(tokio::task::JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// How a session ended, as an event.
pub(crate) fn closed(end: anyhow::Result<()>) -> Event {
    match end {
        Ok(()) => Event::Closed(None),
        Err(e) => match e.chain().find_map(|c| c.downcast_ref::<Identity>()) {
            Some(i) => Event::Untrusted(i.clone()),
            None => Event::Closed(Some(format!("{e:#}"))),
        },
    }
}

pub(crate) fn sha256_fingerprint(data: &[u8]) -> String {
    use sha2::Digest as _;
    let hex: Vec<String> = sha2::Sha256::digest(data).iter().map(|b| format!("{b:02X}")).collect();
    format!("SHA256:{}", hex.join(":"))
}
