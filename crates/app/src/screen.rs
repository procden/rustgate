//! Remote screen widget shared by RDP and VNC.

use std::{sync::Mutex, time::{Duration, Instant}};

use egui::{ColorImage, Event, Modifiers, MouseWheelUnit, PointerButton, Rect, Sense, TextureHandle, TextureOptions, Ui, Vec2, pos2};
use rustgate_core::model::{Fit, ScreenOptions};
use rustgate_proto::{Framebuffer, rdp::{MouseButton, MousePosition, RdpOperation as Op, RdpSession, Scancode, WheelRotations}, vnc::VncSession};

use crate::{keys, theme};

/// Turns full screen on and off, also while a remote screen has the keyboard.
pub const FULL_SCREEN: egui::KeyboardShortcut = egui::KeyboardShortcut::new(Modifiers::CTRL.plus(Modifiers::ALT), egui::Key::Enter);

#[derive(Default)]
pub struct ScreenView {
    texture: Option<TextureHandle>,
    modifiers: Modifiers,
    focused: bool,
    buttons: u8,
    /// Desktop size already requested, and the size waiting for the window to stop changing.
    asked: (u16, u16),
    pending: Option<((u16, u16), Instant)>,
    /// Shows the screen without sending anything.
    pub view_only: bool,
    /// Which part of a picture larger than the window is shown, from 0 to 1.
    pan: Vec2,
}

struct Shown { layer: egui::LayerId, area: Rect, rect: Rect, size: Vec2, focused: bool }

impl ScreenView {
    pub fn new(size: (u16, u16)) -> Self {
        Self { asked: size, ..Default::default() }
    }

    /// Puts a picture of the remote screen on the clipboard.
    pub fn copy_picture(ctx: &egui::Context, fb: &Mutex<Framebuffer>) {
        let fb = fb.lock().expect("lock");
        let (w, h) = fb.size();
        if w > 0 && h > 0 { ctx.copy_image(ColorImage::from_rgba_unmultiplied([w, h], fb.rgba())) }
    }

