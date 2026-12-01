//! The Requests page's geometry; the engine's placement and the paint read the same expressions.
use plx_machine::machine::Measure;
use plx_ui::cards::RowStyle;
use plx_ui::consts::{CARD_H, CARD_W, MARGIN_X, MARGIN_Y, SCR_H, SCR_W};
use plx_ui::icons::Icon;
use plx_ui::theme::{size, space};
use plx_ui::widgets::{Button, StatusOverlay, TOP_BAR_BOTTOM};
use plx_ui::Rect;
use std::ffi::CStr;

/// A pill's height in the header: the glass control plus the air its focus pop needs.
pub(super) const HEIGHT: f32 = StatusOverlay::CTRL_H + space::SM;
/// The search pill in the page's header: a button-height capsule at the left margin.
pub(super) const FIELD: Rect = Rect { x: MARGIN_X, y: 160.0, w: 560.0, h: HEIGHT };
/// How far the header rises on a page pushed over a title: with no strip above it, the pills stand
/// at the top margin, where the strip's own band begins.
pub(super) const PUSHED_LIFT: f32 = FIELD.y - MARGIN_Y;
/// The head: the search pill's band.
pub(super) const HEAD_H: f32 = 252.0;
/// The Films page's status line, under the search row.
pub(super) const STATUS_H: f32 = 56.0;
pub(super) const FILMS_HEAD_H: f32 = HEAD_H + STATUS_H;
/// A typed search keeps only the pill and its results row.
pub(super) const SEARCH_HEAD_H: f32 = HEAD_H + StatusOverlay::CTRL_H + space::MD;
pub(super) const GRID_EDGE: f32 = TOP_BAR_BOTTOM + space::MD;
pub(super) const HEAD_TO_ROW: f32 = 60.0;
/// The read-out under the head while a page has nothing to show.
pub(super) const NOTE_H: f32 = 220.0;
/// The raised keyboard's height, which the status text and the Refine sheet stay above.
pub(super) const KEYBOARD_H: f32 = 324.0;
pub(super) static POSTER: RowStyle = RowStyle { w: CARD_W, h: CARD_H, ..RowStyle::HOME };

/// The moods rail: glass pills with a caption line under each.
pub(super) const MOOD_W: f32 = 360.0;
pub(super) const MOOD_GAP: f32 = space::MD;
pub(super) const MOOD_H: f32 = StatusOverlay::CTRL_H;
pub(super) const MOOD_SUB_H: f32 = 36.0;
/// The air over the rail's heading, which keeps it with its pills and apart from the search row.
pub(super) const MOODS_AIR: f32 = space::MD + space::XS;
/// Where the rail's pills stand under its section's top: the heading's air, then the heading.
pub(super) const MOODS_ROW: f32 = MOODS_AIR + HEAD_TO_ROW;
pub(super) const MOODS_H: f32 = MOODS_ROW + MOOD_H + MOOD_SUB_H + space::MD;

/// The Films page: two rows of seven posters.
pub(super) const COLS: usize = 7;
pub(super) const PAGE: usize = COLS * 2;
const GRID_W: f32 = 196.0;
const GRID_H: f32 = 294.0;
const GRID_GAP: f32 = (SCR_W - 2.0 * MARGIN_X - COLS as f32 * GRID_W) / (COLS as f32 - 1.0);
pub(super) const GRID_STYLE: RowStyle = RowStyle { w: GRID_W, h: GRID_H, gap: GRID_GAP, ..RowStyle::HOME };
pub(super) const GRID_TOP: f32 = FILMS_HEAD_H + space::XS;

/// The Refine sheet: a side panel at the right margin, from under the strip to the bottom margin.
pub(super) const SHEET_W: f32 = 860.0;
pub(super) const SHEET_X: f32 = SCR_W - MARGIN_X - SHEET_W;
pub(super) const SHEET_Y: f32 = 154.0;
pub(super) const SHEET_BOTTOM: f32 = SCR_H - 64.0;
/// The sheet's title band above its table.
pub(super) const SHEET_BAND: f32 = 72.0;

