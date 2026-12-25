//! **A sheet that grows out of the element it was opened from**, and shrinks back into it: at 0 it is
//! that element's rect and corner, at 1 the sheet's own. The container's appear spring drives it, so a
//! close is the same motion backwards. The glass menus have a morph of their own
//! ([`popover_morph`](crate::popover_morph)); this one is for an opaque sheet holding a picture that
//! was already on the page.

use crate::Rect;

#[derive(Clone, Copy, Debug)]
pub struct Grown {
    pub from: Rect,
    pub from_rad: f32,
    /// The container's appear, 0..1.
    pub t: f32,
}

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// `a` on its way to `b`.
pub fn between(a: Rect, b: Rect, t: f32) -> Rect {
    Rect::new(mix(a.x, b.x, t), mix(a.y, b.y, t), mix(a.w, b.w, t), mix(a.h, b.h, t))
}

impl Grown {
    pub fn new(from: Rect, from_rad: f32, t: f32) -> Self {
        Self { from, from_rad, t: t.clamp(0.0, 1.0) }
    }

    pub fn rect(&self, to: Rect) -> Rect {
        between(self.from, to, self.t)
    }

    pub fn rad(&self, to: f32) -> f32 {
        mix(self.from_rad, to, self.t)
    }

    /// How far what the sheet holds has come in: nothing until the sheet has most of its size, so
    /// text and pictures never stand in a frame too small for them.
    pub fn content(&self) -> f32 {
        let t = ((self.t - 0.4) / 0.6).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    /// How far text laid out for the finished sheet has come in: only as the sheet's far edge
    /// arrives, or its line ends would stand on the page beside it.
    pub fn words(&self) -> f32 {
        ((self.t - 0.92) / 0.08).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_starts_as_the_element_and_ends_as_the_sheet() {
        let (from, to) = (Rect::new(96.0, 54.0, 320.0, 320.0), Rect::new(100.0, 54.0, 1720.0, 972.0));
        let start = Grown::new(from, 160.0, 0.0);
        assert_eq!((start.rect(to), start.rad(32.0), start.content()), (from, 160.0, 0.0));
        let end = Grown::new(from, 160.0, 1.0);
        assert_eq!((end.rect(to), end.rad(32.0), end.content()), (to, 32.0, 1.0));
    }
}
