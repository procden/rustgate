//! Keyboard translation from egui to each protocol.

use egui::{Key, Modifiers};

/// PC/AT set-1 scan code; `0xE0xx` marks extended keys. Used where the native hook is unavailable.
pub fn scancode(k: Key) -> Option<u16> {
    use Key::*;
    Some(match k {
        Escape => 0x01, Num1 => 0x02, Num2 => 0x03, Num3 => 0x04, Num4 => 0x05, Num5 => 0x06, Num6 => 0x07, Num7 => 0x08, Num8 => 0x09,
        Num9 => 0x0A, Num0 => 0x0B, Minus => 0x0C, Equals | Plus => 0x0D, Backspace => 0x0E, Tab => 0x0F,
        Q => 0x10, W => 0x11, E => 0x12, R => 0x13, T => 0x14, Y => 0x15, U => 0x16, I => 0x17, O => 0x18, P => 0x19,
        OpenBracket | OpenCurlyBracket => 0x1A, CloseBracket | CloseCurlyBracket => 0x1B, Enter => 0x1C,
        A => 0x1E, S => 0x1F, D => 0x20, F => 0x21, G => 0x22, H => 0x23, J => 0x24, K => 0x25, L => 0x26,
        Semicolon | Colon => 0x27, Quote => 0x28, Backtick => 0x29, Backslash | Pipe => 0x2B,
        Z => 0x2C, X => 0x2D, C => 0x2E, V => 0x2F, B => 0x30, N => 0x31, M => 0x32, Comma => 0x33, Period => 0x34, Slash | Questionmark => 0x35,
        Space => 0x39, F1 => 0x3B, F2 => 0x3C, F3 => 0x3D, F4 => 0x3E, F5 => 0x3F, F6 => 0x40, F7 => 0x41, F8 => 0x42, F9 => 0x43, F10 => 0x44,
        F11 => 0x57, F12 => 0x58, Home => 0xE047, ArrowUp => 0xE048, PageUp => 0xE049, ArrowLeft => 0xE04B, ArrowRight => 0xE04D,
        End => 0xE04F, ArrowDown => 0xE050, PageDown => 0xE051, Insert => 0xE052, Delete => 0xE053,
        _ => return None,
    })
}

/// Modifier changes as (scan code, X11 keysym, pressed).
pub fn modifier_changes(old: Modifiers, new: Modifiers) -> impl Iterator<Item = (u16, u32, bool)> {
    [(old.shift, new.shift, 0x2A, 0xFFE1), (old.ctrl, new.ctrl, 0x1D, 0xFFE3), (old.alt, new.alt, 0x38, 0xFFE9)]
        .into_iter().filter(|(a, b, ..)| a != b).map(|(_, down, sc, sym)| (sc, sym, down))
}

/// X11 keysym of a key that does not type text.
pub fn keysym(k: Key) -> Option<u32> {
    use Key::*;
    const F: [Key; 12] = [F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12];
    if let Some(i) = F.iter().position(|f| *f == k) {
        return Some(0xFFBE + i as u32);
    }
    Some(match k {
        Backspace => 0xFF08, Tab => 0xFF09, Enter => 0xFF0D, Escape => 0xFF1B, Home => 0xFF50, ArrowLeft => 0xFF51, ArrowUp => 0xFF52,
        ArrowRight => 0xFF53, ArrowDown => 0xFF54, PageUp => 0xFF55, PageDown => 0xFF56, End => 0xFF57, Insert => 0xFF63, Delete => 0xFFFF,
        _ => return None,
    })
}

/// X11 keysym of a character.
pub fn char_keysym(c: char) -> u32 {
    match c as u32 {
        u @ (0x20..=0x7E | 0xA0..=0xFF) => u,
        u => 0x0100_0000 | u,
    }
}

/// The unshifted character of a letter, digit or punctuation key, for shortcuts such as Ctrl+A.
pub fn shortcut_char(k: Key) -> Option<char> {
    let mut chars = k.symbol_or_name().chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_graphic() => Some(c.to_ascii_lowercase()),
        _ => (k == Key::Space).then_some(' '),
    }
}

