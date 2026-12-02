//! **A whole Discover listing, scored by MDBList**, so that it can be filtered and ordered by those
//! scores (Refine's IMDb, Rotten Tomatoes and Metacritic floors, the IMDb and Rotten Tomatoes orders).
//!
//! Seerr (TMDB) filters and orders by TMDB's own score and votes only. MDBList knows the other
//! sources' scores but not themes, runtime or language, so **Seerr stays the source of the listing and
//! MDBList only scores it**: [`scan`] reads every page of what Seerr lists for the filter, asks MDBList
//! for the scores of those titles (what [`Book`] holds first, then batches of [`BATCH`]), and
//! [`Scan::page`] filters by the floors and orders by the score, in memory, exactly.
//!
//! Every page is read because a window of the first few hundred titles would be a hard cap on what the
//! viewer can reach. The only limit is TMDB's own (page 500, ten thousand titles), which Seerr reports
//! and [`Scan::capped`] carries on; for a rating order the listing is read most-voted first
//! ([`Sort::read_order`]), so what that limit leaves out is what the fewest have rated.
//!
//! The scan is held and served one page at a time (twenty titles, like Seerr's own), so a screen that
//! reads Seerr page by page needs no change and no reply is ever ten thousand titles long.

use super::mdblist::{self, Floors, MdbError, Mdblist, Ratings, BATCH};
use super::mdblist_cache::Book;
use super::seerr::{self, Browse, BrowsePage, Kind, Page, Seerr, SeerrError, Sort, Title};
use plx_base::task;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};

/// Titles on a page served: TMDB's page size, which is what Seerr hands over.
pub const PAGE_LEN: usize = 20;
/// Seerr pages read at once: a handful, so a listing of five hundred pages is read in tens of seconds
/// without flooding a server a family shares.
const PAGES_AT_ONCE: u32 = 8;
/// MDBList batches asked at once.
const BATCHES_AT_ONCE: usize = 2;

/// A title of the listing with the scores MDBList holds for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scored {
    pub title: Title,
    pub ratings: Ratings,
}

/// Why a scan stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanError {
    /// Seerr failed to give a page, twice.
    Seerr(SeerrError),
    /// MDBList could not give scores: the key, the day's allowance, the service.
    Mdblist(MdbError),
    /// The viewer asked for something else meanwhile: nothing is wanted of this scan any more.
    Superseded,
}

/// The listing Seerr gave for one filter, with each title's scores.
pub struct Scan {
    titles: Vec<Scored>,
    capped: bool,
    born: u64,
}

fn lock(book: &Mutex<Book>) -> MutexGuard<'_, Book> {
    book.lock().unwrap_or_else(|e| e.into_inner())
}

/// One page, asked again once when it failed in a way that may pass.
fn read_page<S: seerr::Transport>(seerr: &Seerr<'_, S>, filter: &Browse, order: Sort, page: u32) -> Result<BrowsePage, SeerrError> {
    match seerr.browse(filter, order, page) {
        Err(SeerrError::Unreachable | SeerrError::TimedOut | SeerrError::RateLimited | SeerrError::Refused) => seerr.browse(filter, order, page),
        other => other,
    }
}

/// Read every page of `filter`'s listing in `order` from Seerr and score its titles with MDBList.
///
/// `book` is the scores already known (and takes the ones read here, so that a scan that fails
/// halfway leaves its work behind); `now` is the Unix time; `live` says whether anyone still wants the
/// answer, and is asked between waves of requests.
pub fn scan<S, M>(
    seerr: &Seerr<'_, S>,
    mdb: &Mdblist<'_, M>,
    book: &Mutex<Book>,
    filter: &Browse,
    order: Sort,
    now: &(dyn Fn() -> u64 + Sync),
    live: &(dyn Fn() -> bool + Sync),
) -> Result<Scan, ScanError>
where
    S: seerr::Transport + Sync,
    M: mdblist::Transport + Sync,
{
    let first = read_page(seerr, filter, order, 1).map_err(ScanError::Seerr)?;
    let (pages, capped) = (first.titles.pages, first.capped);
    let mut titles = first.titles.items;
    let mut next = 2;
    while next <= pages {
        if !live() {
            return Err(ScanError::Superseded);
        }
        let upto = (next + PAGES_AT_ONCE - 1).min(pages);
        let wave: Vec<Result<BrowsePage, SeerrError>> = std::thread::scope(|scope| {
            let reads: Vec<_> = (next..=upto)
                .map(|page| {
                    let sibling = seerr.sibling();
                    task::beside(scope, "mdblist-scan-page", move || read_page(&sibling, filter, order, page))
                })
                .collect();
            reads.into_iter().map(task::Beside::finish).collect()
        });
        for page in wave {
            titles.extend(page.map_err(ScanError::Seerr)?.titles.items);
        }
        next = upto + 1;
    }
    // A title can move between pages while the pages are read: it is listed once, where it was met first.
    let mut seen = HashSet::new();
    titles.retain(|title| seen.insert((title.kind, title.tmdb)));

    let movies: Vec<u32> = titles.iter().filter(|t| t.kind == Kind::Movie).map(|t| t.tmdb).collect();
    rate(mdb, book, &movies, now, live)?;

    let at = now();
    let held = lock(book);
    let titles = titles
        .into_iter()
        .map(|title| {
            let ratings = held.get(title.kind, title.tmdb, at).unwrap_or_default();
            Scored { title, ratings }
        })
        .collect();
    Ok(Scan { titles, capped, born: at })
}

