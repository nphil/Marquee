//! The Themes row of a title's page: the title's TMDB keywords as chips, each opening that theme's films.
use std::ffi::CStr;
use std::rc::Rc;

use plx_machine::machine::Measure;
use plx_platform::i18n::msg;
use plx_plex::plex::seerr::Keyword;
use plx_ui::consts::{MARGIN_X, SCR_W};
use plx_ui::theme::{size, space};
use plx_ui::widgets::{Button, ControlStyle, StatusOverlay, BTN_PILL_AIR, CTRL_FOCUS_SCALE};
use plx_ui::{Env, Painter, Rect, View};

const HEAD_H: f32 = space::XL;
const CHIP_H: f32 = StatusOverlay::CTRL_H;
const CHIPS_Y: f32 = space::MD + HEAD_H;
/// The row in the page: air, the heading, the chips, air.
pub(super) const ROW_H: f32 = CHIPS_Y + CHIP_H + space::MD;
const ROW_W: f32 = SCR_W - 2.0 * MARGIN_X;
/// The hero pills' gap.
const GAP: f32 = space::SM;

pub(super) struct Chip {
    label: Rc<CStr>,
    /// From the row's left edge.
    x: f32,
    w: f32,
}

/// The leading keywords that fit one row. The rest are left out rather than wrapped, so the shelves
/// below stay one press away. The first always shows, ellipsised to the row if it must be.
pub(super) fn chips(keywords: &[Keyword], measure: &dyn Measure) -> Vec<Chip> {
    let mut chips = Vec::new();
    let mut x = 0.0;
    for keyword in keywords {
        let label = measure.fit_line(&keyword.name, ROW_W - BTN_PILL_AIR, size::BODY, true);
        let w = Button::pill_w_measured(&label, size::BODY, false, None, measure);
        if x + w > ROW_W {
            break;
        }
        chips.push(Chip { label, x, w });
        x += w + GAP;
    }
    chips
}

/// Each chip's frame, for a row whose section starts at `top`.
pub(super) fn rects(chips: &[Chip], top: f32) -> impl Iterator<Item = Rect> + '_ {
    chips.iter().map(move |chip| Rect::new(MARGIN_X + chip.x, top + CHIPS_Y, chip.w, CHIP_H))
}

pub(super) fn paint(p: Painter, top: f32, chips: &[Chip], hot: Option<u32>, measure: &dyn Measure) {
    plx_ui::cards::draw_heading_c(p.translate(0.0, top + space::MD), msg::requests_filter_themes_c(), c"", c"", MARGIN_X, 0.0, 1.0, measure);
    for (i, (chip, r)) in chips.iter().zip(rects(chips, top)).enumerate() {
        let focused = hot == Some(super::THEME + i as u32);
        // The pop widens a chip by at most the gap, half of it on each side, so it never reaches the next one.
        let scale = if focused { CTRL_FOCUS_SCALE.min(1.0 + GAP / r.w) } else { 1.0 };
        Button::new(chip.label.as_ptr(), size::BODY, r)
            .style(ControlStyle::Glass { selected: false })
            .scale(scale)
            .focused(focused)
            .draw(&Env::inert(), p);
    }
}
