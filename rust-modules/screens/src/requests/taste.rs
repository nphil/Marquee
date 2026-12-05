//! What the viewer has told the page about titles: marked watched, not interested, and the plex.tv
//! history that says which movies were already watched. One place decides which posters are hidden.
use super::layer::{Built, Value};
use super::*;
use plx_ui::table::Row as Line;
use plx_platform::i18n::msg;
use plx_ui::widgets::{MarkLayer, ScoreChip};
use plx_plex::plex::discover_titles::WatchedSet;
use plx_plex::plex::seerr::{Badge, Kind, Scores};
use plx_plex::plex::session::{FeedbackChange, Signal, TitleFeedback};
use std::sync::Arc;

/// What the watch history says, which only movies can use.
pub(super) enum History {
    Idle,
    Loading,
    Ready(Arc<WatchedSet>),
    /// plex.tv could not be read: only the viewer's own marks hide anything.
    Unavailable,
}

pub(super) struct Taste {
    pub(super) feedback: TitleFeedback,
    pub(super) history: History,
    /// Posters the history would hide that stay listed, marked watched, while focus is in their
    /// lane: taking them out under the viewer would move the poster focus rests on. They go when focus
    /// leaves the lane.
    pub(super) kept: Vec<u32>,
    kept_lane: Option<Lane>,
}

impl Taste {
    pub(super) fn new() -> Self {
        Self { feedback: TitleFeedback::default(), history: History::Idle, kept: Vec::new(), kept_lane: None }
    }

    /// Whether watched titles are left off the lists (the default).
    pub(super) fn hiding(&self) -> bool {
        !self.feedback.show_watched
    }

    fn watched(&self, kind: Kind, tmdb: u32, name: &str, year: &str) -> bool {
        if self.feedback.has(tmdb, kind, Signal::Watched) {
            return true;
        }
        match (&self.history, kind) {
            (History::Ready(set), Kind::Movie) => set.contains(name, year.parse().unwrap_or(0)),
            _ => false,
        }
    }

    /// Set the card's own flags, so that drawing never folds a title.
    pub(super) fn mark(&self, card: &mut Card) {
        card.watched = self.watched(card.kind, card.tmdb, &card.name, &card.year);
        card.rejected = self.feedback.has(card.tmdb, card.kind, Signal::NotInterested);
    }

    pub(super) fn hidden(&self, card: &Card) -> bool {
        // Discover is for new titles: one the library already holds is not offered
        card.rejected || card.badge == Some(Badge::Available) || (self.hiding() && card.watched && !self.kept.contains(&card.elem))
    }
}

/// How many titles' scores the page holds; the oldest are let go first.
const SCORES_MAX: usize = 256;

/// The scores of the titles the viewer has rested on, each asked for once.
#[derive(Default)]
pub(super) struct ScoreBook {
    items: Vec<((Kind, u32), Option<Scores>)>,
}

impl ScoreBook {
    pub(super) fn asked(&self, kind: Kind, tmdb: u32) -> bool {
        self.items.iter().any(|(key, _)| *key == (kind, tmdb))
    }

    pub(super) fn begin(&mut self, kind: Kind, tmdb: u32) {
        if self.items.len() >= SCORES_MAX {
            self.items.remove(0);
        }
        self.items.push(((kind, tmdb), None));
    }

    pub(super) fn land(&mut self, kind: Kind, tmdb: u32, scores: Scores) {
        if let Some(slot) = self.items.iter_mut().find(|(key, _)| *key == (kind, tmdb)) {
            slot.1 = Some(scores);
        }
    }

    pub(super) fn get(&self, kind: Kind, tmdb: u32) -> Option<&Scores> {
        self.items.iter().find(|(key, _)| *key == (kind, tmdb)).and_then(|(_, s)| s.as_ref())
    }
}

/// `7.8` from tenths.
fn tenths(score: u16) -> String {
    format!("{}.{}", score / 10, score % 10)
}

/// Rotten Tomatoes' own line: 60% and up is fresh (critics) or upright (audience).
const RT_FRESH_FROM: u8 = 60;

