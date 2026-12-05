//! The Requests page: what Seerr suggests, the viewer's own requests, a title search and the Films
//! page that the moods and the Refine sheet open, as poster rows under the strip. Every call to
//! Seerr is the app driver's (`AppFx::Requests`); the answers come back down this page's channel and
//! are read on its tick, so nothing here waits. A title opens the library's detail page
//! (`detail::DetailScreen::foreign`), where it is asked for.
mod cards;
mod films;
mod header;
mod input;
mod layer;
mod layout;
mod moods;
mod page;
mod progress;
mod refine;
mod render;
mod taste;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod films_tests;
#[cfg(test)]
mod fit_tests;
#[cfg(test)]
mod mdblist_tests;
#[cfg(test)]
mod refine_tests;
#[cfg(test)]
mod taste_tests;
#[cfg(test)]
pub(crate) mod cards_harness; // Tier 2 card conformance (cards_conformance_tests.rs)

use std::cell::RefCell;
use std::rc::Rc;
use std::ffi::CString;
use std::sync::mpsc::{channel, Receiver, Sender};

use crate::registry::{seerr_error_text, AppFx, ContentArg, ContentLike, ContentReq, RequestsCmd, RequestsReply};
use cards::RowCards;
use layer::{Layer, LayerKind};
use plx_machine::machine::{
    Canon, Cx, Delivery, Effects, EntryId, FocusKey, Fx, GroupId, Handled, InstanceId, Key, LogicalState, MachineId,
    Measure,
};
use plx_machine::present::Provenance;
use plx_plex::plex::seerr::{Badge, Browse, Keyword, Kind, Shelf as Discover, Sort, Title};
use plx_ui::cards::{SectionFrame, SectionSpec, Shelf, Stack};
use plx_ui::consts::{SCR_H, SCR_W};
use plx_ui::screen::{DrawFrame, Enter, FocusTarget, ScreenEvent};
use plx_ui::text_buffer::TextBuffer;
use plx_ui::Rect;

const FIELD: u32 = 1;
const REFINE: u32 = 2;
const SORT: u32 = 3;
const UNDO: u32 = 4;
const SCRIM: u32 = 5;
const RETRY: u32 = 6;
const PANEL: u32 = 7;
const MOODS: u32 = 8;
const FIELD_GROUP: GroupId = GroupId(0x5251_0000);
const NOTE_GROUP: GroupId = GroupId(0x5251_0002);
const STRIP: GroupId = plx_ui::containers::tabs::STRIP;
const BLINK_US: u32 = 530_000;
/// The first element number a card is given; the header's controls and the strip keep the ones below.
const FIRST_ELEM: u32 = 10;
/// How long a poster has to be rested on before its scores are asked for.
const SCORES_MS: u32 = 250;

/// Browse carousels, the viewer's own requests, title search and the Films page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    Mine,
    Trending,
    Movies,
    Shows,
    Upcoming,
    /// A search's films.
    Results,
    /// A search's series.
    ResultsTv,
    Films,
    /// The row of the viewer's `n`th MDBList list, below the browse rows.
    List(u16),
}

