//! The Refine sheet's pages. The filter itself lives in `RequestsScreen::browse`; a page lists what a
//! row of it can set, and a choice reaches the Films page behind the sheet at once.
use super::layer::{Built, LayerKind, Value};
use super::*;
use plx_platform::i18n::msg;
use plx_plex::plex::seerr::{Genre, Keyword, Page, SeerrError};
use plx_plex::plex::mdblist::{Fault, Floors};
use plx_ui::icons::Icon;
use plx_ui::table::Row as Line;
use std::ffi::CString;

pub(super) type Years = (Option<u16>, Option<u16>);

/// The oldest decade the year pages list.
const OLDEST: u16 = 1890;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Bound {
    Start,
    End,
}

/// A score MDBList can set a floor on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Source {
    Imdb,
    Tomatoes,
    Metacritic,
}

impl Source {
    pub(super) const ALL: [Source; 3] = [Source::Imdb, Source::Tomatoes, Source::Metacritic];

    fn title(self) -> &'static str {
        match self {
            Source::Imdb => msg::mdblist_filter_imdb(),
            Source::Tomatoes => msg::mdblist_filter_tomatoes(),
            Source::Metacritic => msg::mdblist_filter_metacritic(),
        }
    }

    /// The floors a choice offers, in the source's own unit: IMDb in tenths of a point, the others in percent.
    fn steps(self) -> &'static [u8] {
        match self {
            Source::Imdb => &[60, 65, 70, 75, 80],
            Source::Tomatoes => &[60, 70, 80, 90],
            Source::Metacritic => &[50, 60, 70, 80],
        }
    }

    fn text(self, step: u8) -> String {
        match self {
            Source::Imdb => tenths_text(step),
            Source::Tomatoes => format!("{step}%"),
            Source::Metacritic => step.to_string(),
        }
    }

    fn get(self, floors: &Floors) -> Option<u8> {
        match self {
            Source::Imdb => floors.imdb,
            Source::Tomatoes => floors.tomatoes,
            Source::Metacritic => floors.metacritic,
        }
    }

    fn set(self, floors: &mut Floors, step: Option<u8>) {
        match self {
            Source::Imdb => floors.imdb = step,
            Source::Tomatoes => floors.tomatoes = step,
            Source::Metacritic => floors.metacritic = step,
        }
    }
}

/// Why MDBList's scores are not on offer just now.
fn fault_note(fault: Fault) -> &'static str {
    match fault {
        Fault::Key => msg::mdblist_status_bad_key(),
        Fault::Limit => msg::mdblist_status_limit(),
        Fault::Down => msg::mdblist_status_down(),
    }
}

/// A page of the sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pane {
    Main,
    /// The ready-made searches, which the header's Moods pill opens.
    Moods,
    Genre,
    Years,
    Range,
    Decades(Bound),
    Year(Bound, u16),
    Themes,
    Family(usize),
    Find,
    Rating,
    Language,
    Length,
    Floor(Source),
}

impl Pane {
    /// The page this one is opened from; Back returns to it.
    pub(super) fn parent(self) -> Option<Pane> {
        match self {
            Pane::Main | Pane::Moods => None,
            Pane::Genre | Pane::Years | Pane::Themes | Pane::Rating | Pane::Language | Pane::Length | Pane::Floor(_) => Some(Pane::Main),
            Pane::Range => Some(Pane::Years),
            Pane::Decades(_) => Some(Pane::Range),
            Pane::Year(bound, _) => Some(Pane::Decades(bound)),
            Pane::Family(_) | Pane::Find => Some(Pane::Themes),
        }
    }