    pub fn save_picture(path: &std::path::Path, fb: &Mutex<Framebuffer>) -> Result<(), png::EncodingError> {
        let fb = fb.lock().expect("lock");
        let (w, h) = fb.size();
        let mut e = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(path)?), w as u32, h as u32);
        e.set_color(png::ColorType::Rgba);
        let mut w = e.write_header()?;
        // The fourth value of a remote pixel means nothing.
        w.write_image_data(&fb.rgba().as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect::<Vec<_>>())?;
        w.finish()
    }

    /// Follows the size of the window from now on.
    pub fn follow_again(&mut self) { (self.asked, self.pending) = ((0, 0), None) }

    fn show(&mut self, ui: &mut Ui, fb: &Mutex<Framebuffer>, o: &ScreenOptions) -> Option<Shown> {
        let (area, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        ui.painter().rect_filled(area, 0.0, egui::Color32::BLACK);
        let size = {
            let mut fb = fb.lock().expect("lock");
            let (w, h) = fb.size();
            if w == 0 || h == 0 {
                return None;
            }
            let dirty = fb.take_dirty();
            match &mut self.texture {
                Some(t) if t.resolution() == [w, h] => {
                    if let Some(d) = dirty {
                        t.set_partial([d.x, d.y], ColorImage::from_rgba_unmultiplied([d.w, d.h], &fb.crop(d)), TextureOptions::LINEAR);
                    }
                }
                t => *t = Some(ui.ctx().load_texture("remote screen", ColorImage::from_rgba_unmultiplied([w, h], fb.rgba()), TextureOptions::LINEAR)),
            }
            Vec2::new(w as f32, h as f32)
        };
        // One remote pixel per screen pixel when it fits, scaled down otherwise.
        let ppp = ui.ctx().pixels_per_point();
        let whole = (area.width() / size.x).min(area.height() / size.y);
        let shown = match o.fit { Fit::Fit => size * whole.min(1.0 / ppp), Fit::Fill => size * whole, Fit::Stretch => area.size(), Fit::Zoom => size * o.zoom.clamp(10, 800) as f32 / 100.0 / ppp };
        // What does not fit comes into view as the mouse goes there.
        let more = (shown - area.size()).max(Vec2::ZERO);
        if more != Vec2::ZERO && self.buttons == 0 && let Some(p) = response.hover_pos() {
            let at = (p - area.min) / area.size();
            // Reaches the edges a little before the mouse does.
            self.pan = ((at - Vec2::splat(0.5)) * 1.15 + Vec2::splat(0.5)).clamp(Vec2::ZERO, Vec2::splat(1.0));
        }
        let min = area.min + (area.size() - shown).max(Vec2::ZERO) / 2.0 - more * self.pan;
        let rect = Rect::from_min_size(pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp), shown);
        let texture = self.texture.as_ref().expect("set above");
        ui.painter().with_clip_rect(area.intersect(ui.clip_rect())).image(texture.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), egui::Color32::WHITE);

        if response.contains_pointer() && ui.input(|i| i.pointer.any_pressed()) || theme::is_front(ui.ctx()) && ui.memory(|m| m.focused().is_none()) {
            response.request_focus();
        }
        let focused = response.has_focus() && ui.input(|i| i.focused);
        if focused {
            theme::set_typing(ui.ctx());
            ui.memory_mut(|m| m.set_focus_lock_filter(response.id, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true }));
        }
        Some(Shown { layer: ui.layer_id(), area, rect, size, focused: focused && !self.view_only })
    }

    /// Pointer position in remote pixels, if it is over the image or a button is held.
    fn locate(&self, ctx: &egui::Context, s: &Shown, pos: egui::Pos2) -> Option<(u16, u16)> {
        // What floats over the picture keeps its clicks.
        let free = || ctx.layer_id_at(pos).is_none_or(|l| l == s.layer);
        (s.rect.intersect(s.area).contains(pos) && free() || self.buttons != 0).then(|| {
            let p = (pos - s.rect.min) / s.rect.size() * s.size;
            (p.x.clamp(0.0, s.size.x - 1.0) as u16, p.y.clamp(0.0, s.size.y - 1.0) as u16)
        })
    }

    pub fn rdp(&mut self, ui: &mut Ui, s: &mut RdpSession, dynamic: bool, o: &ScreenOptions) {
        if dynamic {
            self.follow_size(ui, s);
        }
        let Some(shown) = self.show(ui, &s.screen, o) else { return };
        #[cfg(windows)]
        let hooked = shown.focused && crate::winkeys::capture(ui.ctx());
        #[cfg(not(windows))]
        let hooked = false;
        if !shown.focused {
            if self.focused {
                s.release_all();
                (self.focused, self.modifiers, self.buttons) = (false, Modifiers::NONE, 0);
            }
            return;
        }
        // A key that brought the focus here was not meant for the server.
        let fresh = !std::mem::replace(&mut self.focused, true);
        let key = |code, down| if down { Op::KeyPressed(Scancode::from_u16(code)) } else { Op::KeyReleased(Scancode::from_u16(code)) };
        let mut ops = Vec::new();
        #[cfg(windows)]
        ops.extend(crate::winkeys::take().into_iter().map(|(c, d)| key(c, d)));
        for e in ui.input(|i| i.events.clone()) {
            if fresh && theme::brings_focus(&e) { continue }
            match e {
                Event::PointerMoved(p) => if let Some((x, y)) = self.locate(ui.ctx(), &shown, p) { ops.push(Op::MouseMove(MousePosition { x, y })) },
                Event::PointerButton { pos, button, pressed, .. } => {
                    let Some((x, y)) = self.locate(ui.ctx(), &shown, pos) else { continue };
                    let (b, bit) = match button {
                        PointerButton::Primary => (MouseButton::Left, 1),
                        PointerButton::Middle => (MouseButton::Middle, 2),
                        PointerButton::Secondary => (MouseButton::Right, 4),
                        PointerButton::Extra1 => (MouseButton::X1, 8),
                        PointerButton::Extra2 => (MouseButton::X2, 16),
                    };
                    self.buttons = if pressed { self.buttons | bit } else { self.buttons & !bit };
                    ops.push(Op::MouseMove(MousePosition { x, y }));
                    ops.push(if pressed { Op::MouseButtonPressed(b) } else { Op::MouseButtonReleased(b) });
                }
                Event::MouseWheel { unit, delta, .. } if ui.rect_contains_pointer(shown.rect) => {
                    let k = if unit == MouseWheelUnit::Point { 2.4 } else { 120.0 };
                    for (v, is_vertical) in [(delta.y, true), (delta.x, false)] {
                        let rotation_units = (v * k).clamp(-255.0, 255.0) as i16;
                        if rotation_units != 0 { ops.push(Op::WheelRotations(WheelRotations { is_vertical, rotation_units })) }
                    }
                }
                Event::ModifiersChanged(m) if !hooked => {
                    ops.extend(keys::modifier_changes(self.modifiers, m).map(|(c, _, d)| key(c, d)));
                    self.modifiers = m;
                }
                Event::Key { key: k, physical_key, pressed, .. } if !hooked => ops.extend(keys::scancode(physical_key.unwrap_or(k)).map(|c| key(c, pressed))),
                Event::Copy | Event::Cut | Event::Paste(_) if !hooked => {
                    let c = match e { Event::Copy => 0x2E, Event::Cut => 0x2D, _ => 0x2F };
                    ops.extend([key(c, true), key(c, false)]);
                }
                _ => {}
            }
        }
        s.input(ops);
    }

    /// Asks for a new desktop size once the window has kept its size for a moment.
    fn follow_size(&mut self, ui: &Ui, s: &RdpSession) {
        const SETTLE: Duration = Duration::from_millis(400);
        let now = desktop_size(ui);
        match self.pending {
            _ if now == self.asked => self.pending = None,
            Some((size, since)) if size == now => if since.elapsed() >= SETTLE {
                s.resize(now.0, now.1);
                (self.asked, self.pending) = (now, None);
            },
            _ => self.pending = Some((now, Instant::now())),
        }
        if self.pending.is_some() {
            ui.ctx().request_repaint_after(SETTLE);
        }
    }

    pub fn vnc(&mut self, ui: &mut Ui, s: &VncSession, o: &ScreenOptions) {
        let Some(shown) = self.show(ui, &s.screen, o) else { return };
        if !shown.focused {
            if self.focused {
                keys::modifier_changes(self.modifiers, Modifiers::NONE).for_each(|(_, sym, d)| s.key(sym, d));
                (self.focused, self.modifiers, self.buttons) = (false, Modifiers::NONE, 0);
            }
            return;
        }
        let fresh = !std::mem::replace(&mut self.focused, true);
        let tap = |sym| { s.key(sym, true); s.key(sym, false) };
        for e in ui.input(|i| i.events.clone()) {
            match e {
                _ if fresh && theme::brings_focus(&e) => {}
                Event::PointerMoved(p) => if let Some((x, y)) = self.locate(ui.ctx(), &shown, p) { s.pointer(x, y, self.buttons) },
                Event::PointerButton { pos, button, pressed, .. } => {
                    let Some((x, y)) = self.locate(ui.ctx(), &shown, pos) else { continue };
                    let bit = match button { PointerButton::Primary => 1, PointerButton::Middle => 2, PointerButton::Secondary => 4, _ => continue };
                    self.buttons = if pressed { self.buttons | bit } else { self.buttons & !bit };
                    s.pointer(x, y, self.buttons);
                }
                Event::MouseWheel { delta, .. } if delta.y != 0.0 => {
                    let Some((x, y)) = ui.input(|i| i.pointer.hover_pos()).and_then(|p| self.locate(ui.ctx(), &shown, p)) else { continue };
                    s.pointer(x, y, self.buttons | if delta.y > 0.0 { 8 } else { 16 });
                    s.pointer(x, y, self.buttons);
                }
                Event::ModifiersChanged(m) => {
                    keys::modifier_changes(self.modifiers, m).for_each(|(_, sym, d)| s.key(sym, d));
                    self.modifiers = m;
                }
                Event::Key { key, pressed, modifiers: m, .. } => match keys::keysym(key) {
                    Some(sym) => s.key(sym, pressed),
                    None if pressed && m.ctrl != m.alt => if let Some(c) = keys::shortcut_char(key) { tap(keys::char_keysym(c)) },
                    None => {}
                },
                Event::Text(t) => {
                    // AltGr shows up as Ctrl+Alt; the typed character must arrive without them.
                    let plain = Modifiers { shift: self.modifiers.shift, ..Modifiers::NONE };
                    keys::modifier_changes(self.modifiers, plain).for_each(|(_, sym, d)| s.key(sym, d));
                    t.chars().for_each(|c| tap(keys::char_keysym(c)));
                    keys::modifier_changes(plain, self.modifiers).for_each(|(_, sym, d)| s.key(sym, d));
                }
                Event::Copy => tap(0x63),
                Event::Cut => tap(0x78),
                Event::Paste(t) => { s.clipboard(t); tap(0x76) }
                _ => {}
            }
        }
    }
}

/// Physical pixels available in `ui`.
pub fn desktop_size(ui: &Ui) -> (u16, u16) {
    let s = ui.available_size() * ui.ctx().pixels_per_point();
    ((s.x.clamp(200.0, 8192.0) as u16) & !1, s.y.clamp(200.0, 8192.0) as u16)
}