/// Ask MDBList for the scores of the `ids` that `book` does not hold, and keep the answers in it.
fn rate<M: mdblist::Transport + Sync>(
    mdb: &Mdblist<'_, M>,
    book: &Mutex<Book>,
    ids: &[u32],
    now: &(dyn Fn() -> u64 + Sync),
    live: &(dyn Fn() -> bool + Sync),
) -> Result<(), ScanError> {
    let missing = lock(book).missing(Kind::Movie, ids.iter().copied(), now());
    for wave in missing.chunks(BATCH * BATCHES_AT_ONCE) {
        if !live() {
            return Err(ScanError::Superseded);
        }
        let answers: Vec<(&[u32], Result<Vec<(u32, Ratings)>, MdbError>)> = std::thread::scope(|scope| {
            let asked: Vec<_> = wave
                .chunks(BATCH)
                .map(|chunk| (chunk, task::beside(scope, "mdblist-ratings", move || mdb.ratings(Kind::Movie, chunk))))
                .collect();
            asked.into_iter().map(|(chunk, answer)| (chunk, answer.finish())).collect()
        });
        let at = now();
        let mut held = lock(book);
        let mut failed = None;
        for (chunk, answer) in answers {
            match answer {
                // A title MDBList does not name is known to have no score, and is not asked again for a day.
                Ok(found) => {
                    let mut found: HashMap<u32, Ratings> = found.into_iter().collect();
                    for id in chunk {
                        held.record(Kind::Movie, *id, found.remove(id).unwrap_or_default(), at);
                    }
                }
                Err(e) => {
                    failed.get_or_insert(e);
                }
            }
        }
        if let Some(e) = failed {
            return Err(ScanError::Mdblist(e));
        }
    }
    Ok(())
}

/// The better score first; a title without the score after every title with it; then the title more
/// people voted on, then the lower id, so that one listing is always in one order.
fn by_score(a: &Scored, b: &Scored, score: impl Fn(&Scored) -> Option<u32>) -> Ordering {
    score(b).cmp(&score(a)).then(b.title.votes.cmp(&a.title.votes)).then(a.title.tmdb.cmp(&b.title.tmdb))
}

impl Scan {
    /// The Unix time the scan finished.
    pub fn born(&self) -> u64 {
        self.born
    }

    /// TMDB's page limit cut the listing: there are more titles than were read.
    pub fn capped(&self) -> bool {
        self.capped
    }

    /// How many titles were read.
    pub fn len(&self) -> usize {
        self.titles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.titles.is_empty()
    }

