//! "More to download" under a Movies or Shows tab's search: the titles Seerr finds for the typed
//! words that the library does not hold, as one shelf after the library's own results. A projection
//! of Seerr's answer (`find_more`), so none of it is canon.
use super::*;
use crate::find_more::{FindMore, MoreSource};
use plx_data::search::SearchScope;
use plx_machine::machine::Measure;
use plx_ui::cards::{CardSource, TileLabel, Tile};
use plx_ui::widgets::Art;
use plx_ui::Painter;

pub(super) const MORE_GROUP: GroupId = GroupId(0x5345_4205);
pub(super) const MORE_BASE: u32 = 0x2600_0000;
const MORE_END: u32 = MORE_BASE + 0x1000;

pub(super) fn is_more(elem: u32) -> bool { (MORE_BASE..MORE_END).contains(&elem) }

/// The cards of either kind of section: a result row's or the downloadable titles'.
pub enum SearchCards<'a> {
    Row(RowCards<'a>),
    More(MoreSource<'a>),
}

macro_rules! each {
    ($self:ident, $c:ident => $e:expr) => {
        match $self { SearchCards::Row($c) => $e, SearchCards::More($c) => $e }
    };
}

impl<H: SearchLike> CardSource<H> for SearchCards<'_> {
    fn len(&self) -> usize { each!(self, c => CardSource::<H>::len(c)) }
    fn global(&self, i: usize) -> usize { each!(self, c => CardSource::<H>::global(c, i)) }
    fn elem(&self, i: usize) -> u32 { each!(self, c => CardSource::<H>::elem(c, i)) }
    fn index_of(&self, e: &u32) -> Option<usize> { each!(self, c => CardSource::<H>::index_of(c, e)) }
    fn art(&self, i: usize) -> Art<'_> { each!(self, c => CardSource::<H>::art(c, i)) }
    fn label(&self, i: usize) -> TileLabel { each!(self, c => CardSource::<H>::label(c, i)) }
    fn progress(&self, i: usize) -> Option<f32> { each!(self, c => CardSource::<H>::progress(c, i)) }
    fn more(&self) -> bool { each!(self, c => CardSource::<H>::more(c)) }
    fn page_epoch(&self) -> u32 { each!(self, c => CardSource::<H>::page_epoch(c)) }
    fn more_before(&self) -> bool { each!(self, c => CardSource::<H>::more_before(c)) }
    fn overlay(&self, p: Painter, i: usize, tile: &Tile, measure: &dyn Measure) {
        each!(self, c => CardSource::<H>::overlay(c, p, i, tile, measure))
    }
}

impl SearchScreen {
    /// The shelf stands while the typed words are the ones Seerr was asked about and it named
    /// something.
    pub(super) fn more_shown(&self) -> bool {
        self.more.len() > 0 && !self.draft.pending() && self.real_query()
    }

    pub(super) fn more_cards(&self) -> Option<SearchCards<'_>> {
        self.more_shown().then(|| SearchCards::More(self.more.source(MORE_BASE)))
    }

    /// Ask Seerr for the typed words once per query and tab; a page not opened from Movies or Shows
    /// offers nothing.
    pub(super) fn sync_more<H: SearchLike>(&mut self, scope: SearchScope, fx: &mut Effects<'_, H>) {
        let want = (scope != SearchScope::All && !self.draft.pending() && self.real_query())
            .then(|| (self.draft.query().trim().to_owned(), scope));
        if want == self.more_key { return; }
        match &want {
            Some((words, scope)) => self.more.set_search(words, *scope == SearchScope::Shows, fx),
            None => self.more.set_search("", false, fx),
        }
        self.more_key = want;
        self.content_dirty = true;
    }

    pub(super) fn more_frame<H: SearchLike>(&self, cx: &Cx<'_, H>) -> Option<(SectionFrame, &Shelf)> {
        Some((self.stack.shelf_frame(self, cx, Sec::More)?, self.stack.shelf(Sec::More)?))
    }

    /// The press on a downloadable card: its request page.
    pub(super) fn open_more<H: SearchLike>(&mut self, elem: u32, fx: &mut Effects<'_, H>) -> Handled {
        let Some(req) = self.more.open((elem - MORE_BASE) as usize) else { return Handled::Yes };
        self.remember(fx);
        fx.push(Fx::App(AppFx::Content(req)));
        Handled::Yes
    }
}

