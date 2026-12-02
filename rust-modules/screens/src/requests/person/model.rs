//! The person page's words and shelves, built from the driver's answer with no frame in sight so the
//! page's tests can read them.
use super::super::about::{AboutFlow, Fact};
use crate::registry::PersonPage;
use plx_machine::machine::Measure;
use plx_platform::i18n::msg;
use plx_plex::plex::seerr::{tmdb_image, Bio, Job, Kind, MediaState, Title};
use plx_plex::plex::ServerId;
use plx_ui::cards::TileLabel;

/// A shelf holds the most-known titles of its kind and no more: the page is for browsing, not a
/// complete credits roll.
const SHELF_MAX: usize = 40;
/// The names a fact line carries.
const ALIASES: usize = 3;
const BEST_KNOWN: usize = 3;
/// What the facts column has room for in one line, in characters.
const BEST_KNOWN_CHARS: usize = 36;
/// A page of the biography is at most this many lines tall.
const BIO_LINES: usize = 6;

/// Where a card leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Open {
    /// The title is in Plex: its library page.
    Library(ServerId, String),
    /// The title is not: its Discover page, where it can be requested.
    Title(Kind, u32),
}

pub(super) struct Card {
    pub elem: u32,
    /// The poster's whole address on TMDB.
    pub key: String,
    pub label: TileLabel,
    /// The request state Seerr holds, for a title that is not in Plex.
    pub badge: Option<&'static str>,
    pub open: Open,
}

/// The three shelves, in the order they are shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shelf {
    Library,
    Films,
    Shows,
}

impl Shelf {
    pub(super) const ALL: [Self; 3] = [Self::Library, Self::Films, Self::Shows];
    /// Elements of a shelf's cards are numbered from here, apart far enough that no shelf runs into the next.
    pub(super) const fn base(self) -> u32 {
        (self as u32 + 1) << 24
    }
}

pub(super) struct Ready {
    pub bio: Bio,
    pub art: Option<ServerId>,
    /// Born, died and what they are known for: the hero's rows.
    pub key_facts: Vec<Fact>,
    /// What the biography's neighbour column says.
    pub facts: Vec<Fact>,
    pub about_flow: AboutFlow,
    pub library: Vec<Card>,
    pub films: Vec<Card>,
    pub shows: Vec<Card>,
}

/// A department as TMDB words it (English only), in the viewer's language where there is a word for it.
fn department(raw: &str) -> String {
    match raw {
        "Acting" => msg::requests_person_acting(),
        "Directing" => msg::requests_person_directing(),
        "Writing" => msg::requests_person_writing(),
        "Production" => msg::requests_person_production(),
        other => other,
    }
    .to_string()
}

fn job_word(job: &Job) -> &str {
    match job {
        Job::Played(part) => part,
        Job::Director => msg::requests_director(),
        Job::Writer => msg::requests_writer(),
        Job::Creator => msg::requests_creator(),
    }
}

