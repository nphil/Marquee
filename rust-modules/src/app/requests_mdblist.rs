//! The driver's half of MDBList: whether it can be used, the scored listings Refine's score floors and
//! rating orders read, and the scores a caption falls back on.
//!
//! Seerr stays the source of every listing and MDBList only scores it (`mdblist_scan`). A failure of
//! MDBList never fails the page: it is noted here, the screen is told, and the screen reads the
//! listing again without MDBList's help.

use super::*;
use plx_plex::plex::mdblist::{Account, CurlTransport as MdbCurl, Fault, Floors, ListRef, Mdblist, Setup};
use plx_plex::plex::mdblist_cache::Cache;
use plx_plex::plex::mdblist_lists::{self, AddError, Held, ListError, ListPage};
use plx_plex::plex::session::{ListEntry, MdbListChange};
use plx_plex::plex::mdblist_scan::{self, Scan, ScanError};
use std::sync::MutexGuard;

/// The scores kept on disk and the day's count of calls: one of each per process.
pub(super) static CACHE: Cache = Cache::new();

/// A listing as it is read: Seerr's filter without the score floors, and the order it is read in.
type ListKey = (Browse, Sort);

/// One scan at a time: a second asker for the same listing waits and then finds the first one's result.
static SCAN: Mutex<()> = Mutex::new(());
/// The listing the viewer last asked for. A scan of any other listing stops at its next wave.
static WANTED: Mutex<Option<ListKey>> = Mutex::new(None);
/// The scored listings kept in memory, newest first, so that moving a floor or the order reads a page
/// from one of these instead of reading the listing again.
static HELD: Mutex<Vec<(ListKey, Arc<Scan>)>> = Mutex::new(Vec::new());
/// The titles of each followed list read so far, so that the next page of a row asks MDBList for nothing.
static LISTS: Mutex<Vec<(String, Held)>> = Mutex::new(Vec::new());
/// One page of a list at a time: two pages of one row would each read the list from its start.
static LIST_ONE: Mutex<()> = Mutex::new(());
/// Why MDBList was last refused, and when.
static FAULT: Mutex<Option<(Fault, u64)>> = Mutex::new(None);

const HELD_MAX: usize = 2;
const HELD_SECS: u64 = 30 * 60;
/// A refusal holds the score rows off for this long: a bad key or a spent day must not cost a call
/// every time the page opens.
const FAULT_SECS: u64 = 10 * 60;

fn lock<T>(slot: &Mutex<T>) -> MutexGuard<'_, T> {
    slot.lock().unwrap_or_else(|e| e.into_inner())
}

fn paths() -> Vec<std::path::PathBuf> {
    plx_base::paths::mdblist_cache_candidates()
}

/// Where MDBList is asked: its own host, or the harness's mock when a scene points the simulator at it.
pub(super) fn transport() -> MdbCurl {
    #[cfg(all(feature = "hostsim", feature = "devtriggers", not(all(target_os = "linux", target_arch = "arm"))))]
    if let Some(base) = sim_link::mdblist_base() {
        return MdbCurl::at(base);
    }
    MdbCurl::live()
}

fn note_fault(fault: Fault) {
    *lock(&FAULT) = Some((fault, seerr_cache::now()));
}

fn clear_fault() {
    *lock(&FAULT) = None;
}

fn fault_now(now: u64) -> Option<Fault> {
    (*lock(&FAULT)).filter(|(_, at)| now.saturating_sub(*at) < FAULT_SECS).map(|(fault, _)| fault)
}

/// What the page needs to know when it opens: whether MDBList is on and held a key, and why not if it
/// was tried and failed.
pub(super) fn setup() -> Setup {
    let link = plx_plex::plex::session::peek().mdblist();
    let ready = link.enabled && !link.key.is_empty();
    Setup { ready, fault: if ready { fault_now(seerr_cache::now()) } else { None }, lists: link.lists }
}

/// A listing that only MDBList's scores can filter or order.
pub(super) fn wants(filter: &Browse, sort: Sort) -> bool {
    (!filter.floors.is_empty() || sort.by_rating()) && setup().usable()
}

/// The listing in view needs no scan: a scan of another one has nobody waiting for it.
pub(super) fn unwant() {
    *lock(&WANTED) = None;
}

fn wanted(key: &ListKey) -> bool {
    lock(&WANTED).as_ref() == Some(key)
}

