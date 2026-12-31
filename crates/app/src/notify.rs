//! Messages of the desktop itself, for when RustGate is not in front.

use std::sync::{Arc, Mutex};

#[cfg(windows)]
#[path = "notify/windows.rs"]
mod system;
#[cfg(not(windows))]
#[path = "notify/linux.rs"]
mod system;

#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub title: String,
    pub text: String,
    /// A newer message with the same key takes the place of the older one.
    pub key: String,
    /// The session a click leads to.
    pub tab: u64,
}

/// What comes back from the desktop.
#[derive(Clone)]
pub struct Back { wake: Arc<dyn Fn() + Send + Sync>, clicked: Arc<Mutex<Option<u64>>>, problem: Arc<Mutex<Option<String>>> }

impl Back {
    fn click(&self, tab: u64) { *self.clicked.lock().expect("lock") = Some(tab); (self.wake)() }
    fn end<E: std::fmt::Display>(&self, r: Result<(), E>) { *self.problem.lock().expect("lock") = r.err().map(|e| e.to_string()); (self.wake)() }
}

pub struct Notifier { back: Back, rt: tokio::runtime::Handle, to: Option<system::To> }

impl Notifier {
    pub fn new(rt: &tokio::runtime::Handle, wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self { back: Back { wake: Arc::new(wake), clicked: Arc::default(), problem: Arc::default() }, rt: rt.clone(), to: None }
    }

    /// Nothing is set up before there is something to tell.
    pub fn show(&mut self, n: Notice) { let _ = self.to.get_or_insert_with(|| system::start(&self.rt, self.back.clone())).send(n); }

    /// The session whose message was clicked since this was last asked.
    pub fn clicked(&self) -> Option<u64> { self.back.clicked.lock().expect("lock").take() }

    /// Why the last message did not appear.
    pub fn problem(&self) -> Option<String> { self.back.problem.lock().expect("lock").clone() }
}

/// Text for XML and the simple HTML that some desktops read.
fn escaped(t: &str) -> String { t.chars().filter(|c| !c.is_control()).map(|c| match c { '&' => "&amp;".into(), '<' => "&lt;".into(), '>' => "&gt;".into(), '"' => "&quot;".into(), c => c.to_string() }).collect() }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_what_a_server_wrote() { assert_eq!(escaped("a<b> & \"c\"\u{1b}\n سلام"), "a&lt;b&gt; &amp; &quot;c&quot; سلام") }
}
