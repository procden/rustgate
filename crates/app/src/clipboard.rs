//! Copies passwords so that they do not stay behind.

use std::time::{Duration, Instant};

use rustgate_core::Secret;

#[derive(Default)]
pub struct Clipboard(Option<(Secret, Instant)>);

impl Clipboard {
    /// Copies a password and returns what to tell the user.
    pub fn copy_secret(&mut self, ctx: &egui::Context, s: Secret, seconds: u32) -> String {
        let keep = Duration::from_secs(u64::from(seconds));
        // It would otherwise be kept in the clipboard history, and Windows could sync it to other devices.
        let set = || {
            let mut c = arboard::Clipboard::new()?;
            #[cfg(windows)]
            let set = { use arboard::SetExtWindows as _; c.set().exclude_from_history().exclude_from_cloud().exclude_from_monitoring() };
            #[cfg(not(windows))]
            let set = { use arboard::SetExtLinux as _; c.set().exclude_from_history() };
            set.text(s.expose())
        };
        if set().is_err() { return "The clipboard is in use by another program. Try again".into() }
        self.0 = Some((s, Instant::now() + keep));
        ctx.request_repaint_after(keep);
        format!("Password copied. It is cleared in {seconds} seconds")
    }

    pub fn tick(&mut self, ctx: &egui::Context) {
        match &self.0 {
            Some((_, until)) if Instant::now() >= *until => self.clear(),
            Some((_, until)) => ctx.request_repaint_after(until.saturating_duration_since(Instant::now())),
            None => {}
        }
    }

    /// Clears the clipboard unless something else was copied since.
    pub fn clear(&mut self) {
        let Some((secret, _)) = self.0.take() else { return };
        if let Ok(mut c) = arboard::Clipboard::new() && c.get_text().is_ok_and(|t| t == secret.expose()) { let _ = c.clear(); }
    }
}