    /// The page of the main list this one belongs under.
    fn root(self) -> Pane {
        let mut pane = self;
        while let Some(parent) = pane.parent().filter(|p| *p != Pane::Main) {
            pane = parent;
        }
        pane
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Pane::Main => msg::requests_refine(),
            Pane::Moods => msg::requests_moods(),
            Pane::Genre => msg::requests_filter_genre(),
            Pane::Years => msg::requests_filter_years(),
            Pane::Range => msg::requests_filter_custom_years(),
            Pane::Decades(Bound::Start) | Pane::Year(Bound::Start, _) => msg::requests_filter_start_year(),
            Pane::Decades(Bound::End) | Pane::Year(Bound::End, _) => msg::requests_filter_end_year(),
            Pane::Themes => msg::requests_filter_themes(),
            Pane::Family(n) => (FAMILIES[n].name)(),
            Pane::Find => msg::requests_filter_find_theme(),
            Pane::Rating => msg::requests_filter_rating(),
            Pane::Language => msg::requests_filter_language(),
            Pane::Length => msg::requests_filter_length(),
            Pane::Floor(source) => source.title(),
        }
    }

    /// The word the probe line reports the page by.
    pub(super) fn word(self) -> &'static str {
        match self {
            Pane::Main => "main",
            Pane::Moods => "moods",
            Pane::Genre => "genre",
            Pane::Years => "years",
            Pane::Range => "range",
            Pane::Decades(_) => "decades",
            Pane::Year(..) => "year",
            Pane::Themes => "themes",
            Pane::Family(_) => "family",
            Pane::Find => "find",
            Pane::Rating => "rating",
            Pane::Language => "language",
            Pane::Length => "length",
            Pane::Floor(_) => "floor",
        }
    }

    /// A page of single choices opens on the one that is set; the others on their first row.
    pub(super) fn opens_on_set(self) -> bool {
        matches!(
            self,
            Pane::Genre | Pane::Years | Pane::Decades(_) | Pane::Year(..) | Pane::Rating | Pane::Language | Pane::Length | Pane::Floor(_)
        )
    }
}

/// Where the genres Seerr offers stand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Genres {
    Unknown,
    Asked,
    Loaded(Vec<Genre>),
    Failed,
}

/// One page of theme names Seerr found; the query's generation belongs to the screen.
pub(super) struct ThemeSearch {
    pub(super) query: String,
    pub(super) page: u32,
    pub(super) waiting: bool,
    pub(super) failed: bool,
    pub(super) found: Option<Page<Keyword>>,
}

type ThemeName = fn() -> &'static str;

pub(super) struct Family {
    pub(super) name: ThemeName,
    pub(super) themes: &'static [(u32, ThemeName)],
}

/// Every theme the sheet lists without typing, grouped by what they feel like.
pub(super) static FAMILIES: [Family; 8] = [
    Family {
        name: msg::requests_family_capers,
        themes: &[
            (10051, msg::requests_mood_heist),
            (9728, msg::requests_theme_caper),
            (10453, msg::requests_theme_con_artist),
            (3149, msg::requests_theme_gangster),
            (207268, msg::requests_mood_neo_noir),
            (9807, msg::requests_mood_film_noir),
            (12570, msg::requests_mood_whodunit),
            (470, msg::requests_mood_spy),
            (33519, msg::requests_mood_courtroom),
        ],
    },
    Family {
        name: msg::requests_family_laughs,
        themes: &[
            (10123, msg::requests_mood_dark_comedy),
            (8201, msg::requests_mood_satire),
            (167541, msg::requests_mood_buddy_comedy),
            (7312, msg::requests_mood_road_trip),
            (9755, msg::requests_theme_parody),
            (9799, msg::requests_theme_rom_com),
        ],
    },
    Family {
        name: msg::requests_family_mind,
        themes: &[
            (4379, msg::requests_mood_time_travel),
            (10854, msg::requests_theme_time_loop),
            (4565, msg::requests_mood_dystopia),
            (12190, msg::requests_mood_cyberpunk),
            (14544, msg::requests_theme_robots),
            (14909, msg::requests_mood_alien_invasion),
        ],
    },
    Family {
        name: msg::requests_family_thrills,
        themes: &[
            (10349, msg::requests_mood_survival),
            (10617, msg::requests_theme_disaster),
            (4458, msg::requests_mood_post_apocalyptic),
            (779, msg::requests_mood_martial_arts),
            (9715, msg::requests_mood_superhero),
            (292185, msg::requests_theme_hostage),
            (6956, msg::requests_theme_treasure_hunt),
            (9748, msg::requests_mood_revenge),
        ],
    },
    Family {
        name: msg::requests_family_scares,
        themes: &[
            (12339, msg::requests_mood_slasher),
            (3358, msg::requests_mood_haunted_house),
            (163053, msg::requests_mood_found_footage),
            (12377, msg::requests_mood_zombie),
            (3133, msg::requests_theme_vampire),
            (161261, msg::requests_theme_possession),
            (209568, msg::requests_theme_folk_horror),
            (12565, msg::requests_mood_psychological_thriller),
        ],
    },
    Family {
        name: msg::requests_family_real,
        themes: &[
            (9672, msg::requests_mood_true_story),
            (5565, msg::requests_theme_biography),
            (10683, msg::requests_mood_coming_of_age),
            (6270, msg::requests_theme_high_school),
        ],
    },
    Family {
        name: msg::requests_family_places,
        themes: &[
            (9882, msg::requests_theme_space),
            (1415, msg::requests_theme_small_town),
            (2041, msg::requests_theme_island),
            (155573, msg::requests_theme_wild_west),
        ],
    },
    Family {
        name: msg::requests_family_times,
        themes: &[
            (207317, msg::requests_mood_christmas),
            (3335, msg::requests_theme_halloween),
            (1956, msg::requests_theme_world_war_ii),
            (2106, msg::requests_theme_cold_war),
        ],
    },
];