impl Lane {
    /// The browse rows, top to bottom.
    const BROWSE: [Lane; 5] = [Lane::Mine, Lane::Trending, Lane::Movies, Lane::Shows, Lane::Upcoming];
    fn ordinal(self) -> u32 {
        match self {
            Lane::Mine => 0,
            Lane::Trending => 1,
            Lane::Movies => 2,
            Lane::Shows => 3,
            Lane::Upcoming => 4,
            Lane::Results => 5,
            // past every list row's ordinal
            Lane::ResultsTv => 8 + u32::from(u16::MAX),
            Lane::Films => 6,
            Lane::List(n) => 7 + u32::from(n),
        }
    }
    fn group(self) -> GroupId {
        GroupId(0x5251_0100 + self.ordinal())
    }
    fn heading(self) -> &'static std::ffi::CStr {
        use plx_platform::i18n::msg;
        match self {
            Lane::Mine => msg::requests_mine_c(),
            Lane::Trending => msg::requests_trending_c(),
            Lane::Movies => msg::requests_movies_c(),
            Lane::Shows => msg::requests_shows_c(),
            Lane::Upcoming => msg::requests_upcoming_c(),
            // headed as the library's search heads its sections
            Lane::Results => msg::browse_kind_movies_c(),
            Lane::ResultsTv => msg::browse_kind_tv_shows_c(),
            Lane::Films => msg::requests_results_c(),
            // a list row is headed by the list's own name: `Row::heading`
            Lane::List(_) => c"",
        }
    }
    fn discover(self) -> Option<Discover> {
        match self {
            Lane::Trending => Some(Discover::Trending),
            Lane::Movies => Some(Discover::Movies),
            Lane::Shows => Some(Discover::Shows),
            Lane::Upcoming => Some(Discover::Upcoming),
            Lane::Mine | Lane::Results | Lane::ResultsTv | Lane::Films | Lane::List(_) => None,
        }
    }
    fn of(shelf: Discover) -> Lane {
        match shelf {
            Discover::Trending => Lane::Trending,
            Discover::Movies => Lane::Movies,
            Discover::Shows => Lane::Shows,
            Discover::Upcoming => Lane::Upcoming,
        }
    }
    /// Whether the titles the viewer hides are left off this lane. The viewer's own requests and a
    /// typed search list everything, with what the viewer watched marked.
    fn hides(self) -> bool {
        !matches!(self, Lane::Mine | Lane::Results | Lane::ResultsTv)
    }
}

/// One poster: a title as Seerr names it, and how it stands.
#[derive(Clone, PartialEq)]
pub(crate) struct Card {
    elem: u32,
    kind: Kind,
    tmdb: u32,
    name: String,
    year: String,
    /// The poster's whole address on TMDB; empty when the title has none.
    thumb: String,
    badge: Option<Badge>,
    /// The viewer has watched it: marked it, or plex.tv's history says so.
    watched: bool,
    /// The viewer marked it not interested.
    rejected: bool,
    /// TMDB files it under TV Movie, which "Real films only" leaves out.
    tv_movie: bool,
}

/// One row of posters, and whether Seerr has more after them.
pub(crate) struct Row {
    lane: Lane,
    /// Every title read, in the order read.
    held: Vec<Card>,
    /// What shows: `held` without the titles the viewer hides.
    cards: Vec<Card>,
    /// A reply (good or not) has come for this row's first page.
    loaded: bool,
    /// The reply was a failure.
    failed: bool,
    more: bool,
    /// The next page is asked for and has not come.
    asked: bool,
    /// Pages read, for a discover row or a search.
    pages: u32,
    /// Requests read, for the viewer's own.
    skip: u32,
    /// Moves whenever the shown cards change, so the shelf reads a landing as the answer to its ask.
    epoch: u32,
    /// The MDBList list a [`Lane::List`] row shows.
    list: Option<ListSource>,
    /// A search section's count beside its heading, as the library's search heads its own.
    count: CString,
}

/// An MDBList list as a row knows it: the address it is read at, and the heading it is shown under.
pub(crate) struct ListSource {
    key: String,
    name: CString,
}

impl Row {
    fn new(lane: Lane) -> Self {
        Self {
            lane,
            held: Vec::new(),
            cards: Vec::new(),
            loaded: false,
            failed: false,
            more: false,
            asked: false,
            pages: 0,
            skip: 0,
            epoch: 0,
            list: None,
            count: CString::default(),
        }
    }

    /// A row for the viewer's MDBList list `n`; the first page is still to be asked for.
    fn of_list(n: u16, list: &plx_plex::plex::session::ListEntry) -> Self {
        Self { more: true, list: Some(ListSource { key: list.key.clone(), name: CString::new(list.name.as_str()).unwrap_or_default() }), ..Self::new(Lane::List(n)) }
    }

    fn heading(&self) -> &std::ffi::CStr {
        self.list.as_ref().map_or_else(|| self.lane.heading(), |list| list.name.as_c_str())
    }

