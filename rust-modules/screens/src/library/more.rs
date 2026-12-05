//! "More to download" under a filtered Movies or TV Shows grid: the Seerr titles the library lacks
//! that match what Refine and Moods chose, as one shelf after the last owned row. A projection of
//! Seerr's answer (`find_more`), so none of it is canon; the page's scroll reaches it like any row.

use super::*;
use super::layout::{GRID_RIGHT, RAIL_BAND};
use crate::registry::ContentReq;
use plx_ui::cards::{RowStyle, SectionFrame};
use plx_ui::theme;

pub(super) const MORE_GROUP: GroupId = GroupId(0x4c49_4203);
pub(super) const MORE_BASE: u32 = 0x2600_0000;
const MORE_END: u32 = MORE_BASE + 0x1000;
/// Air above the heading, the heading and the room a focused tile lifts it into, and the caption
/// band under the tiles.
const GAP: f32 = 44.0;
const HEAD_H: f32 = 80.0;
const BAND: f32 = 116.0;
/// The one line "nothing you own matches" takes above the shelf when the grid itself is empty.
const NOTE_H: f32 = 64.0;
pub(super) const STYLE: RowStyle = RowStyle::HOME.with_right_reserve(RAIL_BAND);

pub(super) fn is_more(elem: u32) -> bool { (MORE_BASE..MORE_END).contains(&elem) }

impl LibraryScreen {
    /// The shelf stands once Seerr has named something; while it is asked, or answers nothing, the
    /// page is the grid alone.
    pub(super) fn more_shown(&self) -> bool {
        self.takes_find() && self.more.len() > 0 && matches!(self.readout, Readout::Grid | Readout::Empty)
    }

    /// The block's height in the document: 0 with no shelf, so an unfiltered page is as it was.
    pub(super) fn more_h(&self) -> f32 {
        if !self.more_shown() { return 0.0; }
        GAP + HEAD_H + STYLE.h + BAND + if self.layout.rows == 0 { NOTE_H } else { 0.0 }
    }

    /// Where the tiles stand: below the heading, which stands below the last owned row.
    fn more_frame(layout: &Layout, scroll: f32) -> SectionFrame {
        let note = if layout.rows == 0 { NOTE_H } else { 0.0 };
        let y = CONTENT_TOP + layout.more_top() + note + GAP + HEAD_H - scroll;
        SectionFrame::new(y, more_clip())
    }

    fn more_extent(layout: &Layout, scroll: f32) -> Rect {
        let at = Self::more_frame(layout, scroll);
        Rect::new(0.0, at.y, GRID_RIGHT + MARGIN_X, STYLE.h)
    }

    pub(super) fn more_group(&self) -> GroupSpec {
        let extent = Self::more_extent(&self.target_layout, self.scroll_target);
        self.more_shelf.group_spec(MORE_GROUP, self.more.len(), extent)
    }

    pub(super) fn more_place<H: LibraryLike>(&self, elem: u32, cx: &Cx<'_, H>, at: At) -> Option<Placed> {
        if !self.more_shown() { return None; }
        let frame = match at {
            At::Drawn => Self::more_frame(&self.layout, self.scroll.pos),
            At::SpringTarget => Self::more_frame(&self.target_layout, self.scroll_target),
        };
        self.more_shelf.place(cx, &self.more.source(MORE_BASE), &elem, frame, at)
    }

    pub(super) fn more_neighbour<H: LibraryLike>(&self, key: FocusKey<u32>, dir: Dir) -> Step<u32> {
        self.more_shelf.neighbour::<H, _>(&self.more.source(MORE_BASE), key, dir)
    }

    pub(super) fn more_seat<H: LibraryLike>(&self, from: Placed) -> FocusKey<u32> {
        self.more_shelf.seat::<H, _>(&self.more.source(MORE_BASE), from)
            .unwrap_or(FocusKey { entry: self.entry, elem: MORE_BASE })
    }

    /// A key the cards no longer hold lands on the nearest card that is.
    pub(super) fn more_reconcile(&self, want: FocusKey<u32>) -> FocusKey<u32> {
        let last = self.more.len().saturating_sub(1) as u32;
        FocusKey { entry: want.entry, elem: want.elem.min(MORE_BASE + last) }
    }

    pub(super) fn open_more(&self, elem: u32) -> Option<ContentReq> {
        self.more.open((elem - MORE_BASE) as usize)
    }

    pub(super) fn draw_more<H: LibraryLike>(&self, f: &mut DrawFrame<'_, '_, H>) {
        if !self.more_shown() { return; }
        let frame = Self::more_frame(&self.layout, self.scroll.pos);
        if frame.y > SCR_H || frame.y + STYLE.h + BAND < 0.0 { return; }
        let p = f.painter.alpha(f.page_alpha * self.page_fade.alpha() * self.grid_fade.alpha());
        let src = self.more.source(MORE_BASE);
        let head = frame.y - HEAD_H;
        if self.layout.rows == 0 {
            if let Ok(note) = std::ffi::CString::new(plx_platform::i18n::msg::find_nothing_owned()) {
                let sz = theme::size::BODY;
                p.text(note.as_ptr(), MARGIN_X, plx_gfx::text::baseline_y(sz, 0, sz, 0, head - NOTE_H + 8.0), sz, theme::TEXT_SECONDARY, 0, 0);
            }
        }
        plx_ui::cards::draw_heading(p, &plx_platform::i18n::msg::find_more_to_download(), "", MARGIN_X, head,
            GRID_RIGHT - MARGIN_X, f.measure);
        let _clip = f.clip(f.painter, frame.clip);
        self.more_shelf.paint(f, p, &src, frame);
        self.more_shelf.record_stops(f, p, &src, frame);
    }
}

fn more_clip() -> Rect {
    Rect::new(0.0, plx_ui::widgets::TOP_BAR_BOTTOM, GRID_RIGHT + MARGIN_X, SCR_H - plx_ui::widgets::TOP_BAR_BOTTOM)
}
