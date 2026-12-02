//! **The scores MDBList gave, kept on disk**, so that a handful of calls a day is enough
//! (Settings > Integrations > MDBList).
//!
//! One entry per title (by kind and TMDB id): its scores and when they were read. An entry is served
//! for [`SCORES_TTL_SECS`] (a week: critics' and audiences' scores move slowly), or for
//! [`NONE_TTL_SECS`] (a day) when MDBList had nothing for the title, since a new release gains scores
//! within days. The file also keeps the day's call count, so that a restart does not forget it
//! ([`Budget`]).
//!
//! Bounded, like everything written on the television: at most [`ENTRIES_MAX`] titles, the oldest
//! read going first; written owner-only and atomically; erased with the key (switched off, forgotten,
//! signed out); and expired while idle, so a copy nobody uses does not outlive its welcome. What is
//! kept is MDBList's own scores and no TMDB data, so TMDB's retention limit does not apply.

use super::mdblist::{Budget, Ratings};
use super::seerr::Kind;
use super::seerr_cache::{temp_path, write_private};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

/// The file's layout; a file of another one is deleted unread.
pub const FORMAT: u32 = 1;
/// How long a title's scores are served before MDBList is asked again.
pub const SCORES_TTL_SECS: u64 = 7 * 24 * 3600;
/// How long "MDBList has no score for this title" is served.
pub const NONE_TTL_SECS: u64 = 24 * 3600;
/// Titles kept. A scan of Discover's whole most-voted listing is 10,000 titles, and the next filter's
/// scan mostly meets the same ones, so two scans' worth is room enough (about 1.5 MB).
pub const ENTRIES_MAX: usize = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    /// When it was read, Unix seconds.
    at: u64,
    #[serde(flatten)]
    ratings: Ratings,
}

impl Entry {
    fn good(&self, now: u64) -> bool {
        let ttl = if self.ratings.is_empty() { NONE_TTL_SECS } else { SCORES_TTL_SECS };
        // An entry from the future is a skewed clock's: not served.
        self.at <= now && now - self.at < ttl
    }
}

/// What the cache holds, and the day's call count that is kept beside it.
#[derive(Serialize, Deserialize)]
pub struct Book {
    format: u32,
    day: u64,
    calls: u32,
    movies: BTreeMap<u32, Entry>,
    shows: BTreeMap<u32, Entry>,
    /// The file was read (or there was none): a title not found is not found.
    #[serde(skip)]
    loaded: bool,
    /// Something changed since the file was written.
    #[serde(skip)]
    dirty: bool,
}

impl Book {
    pub const fn new() -> Self {
        Self { format: FORMAT, day: 0, calls: 0, movies: BTreeMap::new(), shows: BTreeMap::new(), loaded: false, dirty: false }
    }

    fn entries(&self, kind: Kind) -> &BTreeMap<u32, Entry> {
        match kind {
            Kind::Movie => &self.movies,
            Kind::Tv => &self.shows,
        }
    }

    fn entries_mut(&mut self, kind: Kind) -> &mut BTreeMap<u32, Entry> {
        match kind {
            Kind::Movie => &mut self.movies,
            Kind::Tv => &mut self.shows,
        }
    }

    /// The scores held for a title at `now`: `Some` of nothing for a title MDBList had no score for,
    /// `None` for one never read or read too long ago.
    pub fn get(&self, kind: Kind, tmdb: u32, now: u64) -> Option<Ratings> {
        self.entries(kind).get(&tmdb).filter(|e| e.good(now)).map(|e| e.ratings)
    }

    pub fn record(&mut self, kind: Kind, tmdb: u32, ratings: Ratings, now: u64) {
        self.entries_mut(kind).insert(tmdb, Entry { at: now, ratings });
        self.dirty = true;
    }

    /// The ids among `ids` this book cannot answer at `now`, once each, in the order met.
    pub fn missing(&self, kind: Kind, ids: impl IntoIterator<Item = u32>, now: u64) -> Vec<u32> {
        let mut seen = std::collections::HashSet::new();
        ids.into_iter().filter(|id| self.get(kind, *id, now).is_none() && seen.insert(*id)).collect()
    }

