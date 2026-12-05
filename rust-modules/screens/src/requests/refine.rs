//! The filter of the Films page. The panel that edits it is `screens::find_menu`; what it sets arrives
//! here as one [`FindFilter`], and the page's own grid follows it in place.
use super::*;
use crate::registry::find::FindFilter;
use plx_plex::plex::mdblist::Floors;
use std::ffi::CString;

impl RequestsScreen {
    /// How many kinds of filter are set: genre, years, themes, language, length, rating and the MDBList scores.
    pub(super) fn filter_count(&self) -> usize {
        let b = &self.browse;
        [
            b.genre.is_some(),
            b.from.is_some() || b.to.is_some(),
            !b.keywords.is_empty(),
            b.language.is_some(),
            b.runtime_min.is_some() || b.runtime_max.is_some(),
            b.min_score.is_some(),
            b.floors.imdb.is_some(),
            b.floors.tomatoes.is_some(),
            b.floors.metacritic.is_some(),
        ]
        .into_iter()
        .filter(|set| *set)
        .count()
    }

    /// Whether Clear all has anything to clear.
    pub(super) fn is_filtered(&self) -> bool {
        self.filter_count() > 0 || self.browse.all_films
    }

    /// Rebuild every word the header carries, and what the sheet shows of the filter.
    pub(super) fn relabel(&mut self) {
        let c = |text: &str| CString::new(text).unwrap_or_default();
        self.sort_label = c(layer::sort_label(self.films.sort));
        self.undo_label = self.undo.as_ref().map(|u| c(u.label()));
        self.head_stamp = self.head_stamp.wrapping_add(1);
        self.rev = self.rev.wrapping_add(1);
        self.rebuild_layer(None, true);
    }

    /// Ask the driver whether MDBList is switched on and working: the sheet offers its scores only then.
    pub(super) fn want_mdblist<H: ContentLike>(&self, fx: &mut Effects<'_, H>) {
        self.ask(RequestsCmd::Mdblist { reply: self.tx.clone() }, fx);
    }

    /// MDBList's scores are not on offer (switched off, or failing): a floor or a rating order chosen while
    /// they were is dropped, and the listing is read again without them.
    pub(super) fn settle_mdblist<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) -> bool {
        if self.mdblist.usable() || (self.browse.floors.is_empty() && !self.films.sort.by_rating()) {
            return false;
        }
        if !self.browse.floors.is_empty() {
            let mut browse = self.browse.clone();
            browse.floors = Floors::default();
            self.set_filter(browse, fx);
        }
        if self.films.sort.by_rating() {
            self.set_sort(Sort::Popular, fx);
        }
        self.relabel();
        true
    }

    /// Match the rows of the viewer's MDBList lists to what the driver last said: one row below the browse
    /// rows for each list while MDBList is usable, none otherwise. A change of the lists starts them over,
    /// each asking for its first page.
    pub(super) fn sync_lists<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) -> bool {
        if !std::mem::take(&mut self.lists_dirty) {
            return false;
        }
        let wanted: &[plx_plex::plex::session::ListEntry] = if self.mdblist.usable() { &self.mdblist.lists } else { &[] };
        let same = {
            let mut shown = self.rows.iter().filter_map(|r| r.list.as_ref());
            wanted.iter().all(|list| shown.next().is_some_and(|row| row.key == list.key && row.name.to_bytes() == list.name.as_bytes())) && shown.next().is_none()
        };
        if same {
            return false;
        }
        let lists = wanted.to_vec();
        self.rows.retain(|r| r.list.is_none());
        self.keys.retain(|k| !matches!(k.0, Lane::List(_)));
        for (n, list) in lists.iter().enumerate() {
            let n = u16::try_from(n).unwrap_or(u16::MAX);
            let lane = Lane::List(n);
            self.rows.push(Row::of_list(n, list));
            self.want(lane, fx);
        }
        self.rev = self.rev.wrapping_add(1);
        true
    }

    /// Set the filter. A filter with something in it opens the Films page, which then follows it.
    pub(super) fn set_filter<H: ContentLike>(&mut self, browse: Browse, fx: &mut Effects<'_, H>) {
        if browse == self.browse {
            return;
        }
        self.browse = browse;
        if self.browse.is_empty() && !self.films.open {
            self.relabel();
            return;
        }
        self.filter_changed(fx);
    }

    /// The filter as the panel holds it.
    pub(super) fn find_filter(&self) -> FindFilter {
        FindFilter {
            browse: self.browse.clone(),
            themes: self.selected_themes.clone(),
            genre_name: self.genre_name.clone(),
            hide_watched: self.taste.hiding(),
        }
    }

    /// The panel changed the filter: the page narrows its own grid to it.
    pub(super) fn apply_find<H: ContentLike>(&mut self, filter: FindFilter, fx: &mut Effects<'_, H>) {
        if filter.hide_watched != self.taste.hiding() {
            self.set_hide_watched(filter.hide_watched, fx);
        }
        // A filter cleared from the panel returns the page to its landing.
        if filter.browse.is_empty() && self.films.open && !self.pushed {
            self.leave_films(false, fx);
            return;
        }
        self.selected_themes = filter.themes;
        self.genre_name = filter.genre_name;
        self.set_filter(filter.browse, fx);
    }
}