    /// Page `page` (from 1) of the titles that clear `floors`, ordered by `sort`: the order the scan
    /// was read in for Seerr's own orders, the score for a rating order. `total` is the exact number
    /// of titles that clear the floors among those read.
    pub fn page(&self, floors: &Floors, sort: Sort, page: u32) -> BrowsePage {
        let mut kept: Vec<&Scored> = self.titles.iter().filter(|s| floors.clears(&s.ratings)).collect();
        match sort {
            Sort::Imdb => kept.sort_by(|a, b| by_score(a, b, |s| s.ratings.imdb.map(u32::from))),
            Sort::Tomatoes => kept.sort_by(|a, b| by_score(a, b, |s| s.ratings.tomatoes.map(u32::from))),
            Sort::Popular | Sort::TopRated | Sort::Newest | Sort::MostVoted => {}
        }
        let total = kept.len();
        let from = (page.max(1) as usize - 1).saturating_mul(PAGE_LEN);
        let items = kept.get(from..).unwrap_or_default().iter().take(PAGE_LEN).map(|s| s.title.clone()).collect();
        BrowsePage {
            titles: Page { items, page: page.max(1), pages: total.div_ceil(PAGE_LEN).max(1) as u32 },
            total: total as u32,
            capped: self.capped,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plex::mdblist::{Budget, Reply as MdbReply, Request as MdbRequest, TransportError as MdbTransportError};
    use serde_json::{json, Value};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as Atomic};

    const NOW: u64 = 1_800_000_000;

    /// A Seerr with `pages` pages of `PER` titles whose ids run 1, 2, 3… across them.
    struct FakeSeerr {
        pages: u32,
        asked: Mutex<Vec<u32>>,
        /// (page, how many times to answer 503 before answering)
        flaky: Mutex<Vec<(u32, u32)>>,
        /// A title that is also the first title of every page after the first one.
        repeat: Option<u32>,
        after: AtomicUsize,
        stop: Option<(usize, &'static AtomicBool)>,
    }

    const PER: u32 = 20;

    impl FakeSeerr {
        fn new(pages: u32) -> Self {
            Self { pages, asked: Mutex::new(Vec::new()), flaky: Mutex::new(Vec::new()), repeat: None, after: AtomicUsize::new(0), stop: None }
        }
    }

    impl seerr::Transport for FakeSeerr {
        fn send(&self, _base: &str, _cookie: &str, request: &seerr::Request) -> Result<seerr::Reply, seerr::TransportError> {
            let page: u32 = request.path.split("page=").nth(1).and_then(|p| p.split('&').next()).and_then(|p| p.parse().ok()).unwrap();
            self.asked.lock().unwrap().push(page);
            if let Some((n, flag)) = self.stop {
                if self.after.fetch_add(1, Atomic::SeqCst) + 1 >= n {
                    flag.store(false, Atomic::SeqCst);
                }
            }
            if let Some((_, left)) = self.flaky.lock().unwrap().iter_mut().find(|(p, left)| *p == page && *left > 0) {
                *left -= 1;
                return Ok(seerr::Reply { status: 503, body: b"{}".to_vec(), cookies: vec![] });
            }
            let first = (page - 1) * PER;
            let mut results: Vec<Value> = (1..=PER)
                .map(|i| {
                    let id = first + i;
                    json!({"id": id, "mediaType": "movie", "title": format!("Film {id}"), "releaseDate": "2001-05-05",
                           "voteCount": 500 + id, "voteAverage": 7.0})
                })
                .collect();
            if let (Some(id), true) = (self.repeat, page > 1) {
                results[0] = json!({"id": id, "mediaType": "movie", "title": format!("Film {id}"), "voteCount": 500 + id});
            }
            let body = json!({"page": page, "totalPages": self.pages, "totalResults": self.pages * PER, "results": results});
            Ok(seerr::Reply { status: 200, body: body.to_string().into_bytes(), cookies: vec![] })
        }
    }

    /// What MDBList knows of film `id`: none of 7's multiples, an empty entry for 11's, IMDb 3.0-8.9
    /// and a critics' score for the rest.
    fn known(id: u32) -> Option<(f64, u32)> {
        (id % 7 != 0 && id % 11 != 0).then(|| (3.0 + f64::from(id % 60) / 10.0, (id * 13) % 101))
    }

    struct FakeMdb {
        calls: Mutex<Vec<Vec<u32>>>,
        /// From this call on (0 is the first), answer with this status.
        fail_from: Option<(usize, u16, &'static str)>,
    }

    impl FakeMdb {
        fn new() -> Self {
            Self { calls: Mutex::new(Vec::new()), fail_from: None }
        }
        fn calls(&self) -> usize {
            self.calls.lock().unwrap().len()
        }
    }

    impl mdblist::Transport for FakeMdb {
        fn send(&self, _key: &str, request: &MdbRequest) -> Result<MdbReply, MdbTransportError> {
            let ids: Vec<u32> = serde_json::from_str::<Value>(request.json.as_deref().unwrap())
                .unwrap()["ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap() as u32)
                .collect();
            assert!(ids.len() <= BATCH, "a batch is at most {BATCH} ids");
            let n = {
                let mut calls = self.calls.lock().unwrap();
                calls.push(ids.clone());
                calls.len() - 1
            };
            if let Some((from, status, body)) = self.fail_from {
                if n >= from {
                    return Ok(MdbReply { status, body: body.as_bytes().to_vec() });
                }
            }
            let found: Vec<Value> = ids
                .iter()
                .filter(|id| *id % 7 != 0)
                .map(|id| match known(*id) {
                    Some((imdb, rt)) => json!({"tmdbid": id, "ratings": [
                        {"source": "imdb", "value": imdb, "score": imdb * 10.0},
                        {"source": "tomatoes", "value": rt, "score": rt}]}),
                    None => json!({"tmdbid": id, "ratings": []}),
                })
                .collect();
            Ok(MdbReply { status: 200, body: Value::Array(found).to_string().into_bytes() })
        }
    }

    struct Run<'a> {
        seerr: &'a FakeSeerr,
        mdb: &'a FakeMdb,
        book: &'a Mutex<Book>,
        budget: &'a Budget,
    }

    impl Run<'_> {
        fn go(&self, order: Sort, live: &(dyn Fn() -> bool + Sync)) -> Result<Scan, ScanError> {
            let now = || NOW;
            let client = Seerr::new("http://seerr.test", "connect.sid=ok", "plex", self.seerr);
            let rating = Mdblist::new("key", self.mdb, self.budget, &now);
            scan(&client, &rating, self.book, &Browse::default(), order, &now, live)
        }
    }

    fn imdb_at_least(tenths: u8) -> Floors {
        Floors { imdb: Some(tenths), ..Floors::default() }
    }

    #[test]
    fn every_page_is_read_and_a_floor_counts_exactly_what_clears_it() {
        let (seerr, mdb, book, budget) = (FakeSeerr::new(30), FakeMdb::new(), Mutex::new(Book::new()), Budget::new());
        let scan = Run { seerr: &seerr, mdb: &mdb, book: &book, budget: &budget }.go(Sort::Popular, &|| true).unwrap();
        assert_eq!(scan.len(), 600, "all thirty pages, not a window of them");
        let mut asked = seerr.asked.lock().unwrap().clone();
        asked.sort_unstable();
        assert_eq!(asked, (1..=30).collect::<Vec<u32>>(), "each page once");
        assert_eq!(mdb.calls(), 3, "600 titles are three batches of at most 200");

        let floors = imdb_at_least(70);
        let want = (1..=600u32).filter(|id| known(*id).is_some_and(|(imdb, _)| imdb >= 6.95)).count();
        let first = scan.page(&floors, Sort::Popular, 1);
        assert_eq!(first.total as usize, want, "an exact count of what clears 7.0 among the 600");
        assert!(want > 40 && want < 600, "a floor that cuts something and keeps something: {want}");
        assert_eq!(first.titles.pages as usize, want.div_ceil(PAGE_LEN));
        assert_eq!(first.titles.items.len(), PAGE_LEN);
        // Walking every page reaches every match once, in the order the listing was read in.
        let mut ids = Vec::new();
        for page in 1..=first.titles.pages {
            ids.extend(scan.page(&floors, Sort::Popular, page).titles.items.iter().map(|t| t.tmdb));
        }
        let expected: Vec<u32> = (1..=600u32).filter(|id| known(*id).is_some_and(|(imdb, _)| imdb >= 6.95)).collect();
        assert_eq!(ids, expected);
        assert!(scan.page(&floors, Sort::Popular, first.titles.pages + 1).titles.items.is_empty());
    }

    #[test]
    fn a_rating_order_ranks_the_best_first_and_puts_the_unscored_last() {
        let (seerr, mdb, book, budget) = (FakeSeerr::new(5), FakeMdb::new(), Mutex::new(Book::new()), Budget::new());
        let scan = Run { seerr: &seerr, mdb: &mdb, book: &book, budget: &budget }.go(Sort::MostVoted, &|| true).unwrap();
        let all: Vec<u32> = (1..=scan.page(&Floors::default(), Sort::Imdb, 1).titles.pages).flat_map(|p| scan.page(&Floors::default(), Sort::Imdb, p).titles.items.into_iter().map(|t| t.tmdb)).collect();
        assert_eq!(all.len(), 100);
        let scores: Vec<Option<u16>> = all.iter().map(|id| known(*id).map(|(imdb, _)| (imdb * 10.0).round() as u16)).collect();
        let split = scores.iter().position(Option::is_none).unwrap();
        assert!(scores[..split].windows(2).all(|w| w[0] >= w[1]), "IMDb, best first");
        assert!(scores[split..].iter().all(Option::is_none), "no score, after every score");
        // Equal scores keep one order: the title more people voted on first (votes grow with the id here).
        let tied: Vec<u32> = all.iter().copied().filter(|id| known(*id).is_some_and(|(imdb, _)| (imdb * 10.0).round() as u16 == 31)).collect();
        assert_eq!(tied, [61, 1], "3.1 is film 1's and film 61's score");
        let rt: Vec<Option<u32>> = scan
            .page(&Floors::default(), Sort::Tomatoes, 1)
            .titles
            .items
            .iter()
            .map(|t| known(t.tmdb).map(|(_, rt)| rt))
            .collect();
        assert!(rt.windows(2).all(|w| w[0] >= w[1]), "Rotten Tomatoes, best first");
    }

    #[test]
    fn a_title_without_a_score_fails_a_floor_and_a_missing_floor_keeps_it() {
        let (seerr, mdb, book, budget) = (FakeSeerr::new(2), FakeMdb::new(), Mutex::new(Book::new()), Budget::new());
        let scan = Run { seerr: &seerr, mdb: &mdb, book: &book, budget: &budget }.go(Sort::Popular, &|| true).unwrap();
        let ids = |floors: &Floors| scan.page(floors, Sort::Popular, 1).titles.items.iter().map(|t| t.tmdb).collect::<Vec<_>>();
        assert!(ids(&Floors::default()).contains(&7), "7 has no score and is listed when nothing is asked of scores");
        assert!(!ids(&imdb_at_least(10)).contains(&7), "7 cannot be said to be at least 1.0");
        assert!(!ids(&Floors { metacritic: Some(1), ..Floors::default() }).contains(&1), "MDBList gave no Metacritic score for any");
        assert_eq!(scan.page(&Floors { metacritic: Some(1), ..Floors::default() }, Sort::Popular, 1).total, 0);
        assert_eq!(scan.page(&Floors { metacritic: Some(1), ..Floors::default() }, Sort::Popular, 1).titles.pages, 1, "an empty list is one empty page");
    }

    #[test]
    fn a_title_met_on_two_pages_is_listed_once() {
        let mut seerr = FakeSeerr::new(3);
        seerr.repeat = Some(1);
        let (mdb, book, budget) = (FakeMdb::new(), Mutex::new(Book::new()), Budget::new());
        let scan = Run { seerr: &seerr, mdb: &mdb, book: &book, budget: &budget }.go(Sort::Popular, &|| true).unwrap();
        assert_eq!(scan.len(), 58, "pages 2 and 3 repeat film 1 in place of films 21 and 41, and film 1 is listed once");
    }

    #[test]
    fn scores_already_held_are_not_asked_for_again_and_a_second_scan_makes_no_call() {
        let (seerr, mdb, book, budget) = (FakeSeerr::new(10), FakeMdb::new(), Mutex::new(Book::new()), Budget::new());
        {
            let mut held = book.lock().unwrap();
            for id in 1..=100 {
                held.record(Kind::Movie, id, Ratings { imdb: Some(99), ..Ratings::default() }, NOW - 60);
            }
        }
        let run = Run { seerr: &seerr, mdb: &mdb, book: &book, budget: &budget };
        let scan = run.go(Sort::Popular, &|| true).unwrap();
        let asked: Vec<u32> = mdb.calls.lock().unwrap().iter().flatten().copied().collect();
        assert_eq!(asked.len(), 100, "only 101-200 were missing");
        assert!(asked.iter().all(|id| *id > 100));
        assert_eq!(scan.page(&imdb_at_least(99), Sort::Popular, 1).total, 100, "the held scores are used as they were");
        run.go(Sort::Popular, &|| true).unwrap();
        assert_eq!(mdb.calls(), 1, "all 200 are held now");
    }

    #[test]
    fn a_bad_key_stops_the_scan_and_the_scores_read_before_it_stay() {
        let (seerr, mdb, book, budget) = (FakeSeerr::new(30), FakeMdb { calls: Mutex::new(Vec::new()), fail_from: Some((2, 401, "{}")) }, Mutex::new(Book::new()), Budget::new());
        let result = Run { seerr: &seerr, mdb: &mdb, book: &book, budget: &budget }.go(Sort::Popular, &|| true);
        assert!(matches!(result, Err(ScanError::Mdblist(MdbError::BadKey))));
        let held = book.lock().unwrap();
        assert!(held.get(Kind::Movie, 1, NOW).is_some(), "the first batches' scores were kept");
        assert!(held.get(Kind::Movie, 600, NOW).is_none(), "the one that failed was not");
    }

    #[test]
    fn a_spent_allowance_is_one_refused_call_then_none() {
        let (seerr, mdb, book, budget) = (FakeSeerr::new(30), FakeMdb { calls: Mutex::new(Vec::new()), fail_from: Some((0, 429, r#"{"error":"Daily API limit exceeded!"}"#)) }, Mutex::new(Book::new()), Budget::new());
        let run = Run { seerr: &seerr, mdb: &mdb, book: &book, budget: &budget };
        assert!(matches!(run.go(Sort::Popular, &|| true), Err(ScanError::Mdblist(MdbError::DailyLimit))));
        let calls = mdb.calls();
        assert!(calls <= BATCHES_AT_ONCE, "the wave in flight, no more: {calls}");
        assert!(matches!(run.go(Sort::Popular, &|| true), Err(ScanError::Mdblist(MdbError::DailyLimit))));
        assert_eq!(mdb.calls(), calls, "held until the day ends: nothing reaches the network");
    }

    #[test]
    fn a_page_that_fails_is_read_again_once_and_then_the_scan_fails() {
        let seerr = FakeSeerr::new(12);
        seerr.flaky.lock().unwrap().push((5, 1));
        let (mdb, book, budget) = (FakeMdb::new(), Mutex::new(Book::new()), Budget::new());
        let run = Run { seerr: &seerr, mdb: &mdb, book: &book, budget: &budget };
        assert_eq!(run.go(Sort::Popular, &|| true).map(|s| s.len()).ok(), Some(240), "one 503 is passed over");
        assert_eq!(seerr.asked.lock().unwrap().iter().filter(|p| **p == 5).count(), 2);
        seerr.flaky.lock().unwrap().push((9, 2));
        assert!(matches!(run.go(Sort::Popular, &|| true), Err(ScanError::Seerr(SeerrError::Refused))));
    }

    #[test]
    fn a_scan_nobody_waits_for_stops_between_waves() {
        static LIVE: AtomicBool = AtomicBool::new(true);
        let mut seerr = FakeSeerr::new(100);
        seerr.stop = Some((9, &LIVE));
        let (mdb, book, budget) = (FakeMdb::new(), Mutex::new(Book::new()), Budget::new());
        let result = Run { seerr: &seerr, mdb: &mdb, book: &book, budget: &budget }.go(Sort::Popular, &|| LIVE.load(Atomic::SeqCst));
        assert!(matches!(result, Err(ScanError::Superseded)));
        let read = seerr.asked.lock().unwrap().len();
        assert!(read <= 1 + 2 * PAGES_AT_ONCE as usize, "no more than the wave after the one that was asked to stop: {read}");
        assert_eq!(mdb.calls(), 0, "no scores were asked for a listing nobody wants");
    }

    #[test]
    fn a_listing_cut_by_tmdbs_page_limit_says_so_and_a_full_one_does_not() {
        // Seerr reports a total of 650 pages; the client keeps TMDB's 500 and flags the cut.
        let seerr = FakeSeerr::new(650);
        let (mdb, book, budget) = (FakeMdb::new(), Mutex::new(Book::new()), Budget::new());
        let scan = Run { seerr: &seerr, mdb: &mdb, book: &book, budget: &budget }.go(Sort::MostVoted, &|| true).unwrap();
        assert!(scan.capped());
        assert_eq!(scan.len(), 500 * PER as usize, "the ten thousand TMDB lets through, every one of them");
        assert!(scan.page(&Floors::default(), Sort::Popular, 1).capped, "the page says the list was cut");
        let small = FakeSeerr::new(3);
        let scan = Run { seerr: &small, mdb: &mdb, book: &book, budget: &budget }.go(Sort::Popular, &|| true).unwrap();
        assert!(!scan.capped());
        assert_eq!(scan.born(), NOW);
    }
}