    /// List what shows from what is held: what the viewer has hidden, as far as it is known, is left off.
    fn relist(&mut self, taste: &taste::Taste, hides: bool) {
        for card in &mut self.held {
            taste.mark(card);
        }
        let cards: Vec<Card> = self.held.iter().filter(|c| !(hides && taste.hidden(c))).cloned().collect();
        if cards != self.cards {
            self.cards = cards;
            self.epoch = self.epoch.wrapping_add(1);
            if matches!(self.lane, Lane::Results | Lane::ResultsTv) {
                self.count = CString::new(plx_platform::i18n::msg::browse_search_count(self.cards.len() as i64)).unwrap_or_default();
            }
        }
    }
}

/// Where the page is in reaching Seerr.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Opening,
    Ready,
    Failed,
}

/// What the page shows under the header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// The browse rows.
    Landing,
    /// The films a mood or the Refine sheet picked, in pages.
    Films,
    /// What a typed search found.
    Search,
}

/// The sections of the page, top to bottom. A search's row carries the page's `rows_gen`: each
/// search is a new section with a new shelf.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sec {
    /// The search pill, with the Refine, Moods, Undo and Sort controls beside it.
    Head,
    Grid(u32),
    /// What the Films page says while it has no posters.
    Note,
    Row(Lane, u32),
    /// The Refine sheet, the sort menu or a poster's hold menu, over the page.
    Layer,
}

/// The header row as last built, and what it was built from.
struct HeadKey {
    stamp: u64,
    mode: Mode,
    open: bool,
    query: String,
    caret: usize,
    head: Rc<header::Head>,
}

pub struct RequestsScreen {
    entry: EntryId,
    instance: InstanceId,
    /// Opened over a title by one of its theme chips, not as the Requests tab: the screen has no
    /// strip, and Back from the first page of its Films page leaves for the title.
    pushed: bool,
    /// Every reply of the driver comes down this one channel.
    tx: Sender<RequestsReply>,
    inbox: Receiver<RequestsReply>,
    phase: Phase,
    /// Why the page could not open, in words.
    failure: Option<CString>,
    art: Option<plx_plex::plex::ServerId>,
    query: TextBuffer,
    editing: bool,
    blink_us: u32,
    /// The words the shown search was made for.
    searched: String,
    /// A search is out and has not answered.
    searching: bool,
    rows: Vec<Row>,
    progress: progress::Poll,
    /// A search's sections, films then series; empty while no search shows.
    results: Vec<Row>,
    /// The searched words as the page's title, and the line under it naming what is searched.
    search_title: CString,
    search_scope: CString,
    keys: Vec<(Lane, Kind, u32, u32)>,
    next_elem: u32,
    rows_gen: u32,
    /// Moves whenever the page's content changes, for [`StackPage::revision`].
    rev: u64,
    stack: Stack<Sec>,
    /// The filter the Films page follows.
    browse: Browse,
    /// Separate identities keep turning the Films page from resetting the shelves.
    grid_gen: u32,
    browse_gen: u32,
    selected_themes: Vec<Keyword>,
    theme_input: TextBuffer,
    keyword_search: Option<refine::ThemeSearch>,
    keyword_gen: u32,
    genres: refine::Genres,
    /// MDBList as the driver last answered: the Refine sheet offers its scores only while usable.
    mdblist: plx_plex::plex::mdblist::Setup,
    /// The driver's answer changed what MDBList offers: the list rows are to be matched to it.
    lists_dirty: bool,
    taste: taste::Taste,
    /// The profile's record of marks has been taken from the first answer.
    adopted: bool,
    undo: Option<taste::Undo>,
    /// The tick clock.
    now_ms: u32,
    /// The poster focus rested on at the last frame: what a history that lands now must not move.
    seen_focus: Option<u32>,
    /// The [`owned`](plx_plex::plex::owned) generation the cards were last raised to.
    owned_seen: u32,
    scores: taste::ScoreBook,
    /// The poster focus rested on, and when.
    score_wait: Option<(u32, u32)>,
    films: films::Films,
    layer: Option<Layer>,
    /// A closed layer still playing its leaving, drawn over the page and taking no input.
    leaving: Option<Layer>,
    sort_label: CString,
    undo_label: Option<CString>,
    /// Moves whenever a header word changes, which is when its layout is stale.
    head_stamp: u64,
    head_cache: RefCell<Option<HeadKey>>,
    /// The header row's focus capsule and press pop, the library header's own motion.
    capsules: plx_ui::widgets::TabStrip,
    pop: plx_ui::widgets::CtlPop<1>,
    /// "N films", the Films page's header read-out.
    count_text: CString,
    status_key: (bool, usize, bool),
}

