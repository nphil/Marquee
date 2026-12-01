//! What the viewer has told the page about titles: marked watched, not interested, and the plex.tv
//! history that says which movies were already watched. One place decides which posters are hidden.
use super::layer::{Built, Value};
use super::*;
use plx_ui::table::Row as Line;
use plx_platform::i18n::msg;
use plx_plex::plex::discover_titles::WatchedSet;
use plx_plex::plex::seerr::{Kind, Scores};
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
}

impl Taste {
    pub(super) fn new() -> Self {
        Self { feedback: TitleFeedback::default(), history: History::Idle }
    }

    /// Whether watched titles are left off the lists (the default).
    pub(super) fn hiding(&self) -> bool {
        !self.feedback.show_watched
    }

    /// Whether the lists wait for the history: what is hidden is not known until it lands.
    pub(super) fn waiting(&self) -> bool {
        self.hiding() && matches!(self.history, History::Idle | History::Loading)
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
        card.rejected || (self.hiding() && card.watched)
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

/// The caption under a poster: the year, then the scores that are known ("2017 · IMDb 7.8 · RT 98%").
pub(super) fn caption(year: &str, scores: Option<&Scores>) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(3);
    if !year.is_empty() {
        parts.push(year.to_owned());
    }
    if let Some(scores) = scores {
        if let Some(imdb) = scores.imdb {
            parts.push(msg::requests_score_imdb(&tenths(imdb)));
        }
        if let Some(rt) = scores.rt_critic.or(scores.rt_audience) {
            parts.push(msg::requests_score_rt(&rt.to_string()));
        }
    }
    parts.join(" · ")
}

/// The same scores in full words, for the title page ("IMDb 7.1/10 · Rotten Tomatoes 79%").
pub(super) fn scores_line(scores: &Scores) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(2);
    if let Some(imdb) = scores.imdb {
        parts.push(msg::requests_score_imdb_long(&tenths(imdb)));
    }
    if let Some(rt) = scores.rt_critic.or(scores.rt_audience) {
        parts.push(msg::requests_score_rt_long(&rt.to_string()));
    }
    parts.join(" · ")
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
/// How long the lists wait for the watch history before they go on without it.
pub(super) const HISTORY_MS: u32 = 6000;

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
            Lane::Results => self.results.as_ref().map_or(&[], |r| &r.cards),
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
    /// one that took its place, else the Refine pill.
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
        if self.mode() == Mode::Search { FIELD } else { REFINE }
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
        if let Some(row) = &mut self.results {
            row.relist(taste, false);
        }
        self.films.relist(taste);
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
        self.history_since = self.now_ms;
        self.ask(RequestsCmd::Watched { reply: self.tx.clone() }, fx);
    }

    pub(super) fn land_history(&mut self, set: Option<Arc<WatchedSet>>) {
        self.taste.history = set.map_or(History::Unavailable, History::Ready);
        self.relist_quiet();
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
        out.line(Line::new(msg::requests_open_title()), Value::Hold(Hold::Open));
        if card.kind == Kind::Movie {
            if has(Signal::Watched) {
                out.line(Line::new(msg::requests_watched_undo()), Value::Hold(Hold::Unwatched));
            } else if !card.watched {
                out.line(Line::new(msg::requests_mark_watched()), Value::Hold(Hold::Watched));
            }
        }
        if has(Signal::NotInterested) {
            out.line(Line::new(msg::requests_interested_again()), Value::Hold(Hold::Unhide));
        } else if lane.hides() {
            out.line(Line::new(msg::requests_not_interested()), Value::Hold(Hold::Hide));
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
        let shown = [Lane::Films, Lane::Results, Lane::Mine, Lane::Trending, Lane::Movies, Lane::Shows, Lane::Upcoming]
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
    fn the_lists_wait_for_a_history_that_is_still_coming() {
        let mut taste = Taste::new();
        assert!(taste.waiting());
        taste.history = History::Unavailable;
        assert!(!taste.waiting());
        taste.history = History::Loading;
        taste.feedback.show_watched = true;
        assert!(!taste.waiting());
    }

    #[test]
    fn the_caption_names_the_year_then_the_scores_it_has() {
        let scores = Scores { imdb: Some(78), rt_critic: None, rt_audience: Some(91), tmdb: None };
        assert_eq!(caption("2017", Some(&scores)), "2017 · IMDb 7.8 · RT 91%");
        assert_eq!(caption("2017", Some(&Scores::default())), "2017");
        assert_eq!(caption("", None), "");
        let both = Scores { rt_critic: Some(98), ..scores };
        assert!(caption("2017", Some(&both)).ends_with("RT 98%"), "the critics' score wins over the audience's");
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
