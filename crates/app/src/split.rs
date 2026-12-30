//! Sessions shown next to each other in the main window.

use egui::{Pos2, Rect, Sense, Ui, pos2, vec2};

use crate::theme;

pub const MOST: usize = 6;
const GAP: f32 = 6.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side { Left, Right, Top, Bottom }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape { Columns, Rows, Grid }

struct Row { height: f32, cells: Vec<(u64, f32)> }

/// Rows of tabs. Heights and widths are shares of the whole.
pub struct Split { rows: Vec<Row> }

fn shares(n: usize) -> f32 { 1.0 / n.max(1) as f32 }

impl Split {
    pub fn new(tabs: &[u64], shape: Shape) -> Self {
        let per = match shape { Shape::Columns => tabs.len(), Shape::Rows => 1, Shape::Grid => tabs.len().div_ceil(2).clamp(2, 3) }.max(1);
        let mut s = Self { rows: tabs.chunks(per).map(|c| Row { height: 1.0, cells: c.iter().map(|t| (*t, 1.0)).collect() }).collect() };
        s.even();
        s
    }

    pub fn tabs(&self) -> Vec<u64> { self.rows.iter().flat_map(|r| r.cells.iter().map(|c| c.0)).collect() }

    pub fn has(&self, id: u64) -> bool { self.rows.iter().any(|r| r.cells.iter().any(|c| c.0 == id)) }

    pub fn even(&mut self) {
        let n = self.rows.len();
        for r in &mut self.rows { r.height = shares(n); let n = r.cells.len(); for c in &mut r.cells { c.1 = shares(n) } }
    }

    /// Puts a tab next to another one, which gives up half of its place.
    pub fn insert(&mut self, id: u64, beside: u64, side: Side) {
        let Some((r, c)) = self.rows.iter().enumerate().find_map(|(r, row)| row.cells.iter().position(|c| c.0 == beside).map(|c| (r, c))) else { return };
        match side {
            Side::Left | Side::Right => {
                let half = self.rows[r].cells[c].1 / 2.0;
                self.rows[r].cells[c].1 = half;
                self.rows[r].cells.insert(c + usize::from(side == Side::Right), (id, half));
            }
            Side::Top | Side::Bottom => {
                let half = self.rows[r].height / 2.0;
                self.rows[r].height = half;
                self.rows.insert(r + usize::from(side == Side::Bottom), Row { height: half, cells: vec![(id, 1.0)] });
            }
        }
    }

    /// Takes a tab out. The others share its place.
    pub fn remove(&mut self, id: u64) {
        for r in &mut self.rows { r.cells.retain(|c| c.0 != id); let sum: f32 = r.cells.iter().map(|c| c.1).sum(); for c in &mut r.cells { c.1 /= sum } }
        self.rows.retain(|r| !r.cells.is_empty());
        let sum: f32 = self.rows.iter().map(|r| r.height).sum();
        for r in &mut self.rows { r.height /= sum }
    }

    /// Where each tab goes. The gaps between them can be dragged; a double click makes all the same size.
    pub fn layout(&mut self, ui: &mut Ui, area: Rect) -> Vec<(u64, Rect)> {
        let mut out = vec![];
        let mut even = false;
        let id = ui.scope_id().with("divider");
        let height = area.height() - GAP * (self.rows.len() - 1) as f32;
        let mut heights: Vec<f32> = self.rows.iter().map(|r| r.height).collect();
        let mut y = area.top();
        let rows = self.rows.len();
        for (r, row) in self.rows.iter_mut().enumerate() {
            let h = height * row.height;
            let width = area.width() - GAP * (row.cells.len() - 1) as f32;
            let mut x = area.left();
            let mut widths: Vec<f32> = row.cells.iter().map(|c| c.1).collect();
            let columns = widths.len();
            for (c, (tab, w)) in row.cells.iter().enumerate() {
                let rect = Rect::from_min_size(pos2(x, y), vec2(width * w, h));
                out.push((*tab, rect));
                x = rect.right() + GAP;
                if c + 1 < columns { even |= divide(ui, id.with((r, c)), Rect::from_min_size(rect.right_top(), vec2(GAP, h)), true, &mut widths, c, width) }
            }
            for (c, w) in row.cells.iter_mut().zip(widths) { c.1 = w }
            y += h + GAP;
            if r + 1 < rows { even |= divide(ui, id.with(("row", r)), Rect::from_min_size(pos2(area.left(), y - GAP), vec2(area.width(), GAP)), false, &mut heights, r, height) }
        }
        for (r, h) in self.rows.iter_mut().zip(heights) { r.height = h }
        if even { self.even(); ui.ctx().request_repaint() }
        out
    }
}

