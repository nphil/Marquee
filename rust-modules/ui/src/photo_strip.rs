//! **A strip of pictures, each at its own width, that one spring walks.** The picture in focus stands
//! at full height and the others at [`Spec::rest`] of it; the strip slides so the one in focus is in
//! the middle, until an end of the strip meets the window's inset. So the window is full from the
//! first picture to the last. A strip that fits stands still in the middle.
//!
//! Not a [`cards::Shelf`](crate::cards::Shelf): a shelf's tiles share one width, so it would crop a
//! photo to a card, and its focused tile grows over its neighbours instead of moving them.
//!
//! Pure arithmetic over the widths and the walking position; the owner holds the one
//! [`Spring`](crate::Spring).

#[derive(Clone, Copy, Debug)]
pub struct Spec {
    /// Height of the picture in focus.
    pub h: f32,
    pub gap: f32,
    /// Size of the others, as a share of the one in focus.
    pub rest: f32,
    /// Air the strip keeps at the window's sides when it is at an end.
    pub inset: f32,
}

/// Where one picture stands: `x` from the window's left edge, and 0..1 how much it is the one in focus.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub x: f32,
    pub w: f32,
    pub h: f32,
    pub focus: f32,
}

/// `n` pictures laid out for the walking position `pos` (an index, fractional on the way).
/// `width(i)` is picture `i`'s width at full height.
pub struct Strip<W: Fn(usize) -> f32> {
    n: usize,
    width: W,
    spec: Spec,
    pos: f32,
    left: f32,
}

impl<W: Fn(usize) -> f32> Strip<W> {
    pub fn new(n: usize, width: W, spec: Spec, pos: f32, view_w: f32) -> Self {
        let pos = pos.clamp(0.0, n.saturating_sub(1) as f32);
        let mut strip = Self { n, width, spec, pos, left: 0.0 };
        let here = pos.floor() as usize;
        let (mut end, mut from, mut to) = (0.0, 0.0, None);
        strip.each(|i, s| {
            let centre = s.x + s.w * 0.5;
            if i == here {
                from = centre;
            } else if i == here + 1 {
                to = Some(centre);
            }
            end = s.x + s.w;
        });
        let centre = to.map_or(from, |to| from + (to - from) * (pos - here as f32));
        strip.left = if end <= view_w - 2.0 * spec.inset {
            (view_w - end) * 0.5
        } else {
            (view_w * 0.5 - centre).clamp(view_w - spec.inset - end, spec.inset)
        };
        strip
    }

    /// Every picture in order.
    pub fn each(&self, mut f: impl FnMut(usize, Slot)) {
        let mut x = self.left;
        for i in 0..self.n {
            let focus = (1.0 - (i as f32 - self.pos).abs()).max(0.0);
            let scale = self.spec.rest + (1.0 - self.spec.rest) * focus;
            let w = (self.width)(i) * scale;
            f(i, Slot { x, w, h: self.spec.h * scale, focus });
            x += w + self.spec.gap;
        }
    }

    pub fn slot(&self, i: usize) -> Option<Slot> {
        let mut found = None;
        self.each(|j, s| if i == j { found = Some(s) });
        found
    }

    /// The picture at `x` from the window's left edge.
    pub fn at(&self, x: f32) -> Option<usize> {
        let mut found = None;
        self.each(|i, s| if x >= s.x && x <= s.x + s.w { found = Some(i) });
        found
    }
}

/// The width a window needs to show the whole strip, insets included, whichever picture is in focus.
pub fn full_w(n: usize, width: impl Fn(usize) -> f32, spec: Spec) -> f32 {
    let (sum, widest) = (0..n).map(width).fold((0.0f32, 0.0f32), |(sum, most), w| (sum + w, most.max(w)));
    sum * spec.rest + widest * (1.0 - spec.rest) + spec.gap * n.saturating_sub(1) as f32 + 2.0 * spec.inset
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: Spec = Spec { h: 100.0, gap: 10.0, rest: 0.8, inset: 20.0 };
    const VIEW: f32 = 600.0;
    const WIDTHS: [f32; 8] = [60.0, 150.0, 60.0, 60.0, 150.0, 60.0, 60.0, 60.0];

    fn slots(n: usize, pos: f32, view: f32) -> Vec<Slot> {
        let mut out = Vec::new();
        Strip::new(n, |i| WIDTHS[i], SPEC, pos, view).each(|_, s| out.push(s));
        out
    }

    #[test]
    fn the_window_is_full_at_both_ends_and_the_focus_is_in_the_middle_between() {
        let first = slots(8, 0.0, VIEW);
        assert_eq!((first[0].x, first[0].w, first[0].h), (20.0, 60.0, 100.0));
        let last = slots(8, 7.0, VIEW);
        assert!((last[7].x + last[7].w - (VIEW - 20.0)).abs() < 0.01);
        // narrower than the strip has room on both sides of its fifth picture
        let mid = slots(8, 4.0, 360.0);
        assert!((mid[4].x + mid[4].w * 0.5 - 180.0).abs() < 0.01);
        assert_eq!((mid[3].h, mid[3].focus), (80.0, 0.0));
    }

    #[test]
    fn a_strip_that_fits_stands_in_the_middle_with_its_own_width() {
        let two = slots(2, 1.0, VIEW);
        let (left, right) = (two[0].x, VIEW - two[1].x - two[1].w);
        assert!((left - right).abs() < 0.01 && left > 20.0);
        let full = full_w(2, |i| WIDTHS[i], SPEC);
        let hugged = slots(2, 1.0, full);
        assert!((hugged[0].x - 20.0).abs() < 0.01, "a window of that width ends at the inset");
    }

    #[test]
    fn walking_never_jumps() {
        let mut before = slots(8, 0.0, VIEW);
        for step in 1..=700 {
            let now = slots(8, step as f32 / 100.0, VIEW);
            for (a, b) in before.iter().zip(&now) {
                assert!((a.x - b.x).abs() < 4.0, "at {step}: {a:?} -> {b:?}");
            }
            before = now;
        }
    }

    #[test]
    fn a_pointer_finds_the_picture_under_it() {
        let strip = Strip::new(8, |i| WIDTHS[i], SPEC, 0.0, VIEW);
        assert_eq!(strip.at(50.0), Some(0));
        assert_eq!(strip.at(85.0), None, "the gap");
        assert_eq!(strip.at(100.0), Some(1));
    }
}
