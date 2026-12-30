//! Raw scan codes for RDP. egui hides some keys (Ctrl+C becomes a copy command, left and right
//! modifiers are merged), so while a remote desktop has focus this hook takes keyboard messages.
//!
//! It is installed for this program's UI thread only and never sees keys typed elsewhere.

use egui::ViewportId;

const ENTER: u16 = 0x1C;
/// Ctrl+Pause, which keyboards send as Break.
const BREAK: u16 = 0xE046;
const PAUSE: u16 = 0x45;

/// Who gets the keys, and those waiting for it.
#[derive(Default)]
struct Capture {
    owner: Option<ViewportId>,
    /// The owner asked for keys since its frame began.
    renewed: bool,
    held: [bool; 4],
    keys: Vec<(u16, bool)>,
    full_screen: bool,
    typed: bool,
}

impl Capture {
    fn begin(&mut self, window: ViewportId) { if self.owner == Some(window) { self.renewed = false } }

    /// Lets go of the keyboard if nothing in this window wanted it in the last frame.
    fn end(&mut self, window: ViewportId) { if self.owner == Some(window) && !self.renewed { self.release() } }

    fn claim(&mut self, window: ViewportId) {
        if self.owner != Some(window) { self.release() }
        (self.owner, self.renewed) = (Some(window), true);
    }

    fn release(&mut self) {
        (self.owner, self.held) = (None, [false; 4]);
        self.keys.clear();
    }

    /// Takes a key unless nobody wants it. Ctrl+Alt+Enter and Ctrl+Alt+Break stay with RustGate.
    fn key(&mut self, code: u16, down: bool) -> bool {
        if self.owner.is_none() { return false }
        self.typed = true;
        if let Some(i) = [0x1D, 0xE01D, 0x38, 0xE038].iter().position(|c| *c == code) { self.held[i] = down }
        let [left_ctrl, right_ctrl, left_alt, right_alt] = self.held;
        if matches!(code, ENTER | 0xE01C | BREAK | PAUSE) && (left_ctrl || right_ctrl) && (left_alt || right_alt) {
            self.full_screen |= down;
        } else {
            self.keys.push((code, down));
        }
        true
    }
}

#[cfg(windows)]
pub use hook::{begin, capture, end, full_screen, take, typed};

#[cfg(windows)]
mod hook {
    use std::cell::{Cell, RefCell};

    use egui::{Context, ViewportId};
    use windows::Win32::{
        Foundation::{LPARAM, LRESULT, WPARAM},
        System::Threading::GetCurrentThreadId,
        UI::WindowsAndMessaging::{CallNextHookEx, HC_ACTION, SetWindowsHookExW, WH_KEYBOARD},
    };

    use super::Capture;

    thread_local! {
        static INSTALLED: Cell<bool> = const { Cell::new(false) };
        static STATE: RefCell<Capture> = RefCell::default();
        static WAKE: RefCell<Option<Context>> = const { RefCell::new(None) };
    }

    pub fn begin(window: ViewportId) { STATE.with_borrow_mut(|s| s.begin(window)) }
    pub fn end(window: ViewportId) { STATE.with_borrow_mut(|s| s.end(window)) }

    /// Takes the keyboard until a frame passes without this call. Returns whether the hook works.
    pub fn capture(ctx: &Context) -> bool {
        if !INSTALLED.get() {
            // SAFETY: `hook` matches HOOKPROC and the hook is limited to the calling thread.
            let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD, Some(hook), None, GetCurrentThreadId()) };
            INSTALLED.set(hook.is_ok());
            WAKE.set(Some(ctx.clone()));
        }
        if INSTALLED.get() { STATE.with_borrow_mut(|s| s.claim(ctx.viewport_id())) }
        INSTALLED.get()
    }

    /// Key changes since the last call, as (scan code, pressed).
    pub fn take() -> Vec<(u16, bool)> { STATE.with_borrow_mut(|s| std::mem::take(&mut s.keys)) }

    /// Whether anything was typed since the last call. egui does not see these keys, so it would count as idle.
    pub fn typed() -> bool { STATE.with_borrow_mut(|s| std::mem::take(&mut s.typed)) }

    /// Whether the shortcut for full screen was pressed since the last call.
    pub fn full_screen() -> bool { STATE.with_borrow_mut(|s| std::mem::take(&mut s.full_screen)) }

    unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 {
            let flags = lparam.0 as u32;
            let scan = (flags >> 16 & 0xFF) as u16;
            let extended = if flags >> 24 & 1 == 1 { 0xE000 } else { 0 };
            let owner = STATE.with(|s| s.try_borrow_mut().ok().and_then(|mut s| (scan != 0 && s.key(extended | scan, flags >> 31 == 0)).then_some(s.owner).flatten()));
            if let Some(window) = owner {
                // The window never sees this message, so it has to be told to look.
                WAKE.with_borrow(|c| if let Some(c) = c { c.request_repaint_of(window) });
                return LRESULT(1);
            }
        }
        // SAFETY: passes the arguments on unchanged, as the hook contract requires.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_survive_until_the_next_frame_reads_them() {
        let (main, other) = (ViewportId::ROOT, ViewportId::from_hash_of("other"));
        let mut c = Capture::default();
        assert!(!c.key(0x1E, true), "nobody wants keys yet");
        c.begin(main);
        c.claim(main);
        c.end(main);
        assert!(c.key(0x1E, true) && c.key(0x1E, false));
        // Another window's frame changes nothing, and neither does the start of the owner's own.
        c.begin(other);
        c.end(other);
        c.begin(main);
        assert_eq!(std::mem::take(&mut c.keys), [(0x1E, true), (0x1E, false)]);
        c.claim(main);
        c.end(main);
        assert!(c.key(0x1F, true));
        // A frame without the remote desktop gives the keyboard back.
        c.begin(main);
        c.end(main);
        assert!(c.keys.is_empty() && !c.key(0x1F, false));
    }

    #[test]
    fn full_screen_shortcut_is_not_sent() {
        let mut c = Capture::default();
        c.claim(ViewportId::ROOT);
        for (k, d) in [(ENTER, true), (ENTER, false), (0x1D, true), (ENTER, true), (ENTER, false)] { c.key(k, d); }
        assert!(!c.full_screen && c.keys.len() == 5);
        c.key(0xE038, true);
        c.key(ENTER, true);
        assert!(c.full_screen && c.keys.len() == 6);
    }
}