/// How many themes the sheet lists without typing.
pub(super) fn theme_count() -> usize {
    FAMILIES.iter().map(|f| f.themes.len()).sum()
}

/// A listed theme's name in the viewer's language.
pub(super) fn theme_name(id: u32) -> Option<&'static str> {
    FAMILIES.iter().flat_map(|f| f.themes.iter()).find(|(theme, _)| *theme == id).map(|(_, name)| name())
}

type RuntimeChoice = (Option<u16>, Option<u16>, fn() -> &'static str);
const RUNTIMES: [RuntimeChoice; 4] = [
    (None, None, msg::requests_filter_any_runtime),
    (Some(1), Some(90), msg::requests_filter_short),
    (Some(91), Some(120), msg::requests_filter_medium),
    (Some(121), None, msg::requests_filter_long),
];

/// The scores a rating choice offers, in tenths of a point.
const SCORES: [u8; 5] = [60, 65, 70, 75, 80];

pub(super) fn sort_label(sort: Sort) -> &'static str {
    match sort {
        Sort::Popular => msg::requests_sort_popular(),
        Sort::TopRated => msg::requests_sort_rated(),
        Sort::Newest => msg::requests_sort_newest(),
        Sort::MostVoted => msg::requests_sort_voted(),
        Sort::Imdb => msg::mdblist_sort_imdb(),
        Sort::Tomatoes => msg::mdblist_sort_tomatoes(),
    }
}

fn tenths_text(tenths: u8) -> String {
    if tenths % 10 == 0 {
        (tenths / 10).to_string()
    } else {
        format!("{}.{}", tenths / 10, tenths % 10)
    }
}

pub(super) fn year_label(years: Years) -> Option<String> {
    match years {
        (None, None) => None,
        (Some(start), Some(end)) if start == end => Some(start.to_string()),
        (Some(start), Some(end)) => Some(msg::requests_filter_year_range(&start.to_string(), &end.to_string())),
        (Some(start), None) => Some(msg::requests_filter_year_since(&start.to_string())),
        (None, Some(end)) => Some(msg::requests_filter_year_until(&end.to_string())),
    }
}

fn language_name(code: &str) -> Option<&'static str> {
    if code == "all" {
        return Some(msg::requests_filter_any_language());
    }
    plx_plex::plex::languages::LANGUAGES.iter().find(|l| l.code == code).map(|l| l.name)
}

fn this_year() -> u16 {
    let stamp = i64::try_from(plx_plex::plex::seerr_cache::now()).unwrap_or(0);
    plx_platform::i18n::local_calendar_date(stamp).and_then(|d| u16::try_from(d[0]).ok()).unwrap_or(2026)
}

fn decade(year: u16) -> u16 {
    year - year % 10
}

fn year_bound(years: Years, bound: Bound) -> Option<u16> {
    match bound {
        Bound::Start => years.0,
        Bound::End => years.1,
    }
}

/// `years` with one end set; the other end follows when the two would cross.
fn with_year(mut years: Years, bound: Bound, year: Option<u16>) -> Years {
    match bound {
        Bound::Start => {
            years.0 = year;
            if let (Some(from), Some(to)) = (year, years.1) {
                years.1 = Some(to.max(from));
            }
        }
        Bound::End => {
            years.1 = year;
            if let (Some(from), Some(to)) = (years.0, year) {
                years.0 = Some(from.min(to));
            }
        }
    }
    years
}

