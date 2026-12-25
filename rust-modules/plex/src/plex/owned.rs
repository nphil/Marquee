//! **Titles the library already holds, ahead of Seerr.** Seerr learns that Plex has a title from
//! its own library scan, minutes after the server finished importing it. The server's `timeline`
//! feed (`notify`) says so at once; this table keeps what that said, keyed by TMDB id, so the
//! Requests page and a Discover title's page can show the title as available and open the library's
//! own page for it without waiting for Seerr.
//!
//! The table holds at most [`MAX`] titles, the oldest let go first, and lives for the process; Seerr
//! catching up makes an entry redundant, never wrong. [`generation`] moves whenever an entry is added
//! or changed, so a page reads the table only when something happened.
//!
//! **A film the server has but does not name.** The id normally comes with the record. Of four films
//! added on 2026-12-24, Plex 1.43.6 left two without external ids, cast and genres, and matched a third
//! to nothing because its title stands in square brackets; Seerr skips such a film until the record is
//! whole. The film is then placed by the `{tmdb-603}` tag Plex's naming rules define for a film's
//! folder or file (Radarr writes it), and [`Client::mend`] has the server finish the record: a refresh
//! took 5 s there, and so did a match by number.
use super::client::{Client, QueryBuilder};
use super::models::Metadata;
use super::paging::{paged_path, PageReq};
use super::seerr::{Badge, Kind};
use super::subtitles::ItemRefreshOutcome;
use super::ServerId;
use serde_json::Value;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

/// Titles held. A household imports a few a day; the ceiling only bounds a feed that never stops.
const MAX: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Held {
    kind: Kind,
    tmdb: u32,
    sid: ServerId,
    rk: String,
    /// The whole title is there: a film, which is one file. A show is held in part until Seerr says otherwise.
    whole: bool,
}

static HELD: Mutex<Vec<Held>> = Mutex::new(Vec::new());
static GEN: AtomicU32 = AtomicU32::new(0);

fn held() -> std::sync::MutexGuard<'static, Vec<Held>> {
    HELD.lock().unwrap_or_else(|e| e.into_inner())
}

/// Moves whenever [`note`] or [`forget`] changed the table.
pub fn generation() -> u32 {
    GEN.load(Ordering::Acquire)
}

/// Put `entry` in `table`; `true` when that changed it.
fn insert(table: &mut Vec<Held>, entry: Held) -> bool {
    match table.iter_mut().find(|h| h.kind == entry.kind && h.tmdb == entry.tmdb) {
        // A film stays whole: a later, partial reading never takes that back.
        Some(known) => {
            let next = Held { whole: known.whole || entry.whole, ..entry };
            if *known == next {
                return false;
            }
            *known = next;
        }
        None => {
            if table.len() >= MAX {
                table.remove(0);
            }
            table.push(entry);
        }
    }
    true
}

/// The library holds `rk` on `sid` for this title. `true` when that was news.
pub fn note(kind: Kind, tmdb: u32, sid: ServerId, rk: &str, whole: bool) -> bool {
    let news = insert(&mut held(), Held { kind, tmdb, sid, rk: rk.to_owned(), whole });
    if news {
        GEN.fetch_add(1, Ordering::AcqRel);
    }
    news
}

/// The server dropped item `rk`: a title held under it is no longer held.
pub fn forget(sid: ServerId, rk: &str) {
    let mut table = held();
    let before = table.len();
    table.retain(|h| !(h.sid == sid && h.rk == rk));
    if table.len() != before {
        GEN.fetch_add(1, Ordering::AcqRel);
    }
}

/// Everything: the identity changed (a profile switch), and with it which servers are reachable.
pub fn clear() {
    let mut table = held();
    if !table.is_empty() {
        table.clear();
        GEN.fetch_add(1, Ordering::AcqRel);
    }
}

/// The server and ratingKey the library holds the title under.
pub fn lookup(kind: Kind, tmdb: u32) -> Option<(ServerId, String)> {
    held().iter().find(|h| h.kind == kind && h.tmdb == tmdb).map(|h| (h.sid, h.rk.clone()))
}

