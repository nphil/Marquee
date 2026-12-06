//! The bar's Refine and Moods on the Movies and TV Shows tabs: the panel's choices narrow the
//! library's own grid through the browse store, and the page keeps the whole choice (themes and
//! all) so the panel reopens as it was left and "More to download" can follow it.

use super::*;
use crate::registry::find::{FindFilter, FindMenuArg, FindPane, FindScope};
use crate::registry::ContentReq;

/// The panel's scope on a page of `kind`'s library.
pub(super) fn scope_of(kind: SecKind) -> FindScope {
    if kind == SecKind::Show { FindScope::Shows } else { FindScope::Movies }
}

/// The panel's scope from a page of `kind`'s library that lists no titles itself.
pub(super) fn libraries_scope_of(kind: SecKind) -> FindScope {
    if kind == SecKind::Show { FindScope::ShowsLibrary } else { FindScope::MoviesLibrary }
}

impl LibraryScreen {
    /// Only the full grid narrows: the Collections and Recommended pages list other things.
    pub(super) fn takes_find(&self) -> bool {
        self.listing == Listing::All
    }

    /// How many kinds of narrowing are on: the dot on the Refine glyph.
    pub(super) fn find_count(&self) -> usize {
        self.find.count() + usize::from(self.hiding)
    }

    fn find_scope(&self) -> FindScope {
        if self.home_find { FindScope::Home } else { scope_of(self.kind) }
    }

    /// The document height the "More to download" block adds for a grid of `rows`: the block is
    /// measured against the grid it follows, so an empty grid keeps room for its one-line note.
    pub(super) fn more_h_for(&self, rows: usize) -> f32 {
        let _ = rows;
        self.more_h()
    }

    /// What the panel opens with: the choices made here, the library's Unwatched switch as "Hide
    /// watched", and a genre saved before Refine named its own.
    fn find_filter<H: LibraryLike>(&self, cx: &Cx<'_, H>) -> FindFilter {
        let listing = H::listing(cx);
        let mut filter = self.find.clone();
        filter.hide_watched = listing.unwatched();
        if filter.genre_name.is_none() {
            filter.genre_name = listing.genre().map(|genre| genre.title.clone());
        }
        filter
    }

    pub(super) fn open_find<H: LibraryLike>(&mut self, pane: FindPane, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        // The Collections page lists collections, not titles: the panel opens as the grid's does and
        // its choice narrows the library's grid.
        if !self.takes_find() {
            crate::registry::find::open_from_bar(self.instance, libraries_scope_of(self.kind), pane.key(), fx);
            return Handled::Yes;
        }
        let arg = FindMenuArg {
            host: self.instance, scope: self.find_scope(), pane,
            filter: self.find_filter(cx), history_unavailable: false,
        };
        fx.push(Fx::App(AppFx::Content(ContentReq::Find(arg))));
        Handled::Yes
    }

    /// The panel's choice, applied to the library on view (or the one being switched to).
    pub(super) fn apply_find<H: LibraryLike>(&mut self, mut filter: FindFilter, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) {
        let unwatched = filter.hide_watched;
        filter.hide_watched = false;
        let refine = filter.refine();
        self.find = filter;
        self.home_find &= !self.find.is_empty();
        self.send_refine(refine, Some(unwatched), cx);
        self.more.set(&self.find, self.find_scope(), fx);
    }

    /// Home's choice: it follows the page to the other tab and "More to download" reads both kinds.
    pub(super) fn apply_find_home<H: LibraryLike>(&mut self, filter: FindFilter, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) {
        self.home_find = !filter.is_empty();
        self.apply_find(filter, cx, fx);
    }

    /// Queue `refine` for the library on view, the way a Sort pick is: one reload under the fade.
    fn send_refine<H: LibraryLike>(&mut self, refine: plx_plex::plex::refine::Refine, unwatched: Option<bool>, cx: &Cx<'_, H>) {
        let Some(address) = self.requested_address(cx) else { return };
        let target = GridTarget { epoch: address.epoch, sid: address.sid, section: address.section, query: self.query.unwrap_or(0) };
        self.find_sent |= !refine.is_empty();
        self.pending.request_grid(target, GridAction::Refine { refine, unwatched });
        self.grid_fade.reload();
    }

    /// BACK on a filtered page clears the filter before it leaves.
    pub(super) fn clear_find<H: LibraryLike>(&mut self, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> bool {
        if !self.takes_find() || (self.find.is_empty() && !H::listing(cx).unwatched()) { return false; }
        self.apply_find(FindFilter::default(), cx, fx);
        true
    }

    /// Another library of the same tab takes the filter with it; another tab starts clean.
    pub(super) fn carry_find<H: LibraryLike>(&mut self, target: &SectionTarget, fx: &mut Effects<'_, H>) {
        if target.kind != self.kind && !self.find.is_empty() && !self.home_find {
            self.find = FindFilter::default();
            self.more.set(&self.find, self.find_scope(), fx);
        }
        // Once a filter has been sent, an empty one is sent on arrival too: a library that kept an
        // earlier filter is cleared by it.
        if self.find.is_empty() && !self.find_sent { return; }
        let target = GridTarget { epoch: target.epoch, sid: target.identity.sid, section: target.identity.key, query: 0 };
        self.pending.request_grid(target, GridAction::Refine { refine: self.find.refine(), unwatched: None });
    }
}
