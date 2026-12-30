/// A remote screen in RGBA order, plus the area changed since the UI last looked.
#[derive(Default)]
pub struct Framebuffer {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
    dirty: Option<Area>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area { pub x: usize, pub y: usize, pub w: usize, pub h: usize }

/// Upper bound on a side, so a hostile server cannot make us allocate without limit.
const MAX_SIDE: usize = 16_384;

impl Framebuffer {
    pub fn size(&self) -> (usize, usize) { (self.width, self.height) }
    pub fn rgba(&self) -> &[u8] { &self.rgba }

    pub fn resize(&mut self, width: usize, height: usize) {
        let (width, height) = (width.min(MAX_SIDE), height.min(MAX_SIDE));
        if (width, height) != (self.width, self.height) {
            (self.width, self.height) = (width, height);
            self.rgba = [0, 0, 0, 255].repeat(width * height);
            self.mark(Area { x: 0, y: 0, w: width, h: height });
        }
    }

    /// Writes a block of 4-byte pixels. `order` gives the source index of R, G and B.
    /// Anything outside the screen, or a short buffer, is ignored rather than trusted.
    pub fn blit(&mut self, a: Area, src: &[u8], order: [usize; 3]) {
        let Some(row) = a.w.checked_mul(4) else { return };
        if a.w == 0 || a.h == 0 || row.checked_mul(a.h).is_none_or(|n| src.len() < n) || !self.contains(a) {
            return;
        }
        for (y, line) in src.chunks_exact(row).take(a.h).enumerate() {
            let at = ((a.y + y) * self.width + a.x) * 4;
            for (d, s) in self.rgba[at..at + row].as_chunks_mut::<4>().0.iter_mut().zip(line.as_chunks::<4>().0) {
                d[..3].copy_from_slice(&[s[order[0]], s[order[1]], s[order[2]]]);
            }
        }
        self.mark(a);
    }

    /// Copies a block within the screen (VNC CopyRect); the areas may overlap.
    pub fn copy(&mut self, to: Area, from_x: usize, from_y: usize) {
        let from = Area { x: from_x, y: from_y, ..to };
        if to.w == 0 || to.h == 0 || !self.contains(to) || !self.contains(from) {
            return;
        }
        let row = to.w * 4;
        let mut step = |y: usize| {
            let s = ((from.y + y) * self.width + from.x) * 4;
            let d = ((to.y + y) * self.width + to.x) * 4;
            self.rgba.copy_within(s..s + row, d);
        };
        if to.y > from.y { (0..to.h).rev().for_each(&mut step) } else { (0..to.h).for_each(&mut step) }
        self.mark(to);
    }

    /// Returns and clears the changed area.
    pub fn take_dirty(&mut self) -> Option<Area> { self.dirty.take() }

    /// Tightly packed RGBA pixels of an area inside the screen.
    pub fn crop(&self, a: Area) -> Vec<u8> {
        (a.y..a.y + a.h).flat_map(|y| { let i = (y * self.width + a.x) * 4; &self.rgba[i..i + a.w * 4] }).copied().collect()
    }

    fn contains(&self, a: Area) -> bool {
        a.x.checked_add(a.w).is_some_and(|r| r <= self.width) && a.y.checked_add(a.h).is_some_and(|b| b <= self.height)
    }

    fn mark(&mut self, a: Area) {
        self.dirty = Some(match self.dirty {
            None => a,
            Some(d) => {
                let (x, y) = (d.x.min(a.x), d.y.min(a.y));
                Area { x, y, w: (d.x + d.w).max(a.x + a.w) - x, h: (d.y + d.h).max(a.y + a.h) - y }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blit_crop_dirty_and_bounds() {
        let mut f = Framebuffer::default();
        f.resize(4, 3);
        assert_eq!(f.take_dirty(), Some(Area { x: 0, y: 0, w: 4, h: 3 }));
        let a = Area { x: 1, y: 1, w: 2, h: 1 };
        f.blit(a, &[3, 2, 1, 0, 6, 5, 4, 0], [2, 1, 0]);
        assert_eq!(f.crop(a), [1, 2, 3, 255, 4, 5, 6, 255]);
        assert_eq!(f.take_dirty(), Some(a));
        f.blit(Area { x: 3, ..a }, &[0; 8], [0, 1, 2]);
        f.blit(Area { x: usize::MAX, ..a }, &[0; 8], [0, 1, 2]);
        f.blit(Area { h: 2, ..a }, &[0; 8], [0, 1, 2]);
        assert_eq!(f.take_dirty(), None);
    }

    #[test]
    fn overlapping_copy_moves_down_correctly() {
        let mut f = Framebuffer::default();
        f.resize(1, 4);
        for y in 0..4 {
            f.blit(Area { x: 0, y, w: 1, h: 1 }, &[y as u8; 4], [0, 1, 2]);
        }
        f.copy(Area { x: 0, y: 1, w: 1, h: 3 }, 0, 0);
        assert_eq!(f.rgba().iter().step_by(4).copied().collect::<Vec<_>>(), [0, 0, 1, 2]);
    }
}
