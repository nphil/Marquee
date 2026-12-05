//! The Films page: the movies a mood or the Refine menu picks, in one grid that scrolls as the
//! library's does. Seerr hands titles over twenty at a time; the page streams them in as the grid
//! asks for more and leaves out the ones the viewer hides.
use super::layout::{COLS, FIRST_FILL};
use super::*;
use plx_plex::plex::seerr::{BrowsePage, SeerrError};

/// What the page says in place of its posters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Note {
    Working,
    Empty,
    Failed,
}

pub(super) struct Films {
    /// The page is the one shown (a mood, Show results or any Refine change opened it).
    pub(super) open: bool,
    pub(super) sort: Sort,
    /// How many films the grid has asked to see: the list is read until it holds that many.
    pub(super) demand: usize,
    /// `held` is every title read so far in Seerr's order; `cards` is the ones listed.
    pub(super) row: Row,
    /// Which of `row.held` are listed: the ones the viewer has not hidden.
    pub(super) shown: Vec<usize>,
    /// Seerr's pages read so far.
    pub(super) read: u32,
    pub(super) total: u32,
    pub(super) capped: bool,
    /// The generation of the read in flight.
    pub(super) pending: Option<u32>,
    pub(super) failed: bool,
    pub(super) done: bool,
    /// Where focus goes once the page has posters: (row, column).
    pub(super) seat: Option<(usize, usize)>,
    /// What takes focus back when the page closes.
    pub(super) opener: u32,
}

impl Films {
    pub(super) fn new(sort: Sort) -> Self {
        Self {
            open: false,
            sort,
            demand: FIRST_FILL,
            row: Row::new(Lane::Films),
            shown: Vec::new(),
            read: 0,
            total: 0,
            capped: false,
            pending: None,
            failed: false,
            done: false,
            seat: None,
            opener: FIELD,
        }
    }

    /// How many films the list holds: exact once every title is read, else Seerr's count less
    /// the ones already seen and hidden.
    pub(super) fn count(&self) -> usize {
        if self.done {
            return self.shown.len();
        }
        let hidden = self.row.held.len() - self.shown.len();
        (self.total as usize).saturating_sub(hidden).max(self.shown.len())
    }

    /// Whether another Seerr page should be read: the grid has asked for more than is listed.
    pub(super) fn wants_more(&self) -> bool {
        self.open && self.pending.is_none() && !self.failed && !self.done && self.shown.len() < self.demand
    }

    /// The grid reaches for the card at `end`: read until the list holds it.
    pub(super) fn want(&mut self, end: usize) {
        self.demand = self.demand.max(end);
    }

    /// Cut the listed titles out of the ones held.
    fn list(&mut self) {
        let held = &self.row.held;
        self.row.cards = self.shown.iter().map(|&i| held[i].clone()).collect();
        self.row.epoch = self.row.epoch.wrapping_add(1);
    }

    /// List what the viewer has not hidden (and, for real films only, the TV movies). Hidden titles
    /// stay in `held`, so [`count`](Self::count) takes them off Seerr's total.
    pub(super) fn relist(&mut self, taste: &taste::Taste, no_tv_movies: bool) {
        for card in &mut self.row.held {
            taste.mark(card);
        }
        self.shown = (0..self.row.held.len()).filter(|&i| !taste.hidden(&self.row.held[i]) && !(no_tv_movies && self.row.held[i].tv_movie)).collect();
        self.list();
    }

    pub(super) fn note(&self) -> Option<Note> {
        if !self.open || !self.row.cards.is_empty() {
            return None;
        }
        Some(if self.failed {
            Note::Failed
        } else if self.done && self.shown.is_empty() {
            Note::Empty
        } else {
            Note::Working
        })
    }
}