/// "Neo · 1999": the part or job, then the year.
fn caption(title: &Title, jobs: &[Job]) -> String {
    let jobs: Vec<&str> = jobs.iter().take(2).map(job_word).collect();
    [jobs.join(", "), title.year.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

fn counts(films: usize, shows: usize) -> String {
    let films = (films > 0).then(|| msg::browse_person_films(films as i64));
    let shows = (shows > 0).then(|| msg::browse_person_shows(shows as i64));
    films.into_iter().chain(shows).collect::<Vec<_>>().join(" · ")
}

fn key_facts(bio: &Bio) -> Vec<Fact> {
    let mut rows = Vec::new();
    let date = |iso: &str| plx_ui::fmt::pretty_date_medium(iso, 0);
    let born = [date(&bio.born), bio.birthplace.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
    if !born.is_empty() {
        rows.push(Fact { label: msg::requests_person_born(), value: born });
    }
    let died = date(&bio.died);
    if !died.is_empty() {
        let value = bio.age_at_death().map_or_else(|| died.clone(), |age| msg::requests_person_aged(&died, &age.to_string()));
        rows.push(Fact { label: msg::requests_person_died(), value });
    }
    if !bio.known_for.is_empty() {
        rows.push(Fact { label: msg::requests_person_known_for(), value: department(&bio.known_for) });
    }
    rows
}

impl Ready {
    pub(super) fn new(page: PersonPage, measure: &dyn Measure) -> Self {
        let PersonPage { bio, credits, art } = page;
        let (mut library, mut films, mut shows) = (Vec::new(), Vec::new(), Vec::new());
        let (mut held_films, mut held_shows) = (0, 0);
        for credit in &credits {
            let title = &credit.credit.title;
            let (which, open) = match (&credit.plex, title.kind) {
                (Some((sid, rk)), _) => (Shelf::Library, Open::Library(*sid, rk.clone())),
                (None, Kind::Movie) => (Shelf::Films, Open::Title(Kind::Movie, title.tmdb)),
                (None, Kind::Tv) => (Shelf::Shows, Open::Title(Kind::Tv, title.tmdb)),
            };
            if which == Shelf::Library {
                match title.kind {
                    Kind::Movie => held_films += 1,
                    Kind::Tv => held_shows += 1,
                }
            }
            let shelf = match which {
                Shelf::Library => &mut library,
                Shelf::Films => &mut films,
                Shelf::Shows => &mut shows,
            };
            if shelf.len() == SHELF_MAX {
                continue;
            }
            shelf.push(Card {
                elem: which.base() + shelf.len() as u32,
                key: tmdb_image(&title.poster, "w342"),
                label: TileLabel::titled(&title.name, &caption(title, &credit.credit.jobs)),
                badge: if which == Shelf::Library { None } else { badge(title.state) },
                open,
            });
        }
        let total_films = credits.iter().filter(|c| c.credit.title.kind == Kind::Movie).count();
        let mut facts = Vec::new();
        let mut add = |label: &'static str, value: String| {
            if !value.is_empty() {
                facts.push(Fact { label, value });
            }
        };
        add(msg::requests_person_also_known(), bio.also_known_as.iter().take(ALIASES).cloned().collect::<Vec<_>>().join(", "));
        add(msg::requests_person_best_known(), best_known(&credits));
        add(msg::requests_person_credits(), counts(total_films, credits.len() - total_films));
        add(msg::requests_person_library(), counts(held_films, held_shows));
        let about_flow = AboutFlow::new(&bio.biography, BIO_LINES, measure);
        Self { key_facts: key_facts(&bio), facts, about_flow, bio, art, library, films, shows }
    }

    pub(super) fn cards(&self, shelf: Shelf) -> &[Card] {
        match shelf {
            Shelf::Library => &self.library,
            Shelf::Films => &self.films,
            Shelf::Shows => &self.shows,
        }
    }

    pub(super) fn card(&self, elem: u32) -> Option<&Card> {
        Shelf::ALL.into_iter().find_map(|s| self.cards(s).iter().find(|c| c.elem == elem))
    }

    pub(super) fn biography(&self) -> Option<&str> {
        Some(self.bio.biography.as_str()).filter(|b| !b.is_empty())
    }

    pub(super) fn about(&self) -> bool {
        !self.facts.is_empty() || self.biography().is_some()
    }
}

fn badge(state: MediaState) -> Option<&'static str> {
    state.badge().map(plx_appkit::progress_words::badge_word)
}

/// The most-voted titles' names that fit one line of the facts column, best first.
fn best_known(credits: &[crate::registry::PersonCredit]) -> String {
    let mut line = String::new();
    for credit in credits.iter().filter(|c| c.credit.title.votes > 0).take(BEST_KNOWN) {
        let name = &credit.credit.title.name;
        let joined = if line.is_empty() { name.clone() } else { format!("{line}, {name}") };
        if joined.chars().count() > BEST_KNOWN_CHARS {
            break;
        }
        line = joined;
    }
    line
}