fn held(key: &ListKey, now: u64) -> Option<Arc<Scan>> {
    let mut held = lock(&HELD);
    held.retain(|(_, scan)| now.saturating_sub(scan.born()) < HELD_SECS);
    held.iter().find(|(k, _)| k == key).map(|(_, scan)| scan.clone())
}

fn hold(key: ListKey, scan: Arc<Scan>) {
    let mut held = lock(&HELD);
    held.retain(|(k, _)| *k != key);
    held.insert(0, (key, scan));
    held.truncate(HELD_MAX);
}

/// The listing for `filter` in `sort`, scored: held, or read from Seerr and scored now.
fn listing(seerr: &Seerr<'_, CurlTransport>, filter: &Browse, sort: Sort) -> Result<Arc<Scan>, ScanError> {
    let key: ListKey = (Browse { floors: Floors::default(), ..filter.clone() }, sort.read_order());
    *lock(&WANTED) = Some(key.clone());
    let _one = lock(&SCAN);
    if !wanted(&key) {
        return Err(ScanError::Superseded);
    }
    let now = seerr_cache::now();
    if let Some(scan) = held(&key, now) {
        return Ok(scan);
    }
    let paths = paths();
    // the file is read before the scan adds to the book
    drop(CACHE.book(&paths, now));
    let link = plx_plex::plex::session::peek().mdblist();
    let http = transport();
    let mdb = Mdblist::new(&link.key, &http, CACHE.budget(), &seerr_cache::now);
    let scan = mdblist_scan::scan(seerr, &mdb, CACHE.shared(), &key.0, key.1, &seerr_cache::now, &|| wanted(&key));
    // what a scan that failed halfway read is kept too
    CACHE.flush(&paths, seerr_cache::now());
    let scan = Arc::new(scan?);
    hold(key, scan.clone());
    Ok(scan)
}

/// Answer one page of a listing that MDBList's scores filter or order. When MDBList cannot score it the
/// screen is told so instead and reads the listing again plain.
pub(super) fn browse(seerr: &Seerr<'_, CurlTransport>, filter: &Browse, sort: Sort, page: u32, gen: u32, reply: &Sender<RequestsReply>) {
    match listing(seerr, filter, sort) {
        Ok(scan) => say(reply, RequestsReply::Browse { gen, sort, page, result: Ok(scan.page(&filter.floors, sort, page)) }),
        // another listing was asked for meanwhile: its own answer is on its way
        Err(ScanError::Superseded) => {}
        Err(ScanError::Seerr(error)) => say(reply, RequestsReply::Browse { gen, sort, page, result: Err(error) }),
        Err(ScanError::Mdblist(error)) => {
            note_fault(Fault::of(error));
            say(reply, RequestsReply::Mdblist(setup()));
        }
    }
}

/// MDBList's scores of one title, from the cache or one call. A failure is noted and answers nothing.
fn ratings_of(kind: Kind, tmdb: u32) -> Option<plx_plex::plex::mdblist::Ratings> {
    let now = seerr_cache::now();
    let paths = paths();
    if let Some(known) = CACHE.book(&paths, now).get(kind, tmdb, now) {
        return Some(known);
    }
    // a call to MDBList is never made under the book's guard
    let link = plx_plex::plex::session::peek().mdblist();
    let http = transport();
    let mdb = Mdblist::new(&link.key, &http, CACHE.budget(), &seerr_cache::now);
    match mdb.ratings(kind, &[tmdb]) {
        Ok(found) => {
            let ratings = found.into_iter().find(|(id, _)| *id == tmdb).map(|(_, ratings)| ratings).unwrap_or_default();
            CACHE.book(&paths, seerr_cache::now()).record(kind, tmdb, ratings, seerr_cache::now());
            Some(ratings)
        }
        Err(error) => {
            note_fault(Fault::of(error));
            None
        }
    }
}

/// The scores Seerr and plex.tv gave, with the gaps filled from MDBList's when it is on.
pub(super) fn fill(kind: Kind, tmdb: u32, scores: Scores) -> Scores {
    if (scores.imdb.is_some() && scores.rt_critic.is_some() && scores.metacritic.is_some()) || !setup().usable() {
        return scores;
    }
    let Some(found) = ratings_of(kind, tmdb) else { return scores };
    Scores {
        imdb: scores.imdb.or(found.imdb),
        rt_critic: scores.rt_critic.or(found.tomatoes),
        rt_audience: scores.rt_audience.or(found.audience),
        metacritic: scores.metacritic.or(found.metacritic),
        ..scores
    }
}