/// The scores a title has, in the order the detail page lists them: IMDb, the critics' tomato, the
/// audience, TMDB, Metacritic. Each carries its source's mark (the Library board's, or the shared
/// set's own for the sources the board has none for); a source the title lacks is left out. A further
/// source is one more entry here.
pub(super) fn chips(scores: &Scores) -> Vec<ScoreChip> {
    use plx_data::metadata::RatingArt as Art;
    use plx_ui::icons::Icon;
    use plx_ui::theme::{RATING_MUTED, RATING_STAR};
    static IMDB: &[MarkLayer] = &[(Icon::ScoreStar, RATING_STAR)];
    static TMDB: &[MarkLayer] = &[(Icon::ScoreReel, RATING_MUTED)];
    static METACRITIC: &[MarkLayer] = &[(Icon::ScoreCritic, RATING_MUTED)];
    let rt = |art| crate::registry::captions::rating_mark(art);
    let mut out = Vec::with_capacity(5);
    let mut add = |mark, value: String| out.push(ScoreChip { mark, value });
    if let Some(imdb) = scores.imdb {
        add(IMDB, tenths(imdb));
    }
    if let Some(critic) = scores.rt_critic {
        add(rt(if critic >= RT_FRESH_FROM { Art::TomatoFresh } else { Art::TomatoRotten }), format!("{critic}%"));
    }
    if let Some(audience) = scores.rt_audience {
        add(rt(if audience >= RT_FRESH_FROM { Art::PopcornUpright } else { Art::PopcornSpilled }), format!("{audience}%"));
    }
    if let Some(tmdb) = scores.tmdb {
        add(TMDB, format!("{tmdb}%"));
    }
    if let Some(metacritic) = scores.metacritic {
        add(METACRITIC, format!("{metacritic}%"));
    }
    out
}

/// What a poster's hold menu offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hold {
    Open,
    Watched,
    Unwatched,
    Hide,
    Unhide,
}

/// How long the Undo pill stays. A bright pill that never left would wear the panel.
pub(super) const UNDO_MS: u32 = 8000;

/// The last mark the viewer made, which the Undo pill takes back for a few seconds.
pub(super) struct Undo {
    pub(super) kind: Kind,
    pub(super) tmdb: u32,
    pub(super) signal: Signal,
    /// The tick clock when the mark was made.
    pub(super) since: u32,
}

impl Undo {
    pub(super) fn label(&self) -> &'static str {
        match self.signal {
            Signal::Watched => msg::requests_undo_watched(),
            _ => msg::requests_undo_hidden(),
        }
    }
}

impl RequestsScreen {
    /// The lane's row of posters as the page shows it.
    fn cards_in(&self, lane: Lane) -> &[Card] {
        match lane {
            Lane::Films => &self.films.row.cards,
            Lane::Results | Lane::ResultsTv => self.results.iter().find(|r| r.lane == lane).map_or(&[], |r| &r.cards),
            _ => self.rows.iter().find(|r| r.lane == lane).map_or(&[], |r| &r.cards),
        }
    }

    /// The poster `elem`, wherever the page shows it.
    pub(super) fn find_card(&self, elem: u32) -> Option<&Card> {
        let lane = self.keys.iter().find(|k| k.3 == elem)?.0;
        self.cards_in(lane).iter().find(|c| c.elem == elem)
    }

    /// Where the poster `elem` stands: its lane and its place in it.
    fn spot_of(&self, elem: u32) -> Option<(Lane, usize)> {
        let lane = self.keys.iter().find(|k| k.3 == elem)?.0;
        Some((lane, self.cards_in(lane).iter().position(|c| c.elem == elem)?))
    }

    /// The poster focus goes to after a mark: the one it was on if the page still shows it, else the
    /// one that took its place, else the page's first poster.
    fn seat_after(&self, elem: u32, spot: Option<(Lane, usize)>) -> u32 {
        let Some((lane, at)) = spot else { return self.home_elem() };
        let cards = self.cards_in(lane);
        if cards.iter().any(|c| c.elem == elem) {
            return elem;
        }
        cards.get(at).or(cards.last()).map_or_else(|| self.home_elem(), |c| c.elem)
    }