impl RequestsScreen {
    pub fn new(entry: EntryId, instance: InstanceId) -> Self {
        let (tx, inbox) = channel();
        let mut page = Self {
            entry,
            instance,
            pushed: false,
            tx,
            inbox,
            phase: Phase::Opening,
            failure: None,
            art: None,
            query: TextBuffer::new(String::new(), 0),
            editing: false,
            blink_us: 0,
            searched: String::new(),
            searching: false,
            rows: Lane::BROWSE.into_iter().map(Row::new).collect(),
            progress: Default::default(),
            results: Vec::new(),
            search_title: CString::default(),
            search_scope: CString::default(),
            keys: Vec::new(),
            next_elem: FIRST_ELEM,
            rows_gen: 0,
            rev: 0,
            stack: new_stack(entry),
            browse: Browse::default(),
            grid_gen: 0,
            browse_gen: 0,
            selected_themes: Vec::new(),
            theme_input: TextBuffer::new(String::new(), 0),
            keyword_search: None,
            keyword_gen: 0,
            genres: refine::Genres::Unknown,
            mdblist: Default::default(),
            lists_dirty: false,
            taste: taste::Taste::new(),
            adopted: false,
            undo: None,
            now_ms: 0,
            seen_focus: None,
            owned_seen: plx_plex::plex::owned::generation(),
            scores: Default::default(),
            score_wait: None,
            films: films::Films::new(Sort::Popular),
            layer: None,
            leaving: None,
            sort_label: CString::default(),
            undo_label: None,
            head_stamp: 0,
            head_cache: RefCell::new(None),
            capsules: plx_ui::widgets::TabStrip::new(),
            pop: plx_ui::widgets::CtlPop::new(),
            count_text: CString::default(),
            status_key: (false, 0, false),
        };
        page.relabel();
        page.sync_status();
        page
    }

    /// The Films page of `theme`, opened over the title whose theme chip named it.
    pub fn themed(entry: EntryId, instance: InstanceId, theme: Keyword) -> Self {
        let mut page = Self::new(entry, instance);
        page.pushed = true;
        // No strip stands over this page, so its header, raised to the top margin, owns the hits there.
        page.stack = Stack::new(entry).reveal_on_move(true);
        page.browse = Browse { keywords: vec![theme.id], ..Browse::default() };
        page.selected_themes = vec![theme];
        page.films.open = true;
        page.films.seat = Some((0, 0));
        page.relabel();
        page.sync_status();
        page
    }

    fn key(&self, elem: u32) -> FocusKey<u32> {
        FocusKey { entry: self.entry, elem }
    }

    fn intern(&mut self, lane: Lane, kind: Kind, tmdb: u32) -> u32 {
        if let Some(&(.., elem)) = self.keys.iter().find(|k| (k.0, k.1, k.2) == (lane, kind, tmdb)) {
            return elem;
        }
        let elem = self.next_elem;
        self.next_elem = self.next_elem.checked_add(1).expect("Requests element space exhausted");
        self.keys.push((lane, kind, tmdb, elem));
        elem
    }

