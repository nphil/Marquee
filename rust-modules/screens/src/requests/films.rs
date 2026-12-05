//! The Films page: the movies a mood or the Refine sheet picks, in pages of two rows of seven.
//! Seerr hands titles over twenty at a time; the page streams them in behind the viewer, leaves out
//! the ones the viewer hides and cuts what is left into pages.
use super::layout::{COLS, PAGE};
use super::*;
use plx_plex::plex::seerr::{BrowsePage, SeerrError};

/// Extra Seerr pages read ahead of the one shown, per page turn, while titles are being hidden.
const SCAN_MAX: u32 = 5;
/// Beyond this many pages the page suggests narrowing the list.
pub(super) const NARROW_PAGES: usize = 20;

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
    /// The page shown, from 1.
    pub(super) page: usize,
    /// `held` is every title read so far in Seerr's order; `cards` is the page shown.
    pub(super) row: Row,
    /// Which of `row.held` are listed: the ones the viewer has not hidden.
    pub(super) shown: Vec<usize>,
    /// Seerr's pages read so far.
    pub(super) read: u32,
    pub(super) total: u32,
    pub(super) capped: bool,
    /// The generation of the read in flight.
    pub(super) pending: Option<u32>,
    /// Seerr pages asked since the last page turn.
    pub(super) scanned: u32,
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
            page: 1,
            row: Row::new(Lane::Films),
            shown: Vec::new(),
            read: 0,
            total: 0,
            capped: false,
            pending: None,
            scanned: 0,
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

    pub(super) fn pages(&self) -> usize {
        self.count().div_ceil(PAGE).max(1)
    }

    /// Whether a page after this one has a poster to show.
    pub(super) fn has_next(&self) -> bool {
        self.shown.len() > self.page * PAGE
    }

    /// Whether another Seerr page should be read: the page shown must be full, and the next one
    /// too while the read-ahead budget lasts.
    pub(super) fn wants_more(&self) -> bool {
        if !self.open || self.pending.is_some() || self.failed || self.done {
            return false;
        }
        let have = self.shown.len();
        have < self.page * PAGE || (have < (self.page + 1) * PAGE && self.scanned < SCAN_MAX)
    }

    /// Cut the page shown out of the listed titles.
    pub(super) fn build_page(&mut self) {
        let from = (self.page - 1) * PAGE;
        let to = (from + PAGE).min(self.shown.len());
        let held = &self.row.held;
        let cards = self.shown.get(from..to).unwrap_or_default().iter().map(|&i| held[i].clone()).collect();
        self.row.cards = cards;
        self.row.epoch = self.row.epoch.wrapping_add(1);
    }

    /// List what the viewer has not hidden (and, for real films only, the TV movies), keep the page
    /// in range and cut it again. Hidden titles stay in `held`, so [`count`](Self::count) takes them
    /// off Seerr's total.
    pub(super) fn relist(&mut self, taste: &taste::Taste, no_tv_movies: bool) {
        for card in &mut self.row.held {
            taste.mark(card);
        }
        self.shown = (0..self.row.held.len()).filter(|&i| !taste.hidden(&self.row.held[i]) && !(no_tv_movies && self.row.held[i].tv_movie)).collect();
        self.page = self.page.min(self.pages());
        self.build_page();
    }

    /// The titles listed from the first to the end of the page shown.
    pub(super) fn listed_through_page(&self) -> Vec<&Card> {
        let to = (self.page * PAGE).min(self.shown.len());
        self.shown[..to].iter().map(|&i| &self.row.held[i]).collect()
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

    /// Where the poster `idx` of the page stands: (row, column).
    fn cell(idx: usize) -> (usize, usize) {
        (idx / COLS, idx % COLS)
    }
}

impl RequestsScreen {
    /// Open the page on the current filter; `opener` takes focus back when it closes.
    pub(super) fn start_films<H: ContentLike>(&mut self, opener: u32, fx: &mut Effects<'_, H>) {
        self.films.opener = opener;
        self.films.open = true;
        self.restart_films(Some((0, 0)), fx);
    }