/// What a tile or page says about a title the library holds, or `None` when it is not known to.
pub fn badge(kind: Kind, tmdb: u32) -> Option<Badge> {
    held().iter().find(|h| h.kind == kind && h.tmdb == tmdb).map(|h| if h.whole { Badge::Available } else { Badge::PartlyAvailable })
}

/// `have`, the badge Seerr gave a title, raised to what the library is known to hold: a badge that
/// already says as much (or more) stays, and any other (asked for, downloading, none) gives way.
pub fn lift(kind: Kind, tmdb: u32, have: Option<Badge>) -> Option<Badge> {
    match (badge(kind, tmdb), have) {
        (None, _) | (Some(_), Some(Badge::Available)) => have,
        (Some(Badge::PartlyAvailable), Some(Badge::PartlyAvailable)) => have,
        (held, _) => held,
    }
}

/// A library item read back as the title it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub kind: Kind,
    pub tmdb: u32,
    /// The movie's or show's ratingKey: the page the library opens for the title.
    pub rk: String,
    pub whole: bool,
    /// What the server's own record of a film lacks.
    pub gap: Option<Gap>,
}

/// Why a film's record carries no external ids.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gap {
    /// The server knows the film and never stored its details.
    Details,
    /// The server could not tell which film it is.
    Match,
}

/// The TMDB id of a record read with `includeGuids`: the `tmdb://` guid of the current agent, or
/// the id inside a legacy agent's primary guid (`com.plexapp.agents.themoviedb://603?lang=en`).
fn tmdb_of(m: &Metadata) -> Option<u32> {
    let id = m.guids.iter().find_map(|g| g.of("tmdb")?.parse().ok());
    id.or_else(|| {
        let rest = m.guid.strip_prefix("com.plexapp.agents.themoviedb://")?;
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    })
    .filter(|id| *id > 0)
}

/// The id in the last `{tmdb-603}` tag of a path: a file's own tag stands after its folder's.
fn tagged(path: &str) -> Option<u32> {
    let (_, tail) = path.rsplit_once("{tmdb-")?;
    tail.split_once('}')?.0.parse().ok().filter(|id| *id > 0)
}

/// A film without a single external id, placed by the tag in its path.
fn untold(record: &Metadata) -> Option<(u32, Gap)> {
    if !record.guids.is_empty() {
        return None;
    }
    let tmdb = record.media.iter().flat_map(|m| &m.part).find_map(|p| tagged(&p.file))?;
    Some((tmdb, if record.guid.starts_with("plex://") { Gap::Details } else { Gap::Match }))
}

/// What one library record says about the title it belongs to.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// A movie or a show: the title itself.
    Title(Resolved),
    /// An episode or a season: the title is the show with this ratingKey.
    Show(String),
    /// Nothing to learn (another kind of item, or one with no TMDB id).
    Skip,
}

fn key_ok(key: &str) -> bool {
    !key.is_empty() && key.len() <= 12 && key.bytes().all(|b| b.is_ascii_digit())
}

fn step(record: &Metadata, rk: &str) -> Step {
    let title = |kind: Kind, id: Option<(u32, Option<Gap>)>| match id {
        Some((tmdb, gap)) => Step::Title(Resolved { kind, tmdb, rk: rk.to_owned(), whole: kind == Kind::Movie, gap }),
        None => Step::Skip,
    };
    let told = || tmdb_of(record).map(|tmdb| (tmdb, None));
    let show = |key: &String| if key_ok(key) { Step::Show(key.clone()) } else { Step::Skip };
    match record.kind.as_str() {
        "movie" => title(Kind::Movie, told().or_else(|| untold(record).map(|(tmdb, gap)| (tmdb, Some(gap))))),
        "show" => title(Kind::Tv, told()),
        "episode" => show(&record.grandparent_rating_key),
        "season" => show(&record.parent_rating_key),
        _ => Step::Skip,
    }
}