    pub fn len(&self) -> usize {
        self.movies.len() + self.shows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Drop what is no longer good at `now`.
    fn expire(&mut self, now: u64) {
        let before = self.len();
        self.movies.retain(|_, e| e.good(now));
        self.shows.retain(|_, e| e.good(now));
        self.dirty |= self.len() != before;
    }

    /// Keep at most [`ENTRIES_MAX`] titles, the most recently read.
    fn trim(&mut self) {
        let excess = self.len().saturating_sub(ENTRIES_MAX);
        if excess == 0 {
            return;
        }
        let mut ages: Vec<u64> = self.movies.values().chain(self.shows.values()).map(|e| e.at).collect();
        // The oldest `excess` reads go: everything older than the cut, and as many at the cut as are left over.
        let (_, cut, _) = ages.select_nth_unstable(excess - 1);
        let cut = *cut;
        let mut at_cut = excess - self.movies.values().chain(self.shows.values()).filter(|e| e.at < cut).count();
        for map in [&mut self.movies, &mut self.shows] {
            map.retain(|_, e| {
                if e.at < cut {
                    false
                } else if e.at == cut && at_cut > 0 {
                    at_cut -= 1;
                    false
                } else {
                    true
                }
            });
        }
        self.dirty = true;
    }
}

impl Default for Book {
    fn default() -> Self {
        Self::new()
    }
}

// ---- the file ----------------------------------------------------------------------------------------

/// A pass reading the file must not take the place of one writing it.
static FILE_IO: Mutex<()> = Mutex::new(());

fn io() -> MutexGuard<'static, ()> {
    FILE_IO.lock().unwrap_or_else(|e| e.into_inner())
}

fn read_saved(path: &std::path::Path, now: u64) -> Option<Book> {
    let bytes = std::fs::read(path).ok()?;
    let book = serde_json::from_slice::<Book>(&bytes).ok().filter(|book| book.format == FORMAT);
    if book.is_none() {
        let _ = std::fs::remove_file(path);
    }
    let mut book = book?;
    book.expire(now);
    book.dirty = false;
    Some(book)
}

/// The book of the first of `paths` that holds one, without what has expired; an empty book when
/// none does. A file that is not a book of this build is deleted rather than read.
pub fn load(paths: &[PathBuf], now: u64) -> Book {
    let _io = io();
    let mut book = paths.iter().find_map(|path| read_saved(path, now)).unwrap_or_default();
    book.loaded = true;
    book
}

/// Write the book to the first of `paths` that takes it. `counted` is the day and the calls counted on
/// it, kept beside the scores. Owner-only: it says which titles the viewer looked at.
pub fn save(paths: &[PathBuf], book: &mut Book, counted: (u64, u32)) -> bool {
    book.trim();
    book.format = FORMAT;
    (book.day, book.calls) = counted;
    let Ok(json) = serde_json::to_vec(&*book) else { return false };
    let _io = io();
    let wrote = paths.iter().any(|path| write_private(path, &json).is_ok());
    book.dirty &= !wrote;
    wrote
}

/// Remove every file of `paths`.
pub fn purge(paths: &[PathBuf]) {
    let _io = io();
    for path in paths {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(temp_path(path));
    }
}

// ---- the process's one cache -------------------------------------------------------------------------

/// The book and the budget of calls of the running app: read from disk when first needed, written when
/// something changed, erased with the key.
pub struct Cache {
    book: Mutex<Book>,
    budget: Budget,
}

impl Cache {
    pub const fn new() -> Self {
        Self { book: Mutex::new(Book::new()), budget: Budget::new() }
    }

    pub fn budget(&self) -> &Budget {
        &self.budget
    }