/// One gap. Returns whether it was double-clicked.
fn divide(ui: &mut Ui, id: egui::Id, rect: Rect, across: bool, sizes: &mut [f32], i: usize, total: f32) -> bool {
    let r = ui.interact(rect, id, Sense::click_and_drag());
    if r.hovered() || r.dragged() {
        ui.ctx().set_cursor_icon(if across { egui::CursorIcon::ResizeHorizontal } else { egui::CursorIcon::ResizeVertical });
        ui.painter().rect_filled(rect.shrink(1.5), 2.0, theme::ACCENT.gamma_multiply(if r.dragged() { 1.0 } else { 0.5 }));
    }
    if r.dragged() {
        let d = if across { r.drag_delta().x } else { r.drag_delta().y } / total.max(1.0);
        let least = (140.0 / total).min(0.2);
        let d = d.clamp((least - sizes[i]).min(0.0), (sizes[i + 1] - least).max(0.0));
        sizes[i] += d;
        sizes[i + 1] -= d;
    }
    r.double_clicked()
}

/// The side of a pane that a tab dropped at `p` would take. `None` in its middle.
pub fn side(pane: Rect, p: Pos2) -> Option<Side> {
    if !pane.contains(p) { return None }
    let (x, y) = ((p.x - pane.left()) / pane.width(), (p.y - pane.top()) / pane.height());
    let (d, s) = [(x, Side::Left), (1.0 - x, Side::Right), (y, Side::Top), (1.0 - y, Side::Bottom)].into_iter().min_by(|a, b| a.0.total_cmp(&b.0))?;
    (d < 0.3).then_some(s)
}

/// The half of a pane on that side.
pub fn half(pane: Rect, s: Side) -> Rect {
    let c = pane.center();
    match s {
        Side::Left => Rect::from_min_max(pane.min, pos2(c.x, pane.bottom())),
        Side::Right => Rect::from_min_max(pos2(c.x, pane.top()), pane.max),
        Side::Top => Rect::from_min_max(pane.min, pos2(pane.right(), c.y)),
        Side::Bottom => Rect::from_min_max(pos2(pane.left(), c.y), pane.max),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_come_and_go() {
        let sum = |s: &Split| (s.rows.iter().map(|r| r.height).sum::<f32>() - 1.0).abs() < 0.001 && s.rows.iter().all(|r| (r.cells.iter().map(|c| c.1).sum::<f32>() - 1.0).abs() < 0.001);
        let mut s = Split::new(&[1, 2], Shape::Columns);
        s.insert(3, 1, Side::Right);
        assert_eq!(s.tabs(), [1, 3, 2]);
        s.insert(4, 3, Side::Top);
        assert_eq!((s.tabs(), s.rows.len(), sum(&s)), (vec![4, 1, 3, 2], 2, true));
        s.remove(4);
        s.remove(3);
        assert_eq!((s.tabs(), s.rows.len(), sum(&s)), (vec![1, 2], 1, true));
        let shape = |n: u64, s| Split::new(&(0..n).collect::<Vec<_>>(), s).rows.iter().map(|r| r.cells.len()).collect::<Vec<_>>();
        assert_eq!((shape(3, Shape::Grid), shape(4, Shape::Grid), shape(5, Shape::Grid), shape(3, Shape::Rows)), (vec![2, 1], vec![2, 2], vec![3, 2], vec![1, 1, 1]));
    }

    #[test]
    fn a_drop_near_an_edge_takes_that_side() {
        let r = Rect::from_min_size(pos2(100.0, 0.0), vec2(200.0, 100.0));
        assert_eq!([(110.0, 50.0), (290.0, 40.0), (200.0, 5.0), (200.0, 95.0), (200.0, 50.0), (50.0, 50.0)].map(|(x, y)| side(r, pos2(x, y))), [Some(Side::Left), Some(Side::Right), Some(Side::Top), Some(Side::Bottom), None, None]);
    }
}