/// Items read in one call, and shows read for their episodes. A season import finishes dozens of
/// episodes of one show: they cost one read each, then one for the show.
const ITEMS_READ: usize = 16;
const SHOWS_READ: usize = 8;

/// The titles the steps lead to: a title is itself, a show named by an episode or season is read
/// once, however many of its episodes there were.
fn gather(client: &Client, steps: impl Iterator<Item = Step>) -> Vec<Resolved> {
    let mut found: Vec<Resolved> = Vec::new();
    let mut shows: Vec<String> = Vec::new();
    for step in steps {
        match step {
            Step::Title(t) if !found.contains(&t) => found.push(t),
            Step::Show(rk) if !shows.contains(&rk) => shows.push(rk),
            Step::Title(_) | Step::Show(_) | Step::Skip => {}
        }
    }
    for rk in shows.into_iter().take(SHOWS_READ) {
        if found.iter().any(|t| t.rk == rk) {
            continue;
        }
        if let Some(record) = client.guid_record(&rk) {
            if let Step::Title(t @ Resolved { kind: Kind::Tv, .. }) = step(&record, &rk) {
                found.push(t);
            }
        }
    }
    found
}

/// The titles the library items `ids` belong to: a movie or show itself, or the show an episode or
/// season is part of. An item the server cannot be read for, or that names no TMDB id, adds none.
pub fn resolve(client: &Client, ids: &[String]) -> Vec<Resolved> {
    let steps = ids
        .iter()
        .filter(|id| key_ok(id))
        .take(ITEMS_READ)
        .map(|id| client.guid_record(id).map_or(Step::Skip, |r| step(&r, id)))
        .collect::<Vec<_>>();
    gather(client, steps.into_iter())
}

/// Items the recently-added read takes.
const RECENT_READ: i64 = 40;

/// The titles of what the server added most recently, for a foreground that missed the feed and a
/// launch that names a title by its TMDB id. A listing that carries no external ids names nothing.
pub fn resolve_recent(client: &Client) -> Vec<Resolved> {
    let path = paged_path("/library/recentlyAdded?includeGuids=1", PageReq::window(0, RECENT_READ));
    let Some(listing) = client.get_json(&path) else { return Vec::new() };
    let steps = listing.metadata.iter().filter(|m| key_ok(&m.rating_key)).map(|m| step(m, &m.rating_key)).collect::<Vec<_>>();
    gather(client, steps.into_iter())
}

impl Client {
    /// `/library/metadata/{rk}` with its external ids.
    pub(super) fn guid_record(&self, rating_key: &str) -> Option<Metadata> {
        let path = QueryBuilder::new(format!("/library/metadata/{rating_key}")).int("includeGuids", 1).build();
        self.get_json(&path)?.metadata.into_iter().next()
    }

    /// Have the server finish `film`'s record: read a known film's details again, or match an unknown
    /// one by its TMDB number. Only a server's owner may. `true` when the server took the order; the
    /// record is whole some seconds later.
    pub fn mend(&self, film: &Resolved) -> bool {
        match film.gap {
            None => false,
            Some(Gap::Details) => matches!(self.refresh_item(&film.rk), ItemRefreshOutcome::Ok),
            Some(Gap::Match) => {
                let item = format!("/library/metadata/{}", film.rk);
                let ask = QueryBuilder::new(format!("{item}/matches")).int("manual", 1).str("title", &format!("tmdb-{}", film.tmdb)).build();
                let Some((_, Some(answer))) = self.get_value_status(&ask) else { return false };
                let Some((guid, name, year)) = only_match(&answer) else { return false };
                let set = QueryBuilder::new(format!("{item}/match")).str("guid", guid).str("name", name).opt_int("year", year).build();
                (200..300).contains(&self.put(&set))
            }
        }
    }
}

