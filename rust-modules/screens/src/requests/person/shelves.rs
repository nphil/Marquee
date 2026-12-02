use super::model::Card;
use crate::registry::ContentLike;
use plx_machine::machine::Measure;
use plx_ui::cards::{CardSource, Tile, TileLabel};
use plx_ui::theme::{size, space};
use plx_ui::widgets::{self, Art, BadgeStyle};
use plx_ui::Painter;

/// One shelf's posters: the titles the person worked on.
pub struct Cards<'a> {
    pub(super) sid: Option<u16>,
    pub(super) cards: &'a [Card],
}

impl<H: ContentLike> CardSource<H> for Cards<'_> {
    fn len(&self) -> usize { self.cards.len() }
    fn elem(&self, i: usize) -> u32 { self.cards[i].elem }
    fn index_of(&self, elem: &u32) -> Option<usize> { self.cards.iter().position(|c| c.elem == *elem) }
    fn art(&self, i: usize) -> Art<'_> {
        match self.sid {
            Some(sid) => Art::Thumb { sid, key: &self.cards[i].key, res: widgets::POSTER_RES },
            None => Art::Poster(None),
        }
    }
    fn label(&self, i: usize) -> TileLabel { self.cards[i].label.clone() }
    fn with_label<R>(&self, i: usize, draw: impl FnOnce(&TileLabel) -> R) -> R { draw(&self.cards[i].label) }
    fn holdable(&self, _: usize) -> bool { false }
    fn overlay(&self, p: Painter, i: usize, tile: &Tile, measure: &dyn Measure) {
        let Some(word) = self.cards[i].badge else { return };
        let inset = space::SM;
        let chrome = widgets::badge_w("", None, measure);
        let fit = measure.fit_line(word, (tile.rect.w - 2.0 * inset - chrome).max(0.0), size::CAPTION, true);
        let cy = tile.rect.y + inset + widgets::BADGE_H * 0.5;
        widgets::badge(p, tile.rect.x + inset, cy, fit.to_str().unwrap_or_default(), None, BadgeStyle::OverArt, measure);
    }
}