    /// The filter changed behind the sheet: show its films, which the sheet's count follows.
    pub(super) fn filter_changed<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        self.relabel();
        if !self.films.open {
            self.films.opener = self.layer.as_ref().map_or(REFINE, |l| l.opener);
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

    /// Read the next page of Seerr's list when the page shown (or the one after it) is short.
    pub(super) fn fill_films<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        if !self.films.wants_more() {
            return;
        }
        self.browse_gen = self.browse_gen.wrapping_add(1);
        self.films.pending = Some(self.browse_gen);
        self.films.scanned += 1;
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
        self.films.relist(&self.taste, !self.browse.all_films);
        true
    }

    /// Give focus to the poster the last page turn aimed at, once the page has it.
    pub(super) fn resolve_seat<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        if self.layer.is_some() || !self.films.open || self.results.is_some() {
            return;
        }
        let Some((row, col)) = self.films.seat else { return };
        let n = self.films.row.cards.len();
        if n == 0 {
            if self.films.done || self.films.failed {
                self.films.seat = None;
                let to = if self.films.failed { RETRY } else { REFINE };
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

    /// Show page `page`, with focus landing on `seat` once its posters are there.
    pub(super) fn turn<H: ContentLike>(&mut self, page: usize, seat: (usize, usize), fx: &mut Effects<'_, H>) {
        self.films.page = page;
        self.films.scanned = 0;
        self.films.seat = Some(seat);
        self.films.build_page();
        self.grid_gen = self.grid_gen.wrapping_add(1);
        self.rev = self.rev.wrapping_add(1);
        self.resolve_seat(fx);
        self.fill_films(fx);
    }

    /// The paging keys of the grid, horizontal only: Right past the last column or poster turns to
    /// the next page, Left from the first column to the one before, each landing on the same row.
    /// Up and Down never turn a page (Down from the last row stops; Up from the first row leaves for
    /// the header). Returns whether the key was taken.
    pub(super) fn films_key<H: ContentLike>(&mut self, key: Key, elem: u32, fx: &mut Effects<'_, H>) -> bool {
        let Some(idx) = self.films.row.cards.iter().position(|c| c.elem == elem) else { return false };
        let n = self.films.row.cards.len();
        let (row, col) = Films::cell(idx);
        let page = self.films.page;
        if key == Key::Right && (col == COLS - 1 || idx == n - 1) {
            if self.films.has_next() {
                self.turn(page + 1, (row, 0), fx);
                return true;
            }
            if !self.films.done {
                // The read-ahead ran out before another page filled, or failed: read on.
                self.films.scanned = 0;
                self.retry_films(fx);
                return true;
            }
            return false;
        }
        match key {
            Key::Left if col == 0 && page > 1 => self.turn(page - 1, (row, COLS - 1), fx),
            _ => return false,
        }
        true
    }

    /// Back from the page: to its first page, then out. A tab page clears the filter and returns to
    /// the landing; a page pushed over a title asks to leave for that title.
    pub(super) fn back_in_films<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) -> bool {
        if !self.films.open {
            return false;
        }
        if self.films.page > 1 {
            self.turn(1, (0, 0), fx);
            return true;
        }
        if self.pushed {
            fx.push(Fx::App(AppFx::Content(ContentReq::Back)));
            return true;
        }
        let opener = self.films.opener;
        self.keys.retain(|k| k.0 != Lane::Films);
        self.films = Films::new(Sort::Popular);
        self.browse = Browse::default();
        self.selected_themes.clear();
        self.relabel();
        self.grid_gen = self.grid_gen.wrapping_add(1);
        self.rev = self.rev.wrapping_add(1);
        self.stack.scroll_to(0.0);
        self.reseat(FocusTarget::Elem(self.key(opener)), fx);
        true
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
