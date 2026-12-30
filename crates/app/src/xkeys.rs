//! Keys for remote desktops from the X server (also through XWayland). In a normal window the desktop keeps its
//! own shortcuts, such as Alt+Tab. In full screen the X server sends all keys here, so these reach the server too.
//!
//! Holding the whole keyboard makes the toolkit believe that its window lost it. So the thread here watches
//! which window is in use, and lets go when that changes.

use std::{sync::{LazyLock, Mutex, mpsc}, time::Duration};

use egui::{Context, ViewportId};
use x11rb::{connection::Connection as _, protocol::{Event, xkb::{ConnectionExt as _, ID, PerClientFlag}, xproto::{AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, EventMask, GrabMode, GrabStatus}}, rust_connection::RustConnection};

use super::Capture;

/// How to get the keys: not at all, those of the window in use, or all.
#[derive(Clone, Copy, Default, PartialEq)]
enum Mode { #[default] Off, Window, All }

#[derive(Default)]
struct State { capture: Capture, full: bool, to: Option<mpsc::Sender<Mode>>, on: Mode, tried: bool, wake: Option<Context> }

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);

fn state<R>(f: impl FnOnce(&mut State) -> R) -> R { f(&mut STATE.lock().expect("lock")) }

impl State {
    fn wanted(&self) -> Mode { match self.capture.owner { None => Mode::Off, Some(_) if self.full => Mode::All, Some(_) => Mode::Window } }

    /// Tells the thread if this changed what is wanted.
    fn change(&mut self, f: impl FnOnce(&mut Self)) {
        let old = (self.capture.owner, self.wanted());
        f(self);
        if old != (self.capture.owner, self.wanted()) && let Some(t) = &self.to { let _ = t.send(self.wanted()); }
    }
}

pub fn begin(window: ViewportId) { state(|s| s.capture.begin(window)) }
pub fn end(window: ViewportId) { state(|s| s.change(|s| s.capture.end(window))) }

/// Whether this window has all keys now, although the toolkit says it has none.
pub fn holds(window: ViewportId) -> bool { state(|s| s.on == Mode::All && s.capture.owner == Some(window)) }

/// Takes the keys until a frame passes without this call. Returns whether they come from here.
pub fn capture(ctx: &Context) -> bool {
    let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
    state(|s| {
        if !std::mem::replace(&mut s.tried, true) {
            s.wake = Some(ctx.clone());
            if let Ok((c, screen)) = RustConnection::connect(None) {
                let (tx, rx) = mpsc::channel();
                let root = c.setup().roots[screen].root;
                if std::thread::Builder::new().name("keys".into()).spawn(move || watch(&c, root, &rx)).is_ok() { s.to = Some(tx) }
            }
        }
        if s.to.is_none() { return false }
        s.change(|s| { s.full = full; s.capture.claim(ctx.viewport_id()) });
        s.on != Mode::Off
    })
}

pub fn take() -> Vec<(u16, bool)> { state(|s| std::mem::take(&mut s.capture.keys)) }
pub fn typed() -> bool { state(|s| std::mem::take(&mut s.capture.typed)) }
/// In a normal window the toolkit sees this shortcut as well, and twice would be back again.
pub fn full_screen() -> bool { state(|s| std::mem::take(&mut s.capture.full_screen) && s.on == Mode::All) }

fn wake() {
    let (ctx, window) = state(|s| (s.wake.clone(), s.capture.owner));
    if let (Some(c), Some(w)) = (ctx, window) { c.request_repaint_of(w) }
}