    /// A poster for `title`, flagged by what the viewer has told the page about it.
    fn card_of(&self, elem: u32, title: &Title, badge: Option<Badge>) -> Card {
        let mut card = Card {
            elem,
            kind: title.kind,
            tmdb: title.tmdb,
            name: title.name.clone(),
            year: title.year.clone(),
            thumb: plx_plex::plex::seerr::tmdb_image(&title.poster, "w342"),
            badge: plx_plex::plex::owned::lift(title.kind, title.tmdb, badge.or_else(|| title.state.badge())),
            watched: false,
            rejected: false,
            tv_movie: title.tv_movie,
        };
        self.taste.mark(&mut card);
        card
    }

    /// Raise the badge of every held title the library has since been seen to hold (the server's
    /// feed says so before Seerr's own scan does), and list the rows again. Focus and the page the
    /// viewer is on stay where they are: only the badges change.
    fn apply_owned(&mut self) -> bool {
        let mut changed = false;
        let rows = self.rows.iter_mut().chain(self.results.iter_mut()).chain(std::iter::once(&mut self.films.row));
        for card in rows.flat_map(|r| r.held.iter_mut()) {
            let lifted = plx_plex::plex::owned::lift(card.kind, card.tmdb, card.badge);
            if lifted != card.badge {
                card.badge = lifted;
                changed = true;
            }
        }
        if changed {
            self.relist_quiet();
        }
        changed
    }

    fn row_mut(&mut self, lane: Lane) -> Option<&mut Row> {
        match lane {
            Lane::Results | Lane::ResultsTv => self.results.iter_mut().find(|r| r.lane == lane),
            Lane::Films => Some(&mut self.films.row),
            _ => self.rows.iter_mut().find(|r| r.lane == lane),
        }
    }

    fn mode(&self) -> Mode {
        if !self.results.is_empty() {
            Mode::Search
        } else if self.films.open {
            Mode::Films
        } else {
            Mode::Landing
        }
    }

