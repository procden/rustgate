//! The scroll bar of a terminal. It is thin until the mouse comes near, and marks where a search found something.

use egui::{Color32, Pos2, Rect, Sense, Ui, pos2, vec2};

/// Room it keeps free beside the text.
pub const WIDTH: f32 = 14.0;
/// So that a long history leaves something to grab.
const SHORTEST: f32 = 28.0;

/// Rows above the screen, on it, and how far it is scrolled back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range { pub history: usize, pub rows: usize, pub back: usize }

impl Range {
    fn all(&self) -> f32 { (self.history + self.rows).max(1) as f32 }

    /// Top and height of the handle on a bar of this height.
    fn handle(&self, height: f32) -> (f32, f32) {
        let h = (height * self.rows as f32 / self.all()).max(SHORTEST).min(height);
        (if self.history == 0 { 0.0 } else { (height - h) * (self.history - self.back.min(self.history)) as f32 / self.history as f32 }, h)
    }

    /// How far back it is when the handle begins at `top`.
    fn back_at(&self, top: f32, height: f32) -> usize {
        let free = height - self.handle(height).1;
        if free <= 0.0 { return 0 }
        self.history - ((top / free).clamp(0.0, 1.0) * self.history as f32).round() as usize
    }

    /// Where a row is marked, counted from the oldest one.
    fn mark(&self, row: usize, height: f32) -> f32 { (row as f32 + 0.5) / self.all() * height }
}

/// Matches of a search: their rows from the oldest one on, in order, and which one is current.
#[derive(Default)]
pub struct Marks { pub rows: Vec<usize>, pub current: usize }

pub enum Went {
    /// Scrolled so far back.
    To(usize),
    /// To this match.
    Match(usize),
}

pub struct Look { pub back: Color32, pub front: Color32 }

/// The state of a drag: where on the handle it was taken.
#[derive(Default)]
pub struct Bar { grab: Option<f32> }

impl Bar {
    pub fn ui(&mut self, ui: &Ui, area: Rect, range: Range, marks: &Marks, look: &Look) -> Option<Went> {
        let r = ui.interact(area, ui.scope_id().with("scroll bar"), Sense::click_and_drag());
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ScrollBar, true, "Scroll the terminal"));
        let track = area.shrink2(vec2(0.0, 2.0));
        let height = track.height();
        let (top, long) = range.handle(height);
        let mut went = None;
        // Where the button went down counts, not where the mouse is once that is known to be a drag.
        // A quick tap goes down and up within one picture, so that it is only seen as a click.
        let tap = r.clicked() && self.grab.is_none();
        if (r.is_pointer_button_down_on() || tap) && let Some(p) = r.interact_pointer_pos() {
            let y = p.y - track.top();
            if self.grab.is_none() {
                let close = marks.rows.iter().enumerate().map(|(i, m)| (i, (range.mark(*m, height) - y).abs())).filter(|(_, d)| *d <= 4.0).min_by(|a, b| a.1.total_cmp(&b.1));
                if let Some((i, _)) = close { went = Some(Went::Match(i)); self.grab = Some(f32::NAN) }
                else if (top..=top + long).contains(&y) { self.grab = Some(y - top) }
                else { self.grab = Some(long / 2.0) }
            }
            // After a jump to a match the rest of the press means nothing.
            if let Some(g) = self.grab && !g.is_nan() { let to = range.back_at(y - g, height); if to != range.back { went = Some(Went::To(to)) } }
            if tap { self.grab = None }
        } else { self.grab = None }

        let held = self.grab.is_some();
        let near = ui.ctx().animate_bool_with_time(r.id, r.hovered() || held, 0.12);
        let p = ui.painter_at(area);
        if near > 0.0 { p.rect_filled(area, 0.0, look.front.gamma_multiply(0.06 * near)); }
        let wide = egui::lerp(4.0..=8.0, near);
        let strength = if held { 0.75 } else { egui::lerp(0.32..=0.55, near) };
        let handle = Rect::from_min_size(pos2(area.center().x - wide / 2.0, track.top() + top), vec2(wide, long));
        p.rect_filled(handle, wide / 2.0, look.front.gamma_multiply(strength));

        let dark = look.back.r() as u32 + look.back.g() as u32 + (look.back.b() as u32) < 384;
        let (found, current) = if dark { (Color32::from_rgb(0xE8, 0xD2, 0x7A), Color32::from_rgb(0xF2, 0x8A, 0x2D)) } else { (Color32::from_rgb(0xB9, 0x8A, 0x00), Color32::from_rgb(0xC8, 0x4B, 0x00)) };
        let line = |y: f32, w: f32, h: f32, c| { let y = (track.top() + y).clamp(track.top() + h / 2.0, track.bottom() - h / 2.0); p.rect_filled(Rect::from_center_size(Pos2::new(area.center().x, y), vec2(w, h)), 1.0, c); };
        let mut last = f32::MIN;
        for m in &marks.rows {
            let y = range.mark(*m, height);
            // Thousands of matches still only need one line for each spot.
            if y - last < 1.5 { continue }
            last = y;
            line(y, 10.0, 2.0, found);
        }
        if let Some(m) = marks.rows.get(marks.current) { line(range.mark(*m, height), WIDTH, 4.0, current) }
        went
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handle_and_history_agree() {
        for (history, rows) in [(1, 24), (30, 24), (10_000, 50), (200_000, 40)] {
            let at = |back| Range { history, rows, back };
            // At the newest line it touches the bottom, at the oldest the top.
            let (top, h) = at(0).handle(600.0);
            assert!((top + h - 600.0).abs() < 0.01 && h >= SHORTEST && at(history).handle(600.0).0 == 0.0);
            // Wherever it is taken, it stays under the mouse: at most the step of one pixel is lost.
            for back in [0, history / 3, history] { assert!(at(back).back_at(at(back).handle(600.0).0, 600.0).abs_diff(back) <= 1, "{history} {back}") }
            assert_eq!((at(0).back_at(-50.0, 600.0), at(0).back_at(900.0, 600.0)), (history, 0));
            // Marks stay on the bar, in the order of the rows.
            assert!(at(0).mark(0, 600.0) >= 0.0 && at(0).mark(history + rows - 1, 600.0) <= 600.0 && at(0).mark(0, 600.0) < at(0).mark(history, 600.0));
        }
        // Without a history there is nothing to scroll.
        assert_eq!((Range { history: 0, rows: 24, back: 0 }.handle(600.0), Range { history: 0, rows: 24, back: 0 }.back_at(10.0, 600.0)), ((0.0, 600.0), 0));
    }
}