/// A row that shows what is set, or says "any" quietly while nothing is.
fn valued(label: &str, value: Option<String>, any: Option<&str>, server: bool) -> Line {
    let row = Line::new(label).chevron(true);
    match (value, any) {
        (Some(value), _) if server => row.value(value).server_value(),
        (Some(value), _) => row.value(value),
        (None, Some(any)) => row.value(any).value_dim(true),
        (None, None) => row,
    }
}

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
        self.filter_count() > 0 || self.browse.few_votes
    }

    fn genre_name(&self) -> Option<&str> {
        let id = self.browse.genre?;
        match &self.genres {
            Genres::Loaded(list) => list.iter().find(|g| g.id == id).map(|g| g.name.as_str()),
            _ => None,
        }
    }

    fn runtime_label(&self) -> Option<&'static str> {
        let b = &self.browse;
        RUNTIMES
            .iter()
            .find(|(lo, hi, _)| (*lo, *hi) == (b.runtime_min, b.runtime_max))
            .and_then(|(lo, hi, label)| (lo.is_some() || hi.is_some()).then(|| label()))
    }

    fn rating_label(&self) -> Option<String> {
        self.browse.min_score.map(|score| msg::requests_rating_min(&tenths_text(score)))
    }

    fn themes_value(&self) -> Option<String> {
        let first = self.selected_themes.first()?;
        Some(match self.selected_themes.len() {
            1 => first.name.clone(),
            n => format!("{} +{}", first.name, n - 1),
        })
    }

    /// The set filters as a line of words, for the header.
    fn filter_words(&self) -> String {
        let b = &self.browse;
        let mut words: Vec<String> = Vec::new();
        words.extend(self.genre_name().map(str::to_owned));
        words.extend(year_label((b.from, b.to)));
        words.extend(self.selected_themes.iter().map(|t| t.name.clone()));
        words.extend(b.language.and_then(language_name).map(str::to_owned));
        words.extend(self.runtime_label().map(str::to_owned));
        words.extend(self.rating_label());
        words.join(" · ")
    }

    /// Rebuild every word the header carries, and what the sheet shows of the filter.
    pub(super) fn relabel(&mut self) {
        let c = |text: &str| CString::new(text).unwrap_or_default();
        let n = self.filter_count();
        self.refine_label = c(&if n == 0 { msg::requests_refine().to_owned() } else { msg::requests_refine_count(&n.to_string()) });
        self.sort_label = c(sort_label(self.films.sort));
        self.undo_label = self.undo.as_ref().map(|u| c(u.label()));
        self.words = c(&self.filter_words());
        self.head_stamp = self.head_stamp.wrapping_add(1);
        self.rev = self.rev.wrapping_add(1);
        self.rebuild_layer(None, true);
    }

    /// A mood's second line: the genre and the theme it searches for, the theme alone while the
    /// genres are not known.
    fn mood_sub(&self, n: usize) -> String {
        let mood = &moods::MOODS[n];
        let theme = (mood.theme_name)();
        let genre = mood.genre.and_then(|id| match &self.genres {
            Genres::Loaded(list) => list.iter().find(|g| g.id == id).map(|g| g.name.as_str()),
            _ => None,
        });
        genre.map_or_else(|| theme.to_owned(), |genre| msg::requests_mood_sub(genre, theme))
    }

    pub(super) fn want_genres<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        if matches!(self.genres, Genres::Asked) {
            return;
        }
        self.genres = Genres::Asked;
        self.ask(RequestsCmd::Genres { reply: self.tx.clone() }, fx);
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

    /// A theme's name wherever the screen has it: picked, found, or listed.
    fn theme_label(&self, id: u32) -> String {
        self.selected_themes
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.name.clone())
            .or_else(|| {
                let found = self.keyword_search.as_ref()?.found.as_ref()?;
                found.items.iter().find(|t| t.id == id).map(|t| t.name.clone())
            })
            .or_else(|| theme_name(id).map(str::to_owned))
            .unwrap_or_default()
    }

    /// The rows of a page, with what each one does.
    pub(super) fn pane_rows(&self, pane: Pane, draft: Years) -> Built {
        let b = &self.browse;
        let year = this_year();
        let mut out = Built::new();
        match pane {
            Pane::Main => {
                out.section("");
                let rows = [
                    (valued(msg::requests_filter_genre(), self.genre_name().map(str::to_owned), Some(msg::requests_filter_any_genre()), true), Pane::Genre),
                    (valued(msg::requests_filter_years(), year_label((b.from, b.to)), Some(msg::requests_filter_any_year()), false), Pane::Years),
                    (valued(msg::requests_filter_themes(), self.themes_value(), Some(msg::requests_filter_any_theme()), true), Pane::Themes),
                    (valued(msg::requests_filter_rating(), self.rating_label(), Some(msg::requests_rating_any()), false), Pane::Rating),
                    (valued(msg::requests_filter_language(), b.language.and_then(language_name).map(str::to_owned), Some(msg::requests_filter_any_language()), true), Pane::Language),
                    (valued(msg::requests_filter_length(), self.runtime_label().map(str::to_owned), Some(msg::requests_filter_any_runtime()), false), Pane::Length),
                ];
                for (row, pane) in rows {
                    out.line(row, Value::Open(pane));
                }
                if self.mdblist.usable() {
                    for source in Source::ALL {
                        let held = source.get(&b.floors).map(|step| msg::requests_rating_min(&source.text(step)));
                        out.line(valued(source.title(), held, Some(msg::requests_rating_any()), false), Value::Open(Pane::Floor(source)));
                    }
                } else if let Some(fault) = self.mdblist.fault.filter(|_| self.mdblist.ready) {
                    out.note(fault_note(fault));
                }
                out.section("");
                let mut watched = Line::new(msg::requests_filter_watched()).toggle(self.taste.hiding());
                if matches!(self.taste.history, taste::History::Unavailable) {
                    watched = watched.detail(msg::requests_watched_unavailable());
                }
                out.line(watched, Value::HideWatched);
                out.section("");
                out.line(Line::new(msg::requests_refine_show()), Value::Show);
                out.line(Line::new(msg::requests_refine_clear()).dim(!self.is_filtered()), Value::ClearAll);
            }
            Pane::Moods => {
                for family in &FAMILIES {
                    let mut named = false;
                    for n in moods::of_family(family) {
                        if !named {
                            out.section((family.name)());
                            named = true;
                        }
                        out.line(Line::new((moods::MOODS[n].title)()).detail(self.mood_sub(n)), Value::Mood(n));
                    }
                }
                out.section("");
                out.line(
                    Line::new(msg::requests_moods_all()).detail(msg::requests_moods_all_sub(&theme_count().to_string())).chevron(true),
                    Value::Open(Pane::Themes),
                );
            }
            Pane::Genre => {
                out.section("");
                out.line(Line::new(msg::requests_filter_any_genre()).checked(b.genre.is_none()), Value::Genre(None));
                match &self.genres {
                    Genres::Loaded(list) => {
                        for g in list {
                            out.line(Line::new(&g.name).server_label().checked(b.genre == Some(g.id)), Value::Genre(Some(g.id)));
                        }
                    }
                    Genres::Failed => out.line(Line::new(msg::requests_filter_retry()), Value::RetryGenres),
                    // placeholder-exempt: counted where the sheet draws (layer::draw, WorkingReadout)
                    Genres::Unknown | Genres::Asked => out.working(msg::requests_loading()),
                }
            }
            Pane::Years => {
                out.section("");
                let now = (b.from, b.to);
                for (label, years) in [
                    (msg::requests_filter_any_year(), (None, None)),
                    (msg::requests_filter_this_year(), (Some(year), Some(year))),
                    (msg::requests_filter_last_five(), (Some(year - 4), Some(year))),
                ] {
                    out.line(Line::new(label).checked(now == years), Value::Years(years));
                }
                out.line(Line::new(msg::requests_filter_custom_years()).chevron(true), Value::Open(Pane::Range));
                for start in (OLDEST..=decade(year)).rev().step_by(10) {
                    let range = (Some(start), Some(start + 9));
                    out.line(Line::new(msg::requests_filter_decade(&start.to_string())).checked(now == range), Value::Years(range));
                }
            }
            Pane::Range => {
                out.section("");
                out.line(Line::new(msg::requests_filter_apply_years()), Value::ApplyRange);
                for (bound, label) in [(Bound::Start, msg::requests_filter_start_year()), (Bound::End, msg::requests_filter_end_year())] {
                    let value = year_bound(draft, bound).map_or_else(|| msg::requests_filter_open_bound().to_owned(), |y| y.to_string());
                    out.line(Line::new(label).value(value).chevron(true), Value::Open(Pane::Decades(bound)));
                }
            }
            Pane::Decades(bound) => {
                out.section("");
                let current = year_bound(draft, bound);
                out.line(Line::new(msg::requests_filter_open_bound()).checked(current.is_none()), Value::Year(bound, None));
                for start in (OLDEST..=decade(year)).rev().step_by(10) {
                    out.line(
                        Line::new(msg::requests_filter_decade(&start.to_string())).checked(current.map(decade) == Some(start)).chevron(true),
                        Value::Open(Pane::Year(bound, start)),
                    );
                }
            }
            Pane::Year(bound, first) => {
                out.section("");
                let current = year_bound(draft, bound);
                for y in (first..=(first + 9).min(year)).rev() {
                    out.line(Line::new(y.to_string()).checked(current == Some(y)), Value::Year(bound, Some(y)));
                }
            }
            Pane::Themes => {
                out.section("");
                out.line(Line::new(msg::requests_filter_find_theme()).licon(Icon::Search).chevron(true), Value::Open(Pane::Find));
                if !self.selected_themes.is_empty() {
                    out.section("");
                    for word in &self.selected_themes {
                        out.line(Line::new(&word.name).server_label().checked(true), Value::Theme(word.id));
                    }
                    out.line(Line::new(msg::requests_filter_clear_themes()), Value::ClearThemes);
                }
                out.section("");
                for (n, family) in FAMILIES.iter().enumerate() {
                    let picked = family.themes.iter().filter(|(id, _)| b.keywords.binary_search(id).is_ok()).count();
                    let mut row = Line::new((family.name)()).chevron(true);
                    if picked > 0 {
                        row = row.value(picked.to_string());
                    }
                    out.line(row, Value::Open(Pane::Family(n)));
                }
                out.note(msg::requests_filter_theme_rule());
            }
            Pane::Family(n) => {
                out.section("");
                for (id, name) in FAMILIES[n].themes {
                    out.line(Line::new(name()).checked(b.keywords.binary_search(id).is_ok()), Value::Theme(*id));
                }
            }
            Pane::Find => {
                out.section("");
                let text = self.theme_input.text();
                let label = if text.trim().is_empty() { msg::requests_filter_find_theme() } else { text };
                out.line(Line::new(label).licon(Icon::Search), Value::FindTheme);
                if let Some(search) = &self.keyword_search {
                    if search.waiting {
                        out.working(msg::requests_searching());
                    } else if search.failed {
                        out.line(Line::new(msg::requests_filter_retry()), Value::ThemePage(search.page));
                    } else if let Some(page) = &search.found {
                        out.section("");
                        for word in &page.items {
                            out.line(Line::new(&word.name).server_label().checked(b.keywords.binary_search(&word.id).is_ok()), Value::Theme(word.id));
                        }
                        if page.page > 1 {
                            out.line(Line::new(msg::requests_matches_previous()), Value::ThemePage(page.page - 1));
                        }
                        if page.more() {
                            out.line(Line::new(msg::requests_matches_next()), Value::ThemePage(page.page + 1));
                        }
                        if page.items.is_empty() {
                            out.note(msg::requests_filter_no_themes());
                        }
                    }
                }
            }
            Pane::Rating => {
                out.section("");
                out.line(Line::new(msg::requests_rating_any()).checked(b.min_score.is_none()), Value::Rating(None));
                for score in SCORES {
                    out.line(Line::new(msg::requests_rating_min(&tenths_text(score))).checked(b.min_score == Some(score)), Value::Rating(Some(score)));
                }
                out.section("");
                out.line(Line::new(msg::requests_rating_few_votes()).toggle(!b.few_votes), Value::FewVotes);
                out.note(msg::requests_rating_few_votes_note());
            }
            Pane::Floor(source) => {
                out.section("");
                let set = source.get(&b.floors);
                out.line(Line::new(msg::requests_rating_any()).checked(set.is_none()), Value::Floor(source, None));
                for step in source.steps() {
                    out.line(
                        Line::new(msg::requests_rating_min(&source.text(*step))).checked(set == Some(*step)),
                        Value::Floor(source, Some(*step)),
                    );
                }
                out.section("");
                out.note(msg::mdblist_filter_note());
            }
            Pane::Language => {
                out.section("");
                out.line(Line::new(msg::requests_filter_default_language()).checked(b.language.is_none()), Value::Language(None));
                out.line(Line::new(msg::requests_filter_any_language()).checked(b.language == Some("all")), Value::Language(Some("all")));
                let languages = plx_plex::plex::languages::LANGUAGES;
                let common = ["en", "fr", "es", "hi", "ja", "ko", "de", "it", "zh"];
                let ahead = common.iter().filter_map(|code| languages.iter().find(|l| &l.code == code));
                let rest = languages.iter().filter(|l| l.code.len() == 2 && !common.contains(&l.code));
                for language in ahead.chain(rest) {
                    out.line(Line::new(language.name).server_label().checked(b.language == Some(language.code)), Value::Language(Some(language.code)));
                }
            }
            Pane::Length => {
                out.section("");
                for (lo, hi, label) in RUNTIMES {
                    out.line(Line::new(label()).checked((b.runtime_min, b.runtime_max) == (lo, hi)), Value::Length(lo, hi));
                }
            }
        }
        out
    }

    /// The row `row` of the sheet's page `pane` was pressed.
    pub(super) fn sheet_choose<H: ContentLike>(&mut self, pane: Pane, value: Value, fx: &mut Effects<'_, H>) -> Handled {
        let mut browse = self.browse.clone();
        match value {
            Value::Open(next) => {
                if next == Pane::Range {
                    if let Some(layer) = &mut self.layer {
                        layer.draft = (browse.from, browse.to);
                    }
                }
                self.show_pane(next, None, fx);
                return Handled::Yes;
            }
            Value::HideWatched => {
                self.set_hide_watched(!self.taste.hiding(), fx);
                self.rebuild_layer(Some(value), true);
                return Handled::Yes;
            }
            Value::Show => {
                self.show_results(fx);
                return Handled::Yes;
            }
            Value::ClearAll => {
                if self.is_filtered() {
                    self.selected_themes.clear();
                    self.set_filter(Browse::default(), fx);
                    self.rebuild_layer(Some(Value::Show), true);
                }
                return Handled::Yes;
            }
            Value::Genre(id) => browse.genre = id,
            Value::Years(years) => (browse.from, browse.to) = years,
            Value::ApplyRange => (browse.from, browse.to) = self.layer.as_ref().map_or((browse.from, browse.to), |l| l.draft),
            Value::Year(bound, year) => {
                if let Some(layer) = &mut self.layer {
                    layer.draft = with_year(layer.draft, bound, year);
                }
                self.show_pane(Pane::Range, Some(Value::ApplyRange), fx);
                return Handled::Yes;
            }
            Value::Rating(score) => browse.min_score = score,
            Value::Floor(source, step) => source.set(&mut browse.floors, step),
            Value::FewVotes => {
                browse.few_votes = !browse.few_votes;
                self.set_filter(browse, fx);
                self.rebuild_layer(Some(value), true);
                return Handled::Yes;
            }
            Value::Language(code) => browse.language = code,
            Value::Length(lo, hi) => (browse.runtime_min, browse.runtime_max) = (lo, hi),
            Value::Theme(id) => {
                match browse.keywords.binary_search(&id) {
                    Ok(at) => {
                        browse.keywords.remove(at);
                        self.selected_themes.remove(at);
                    }
                    Err(at) => {
                        browse.keywords.insert(at, id);
                        let name = self.theme_label(id);
                        self.selected_themes.insert(at, Keyword { id, name });
                    }
                }
                self.set_filter(browse, fx);
                self.rebuild_layer(Some(value), true);
                return Handled::Yes;
            }
            Value::ClearThemes => {
                browse.keywords.clear();
                self.selected_themes.clear();
                self.set_filter(browse, fx);
                self.rebuild_layer(Some(Value::Open(Pane::Find)), true);
                return Handled::Yes;
            }
            Value::FindTheme => {
                self.keyboard(!self.editing, true, fx);
                return Handled::Yes;
            }
            Value::ThemePage(page) => {
                self.want_keywords(page, fx);
                return Handled::Yes;
            }
            Value::RetryGenres => {
                self.genres = Genres::Unknown;
                self.want_genres(fx);
                self.rebuild_layer(None, true);
                return Handled::Yes;
            }
            Value::Mood(n) => return self.pick_mood(n, fx),
            Value::Note | Value::Sort(_) | Value::Hold(_) => return Handled::No,
        }
        // A single choice sets the filter and steps back to the main list, on the row it came from.
        self.set_filter(browse, fx);
        self.show_pane(Pane::Main, Some(Value::Open(pane.root())), fx);
        Handled::Yes
    }

    /// Show the films the sheet has found: its first poster takes focus.
    pub(super) fn show_results<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        let opener = self.layer.as_ref().map_or(REFINE, |l| l.opener);
        self.drop_layer(fx);
        if self.films.open {
            self.films.seat = Some((0, 0));
            self.resolve_seat(fx);
        } else {
            self.start_films(opener, fx);
        }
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

    pub(super) fn theme_editing(&self) -> bool {
        self.layer.as_ref().is_some_and(|l| l.kind == LayerKind::Sheet(Pane::Find))
    }

    /// The typed words show in the Find page's first row.
    pub(super) fn update_theme_field(&mut self) {
        let text = self.theme_input.text();
        let label = if text.trim().is_empty() { msg::requests_filter_find_theme() } else { text }.to_owned();
        let Some(layer) = self.layer.as_mut().filter(|l| l.acts.first() == Some(&Value::FindTheme)) else { return };
        if let Some(row) = layer.table.row_mut(0) {
            row.label = label;
        }
        layer.stamp = layer.stamp.wrapping_add(1);
        self.rev = self.rev.wrapping_add(1);
    }

    pub(super) fn commit_theme<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        let query = self.theme_input.text().trim();
        if query.is_empty() {
            self.keyword_search = None;
            self.rebuild_layer(Some(Value::FindTheme), true);
        } else {
            let query = query.to_owned();
            self.keyword_search = Some(ThemeSearch { query, page: 1, waiting: false, failed: false, found: None });
            self.want_keywords(1, fx);
        }
    }

    fn want_keywords<H: ContentLike>(&mut self, page: u32, fx: &mut Effects<'_, H>) {
        let Some(search) = &mut self.keyword_search else { return };
        search.page = page;
        search.waiting = true;
        self.keyword_gen = self.keyword_gen.wrapping_add(1);
        let job = RequestsCmd::Keywords { query: search.query.clone(), page, gen: self.keyword_gen, reply: self.tx.clone() };
        self.ask(job, fx);
        self.rebuild_layer(Some(Value::FindTheme), true);
        self.seat_layer(fx);
    }

    pub(super) fn land_keywords(&mut self, gen: u32, page: u32, result: Result<Page<Keyword>, SeerrError>) -> bool {
        let Some(search) = &mut self.keyword_search else { return false };
        if gen != self.keyword_gen || page != search.page || !search.waiting {
            return false;
        }
        search.waiting = false;
        search.failed = result.as_ref().map_or(true, |found| found.page != page);
        search.found = result.ok().filter(|found| found.page == page);
        self.rebuild_layer(Some(Value::FindTheme), true);
        true
    }

    pub(super) fn land_genres(&mut self, result: Result<Vec<Genre>, SeerrError>) {
        self.genres = match result {
            Ok(list) => Genres::Loaded(list),
            Err(_) => Genres::Failed,
        };
        self.relabel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_years_keep_both_endpoints_and_correct_crossing_edits() {
        let range = with_year((None, Some(1980)), Bound::Start, Some(1990));
        assert_eq!(range, (Some(1990), Some(1990)));
        assert_eq!(with_year(range, Bound::End, Some(1960)), (Some(1960), Some(1960)));
        assert_eq!(with_year(range, Bound::Start, None), (None, Some(1990)));
    }

    #[test]
    fn the_listed_themes_are_unique_and_the_moods_use_them() {
        let mut ids: Vec<u32> = FAMILIES.iter().flat_map(|f| f.themes.iter().map(|t| t.0)).collect();
        assert_eq!(ids.len(), 49);
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 49, "a theme is listed once");
        assert_eq!(theme_count(), 49);
        for mood in &moods::MOODS {
            assert!(theme_name(mood.theme).is_some(), "mood theme {} is listed", mood.theme);
        }
    }

    #[test]
    fn pages_open_from_the_main_list_and_back_out_the_same_way() {
        let mut pane = Pane::Year(Bound::End, 1990);
        let mut trail = vec![pane];
        while let Some(parent) = pane.parent() {
            trail.push(parent);
            pane = parent;
        }
        assert_eq!(trail, [Pane::Year(Bound::End, 1990), Pane::Decades(Bound::End), Pane::Range, Pane::Years, Pane::Main]);
        assert_eq!(Pane::Family(3).root(), Pane::Themes);
        assert_eq!(Pane::Genre.root(), Pane::Genre);
    }
}