/// The one film the server offers for a TMDB number. Several are a search by words, not an answer.
fn only_match(answer: &Value) -> Option<(&str, &str, i64)> {
    let [film] = answer.get("MediaContainer")?.get("SearchResult")?.as_array()?.as_slice() else { return None };
    let guid = film.get("guid")?.as_str().filter(|guid| guid.starts_with("plex://movie/"))?;
    Some((guid, film.get("name")?.as_str()?, film.get("year").and_then(Value::as_i64).unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(json: &str) -> Metadata {
        serde_json::from_str(json).expect("a record")
    }

    #[test]
    fn the_tmdb_id_comes_from_the_guid_list_or_a_legacy_primary_guid() {
        let modern = record(r#"{"type":"movie","guid":"plex://movie/abc","Guid":[{"id":"imdb://tt1"},{"id":"tmdb://603"}]}"#);
        assert_eq!(tmdb_of(&modern), Some(603));
        let legacy = record(r#"{"type":"movie","guid":"com.plexapp.agents.themoviedb://27205?lang=en"}"#);
        assert_eq!(tmdb_of(&legacy), Some(27205));
        let none = record(r#"{"type":"movie","guid":"plex://movie/abc","Guid":[{"id":"imdb://tt1"},{"id":"tmdb://0"}]}"#);
        assert_eq!(tmdb_of(&none), None, "an unmatched item names no title");
    }

    #[test]
    fn an_episode_or_season_points_at_its_show_and_a_film_or_show_is_the_title() {
        let rk = "77";
        let film = record(r#"{"type":"movie","Guid":[{"id":"tmdb://603"}]}"#);
        assert_eq!(step(&film, rk), Step::Title(Resolved { kind: Kind::Movie, tmdb: 603, rk: rk.into(), whole: true, gap: None }));
        let show = record(r#"{"type":"show","Guid":[{"id":"tmdb://1399"}]}"#);
        assert_eq!(step(&show, rk), Step::Title(Resolved { kind: Kind::Tv, tmdb: 1399, rk: rk.into(), whole: false, gap: None }));
        let episode = record(r#"{"type":"episode","grandparentRatingKey":"90","parentRatingKey":"91"}"#);
        assert_eq!(step(&episode, rk), Step::Show("90".into()));
        let season = record(r#"{"type":"season","parentRatingKey":"90"}"#);
        assert_eq!(step(&season, rk), Step::Show("90".into()));
        let odd = record(r#"{"type":"episode","grandparentRatingKey":"../x"}"#);
        assert_eq!(step(&odd, rk), Step::Skip, "a key that is not a number is never put in a path");
        assert_eq!(step(&record(r#"{"type":"movie"}"#), rk), Step::Skip, "an unmatched film names no title");
        assert_eq!(step(&record(r#"{"type":"track"}"#), rk), Step::Skip);
    }

    /// A film's record as the server sent it on 2026-12-24, with the folder's tag added.
    fn film(guid: &str, ids: &str, file: &str) -> Metadata {
        record(&format!(r#"{{"type":"movie","guid":"{guid}","Guid":[{ids}],"Media":[{{"Part":[{{"file":"{file}"}}]}}]}}"#))
    }

    #[test]
    fn a_film_the_server_does_not_name_is_placed_by_its_folder_and_says_what_it_lacks() {
        let placed = |record: &Metadata| match step(record, "77") {
            Step::Title(t) => Some((t.tmdb, t.gap)),
            _ => None,
        };
        let (known, unknown) = ("plex://movie/5d7768446f4521001ea9f17b", "local://23817");
        let pandorum = "/movies/Pandorum (2009) {tmdb-19898}/Pandorum (2009) Bluray-1080p - DON.mkv";
        assert_eq!(placed(&film(known, "", pandorum)), Some((19898, Some(Gap::Details))));
        assert_eq!(placed(&film(unknown, "", "/movies/[REC]² (2009) {tmdb-10664}/[REC]² (2009).mkv")), Some((10664, Some(Gap::Match))));
        assert_eq!(placed(&film(known, r#"{"id":"tmdb://603"}"#, pandorum)), Some((603, None)), "the server's own word comes first");
        assert_eq!(placed(&film(known, r#"{"id":"imdb://tt1188729"}"#, pandorum)), None, "a record with other ids is whole");
        for path in ["/movies/Pandorum (2009)/Pandorum.mkv", "/movies/Pandorum {tmdb-0}/a.mkv", "/movies/Pandorum {tmdb-19898/a.mkv", "/movies/{imdb-tt1188729}/a.mkv"] {
            assert_eq!(placed(&film(known, "", path)), None, "{path}");
        }
        assert_eq!(tagged("/m/Box {tmdb-1}/Film {tmdb-603}.mkv"), Some(603), "the file's own tag is the nearer one");
    }

    #[test]
    fn only_a_single_film_of_plexs_own_answers_for_a_number() {
        let answer = |rows: &str| -> Value { serde_json::from_str(&format!(r#"{{"MediaContainer":{{"SearchResult":[{rows}]}}}}"#)).unwrap() };
        let rec = r#"{"name":"[Rec]²","year":2009,"guid":"plex://movie/5d77683685719b001f3a3e78"}"#;
        assert_eq!(only_match(&answer(rec)), Some(("plex://movie/5d77683685719b001f3a3e78", "[Rec]²", 2009)));
        assert_eq!(only_match(&answer(&format!("{rec},{rec}"))), None);
        assert_eq!(only_match(&answer(r#"{"name":"x","guid":"com.plexapp.agents.none://1"}"#)), None);
        assert_eq!(only_match(&answer("")), None);
    }

    #[test]
    fn a_title_is_news_once_and_a_film_stays_whole() {
        let sid = ServerId::UNSET;
        let (kind, tmdb) = (Kind::Movie, 910_001);
        let before = generation();
        assert!(note(kind, tmdb, sid, "11", false));
        assert!(generation() != before);
        assert_eq!(badge(kind, tmdb), Some(Badge::PartlyAvailable));
        assert!(!note(kind, tmdb, sid, "11", false), "the same fact is not news");
        assert!(note(kind, tmdb, sid, "11", true));
        assert!(!note(kind, tmdb, sid, "11", false), "once whole, always whole");
        assert_eq!(badge(kind, tmdb), Some(Badge::Available));
        assert_eq!(lookup(kind, tmdb), Some((sid, "11".to_owned())));
        assert_eq!(lookup(Kind::Tv, tmdb), None, "a show and a film may share an id");
    }

    #[test]
    fn a_badge_is_raised_to_what_the_library_holds_and_never_lowered() {
        let sid = ServerId::UNSET;
        assert_eq!(lift(Kind::Tv, 910_003, Some(Badge::Requested)), Some(Badge::Requested), "nothing held, nothing raised");
        note(Kind::Tv, 910_003, sid, "33", false);
        assert_eq!(lift(Kind::Tv, 910_003, Some(Badge::Downloading)), Some(Badge::PartlyAvailable));
        assert_eq!(lift(Kind::Tv, 910_003, None), Some(Badge::PartlyAvailable));
        assert_eq!(lift(Kind::Tv, 910_003, Some(Badge::Available)), Some(Badge::Available), "Seerr already says all of it");
        note(Kind::Movie, 910_004, sid, "34", true);
        assert_eq!(lift(Kind::Movie, 910_004, Some(Badge::PartlyAvailable)), Some(Badge::Available));
    }

    #[test]
    fn a_dropped_item_is_forgotten_by_its_server_and_key() {
        let sid = ServerId::UNSET;
        note(Kind::Tv, 910_002, sid, "22", false);
        forget(sid, "23");
        assert!(lookup(Kind::Tv, 910_002).is_some());
        forget(sid, "22");
        assert_eq!(lookup(Kind::Tv, 910_002), None);
    }

    #[test]
    fn the_table_is_bounded_and_lets_the_oldest_go() {
        let mut table = Vec::new();
        for id in 0..(MAX as u32 + 5) {
            insert(&mut table, Held { kind: Kind::Movie, tmdb: id + 1, sid: ServerId::UNSET, rk: "1".into(), whole: true });
        }
        assert_eq!(table.len(), MAX);
        assert!(table.iter().all(|h| h.tmdb > 5), "the first five were let go");
    }
}