impl RequestsScreen {
    /// The filter changed: the page shows its films in place of the shelves.
    pub(super) fn filter_changed<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        self.relabel();
        if !self.films.open {
            self.films.opener = self.home_elem();
            self.films.open = true;
        }
        self.restart_films(None, fx);
    }

    /// Forget the titles read and read the first page again, for a new filter or sort.
    pub(super) fn restart_films<H: ContentLike>(&mut self, seat: Option<(usize, usize)>, fx: &mut Effects<'_, H>) {
        self.keys.retain(|k| k.0 != Lane::Films);
        let (open, sort, opener) = (self.films.open, self.films.sort, self.films.opener);
        self.films = Films::new(sort);
        self.films.open = open;
        self.films.opener = opener;
        self.films.seat = seat;
        self.grid_gen = self.grid_gen.wrapping_add(1);
        self.rev = self.rev.wrapping_add(1);
        self.stack.scroll_to(0.0);
        self.fill_films(fx);
    }

    /// Read the next page of Seerr's list while the grid wants more than is listed.
    pub(super) fn fill_films<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        if !self.films.wants_more() {
            return;
        }
        self.browse_gen = self.browse_gen.wrapping_add(1);
        self.films.pending = Some(self.browse_gen);
        let cmd = RequestsCmd::Browse {
            filter: self.browse.clone(),
            sort: self.films.sort,
            page: self.films.read + 1,
            gen: self.browse_gen,
            reply: self.tx.clone(),
        };
        self.ask(cmd, fx);
    }

    /// A page of the list landed (or failed). Returns whether the page changed.
    pub(super) fn land_films(&mut self, gen: u32, sort: Sort, page: u32, result: Result<BrowsePage, SeerrError>) -> bool {
        if self.films.pending != Some(gen) || sort != self.films.sort || page != self.films.read + 1 {
            return false;
        }
        self.films.pending = None;
        self.films.row.loaded = true;
        let found = match result {
            Ok(found) if found.titles.page == page => found,
            _ => {
                self.films.failed = true;
                self.films.row.failed = true;
                return true;
            }
        };
        self.films.total = found.total;
        self.films.capped = found.capped;
        self.films.read = page;
        self.films.row.failed = false;
        for title in &found.titles.items {
            let elem = self.intern(Lane::Films, title.kind, title.tmdb);
            if self.films.row.held.iter().any(|c| c.elem == elem) {
                continue;
            }
            self.films.row.held.push(self.card_of(elem, title, None));
        }
        self.films.done = !found.titles.more();
        self.films.row.more = !self.films.done;
        self.films.relist(&self.taste, !self.browse.all_films);
        true
    }

    /// Give focus to the poster the last page turn aimed at, once the page has it.
    pub(super) fn resolve_seat<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        if self.layer.is_some() || !self.films.open || !self.results.is_empty() {
            return;
        }
        let Some((row, col)) = self.films.seat else { return };
        let n = self.films.row.cards.len();
        if n == 0 {
            if self.films.done || self.films.failed {
                self.films.seat = None;
                let to = if self.films.failed { RETRY } else { self.home_elem() };
                self.reseat(FocusTarget::Elem(self.key(to)), fx);
            }
            return;
        }
        let row = row.min((n - 1) / COLS);
        let col = col.min(n - 1 - row * COLS);
        let elem = self.films.row.cards[row * COLS + col].elem;
        self.films.seat = None;
        self.reseat(FocusTarget::Elem(self.key(elem)), fx);
    }

    /// Back from the page: a tab page clears the filter and returns to the landing; a page pushed
    /// over a title asks to leave for that title.
    pub(super) fn back_in_films<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) -> bool {
        if !self.films.open {
            return false;
        }
        if self.pushed {
            fx.push(Fx::App(AppFx::Content(ContentReq::Back)));
            return true;
        }
        self.leave_films(true, fx);
        true
    }

    /// The filtered mark in the header: drop every filter and return to the landing. Focus goes to
    /// the first poster there, the control that cleared having left the row.
    pub(super) fn clear_filter<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        if self.films.open && !self.pushed {
            self.leave_films(true, fx);
        }
    }

    /// Close the Films page on a cleared filter. `seat` takes focus to the landing's first poster;
    /// a panel clearing it from over the page leaves focus with the panel.
    pub(super) fn leave_films<H: ContentLike>(&mut self, seat: bool, fx: &mut Effects<'_, H>) {
        self.keys.retain(|k| k.0 != Lane::Films);
        self.films = Films::new(Sort::Popular);
        self.browse = Browse::default();
        self.selected_themes.clear();
        self.genre_name = None;
        self.relabel();
        self.grid_gen = self.grid_gen.wrapping_add(1);
        self.rev = self.rev.wrapping_add(1);
        self.stack.scroll_to(0.0);
        if seat {
            self.reseat(FocusTarget::Elem(self.key(self.home_elem())), fx);
        }
    }

    pub(super) fn set_sort<H: ContentLike>(&mut self, sort: Sort, fx: &mut Effects<'_, H>) {
        if sort != self.films.sort {
            self.films.sort = sort;
            self.relabel();
            self.restart_films(None, fx);
        }
    }

    pub(super) fn retry_films<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        self.films.failed = false;
        self.films.row.failed = false;
        self.fill_films(fx);
        self.rev = self.rev.wrapping_add(1);
    }
}
