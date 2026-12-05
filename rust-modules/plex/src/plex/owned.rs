//! **Titles the library already holds, ahead of Seerr.** Seerr learns that Plex has a title from
//! its own library scan, minutes after the server finished importing it. The server's `timeline`
//! feed (`notify`) says so at once; this table keeps what that said, keyed by TMDB id, so the
//! Requests page and a Discover title's page can show the title as available and open the library's
//! own page for it without waiting for Seerr.
//!
//! The table holds at most [`MAX`] titles, the oldest let go first, and lives for the process; Seerr
//! catching up makes an entry redundant, never wrong. [`generation`] moves whenever an entry is added
//! or changed, so a page reads the table only when something happened.
use super::client::{Client, QueryBuilder};
use super::models::Metadata;
use super::seerr::{Badge, Kind};
use super::ServerId;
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
    let title = |kind: Kind| match tmdb_of(record) {
        Some(tmdb) => Step::Title(Resolved { kind, tmdb, rk: rk.to_owned(), whole: kind == Kind::Movie }),
        None => Step::Skip,
    };
    let show = |key: &String| if key_ok(key) { Step::Show(key.clone()) } else { Step::Skip };
    match record.kind.as_str() {
        "movie" => title(Kind::Movie),
        "show" => title(Kind::Tv),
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
    let path = QueryBuilder::new("/library/recentlyAdded".to_string())
        .int("includeGuids", 1)
        .int("X-Plex-Container-Start", 0)
        .int("X-Plex-Container-Size", RECENT_READ)
        .build();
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
        assert_eq!(step(&film, rk), Step::Title(Resolved { kind: Kind::Movie, tmdb: 603, rk: rk.into(), whole: true }));
        let show = record(r#"{"type":"show","Guid":[{"id":"tmdb://1399"}]}"#);
        assert_eq!(step(&show, rk), Step::Title(Resolved { kind: Kind::Tv, tmdb: 1399, rk: rk.into(), whole: false }));
        let episode = record(r#"{"type":"episode","grandparentRatingKey":"90","parentRatingKey":"91"}"#);
        assert_eq!(step(&episode, rk), Step::Show("90".into()));
        let season = record(r#"{"type":"season","parentRatingKey":"90"}"#);
        assert_eq!(step(&season, rk), Step::Show("90".into()));
        let odd = record(r#"{"type":"episode","grandparentRatingKey":"../x"}"#);
        assert_eq!(step(&odd, rk), Step::Skip, "a key that is not a number is never put in a path");
        assert_eq!(step(&record(r#"{"type":"movie"}"#), rk), Step::Skip, "an unmatched film names no title");
        assert_eq!(step(&record(r#"{"type":"track"}"#), rk), Step::Skip);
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