/// What the header's pills and words occupy, relative to the page's top (the caller adds the scroll).
#[derive(Clone, Copy)]
pub(super) struct Head {
    pub(super) refine: Option<Rect>,
    pub(super) undo: Option<Rect>,
    pub(super) sort: Option<Rect>,
    /// The room the active filters' words get between the left pills and the right ones.
    pub(super) words: Rect,
}

/// Lay out the header's pills from their labels: Refine after the search pill, Undo and Sort at
/// the right margin. A pill that is absent takes no room.
pub(super) fn head(measure: &dyn Measure, refine: Option<&CStr>, undo: Option<&CStr>, sort: Option<&CStr>) -> Head {
    let pill = |label: &CStr, trailing: Option<Icon>| Button::pill_w_measured(label, size::BODY, false, trailing, measure);
    let mut right = SCR_W - MARGIN_X;
    let sort = sort.map(|label| {
        let w = pill(label, Some(Icon::ChevronDown));
        right -= w;
        Rect::new(right, FIELD.y, w, HEIGHT)
    });
    let undo = undo.map(|label| {
        let w = pill(label, None);
        if sort.is_some() {
            right -= space::MD;
        }
        right -= w;
        Rect::new(right, FIELD.y, w, HEIGHT)
    });
    let left = FIELD.x + FIELD.w + space::MD;
    let refine = refine.map(|label| Rect::new(left, FIELD.y, pill(label, None), HEIGHT));
    let words_x = refine.map_or(left, |r| r.x + r.w + space::MD);
    let words_end = if sort.is_some() || undo.is_some() { right - space::MD } else { right };
    Head { refine, undo, sort, words: Rect::new(words_x, FIELD.y, (words_end - words_x).max(0.0), HEIGHT) }
}

/// Where a note's text and its Retry action stand: below the head, above the raised keyboard.
pub(super) fn status_band(top: f32, editing: bool) -> Rect {
    let h = if editing { NOTE_H.min((SCR_H - KEYBOARD_H - top).max(StatusOverlay::CTRL_H)) } else { NOTE_H };
    Rect::new(0.0, top, SCR_W, h)
}

/// A shelf's block: its heading, the posters, the caption band and the air under it.
pub(super) fn block_h(band: f32) -> f32 {
    HEAD_TO_ROW + POSTER.h + plx_ui::consts::UNDER_LABEL_AIR + band
}

#[cfg(test)]
mod tests {
    use super::*;
    use plx_ui::fixture::FixtureMeasure;

    #[test]
    fn the_search_pill_stays_within_the_margins() {
        assert!(FIELD.x >= MARGIN_X);
        assert!(FIELD.x + FIELD.w <= SCR_W - MARGIN_X);
    }

    #[test]
    fn the_header_pills_fit_between_the_margins_without_overlap() {
        let head = head(&FixtureMeasure, Some(c"Refine · 6"), Some(c"Undo watched"), Some(c"Most voted"));
        let (refine, undo, sort) = (head.refine.unwrap(), head.undo.unwrap(), head.sort.unwrap());
        assert!(refine.x >= FIELD.x + FIELD.w);
        assert!(refine.x + refine.w <= head.words.x);
        assert!(head.words.x + head.words.w <= undo.x);
        assert!(undo.x + undo.w <= sort.x);
        assert!(sort.x + sort.w <= SCR_W - MARGIN_X + 0.5);
    }

    #[test]
    fn two_rows_of_posters_and_a_caption_fit_the_screen() {
        let pitch = GRID_H + plx_ui::cards::LABEL_BAND_COLLAPSED + plx_ui::consts::UNDER_LABEL_AIR;
        assert!(GRID_TOP + pitch + GRID_H + plx_ui::cards::UNDER_LABEL_H <= SCR_H);
    }
}