    /// The book, read from `paths` first if it has not been. Holding the guard blocks every other
    /// reader of the cache: a call to MDBList is never made under it.
    pub fn book(&self, paths: &[PathBuf], now: u64) -> MutexGuard<'_, Book> {
        let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
        if !book.loaded {
            *book = load(paths, now);
            self.budget.restore(now, book.day, book.calls);
        }
        book
    }

    /// The book as it is, for the scan to add what it reads to (the file is read before it starts).
    pub fn shared(&self) -> &Mutex<Book> {
        &self.book
    }

    /// Write the book when it changed since it was written, or the day's count did.
    pub fn flush(&self, paths: &[PathBuf], now: u64) {
        let counted = self.budget.counted(now);
        let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
        if book.loaded && (book.dirty || (book.day, book.calls) != counted) {
            save(paths, &mut book, counted);
        }
    }

    /// Forget every score and the day's count, in memory and on disk (the key changed, MDBList was
    /// switched off or forgotten, or the viewer signed out).
    pub fn clear(&self, paths: &[PathBuf]) {
        let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
        *book = Book::new();
        book.loaded = true;
        self.budget.reset();
        purge(paths);
    }

    /// Drop what has expired, in memory and in the file; the file goes when nothing is left to keep.
    pub fn expire(&self, paths: &[PathBuf], now: u64) {
        let mut book = self.book.lock().unwrap_or_else(|e| e.into_inner());
        if book.loaded {
            book.expire(now);
        } else {
            let mut held = load(paths, now);
            held.dirty = true;
            *book = held;
            self.budget.restore(now, book.day, book.calls);
        }
        if book.is_empty() && self.budget.counted(now).1 == 0 {
            purge(paths);
            book.dirty = false;
        } else if book.dirty {
            let counted = self.budget.counted(now);
            save(paths, &mut book, counted);
        }
    }
}

impl Default for Cache {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plex::mdblist::{Budget, MdbError};

    const NOW: u64 = 1_700_000_000 - 1_700_000_000 % 86_400;

