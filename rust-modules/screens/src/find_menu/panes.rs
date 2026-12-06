//! The pages of the Refine and Moods panel, and the rows each lists. A row of the filter is set here
//! and reaches the page behind the panel at once.
use super::value::{Built, Value};
use super::FindScreen;
use crate::registry::find::{theme_count, theme_name, mood_of_family, FAMILIES, MOODS};
use crate::registry::find::{FindFilter, FindScope};
use crate::registry::{AppFx, ContentLike, RequestsCmd};
use plx_machine::machine::{Effects, Fx, Handled, NavOp};
use plx_platform::i18n::msg;
use plx_plex::plex::mdblist::{Fault, Floors};
use plx_plex::plex::seerr::{Genre, Keyword, Kind, Page, SeerrError};
use plx_ui::icons::Icon;
use plx_ui::table::Row as Line;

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
    pub(super) fn root(self) -> Pane {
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

type RuntimeChoice = (Option<u16>, Option<u16>, fn() -> &'static str);
const RUNTIMES: [RuntimeChoice; 4] = [
    (None, None, msg::requests_filter_any_runtime),
    (Some(1), Some(90), msg::requests_filter_short),
    (Some(91), Some(120), msg::requests_filter_medium),
    (Some(121), None, msg::requests_filter_long),
];

/// The scores a rating choice offers, in tenths of a point.
const SCORES: [u8; 5] = [60, 65, 70, 75, 80];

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

impl FindScreen {
    fn genre_name(&self) -> Option<&str> {
        let Some(id) = self.filter.browse.genre else { return self.filter.genre_name.as_deref() };
        match &self.genres {
            Genres::Loaded(list) => list.iter().find(|g| g.id == id).map(|g| g.name.as_str()),
            _ => self.filter.genre_name.as_deref(),
        }
    }

    fn runtime_label(&self) -> Option<&'static str> {
        let b = &self.filter.browse;
        RUNTIMES
            .iter()
            .find(|(lo, hi, _)| (*lo, *hi) == (b.runtime_min, b.runtime_max))
            .and_then(|(lo, hi, label)| (lo.is_some() || hi.is_some()).then(|| label()))
    }

    fn rating_label(&self) -> Option<String> {
        self.filter.browse.min_score.map(|score| msg::requests_rating_min(&tenths_text(score)))
    }

    fn themes_value(&self) -> Option<String> {
        let first = self.filter.themes.first()?;
        Some(match self.filter.themes.len() {
            1 => first.name.clone(),
            n => format!("{} +{}", first.name, n - 1),
        })
    }

    /// A theme's name wherever the panel has it: picked, found, or listed.
    fn theme_label(&self, id: u32) -> String {
        self.filter
            .themes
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
    pub(super) fn pane_rows(&self, pane: Pane) -> Built {
        let b = &self.filter.browse;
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
                // A show has no running time to filter by.
                for (row, pane) in rows.into_iter().filter(|(_, pane)| !(self.arg.scope.tv() && *pane == Pane::Length)) {
                    out.line(row, Value::Open(pane));
                }
                if self.mdblist.usable() && !self.arg.scope.tv() {
                    for source in Source::ALL {
                        let held = source.get(&b.floors).map(|step| msg::requests_rating_min(&source.text(step)));
                        out.line(valued(source.title(), held, Some(msg::requests_rating_any()), false), Value::Open(Pane::Floor(source)));
                    }
                } else if let Some(fault) = self.mdblist.fault.filter(|_| self.mdblist.ready && !self.arg.scope.tv()) {
                    out.note(fault_note(fault));
                }
                if self.arg.scope != FindScope::Discover {
                    out.note(if self.arg.scope.tv() { msg::find_library_note_tv() } else { msg::find_library_note() });
                }
                out.section("");
                let mut watched = Line::new(msg::requests_filter_watched()).toggle(self.filter.hide_watched);
                if self.arg.history_unavailable {
                    watched = watched.detail(msg::requests_watched_unavailable());
                }
                out.line(watched, Value::HideWatched);
                out.section("");
                out.line(Line::new(msg::requests_refine_clear()).dim(self.filter.is_empty()), Value::ClearAll);
            }
            Pane::Moods => {
                for family in &FAMILIES {
                    let mut named = false;
                    for n in mood_of_family(family) {
                        if !named {
                            out.section((family.name)());
                            named = true;
                        }
                        out.line(Line::new((MOODS[n].title)()), Value::Mood(n));
                    }
                }
                out.section("");
                out.line(
                    Line::new(msg::requests_moods_all()).value(plx_platform::i18n::current().number(theme_count() as i64)).chevron(true),
                    Value::Open(Pane::Themes),
                );
            }
            Pane::Genre => {
                out.section("");
                out.line(Line::new(msg::requests_filter_any_genre()).checked(b.genre.is_none() && self.filter.genre_name.is_none()), Value::Genre(None));
                match &self.genres {
                    Genres::Loaded(list) => {
                        for g in list {
                            out.line(Line::new(&g.name).server_label().checked(b.genre == Some(g.id) || (b.genre.is_none() && self.filter.genre_name.as_deref() == Some(g.name.as_str()))), Value::Genre(Some(g.id)));
                        }
                    }
                    Genres::Failed => out.line(Line::new(msg::requests_filter_retry()), Value::RetryGenres),
                    // placeholder-exempt: counted where the panel draws (WorkingReadout)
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
                    let value = year_bound(self.draft, bound).map_or_else(|| msg::requests_filter_open_bound().to_owned(), |y| y.to_string());
                    out.line(Line::new(label).value(value).chevron(true), Value::Open(Pane::Decades(bound)));
                }
            }
            Pane::Decades(bound) => {
                out.section("");
                let current = year_bound(self.draft, bound);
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
                let current = year_bound(self.draft, bound);
                for y in (first..=(first + 9).min(year)).rev() {
                    out.line(Line::new(y.to_string()).checked(current == Some(y)), Value::Year(bound, Some(y)));
                }
            }
            Pane::Themes => {
                out.section("");
                out.line(Line::new(msg::requests_filter_find_theme()).licon(Icon::Search).chevron(true), Value::Open(Pane::Find));
                if !self.filter.themes.is_empty() {
                    out.section("");
                    for word in &self.filter.themes {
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
                if !self.arg.scope.tv() {
                    out.section("");
                    out.line(Line::new(msg::requests_real_films()).toggle(!b.all_films), Value::RealFilms);
                    out.note(msg::requests_real_films_note());
                }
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

    /// The word a genre is listed under, for a page whose own genre ids differ.
    fn name_of_genre(&self, id: Option<u32>) -> Option<String> {
        let id = id?;
        match &self.genres {
            Genres::Loaded(list) => list.iter().find(|g| g.id == id).map(|g| g.name.clone()),
            _ => None,
        }
    }

    /// Row `value` of page `pane` was pressed. A choice sets the filter and goes to the page behind
    /// the panel at once.
    pub(super) fn choose<H: ContentLike>(&mut self, pane: Pane, value: Value, fx: &mut Effects<'_, H>) -> Handled {
        let mut filter = self.filter.clone();
        match value {
            Value::Open(next) => {
                if next == Pane::Range {
                    self.draft = (filter.browse.from, filter.browse.to);
                }
                self.show_pane(next, None, fx);
                return Handled::Yes;
            }
            Value::HideWatched => {
                filter.hide_watched = !filter.hide_watched;
                self.apply(filter, Some(value), fx);
                return Handled::Yes;
            }
            Value::ClearAll => {
                if !filter.is_empty() {
                    self.apply(FindFilter::default(), Some(value), fx);
                }
                return Handled::Yes;
            }
            Value::Genre(id) => {
                filter.browse.genre = id;
                filter.genre_name = self.name_of_genre(id);
            }
            Value::Years(years) => (filter.browse.from, filter.browse.to) = years,
            Value::ApplyRange => (filter.browse.from, filter.browse.to) = self.draft,
            Value::Year(bound, year) => {
                self.draft = with_year(self.draft, bound, year);
                self.show_pane(Pane::Range, Some(Value::ApplyRange), fx);
                return Handled::Yes;
            }
            Value::Rating(score) => filter.browse.min_score = score,
            Value::Floor(source, step) => source.set(&mut filter.browse.floors, step),
            Value::RealFilms => {
                filter.browse.all_films = !filter.browse.all_films;
                self.apply(filter, Some(value), fx);
                return Handled::Yes;
            }
            Value::Language(code) => filter.browse.language = code,
            Value::Length(lo, hi) => (filter.browse.runtime_min, filter.browse.runtime_max) = (lo, hi),
            Value::Theme(id) => {
                match filter.browse.keywords.binary_search(&id) {
                    Ok(at) => {
                        filter.browse.keywords.remove(at);
                        filter.themes.remove(at);
                    }
                    Err(at) => {
                        filter.browse.keywords.insert(at, id);
                        let name = self.theme_label(id);
                        filter.themes.insert(at, Keyword { id, name });
                    }
                }
                self.apply(filter, Some(value), fx);
                return Handled::Yes;
            }
            Value::ClearThemes => {
                filter.browse.keywords.clear();
                filter.themes.clear();
                self.apply(filter, Some(Value::Open(Pane::Find)), fx);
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
                self.rebuild(None, true);
                return Handled::Yes;
            }
            Value::Mood(n) => {
                let Some(mut picked) = FindFilter::of_mood(n, self.arg.scope.tv()) else { return Handled::No };
                picked.hide_watched = filter.hide_watched;
                self.apply(picked, None, fx);
                fx.push(Fx::Nav(NavOp::Dismiss(self.entry)));
                return Handled::Yes;
            }
        }
        // A single choice sets the filter and steps back to the main list, on the row it came from.
        self.apply(filter, None, fx);
        self.show_pane(Pane::Main, Some(Value::Open(pane.root())), fx);
        Handled::Yes
    }

    pub(super) fn theme_editing(&self) -> bool {
        self.pane == Pane::Find
    }

    pub(super) fn commit_theme<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        let query = self.theme_input.text().trim();
        if query.is_empty() {
            self.keyword_search = None;
            self.rebuild(Some(Value::FindTheme), true);
        } else {
            let query = query.to_owned();
            self.keyword_search = Some(ThemeSearch { query, page: 1, waiting: false, failed: false, found: None });
            self.want_keywords(1, fx);
        }
    }

    pub(super) fn want_keywords<H: ContentLike>(&mut self, page: u32, fx: &mut Effects<'_, H>) {
        let Some(search) = &mut self.keyword_search else { return };
        search.page = page;
        search.waiting = true;
        self.keyword_gen = self.keyword_gen.wrapping_add(1);
        let job = RequestsCmd::Keywords { query: search.query.clone(), page, gen: self.keyword_gen, reply: self.tx.clone() };
        fx.push(Fx::App(AppFx::Requests(job)));
        self.rebuild(Some(Value::FindTheme), true);
    }

    pub(super) fn land_keywords(&mut self, gen: u32, page: u32, result: Result<Page<Keyword>, SeerrError>) -> bool {
        let Some(search) = &mut self.keyword_search else { return false };
        if gen != self.keyword_gen || page != search.page || !search.waiting {
            return false;
        }
        search.waiting = false;
        search.failed = result.as_ref().map_or(true, |found| found.page != page);
        search.found = result.ok().filter(|found| found.page == page);
        self.rebuild(Some(Value::FindTheme), true);
        true
    }

    pub(super) fn want_genres<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        if matches!(self.genres, Genres::Asked) {
            return;
        }
        self.genres = Genres::Asked;
        let kind = if self.arg.scope.tv() { Kind::Tv } else { Kind::Movie };
        fx.push(Fx::App(AppFx::Requests(RequestsCmd::Genres { kind, reply: self.tx.clone() })));
    }

    pub(super) fn land_genres(&mut self, result: Result<Vec<Genre>, SeerrError>) {
        self.genres = match result {
            Ok(list) => Genres::Loaded(list),
            Err(_) => Genres::Failed,
        };
        self.rebuild(None, true);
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