    /// The rows the page shows as shelves: a search's results, or the browse rows. The Films page
    /// is a grid of its own.
    fn shown(&self) -> impl Iterator<Item = &Row> + '_ {
        let mode = self.mode();
        self.results
            .iter()
            .filter(move |_| mode == Mode::Search)
            .chain(self.rows.iter().filter(move |_| mode == Mode::Landing))
            .filter(|r| !r.cards.is_empty())
    }

    fn cards_of(&self, k: Sec) -> Option<RowCards<'_>> {
        let row = match k {
            Sec::Grid(_) => &self.films.row,
            Sec::Row(lane, _) => self.shown().find(|r| r.lane == lane)?,
            _ => return None,
        };
        Some(RowCards { row, art: self.art, progress: &self.progress, scores: &self.scores })
    }

    /// The section of `lane`'s row: a search is a new section whenever the words change.
    fn sec(&self, lane: Lane) -> Sec {
        Sec::Row(lane, self.rows_gen)
    }

    fn row_frame<H: ContentLike>(&self, cx: &Cx<'_, H>, lane: Lane) -> Option<(SectionFrame, &Shelf)> {
        let k = self.sec(lane);
        Some((self.stack.shelf_frame(self, cx, k)?, self.stack.shelf(k)?))
    }

    /// Whether every browse row has had its first answer, so that an empty page is the truth.
    fn settled(&self) -> bool {
        self.rows.iter().filter(|r| r.list.is_none()).all(|r| r.loaded)
    }

    /// Rebuild the Films page's read-outs when what they say has changed.
    pub(super) fn sync_status(&mut self) {
        use plx_platform::i18n::msg;
        let films = &self.films;
        let key = (films.open, films.count(), films.capped);
        if key == self.status_key {
            return;
        }
        self.status_key = key;
        let (_, count, capped) = key;
        // A list Seerr will not page further says so with a plus: there are more than it lets through.
        let count = plx_platform::i18n::current().number(count as i64);
        let shown = if capped { format!("{count}+") } else { count };
        self.count_text = CString::new(msg::requests_films_count(&shown)).unwrap_or_default();
        self.head_stamp = self.head_stamp.wrapping_add(1);
        self.rev = self.rev.wrapping_add(1);
    }

    /// Pick a mood: its genre and theme become the filter and the Films page opens on them.
    fn pick_mood<H: ContentLike>(&mut self, n: usize, fx: &mut Effects<'_, H>) -> Handled {
        let Some(mood) = moods::MOODS.get(n) else { return Handled::No };
        let opener = self.layer.as_ref().map_or(MOODS, |l| l.opener);
        self.drop_layer(fx);
        self.browse = Browse { genre: mood.genre, keywords: vec![mood.theme], ..Browse::default() };
        self.selected_themes = vec![Keyword { id: mood.theme, name: (mood.theme_name)().to_owned() }];
        self.relabel();
        self.start_films(opener, fx);
        Handled::Yes
    }

    fn ask<H: ContentLike>(&self, cmd: RequestsCmd, fx: &mut Effects<'_, H>) {
        fx.push(Fx::App(AppFx::Requests(cmd)));
    }

    fn open<H: ContentLike>(&self, fx: &mut Effects<'_, H>) {
        self.ask(RequestsCmd::Open(self.tx.clone()), fx);
    }

    /// Back from a title: read again only if what the page shows may have gone stale.
    fn refresh<H: ContentLike>(&self, fx: &mut Effects<'_, H>) {
        self.ask(RequestsCmd::Refresh, fx);
    }

    /// Take one answer of the driver into the page. `true` when the page changed: an answer that
    /// repeats what the page shows (a refresh behind a held copy) changes nothing, so nothing
    /// redraws and focus stays where it is.
    fn receive(&mut self, reply: RequestsReply) -> bool {
        let changed = match reply {
            RequestsReply::Ready { art, feedback, .. } => {
                let mut changed = self.art != art || self.phase != Phase::Ready || self.failure.is_some();
                self.art = art;
                self.phase = Phase::Ready;
                self.failure = None;
                // The first record shown is the profile's; after that the page keeps its own copy for display
                // and sends each change on its own, which the profile applies to the record it holds.
                if !self.adopted {
                    self.adopted = true;
                    self.taste.feedback = feedback;
                    self.relabel();
                    self.relist_quiet();
                    changed = true;
                }
                changed
            }
            RequestsReply::Failed(error) => {
                self.phase = Phase::Failed;
                self.failure = CString::new(seerr_error_text(error)).ok();
                for row in &mut self.rows {
                    row.loaded = true;
                }
                true
            }
            RequestsReply::Shelf { shelf, page, result } => {
                let lane = Lane::of(shelf);
                match result {
                    Ok(p) => {
                        let more = p.more();
                        let cards = p.items.iter().map(|t| (t, None)).collect();
                        self.land(lane, page <= 1, cards, more, page, 0)
                    }
                    Err(_) => self.fail(lane),
                }
            }
            RequestsReply::Mine { skip, result } => match result {
                Ok((items, more)) => {
                    let read = items.len() as u32;
                    let cards = items.iter().map(|a| (&a.title, a.badge)).collect();
                    self.land(Lane::Mine, skip == 0, cards, more, 0, skip + read)
                }
                Err(_) => self.fail(Lane::Mine),
            },
            RequestsReply::Search { query, page, result } => {
                if query != self.searched {
                    return false;
                }
                self.searching = false;
                match result {
                    Ok(p) => {
                        let more = p.more();
                        for (lane, kind) in [(Lane::Results, Kind::Movie), (Lane::ResultsTv, Kind::Tv)] {
                            let cards = p.items.iter().filter(|t| t.kind == kind).map(|t| (t, None)).collect();
                            self.land(lane, page <= 1, cards, more, page, 0);
                        }
                    }
                    Err(_) => {
                        self.fail(Lane::Results);
                        self.fail(Lane::ResultsTv);
                    }
                }
                true
            }
            RequestsReply::Browse { gen, sort, page, result } => self.land_films(gen, sort, page, result),
            RequestsReply::Keywords { gen, page, result } => self.land_keywords(gen, page, result),
            RequestsReply::Genres(result) => {
                self.land_genres(result);
                true
            }
            RequestsReply::Mdblist(setup) => {
                let changed = self.mdblist != setup;
                self.mdblist = setup;
                if changed {
                    self.lists_dirty = true;
                    self.relabel();
                }
                changed
            }
            RequestsReply::List { key, skip, result } => {
                let Some(lane) = self.rows.iter().find(|r| r.list.as_ref().is_some_and(|l| l.key == key)).map(|r| r.lane) else { return false };
                match result {
                    Ok(page) => {
                        let cards = page.titles.iter().map(|t| (t, None)).collect();
                        self.land(lane, skip == 0, cards, page.more, 0, skip + page.read)
                    }
                    Err(error) => {
                        // a refusal of MDBList's as a whole: its rows, floors and orders step aside, as when it fails a listing
                        if let Some(fault) = error.fault().filter(|_| self.mdblist.usable()) {
                            self.mdblist.fault = Some(fault);
                            self.lists_dirty = true;
                            self.relabel();
                        }
                        self.fail(lane) | self.lists_dirty
                    }
                }
            }
            RequestsReply::ProgressList { gen, kind, result } => self.progress.land(gen, kind, result),
            RequestsReply::Scores { kind, tmdb, scores } => {
                self.scores.land(kind, tmdb, scores);
                true
            }
            RequestsReply::Watched(set) => {
                self.land_history(set);
                true
            }
            RequestsReply::Detail { .. }
            | RequestsReply::Requested { .. }
            | RequestsReply::Stills { .. }
            | RequestsReply::Trailer { .. }
            | RequestsReply::TrailerClip { .. }
            | RequestsReply::Progress { .. }
            | RequestsReply::Marked { .. }
            | RequestsReply::Person { .. }
            | RequestsReply::CatalogTitle { .. } => false,
        };
        if changed {
            self.rev = self.rev.wrapping_add(1);
        }
        changed
    }

    fn fail(&mut self, lane: Lane) -> bool {
        let Some(row) = self.row_mut(lane) else { return false };
        let was = (row.loaded, row.failed, row.more, row.asked);
        (row.loaded, row.failed, row.more, row.asked) = (true, true, false, false);
        was != (row.loaded, row.failed, row.more, row.asked)
    }

    /// A page of `lane` landed: `first` replaces what the row held, a later one follows it.
    /// `badge` is the stated one of a title the viewer asked for; a title read off a shelf shows
    /// the one its own state gives. Returns whether the row changed.
    ///
    /// A first page that arrives over a row already read further (the page was held and has since
    /// been refreshed) only patches the cards it names: a title keeps its place and its element, so
    /// focus never moves, and the pages the viewer scrolled to stay.
    fn land(&mut self, lane: Lane, first: bool, titles: Vec<(&Title, Option<Badge>)>, more: bool, pages: u32, skip: u32) -> bool {
        let mut cards = Vec::with_capacity(titles.len());
        for (title, badge) in titles {
            let elem = self.intern(lane, title.kind, title.tmdb);
            cards.push(self.card_of(elem, title, badge));
        }
        let hides = lane.hides();
        let taste = &self.taste;
        let row = match lane {
            Lane::Results | Lane::ResultsTv => self.results.iter_mut().find(|r| r.lane == lane),
            Lane::Films => None,
            _ => self.rows.iter_mut().find(|r| r.lane == lane),
        };
        let Some(row) = row else { return false };
        if first && row.loaded && (row.pages > pages || row.skip > skip) {
            let mut changed = false;
            for (at, card) in cards.into_iter().enumerate() {
                match row.held.iter_mut().find(|c| c.elem == card.elem) {
                    Some(held) if *held == card => {}
                    Some(held) => {
                        *held = card;
                        changed = true;
                    }
                    None => {
                        row.held.insert(at.min(row.held.len()), card);
                        changed = true;
                    }
                }
            }
            if changed {
                row.relist(taste, hides);
            }
            return changed;
        }
        let mut changed = !row.loaded || row.failed;
        if first {
            if row.held != cards || row.more != more {
                row.held = cards;
                changed = true;
            }
        } else {
            for card in cards {
                if !row.held.iter().any(|c| c.elem == card.elem) {
                    row.held.push(card);
                    changed = true;
                }
            }
        }
        // A first page that repeats the row leaves a next page in flight alone.
        if changed || !first {
            row.asked = false;
            row.more = more;
            row.pages = pages;
            row.skip = skip;
        }
        (row.loaded, row.failed) = (true, false);
        if changed {
            row.relist(taste, hides);
        }
        changed
    }

    /// The row's next page, asked for once.
    fn want<H: ContentLike>(&mut self, lane: Lane, fx: &mut Effects<'_, H>) {
        let reply = self.tx.clone();
        if lane == Lane::Films {
            return;
        }
        let Some(row) = self.row_mut(lane) else { return };
        if !row.more || row.asked {
            return;
        }
        row.asked = true;
        let page = row.pages + 1;
        let cmd = match (lane.discover(), &row.list) {
            (Some(shelf), _) => RequestsCmd::Shelf { shelf, page, reply },
            (None, Some(list)) => RequestsCmd::List { key: list.key.clone(), skip: row.skip, reply },
            (None, None) if lane == Lane::Mine => RequestsCmd::Mine { skip: row.skip, reply },
            (None, None) => RequestsCmd::Search { query: self.searched.clone(), page, reply },
        };
        self.ask(cmd, fx);
    }

    /// Make the typed words the search: an empty field ends it, anything else asks Seerr.
    fn commit<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        let words = self.query.text().trim().to_owned();
        if words == self.searched {
            return;
        }
        self.searched = words;
        self.rows_gen = self.rows_gen.wrapping_add(1);
        self.rev = self.rev.wrapping_add(1);
        self.stack.scroll_to(0.0);
        if self.searched.is_empty() {
            self.results.clear();
            self.searching = false;
            return;
        }
        self.results = vec![Row::new(Lane::Results), Row::new(Lane::ResultsTv)];
        self.search_title = CString::new(self.searched.as_str()).unwrap_or_default();
        self.search_scope = CString::new(plx_platform::i18n::msg::browse_search_searching(plx_platform::i18n::msg::requests_title())).unwrap_or_default();
        self.searching = true;
        self.ask(RequestsCmd::Search { query: self.searched.clone(), page: 1, reply: self.tx.clone() }, fx);
    }

    /// Leave the search the page shows, and the words behind it.
    fn clear<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        self.query.clear();
        self.commit(fx);
        self.reseat(FocusTarget::Elem(self.key(FIELD)), fx);
    }

    fn reseat<H: ContentLike>(&self, target: FocusTarget<u32>, fx: &mut Effects<'_, H>) {
        fx.push(Fx::Deliver(MachineId::Instance(self.instance), Delivery::Screen(ScreenEvent::Enter(Enter::Fresh { focus: target }))));
    }

    /// The probe line the app's focus read-out prints.
    pub fn probe_line(&self) -> String {
        let layer = match self.layer.as_ref().map(|l| &l.kind) {
            None => "None".to_owned(),
            Some(LayerKind::Sheet(pane)) => format!("Sheet:{}", pane.word()),
            Some(LayerKind::Sort) => "Sort".to_owned(),
            Some(LayerKind::Hold(_)) => "Hold".to_owned(),
        };
        let total = if self.films.open && self.films.read > 0 { self.films.count().to_string() } else { "-".to_owned() };
        format!(
            "requests entry={} editing={} phase={:?} rows={} searching={} films={} total={} layer={} keyword_results={}",
            self.entry.0,
            self.editing,
            self.phase,
            self.shown().count(),
            self.searching,
            self.films.open,
            total,
            layer,
            self.keyword_search.as_ref().and_then(|s| s.found.as_ref()).map_or(0, |p| p.items.len()),
        )
    }
}

/// The page's stack: the standing strip owns the hits under it and the scroll follows focus when
/// it moves.
fn new_stack(entry: EntryId) -> Stack<Sec> {
    let floor = plx_ui::widgets::TOP_BAR_BOTTOM;
    Stack::new(entry).reveal_on_move(true).clipped(Rect::new(0.0, floor, SCR_W, SCR_H - floor))
}
