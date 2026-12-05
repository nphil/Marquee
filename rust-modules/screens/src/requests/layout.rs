//! The Requests page's geometry; the engine's placement and the paint read the same expressions.
use plx_ui::cards::RowStyle;
use plx_ui::consts::{CARD_H, CARD_W, MARGIN_X, MARGIN_Y, SCR_H, SCR_W};
use plx_ui::theme::space;
use plx_ui::widgets::StatusOverlay;
use plx_ui::Rect;

/// How far the header rises on a page pushed over a title: with no strip above it, the pills stand
/// at the top margin, where the strip's own band begins.
pub(super) const PUSHED_LIFT: f32 = plx_ui::page_header::TOP - MARGIN_Y;
/// The head: the search row's band.
pub(super) const HEAD_H: f32 = plx_ui::page_header::GRID_TOP;
/// The Films page's status line, under the search row.
/// Tall enough that the focused first-row poster's pop (about 12 px) stays under the line.
pub(super) const STATUS_H: f32 = 64.0;
/// The landing's head: the search row and the air that keeps the first shelf's heading clear of the
/// pills now that nothing stands between them.
pub(super) const LANDING_HEAD_H: f32 = HEAD_H + space::LG;
pub(super) const FILMS_HEAD_H: f32 = HEAD_H + STATUS_H;
/// A typed search keeps only the pill and its results row.
pub(super) const SEARCH_HEAD_H: f32 = HEAD_H + StatusOverlay::CTRL_H + space::MD;
pub(super) const HEAD_TO_ROW: f32 = 60.0;
/// The read-out under the head while a page has nothing to show.
pub(super) const NOTE_H: f32 = 220.0;
/// The raised keyboard's height, which the status text and the Refine sheet stay above.
pub(super) const KEYBOARD_H: f32 = 324.0;
pub(super) static POSTER: RowStyle = RowStyle { w: CARD_W, h: CARD_H, ..RowStyle::HOME };

/// The Films page: the library's grid, six columns of its posters.
pub(super) const COLS: usize = plx_ui::poster_grid::COLS;
/// The films asked for before the viewer scrolls: three rows, one more than the screen shows.
pub(super) const FIRST_FILL: usize = COLS * 3;
pub(super) const GRID_STYLE: RowStyle = plx_ui::poster_grid::STYLE;
/// A shelf that hides titles reads on until it holds this many.
pub(super) const SHELF_FILL: usize = 14;
/// The first row of posters, which is also the line a focused row snaps to.
pub(super) const GRID_TOP: f32 = FILMS_HEAD_H;

/// Where a note's text and its Retry action stand: below the head, above the raised keyboard.
pub(super) fn status_band(top: f32, editing: bool) -> Rect {
    let h = if editing { NOTE_H.min((SCR_H - KEYBOARD_H - top).max(StatusOverlay::CTRL_H)) } else { NOTE_H };
    Rect::new(0.0, top, SCR_W, h)
}

/// The Films page's status line, in the band between the head and the first row, with the page
/// moved up by `shift` (the lift and the scroll).
pub(super) fn status_line(shift: f32) -> Rect {
    Rect::new(MARGIN_X, HEAD_H - shift, SCR_W - 2.0 * MARGIN_X, STATUS_H)
}

/// A shelf's block: its heading, the posters, the caption band and the air under it.
pub(super) fn block_h(band: f32) -> f32 {
    HEAD_TO_ROW + POSTER.h + plx_ui::consts::UNDER_LABEL_AIR + band
}