    fn paths(name: &str) -> (PathBuf, Vec<PathBuf>) {
        let dir = std::env::temp_dir().join(format!("plx-mdblist-cache-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("mdblist.json");
        (dir, vec![file])
    }

    fn imdb(tenths: u16) -> Ratings {
        Ratings { imdb: Some(tenths), ..Ratings::default() }
    }

    #[test]
    fn scores_are_served_for_a_week_and_nothing_for_a_day_and_movies_and_shows_do_not_mix() {
        let mut book = Book::new();
        book.record(Kind::Movie, 603, imdb(87), NOW);
        book.record(Kind::Movie, 7, Ratings::default(), NOW);
        assert_eq!(book.get(Kind::Movie, 603, NOW + SCORES_TTL_SECS - 1), Some(imdb(87)));
        assert_eq!(book.get(Kind::Movie, 603, NOW + SCORES_TTL_SECS), None, "a week is the end");
        assert_eq!(book.get(Kind::Movie, 7, NOW + NONE_TTL_SECS - 1), Some(Ratings::default()), "known to have none");
        assert_eq!(book.get(Kind::Movie, 7, NOW + NONE_TTL_SECS), None, "asked again after a day");
        assert_eq!(book.get(Kind::Tv, 603, NOW), None, "a show's id is not the film's");
        assert_eq!(book.get(Kind::Movie, 603, NOW - 1), None, "a clock that went back serves nothing");
        assert_eq!(book.missing(Kind::Movie, [603, 5, 5, 7, 9], NOW), Vec::<u32>::new().into_iter().chain([5, 9]).collect::<Vec<_>>());
    }

    #[test]
    fn the_file_round_trips_drops_the_expired_and_keeps_the_days_count() {
        let (dir, paths) = paths("round");
        let mut book = Book::new();
        book.record(Kind::Movie, 1, Ratings { imdb: Some(70), tomatoes: Some(88), audience: Some(90), metacritic: Some(61), letterboxd: Some(76) }, NOW);
        book.record(Kind::Tv, 2, imdb(81), NOW - SCORES_TTL_SECS - 5);
        assert!(save(&paths, &mut book, (NOW / 86_400, 17)));
        assert!(!book.dirty, "what was written is no longer pending");
        let back = load(&paths, NOW);
        assert_eq!(back.get(Kind::Movie, 1, NOW).map(|r| (r.imdb, r.tomatoes, r.audience, r.metacritic, r.letterboxd)), Some((Some(70), Some(88), Some(90), Some(61), Some(76))));
        assert_eq!(back.get(Kind::Tv, 2, NOW), None, "past its week when read back");
        assert_eq!((back.day, back.calls), (NOW / 86_400, 17));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_of_another_layout_or_not_json_is_deleted_and_reads_as_empty() {
        let (dir, paths) = paths("layout");
        std::fs::write(&paths[0], r#"{"format":99,"day":0,"calls":0,"movies":{},"shows":{}}"#).unwrap();
        assert!(load(&paths, NOW).is_empty());
        assert!(!paths[0].exists());
        std::fs::write(&paths[0], "nonsense").unwrap();
        assert!(load(&paths, NOW).is_empty());
        assert!(!paths[0].exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_file_is_written_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, paths) = paths("mode");
        assert!(save(&paths, &mut Book::new(), (0, 0)));
        assert_eq!(std::fs::metadata(&paths[0]).unwrap().permissions().mode() & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn too_many_titles_drop_the_oldest_first_and_keep_exactly_the_limit() {
        let mut book = Book::new();
        for i in 0..ENTRIES_MAX as u32 + 7 {
            // Seven pairs of equal age at the cut, then newer ones.
            let kind = if i % 2 == 0 { Kind::Movie } else { Kind::Tv };
            book.record(kind, i, imdb(50), NOW + u64::from(i / 2));
        }
        book.trim();
        assert_eq!(book.len(), ENTRIES_MAX);
        let oldest_kept = book.movies.values().chain(book.shows.values()).map(|e| e.at).min().unwrap();
        assert!(oldest_kept >= NOW + 3, "the seven oldest reads went: {oldest_kept}");
        assert!(book.get(Kind::Movie, ENTRIES_MAX as u32 + 4, NOW + ENTRIES_MAX as u64).is_some(), "the newest stays");
    }

    #[test]
    fn expiring_drops_old_scores_from_the_file_and_deletes_it_when_nothing_is_left() {
        let (dir, paths) = paths("expire");
        let cache = Cache::new();
        {
            let mut book = cache.book(&paths, NOW);
            book.record(Kind::Movie, 1, imdb(70), NOW);
            book.record(Kind::Movie, 2, imdb(80), NOW + SCORES_TTL_SECS / 2);
        }
        cache.flush(&paths, NOW);
        assert!(paths[0].exists());
        // A fresh process: only the file knows the two.
        let later = Cache::new();
        later.expire(&paths, NOW + SCORES_TTL_SECS + 1);
        assert_eq!(load(&paths, NOW + SCORES_TTL_SECS + 1).len(), 1, "the first aged out, the second stays");
        later.expire(&paths, NOW + 3 * SCORES_TTL_SECS);
        assert!(!paths[0].exists(), "nothing left to keep");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn clearing_forgets_scores_and_the_days_count_and_erases_the_file() {
        let (dir, paths) = paths("clear");
        let cache = Cache::new();
        {
            let mut book = cache.book(&paths, NOW);
            book.record(Kind::Movie, 1, imdb(70), NOW);
        }
        assert_eq!(cache.budget().admit(NOW), Ok(()));
        cache.flush(&paths, NOW);
        assert!(paths[0].exists());
        cache.clear(&paths);
        assert!(!paths[0].exists());
        assert!(cache.book(&paths, NOW).is_empty());
        assert_eq!(cache.budget().counted(NOW).1, 0);
        // The budget survives a restart through the file, and a key change forgets it with the scores.
        let again = Cache::new();
        again.budget().admit(NOW).unwrap();
        again.book(&paths, NOW).record(Kind::Movie, 9, imdb(60), NOW);
        again.flush(&paths, NOW);
        let restarted = Cache::new();
        drop(restarted.book(&paths, NOW));
        assert_eq!(restarted.budget().counted(NOW).1, 1);
        assert_eq!(restarted.budget().admit(NOW + 1), Ok(()));
        let spent = Budget::new();
        spent.refused(NOW, MdbError::DailyLimit);
        spent.reset();
        assert_eq!(spent.admit(NOW), Ok(()));
        let _ = std::fs::remove_dir_all(dir);
    }
}