    /// The header control focus falls back to.
    pub(super) fn home_elem(&self) -> u32 {
        match self.mode() {
            Mode::Search => FIELD,
            // The Films page's own controls: the filtered mark first, which loosens the filter.
            Mode::Films => self.head_elems().0[0],
            Mode::Landing => self.shown().find_map(|row| row.cards.first()).map_or(FIELD, |card| card.elem),
        }
    }

    /// Apply one change to the page's copy of the record and send it to the profile, which applies it
    /// to the record it holds: this copy can be behind (another page marked a title, or the profile's
    /// record has not arrived yet) and the change is still right.
    fn send_change<H: ContentLike>(&mut self, change: FeedbackChange, fx: &mut Effects<'_, H>) {
        if self.taste.feedback.apply(&change, plx_plex::plex::seerr_cache::now()) {
            self.ask(RequestsCmd::Feedback(change), fx);
        }
    }

    /// List what the viewer has not hidden, again, in every row and on the Films page.
    pub(super) fn relist_quiet(&mut self) {
        let taste = &self.taste;
        for row in &mut self.rows {
            let hides = row.lane.hides();
            row.relist(taste, hides);
        }
        for row in &mut self.results {
            row.relist(taste, false);
        }
        self.films.relist(taste, !self.browse.all_films);
        self.rev = self.rev.wrapping_add(1);
    }

