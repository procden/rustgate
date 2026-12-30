//! Short messages in the corner.

use std::time::{Duration, Instant};

use egui::{RichText, Ui};

use crate::theme::{self, icon};

struct Toast { text: String, error: bool, undo: bool, until: Instant }

#[derive(Default)]
pub struct Toasts(Vec<Toast>);

impl Toasts {
    pub fn info(&mut self, text: impl Into<String>) { self.add(text.into(), false, false) }
    pub fn error(&mut self, text: impl Into<String>) { self.add(text.into(), true, false) }
    /// A message with an Undo button. Only the newest one can be undone.
    pub fn undoable(&mut self, text: impl Into<String>) {
        self.no_undo();
        self.add(text.into(), false, true);
    }
    pub fn no_undo(&mut self) { self.0.iter_mut().for_each(|t| t.undo = false) }
    pub fn clear(&mut self) { self.0.clear() }

    fn add(&mut self, text: String, error: bool, undo: bool) {
        self.0.retain(|t| t.text != text);
        if self.0.len() >= 4 { self.0.remove(0); }
        self.0.push(Toast { text, error, undo, until: Instant::now() + Duration::from_secs(if undo || error { 12 } else { 5 }) });
    }

    /// Returns whether Undo was chosen.
    pub fn ui(&mut self, ctx: &egui::Context) -> bool {
        self.0.retain(|t| t.until > Instant::now());
        let Some(next) = self.0.iter().map(|t| t.until).min() else { return false };
        ctx.request_repaint_after(next.saturating_duration_since(Instant::now()));
        let (mut undo, mut close) = (false, None);
        egui::Area::new(egui::Id::unique("toasts")).order(egui::Order::Tooltip).anchor(egui::Align2::RIGHT_BOTTOM, [-16.0, -16.0]).show(ctx, |ui| {
            for (i, t) in self.0.iter().enumerate() {
                egui::Frame::popup(ui.style()).inner_margin(12).show(ui, |ui: &mut Ui| ui.horizontal(|ui| {
                    let (glyph, color) = if t.error { (icon::WARNING_CIRCLE, theme::danger(ui)) } else { (icon::CHECK_CIRCLE, theme::ok(ui)) };
                    ui.label(RichText::new(glyph).size(18.0).color(color));
                    if t.text.chars().count() > 60 {
                        ui.allocate_ui(egui::vec2(380.0, 0.0), |ui| { ui.set_width(380.0); ui.add(egui::Label::new(&t.text).wrap()) });
                    } else { ui.add(egui::Label::new(&t.text).extend()); }
                    if t.undo && ui.button("Undo").clicked() { (undo, close) = (true, Some(i)) }
                    if theme::icon_button(ui, icon::X, "Dismiss").clicked() { close = Some(i) }
                }));
            }
        });
        if let Some(i) = close { self.0.remove(i); }
        undo
    }
}