/// Bytes an xterm sends for a key press; `None` if the key only types text.
pub fn terminal(k: Key, m: Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    use Key::*;
    let code = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.ctrl);
    let letter = |c: char| if code > 1 { format!("\x1b[1;{code}{c}") } else if app_cursor { format!("\x1bO{c}") } else { format!("\x1b[{c}") };
    let tilde = |n: u8| if code > 1 { format!("\x1b[{n};{code}~") } else { format!("\x1b[{n}~") };
    let ss3 = |c: char| if code > 1 { format!("\x1b[1;{code}{c}") } else { format!("\x1bO{c}") };
    let alt = |s: &str| if m.alt { format!("\x1b{s}") } else { s.to_owned() };
    Some(match k {
        ArrowUp => letter('A'), ArrowDown => letter('B'), ArrowRight => letter('C'), ArrowLeft => letter('D'), Home => letter('H'), End => letter('F'),
        Insert => tilde(2), Delete => tilde(3), PageUp => tilde(5), PageDown => tilde(6),
        F1 => ss3('P'), F2 => ss3('Q'), F3 => ss3('R'), F4 => ss3('S'),
        F5 => tilde(15), F6 => tilde(17), F7 => tilde(18), F8 => tilde(19), F9 => tilde(20), F10 => tilde(21), F11 => tilde(23), F12 => tilde(24),
        Enter => alt("\r"), Escape => alt("\x1b"), Backspace => alt(if m.ctrl { "\x08" } else { "\x7f" }),
        Tab if m.shift => "\x1b[Z".into(),
        Tab => "\t".into(),
        // AltGr arrives as Ctrl+Alt and types text, so it is left alone.
        _ if m.ctrl && !m.alt => match shortcut_char(k)? {
            c @ ('a'..='z' | '[' | '\\' | ']') => char::from(c as u8 & 0x1F).to_string(),
            ' ' | '2' => "\0".into(),
            '/' | '-' => "\x1f".into(),
            _ => return None,
        },
        _ if m.alt && !m.ctrl => { let c = shortcut_char(k)?; alt(&if m.shift { c.to_ascii_uppercase() } else { c }.to_string()) }
        _ => return None,
    }.into_bytes())
}

/// Text ready to paste. Control characters are dropped, so text copied from a web page cannot
/// end the bracketed paste early and run a command.
pub fn paste(text: &str, bracketed: bool) -> Vec<u8> {
    let clean: String = text.replace("\r\n", "\r").replace('\n', "\r").chars().filter(|c| !c.is_control() || matches!(c, '\r' | '\t')).collect();
    if bracketed { format!("\x1b[200~{clean}\x1b[201~") } else { clean }.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_sequences() {
        let t = |k, m, app| terminal(k, m, app).map(|b| String::from_utf8(b).unwrap());
        assert_eq!(t(Key::ArrowUp, Modifiers::NONE, false).unwrap(), "\x1b[A");
        assert_eq!(t(Key::ArrowUp, Modifiers::NONE, true).unwrap(), "\x1bOA");
        assert_eq!(t(Key::ArrowRight, Modifiers::CTRL, true).unwrap(), "\x1b[1;5C");
        assert_eq!(t(Key::C, Modifiers::CTRL, false).unwrap(), "\x03");
        assert_eq!(t(Key::OpenBracket, Modifiers::CTRL, false).unwrap(), "\x1b");
        assert_eq!(t(Key::B, Modifiers::ALT, false).unwrap(), "\x1bb");
        assert_eq!(t(Key::A, Modifiers::NONE, false), None);
        assert_eq!(t(Key::Q, Modifiers::CTRL | Modifiers::ALT, false), None);
    }

    #[test]
    fn paste_cannot_escape_brackets() {
        assert_eq!(paste("a\x1b[201~\nrm -rf /\n", true), b"\x1b[200~a[201~\rrm -rf /\r\x1b[201~");
        assert_eq!(paste("x\r\ny", false), b"x\ry");
    }

    #[test]
    fn keysyms() {
        assert_eq!((char_keysym('a'), char_keysym('é'), char_keysym('س')), (0x61, 0xE9, 0x0100_0633));
        assert_eq!((keysym(Key::F12), keysym(Key::A)), (Some(0xFFC9), None));
    }
}