    pub(super) fn relist_all<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        self.relist_quiet();
        self.fill_films(fx);
        self.sync_status();
    }

    /// Ask plex.tv which movies the viewer has watched.
    pub(super) fn ask_history<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        if matches!(self.taste.history, History::Loading) {
            return;
        }
        self.taste.history = History::Loading;
        self.ask(RequestsCmd::Watched { reply: self.tx.clone() }, fx);
    }

    /// The history is in. The lists show before it comes, so it takes watched titles out in place:
    /// the lane focus is in keeps what it shows, marked, until focus leaves it ([`Self::release_kept`]).
    pub(super) fn land_history(&mut self, set: Option<Arc<WatchedSet>>) {
        self.taste.kept.clear();
        self.taste.kept_lane = None;
        self.taste.history = set.map_or(History::Unavailable, History::Ready);
        if self.taste.hiding() {
            if let Some((lane, _)) = self.seen_focus.and_then(|elem| self.spot_of(elem)).filter(|(lane, _)| lane.hides()) {
                let taste = &self.taste;
                let shown: Vec<&Card> = if lane == Lane::Films { self.films.row.cards.iter().collect() } else { self.cards_in(lane).iter().collect() };
                let kept: Vec<u32> = shown.into_iter().filter_map(|c| {
                    let mut c = c.clone();
                    taste.mark(&mut c);
                    taste.hidden(&c).then_some(c.elem)
                }).collect();
                self.taste.kept_lane = (!kept.is_empty()).then_some(lane);
                self.taste.kept = kept;
            }
        }
        self.relist_quiet();
    }

    /// Take out the posters the history left in place once focus is no longer in their lane.
    pub(super) fn release_kept(&mut self) -> bool {
        let Some(lane) = self.taste.kept_lane else { return false };
        let focus_lane = self.seen_focus.and_then(|elem| self.keys.iter().find(|k| k.3 == elem)).map(|k| k.0);
        if focus_lane == Some(lane) {
            return false;
        }
        self.taste.kept.clear();
        self.taste.kept_lane = None;
        self.relist_quiet();
        true
    }

    /// Hide watched titles, or list them with a mark.
    pub(super) fn set_hide_watched<H: ContentLike>(&mut self, hide: bool, fx: &mut Effects<'_, H>) {
        self.send_change(FeedbackChange::ShowWatched(!hide), fx);
        self.relist_all(fx);
    }

    /// Open a title's page, which the viewer's taste remembers.
    pub(super) fn open_title<H: ContentLike>(&mut self, kind: Kind, tmdb: u32, fx: &mut Effects<'_, H>) {
        self.send_change(FeedbackChange::Record { kind, tmdb, signal: Signal::Opened }, fx);
        fx.push(Fx::App(AppFx::Content(ContentReq::Push(ContentArg::RequestTitle { kind, tmdb }))));
    }

    /// The hold menu's rows for the poster `elem`.
    pub(super) fn hold_rows(&self, elem: u32) -> Built {
        let mut out = Built::new();
        let Some(card) = self.find_card(elem) else { return out };
        let lane = self.spot_of(elem).map_or(Lane::Results, |s| s.0);
        let has = |signal| self.taste.feedback.has(card.tmdb, card.kind, signal);
        out.section("");
        out.line(Line::new(msg::requests_open_title()).licon(plx_ui::icons::Icon::Info), Value::Hold(Hold::Open));
        if card.kind == Kind::Movie {
            if has(Signal::Watched) {
                out.line(Line::new(msg::requests_watched_undo()).licon(plx_ui::icons::Icon::MinusCircleFill), Value::Hold(Hold::Unwatched));
            } else if !card.watched {
                out.line(Line::new(msg::requests_mark_watched()).licon(plx_ui::icons::Icon::CheckCircleFill), Value::Hold(Hold::Watched));
            }
        }
        if has(Signal::NotInterested) {
            out.line(Line::new(msg::requests_interested_again()).licon(plx_ui::icons::Icon::Check), Value::Hold(Hold::Unhide));
        } else if lane.hides() {
            out.line(Line::new(msg::requests_not_interested()).licon(plx_ui::icons::Icon::Close).destructive(true), Value::Hold(Hold::Hide));
        }
        out
    }

    /// A row of the hold menu of poster `elem` was pressed.
    pub(super) fn hold_choose<H: ContentLike>(&mut self, elem: u32, hold: Hold, fx: &mut Effects<'_, H>) -> Handled {
        let Some((kind, tmdb)) = self.find_card(elem).map(|c| (c.kind, c.tmdb)) else {
            self.close_layer(fx);
            return Handled::Yes;
        };
        let spot = self.spot_of(elem);
        self.drop_layer(fx);
        match hold {
            Hold::Open => {
                self.reseat(FocusTarget::Elem(self.key(elem)), fx);
                self.open_title(kind, tmdb, fx);
                return Handled::Yes;
            }
            Hold::Watched => self.mark_title(kind, tmdb, Signal::Watched, fx),
            Hold::Hide => self.mark_title(kind, tmdb, Signal::NotInterested, fx),
            Hold::Unwatched => self.unmark_title(kind, tmdb, Signal::Watched, fx),
            Hold::Unhide => self.unmark_title(kind, tmdb, Signal::NotInterested, fx),
        }
        let target = self.seat_after(elem, spot);
        self.reseat(FocusTarget::Elem(self.key(target)), fx);
        Handled::Yes
    }

    /// Record a mark on a title, offer to take it back, and list again without what it hides.
    fn mark_title<H: ContentLike>(&mut self, kind: Kind, tmdb: u32, signal: Signal, fx: &mut Effects<'_, H>) {
        self.send_change(FeedbackChange::Record { kind, tmdb, signal }, fx);
        if signal == Signal::Watched && kind == Kind::Movie {
            self.ask(RequestsCmd::Mark { kind, tmdb, watched: true, reply: self.tx.clone() }, fx);
        }
        self.undo = Some(Undo { kind, tmdb, signal, since: self.now_ms });
        self.relabel();
        self.relist_all(fx);
    }

    /// Take a mark back.
    fn unmark_title<H: ContentLike>(&mut self, kind: Kind, tmdb: u32, signal: Signal, fx: &mut Effects<'_, H>) {
        self.send_change(FeedbackChange::Forget { kind, tmdb, signal }, fx);
        if signal == Signal::Watched && kind == Kind::Movie {
            self.ask(RequestsCmd::Mark { kind, tmdb, watched: false, reply: self.tx.clone() }, fx);
        }
        self.relist_all(fx);
    }

    /// The Undo pill was pressed: the last mark is taken back and its title shows again.
    pub(super) fn undo_last<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        let Some(undo) = self.undo.take() else { return };
        self.unmark_title(undo.kind, undo.tmdb, undo.signal, fx);
        self.relabel();
        let lanes = [Lane::Films, Lane::Results, Lane::ResultsTv].into_iter().chain(self.rows.iter().map(|r| r.lane));
        let shown = lanes
            .into_iter()
            .find_map(|lane| self.cards_in(lane).iter().find(|c| (c.kind, c.tmdb) == (undo.kind, undo.tmdb)))
            .map(|c| c.elem);
        let target = shown.unwrap_or_else(|| self.home_elem());
        self.reseat(FocusTarget::Elem(self.key(target)), fx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(kind: Kind, tmdb: u32, name: &str, year: &str) -> Card {
        Card {
            elem: 10,
            kind,
            tmdb,
            name: name.to_owned(),
            year: year.to_owned(),
            thumb: String::new(),
            badge: None,
            watched: false,
            rejected: false,
            tv_movie: false,
        }
    }

    #[test]
    fn history_hides_movies_only_and_marks_hide_any_title() {
        let mut set = WatchedSet::new();
        set.insert("Heat", 1995);
        let mut taste = Taste::new();
        taste.history = History::Ready(Arc::new(set));
        let mut movie = card(Kind::Movie, 1, "Heat", "1996");
        let mut show = card(Kind::Tv, 1, "Heat", "1995");
        taste.mark(&mut movie);
        taste.mark(&mut show);
        assert!(movie.watched && taste.hidden(&movie), "a film a year off still matches");
        assert!(!show.watched, "history is films only");
        taste.feedback.record(1, Kind::Tv, Signal::Watched, 10);
        taste.mark(&mut show);
        assert!(taste.hidden(&show));
        taste.feedback.show_watched = true;
        assert!(!taste.hidden(&show) && show.watched, "shown again, with its glyph");
        taste.feedback.record(1, Kind::Tv, Signal::NotInterested, 11);
        taste.mark(&mut show);
        assert!(taste.hidden(&show), "not interested is hidden whatever Hide watched says");
    }

    #[test]
    fn scores_come_in_the_detail_order_each_with_its_own_mark() {
        use plx_ui::icons::Icon;
        let all = chips(&Scores { imdb: Some(78), rt_critic: Some(98), rt_audience: Some(41), tmdb: Some(76), metacritic: Some(73) });
        let values: Vec<_> = all.iter().map(|c| c.value.as_str()).collect();
        assert_eq!(values, ["7.8", "98%", "41%", "76%", "73%"]);
        let icons: Vec<_> = all.iter().map(|c| c.mark[0].0).collect();
        assert_eq!(icons, [Icon::ScoreStar, Icon::Tomato, Icon::Crowd, Icon::ScoreReel, Icon::ScoreCritic]);
        assert_ne!(all[2].mark[0].1, crate::registry::captions::rating_mark(plx_data::metadata::RatingArt::PopcornUpright)[0].1,
            "an audience under 60% is the spilled mark");
        assert_eq!(chips(&Scores { rt_critic: Some(30), ..Scores::default() })[0].mark[0].0, Icon::TomatoHollow);
        assert!(chips(&Scores::default()).is_empty());
    }

    #[test]
    fn the_book_holds_a_bounded_number_of_asked_titles() {
        let mut book = ScoreBook::default();
        for n in 0..SCORES_MAX as u32 + 3 {
            book.begin(Kind::Movie, n);
        }
        assert!(!book.asked(Kind::Movie, 0) && book.asked(Kind::Movie, SCORES_MAX as u32 + 2));
        book.land(Kind::Movie, 5, Scores { imdb: Some(70), ..Scores::default() });
        assert_eq!(book.get(Kind::Movie, 5).and_then(|s| s.imdb), Some(70));
    }
}