fn watch(c: &RustConnection, root: u32, wanted: &mpsc::Receiver<Mode>) {
    // A key held down is then sent as many presses and one release, as servers expect it.
    if let Ok(Ok(_)) = c.xkb_use_extension(1, 0).map(|r| r.reply()) {
        let f = PerClientFlag::DETECTABLE_AUTO_REPEAT;
        let _ = c.xkb_per_client_flags(ID::USE_CORE_KBD.into(), f, f, Default::default(), Default::default(), Default::default()).map(|r| r.reply());
    }
    let active = c.intern_atom(false, b"_NET_ACTIVE_WINDOW").ok().and_then(|a| a.reply().ok()).map(|a| a.atom);
    let in_use = || c.get_property(false, root, active?, AtomEnum::WINDOW, 0, 1).ok()?.reply().ok()?.value32()?.next();
    let listen = |window: u32, on: bool| {
        let mask = if on { EventMask::KEY_PRESS | EventMask::KEY_RELEASE } else { EventMask::NO_EVENT };
        c.change_window_attributes(window, &ChangeWindowAttributesAux::new().event_mask(mask)).is_ok_and(|r| r.check().is_ok())
    };
    let (mut mode, mut window, mut used, mut rounds) = (Mode::Off, None::<u32>, None, 0u32);
    loop {
        let next = if mode != Mode::Off { wanted.recv_timeout(Duration::from_millis(8)) } else { wanted.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected) };
        match next {
            Ok(want) => {
                // Only the last wish counts, but another window of RustGate may have become the owner.
                let want = wanted.try_iter().last().unwrap_or(want);
                if let Some(w) = window.take() { listen(w, false); }
                if mode == Mode::All { let _ = c.ungrab_keyboard(x11rb::CURRENT_TIME); }
                mode = match want {
                    Mode::Off => Mode::Off,
                    Mode::Window => {
                        // The numbers 0 and 1 mean that no window has the keyboard.
                        window = c.get_input_focus().ok().and_then(|r| r.reply().ok()).map(|r| r.focus).filter(|w| *w > 1 && listen(*w, true));
                        if window.is_some() { Mode::Window } else { Mode::Off }
                    }
                    Mode::All => {
                        used = in_use();
                        // Said before it happens: the toolkit hears of its loss at once.
                        state(|s| s.on = Mode::All);
                        let got = c.grab_keyboard(false, root, x11rb::CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC).ok().and_then(|g| g.reply().ok()).is_some_and(|g| g.status == GrabStatus::SUCCESS);
                        if got { Mode::All } else { Mode::Off }
                    }
                };
                let _ = c.flush();
                let again = state(|s| { s.on = mode; (mode != s.wanted()).then(|| s.to.clone()).flatten() });
                if mode == Mode::Off && let Some(to) = again {
                    // Another program holds the keyboard for a moment, such as a menu of the desktop.
                    std::thread::sleep(Duration::from_millis(100));
                    state(|s| { let _ = to.send(s.wanted()); });
                }
                wake();
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        let mut any = false;
        loop {
            let (code, down) = match c.poll_for_event() {
                Ok(Some(Event::KeyPress(k))) => (k.detail, true),
                Ok(Some(Event::KeyRelease(k))) => (k.detail, false),
                Ok(Some(_)) => continue,
                Ok(None) => break,
                // The X server is gone, and with it this program's windows.
                Err(_) => return state(|s| (s.on, s.to) = (Mode::Off, None)),
            };
            if let Some(code) = scancode(code) { any |= state(|s| s.on != Mode::Off && s.capture.key(code, down)) }
        }
        if any { wake() }
        rounds = rounds.wrapping_add(1);
        if mode == Mode::All && rounds.is_multiple_of(12) && in_use() != used {
            let _ = c.ungrab_keyboard(x11rb::CURRENT_TIME);
            let _ = c.flush();
            mode = Mode::Off;
            wake();
            state(|s| { s.on = Mode::Off; s.capture.release() });
        }
    }
}

/// What an X keycode is in the codes of PC keyboards, which RDP uses. X counts like Linux, plus eight.
fn scancode(x: u8) -> Option<u16> {
    Some(match x.checked_sub(8)? {
        k @ 1..=88 => k.into(),
        89 => 0x73, 92 => 0x79, 93 => 0x70, 94 => 0x7B, 124 => 0x7D,
        96 => 0xE01C, 97 => 0xE01D, 98 => 0xE035, 99 => 0xE037, 100 => 0xE038,
        102 => 0xE047, 103 => 0xE048, 104 => 0xE049, 105 => 0xE04B, 106 => 0xE04D, 107 => 0xE04F, 108 => 0xE050, 109 => 0xE051, 110 => 0xE052, 111 => 0xE053,
        113 => 0xE020, 114 => 0xE02E, 115 => 0xE030, 119 => 0xE046, 125 => 0xE05B, 126 => 0xE05C, 127 => 0xE05D,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn keys_have_the_codes_of_pc_keyboards() {
        // A, Enter, right Alt, Up, left Windows key.
        assert_eq!([38, 36, 108, 111, 133].map(super::scancode), [Some(0x1E), Some(0x1C), Some(0xE038), Some(0xE048), Some(0xE05B)]);
        assert_eq!(super::scancode(3), None);
    }
}