/// The page of the followed list `key` that starts at entry `skip`. A refusal that is MDBList's as a whole
/// (the key, the day's calls, the service) is noted, so that every MDBList row steps aside; a list that is
/// gone or private only fails its own row.
pub(super) fn list(seerr: &Seerr<'_, CurlTransport>, key: &str, skip: u32) -> Result<ListPage, ListError> {
    let link = plx_plex::plex::session::peek().mdblist();
    let Some(list) = ListRef::from_key(key).filter(|_| link.is_ready() && link.lists.iter().any(|l| l.key == key)) else {
        return Err(ListError::Mdblist(plx_plex::plex::mdblist::MdbError::NotFound));
    };
    let _one = lock(&LIST_ONE);
    let now = seerr_cache::now();
    let mut held = {
        let mut lists = lock(&LISTS);
        // a list the viewer no longer follows, or read long ago, is read again if wanted
        lists.retain(|(k, h)| link.lists.iter().any(|l| l.key == *k) && now.saturating_sub(h.born()) < HELD_SECS);
        match lists.iter().position(|(k, _)| k == key) {
            Some(at) => lists.swap_remove(at).1,
            None => Held::new(now),
        }
    };
    drop(CACHE.book(&paths(), now));
    let http = transport();
    let mdb = Mdblist::new(&link.key, &http, CACHE.budget(), &seerr_cache::now);
    let result = mdblist_lists::page(seerr, &mdb, &list, &mut held, skip);
    lock(&LISTS).push((key.to_string(), held));
    if let Some(fault) = result.as_ref().err().and_then(|e| e.fault()) {
        note_fault(fault);
    }
    result
}

/// The app went to the background: the scored listings in memory are given back; the scores on disk stay.
pub(super) fn release() {
    lock(&HELD).clear();
    lock(&LISTS).clear();
    unwant();
}

/// Drop the scores that have expired, in memory and on disk (the hourly idle pass).
pub(super) fn expire(now: u64) {
    CACHE.expire(&paths(), now);
}

/// Test connection on the MDBList page: whose key this is and how many of the day's calls are used. A
/// refused spawn drops the reply sender, which the page reads as "could not ask".
pub(crate) fn test_mdblist(reply: Sender<Result<Account, Fault>>) {
    let key = plx_plex::plex::session::peek().mdblist().key;
    let _ = plx_base::task::spawn_small("mdblist-test", move || {
        drop(CACHE.book(&paths(), seerr_cache::now()));
        let answer = Mdblist::new(&key, &transport(), CACHE.budget(), &seerr_cache::now).account().map_err(Fault::of);
        match &answer {
            Ok(_) => clear_fault(),
            Err(fault) => note_fault(*fault),
        }
        let _ = reply.send(answer);
        plx_machine::idle::invalidate();
    });
}

/// Drop the scores kept in memory and on disk: they were fetched with a key that is no longer wanted
/// used (changed, forgotten, switched off).
pub(crate) fn forget_mdblist_answers() {
    lock(&HELD).clear();
    lock(&LISTS).clear();
    unwant();
    clear_fault();
    let paths = paths();
    let _ = plx_base::storage_worker::submit_retained(move || CACHE.clear(&paths));
}

/// Add the list the viewer typed on the MDBList page: checked against MDBList and the key's plan, then stored as
/// an extra Discover row. A refused spawn drops the reply sender, which the page reads as "could not ask".
pub(crate) fn add_mdblist_list(typed: String, reply: Sender<Result<ListEntry, AddError>>) {
    let _ = plx_base::task::spawn_small("mdblist-add", move || {
        let link = plx_plex::plex::session::peek().mdblist();
        drop(CACHE.book(&paths(), seerr_cache::now()));
        let http = transport();
        let mdb = Mdblist::new(&link.key, &http, CACHE.budget(), &seerr_cache::now);
        let answer = mdblist_lists::add(&typed, &link.lists, &mdb);
        match &answer {
            Ok(entry) => {
                let entry = entry.clone();
                let sent = reply.clone();
                let done = answer.clone();
                plx_plex::plex::session::queue_update_settled(
                    move |current| Some(current.with_mdblist(&MdbListChange::AddList(entry.clone()).applied(&current.mdblist()))),
                    move |durable| {
                        let _ = sent.send(if durable { done } else { Err(AddError::Mdblist(Fault::Down)) });
                        plx_machine::idle::invalidate();
                    },
                );
                return;
            }
            Err(AddError::Mdblist(fault)) => note_fault(*fault),
            Err(_) => {}
        }
        let _ = reply.send(answer);
        plx_machine::idle::invalidate();
    });
}
