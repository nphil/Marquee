//! **The Requests area, application side**: the Seerr calls the Requests page and a title's page
//! ask for.
//!
//! The page opens on the last answers held ([`seerr_cache`]): `Open` hands them over on the spot and
//! one worker (`sync`) reads the saved copy from disk and refreshes behind it when it is old, so
//! nothing here waits on Seerr for the first frame. The rest is a child of `bridge`, like
//! `watchlist`: each command runs on its own short-lived worker, reads the Seerr link and the
//! seated Plex account when it starts, and answers down the channel the command carries. The Seerr
//! session cookie is the only thing that outlives a call: a worker that signed in again hands the
//! new one to the session record.
//!
//! A request is never sent blind: [`Seerr::request`] reads the title's status first and answers
//! `AlreadyRequested` when Seerr (or Pulsarr, which asks for every Watchlist add) already has it.
use super::*;
use plx_plex::plex::discover_titles::{self, DiscoverError, WatchedSet};
use plx_plex::plex::seerr::{Bio, Browse, Credit, CurlTransport, Have, Kind, Scores, Seerr, SeerrError, Shelf, Sort};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use plx_plex::plex::session::Seat;
use plx_plex::plex::ServerId;
use plx_plex::plex::seerr_cache::{self, Hub, Key, Login, Part, Piece, Sink, Work};
use plx_plex::plex::session::SeerrChange;
#[cfg(all(feature = "hostsim", feature = "devtriggers", not(all(target_os = "linux", target_arch = "arm"))))]
use plx_plex::plex::session::sim_link;
use plx_screens::registry::{PersonCredit, PersonPage, RequestsCmd, RequestsReply, TitlePage, TrailerSource};
use plx_plex::plex::arr::CurlTransport as ArrCurl;
use plx_plex::plex::nzbget::CurlTransport as NzbGetCurl;
use plx_plex::plex::progress::{self, Fail as ProgressFail};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

/// The answers held for the Requests page, one per process.
static HUB: Hub = Hub::new();

/// What a call needs, read once when it starts.
struct Link {
    base: String,
    cookie: String,
    plex_token: String,
    account: String,
}

impl Link {
    /// The link as a worker should use it. `ready` is `false` for Test connection, which may run
    /// before the switch is turned on.
    fn read(ready: bool) -> Result<Self, SeerrError> {
        let link = plx_plex::plex::session::peek().seerr();
        if link.url.is_empty() || (ready && !link.is_ready()) {
            return Err(SeerrError::NotSet);
        }
        #[cfg(all(feature = "hostsim", feature = "devtriggers", not(all(target_os = "linux", target_arch = "arm"))))]
        if sim_link::base().is_some() {
            return Ok(Self { base: link.url, cookie: String::new(), plex_token: sim_link::PLEX_TOKEN.into(),
                             account: sim_link::ACCOUNT.into() });
        }
        let user = plx_plex::plex::session::current().ok_or(SeerrError::NoPlexAccount)?;
        let plex_token = plx_plex::plex::session::plex_tv_credential(&user).ok_or(SeerrError::NoPlexAccount)?;
        Ok(Self { cookie: link.session_for(&user.uuid).to_string(), base: link.url, plex_token, account: user.uuid })
    }

    /// Hand a session that changed during the calls to the session record.
    fn keep(&self, after: String) {
        #[cfg(all(feature = "hostsim", feature = "devtriggers", not(all(target_os = "linux", target_arch = "arm"))))]
        if sim_link::base().is_some() {
            return;
        }
        if after == self.cookie {
            return;
        }
        let change = if after.is_empty() {
            SeerrChange::SignedOut
        } else {
            SeerrChange::SignedIn { url: self.base.clone(), cookie: after, account: self.account.clone() }
        };
        plx_plex::plex::session::queue_update_settled(
            move |current| Some(current.with_seerr(&change.applied(&current.seerr()))),
            |_| plx_machine::idle::invalidate(),
        );
    }
}

/// A concrete job keeps the worker launch and login code shared across Seerr commands.
enum SeerrJob {
    Shelf { shelf: Shelf, page: u32 },
    Mine { skip: u32 },
    Search { query: String, page: u32 },
    Detail { kind: Kind, tmdb: u32, art: Option<ServerId> },
    Stills { tmdb: u32, seasons: Vec<u32> },
    Person { tmdb: u32, art: Option<ServerId> },
    Request { kind: Kind, tmdb: u32, seasons: Vec<u32> },
    Browse { filter: Browse, sort: Sort, page: u32, gen: u32 },
    Genres { kind: Kind },
    Keywords { query: String, page: u32, gen: u32 },
    Scores { kind: Kind, tmdb: u32 },
    List { key: String, skip: u32 },
}

impl SeerrJob {
    fn failed(&self, error: SeerrError) -> RequestsReply {
        match *self {
            Self::Shelf { shelf, page } => RequestsReply::Shelf { shelf, page, result: Err(error) },
            Self::Mine { skip } => RequestsReply::Mine { skip, result: Err(error) },
            Self::Search { ref query, page } => RequestsReply::Search { query: query.clone(), page, result: Err(error) },
            Self::Detail { kind, tmdb, .. } => RequestsReply::Detail { kind, tmdb, result: Err(error) },
            Self::Stills { tmdb, .. } => RequestsReply::Stills { tmdb, result: Err(error) },
            Self::Person { tmdb, .. } => RequestsReply::Person { tmdb, result: Err(error) },
            Self::Request { kind, tmdb, .. } => RequestsReply::Requested { kind, tmdb, result: Err(error) },
            Self::Browse { gen, sort, page, .. } => RequestsReply::Browse { gen, sort, page, result: Err(error) },
            Self::Genres { .. } => RequestsReply::Genres(Err(error)),
            Self::Keywords { gen, page, .. } => RequestsReply::Keywords { gen, page, result: Err(error) },
            Self::Scores { kind, tmdb } => RequestsReply::Scores { kind, tmdb, scores: Scores::default() },
            Self::List { ref key, skip } => RequestsReply::List { key: key.clone(), skip, result: Err(plx_plex::plex::mdblist_lists::ListError::Seerr(error)) },
        }
    }

    fn answer(self, seerr: &Seerr<'_, CurlTransport>) -> RequestsReply {
        match self {
            Self::Shelf { shelf, page } => RequestsReply::Shelf { shelf, page, result: seerr.discover(shelf, page) },
            Self::Mine { skip } => {
                let now = seerr_cache::now();
                let known = HUB.snapshot(now);
                let result = seerr_cache::mine_page(seerr, skip, known.as_ref(), now).map(|mine| (mine.items, mine.more));
                RequestsReply::Mine { skip, result }
            }
            Self::Search { query, page } => {
                let result = seerr.search(&query, page);
                RequestsReply::Search { query, page, result }
            }
            Self::Detail { kind, tmdb, art } => {
                let result = seerr.detail(kind, tmdb).and_then(|detail| {
                    let rules = seerr.rules()?;
                    let plex = detail.plex.as_ref().and_then(|found| {
                        plx_plex::plex::id_of_machine(&found.machine).map(|sid| (sid, found.rating_key.clone()))
                    });
                    if plex.is_none() && matches!(detail.title.state.have, Have::All | Have::Partly) {
                        seek_arrival(kind, tmdb);
                    }
                    Ok(TitlePage { detail, plex, rules, art })
                });
                RequestsReply::Detail { kind, tmdb, result }
            }
            Self::Person { tmdb, art } => {
                let result = seerr.person(tmdb).or_else(|error| stored_person(tmdb, error)).map(|(bio, credits)| {
                    let credits = credits
                        .into_iter()
                        .map(|credit| {
                            let plex = credit.plex.as_ref().and_then(|found| {
                                plx_plex::plex::id_of_machine(&found.machine).map(|sid| (sid, found.rating_key.clone()))
                            });
                            PersonCredit { credit, plex }
                        })
                        .collect();
                    PersonPage { bio, credits, art }
                });
                RequestsReply::Person { tmdb, result }
            }
            Self::Stills { tmdb, seasons } => {
                // A season that cannot be read leaves the others' stills standing.
                let mut stills = Vec::new();
                let mut failure = None;
                for season in seasons {
                    match seerr.stills(tmdb, season) {
                        Ok(read) => stills.extend(read),
                        Err(error) => failure = Some(error),
                    }
                }
                let result = match failure {
                    Some(error) if stills.is_empty() => Err(error),
                    _ => Ok(stills),
                };
                RequestsReply::Stills { tmdb, result }
            }
            Self::Request { kind, tmdb, seasons } => {
                let result = seerr.rules().and_then(|rules| seerr.request(kind, tmdb, &seasons, rules));
                // Asked now, or found already asked: every poster of the title says so at once.
                if matches!(result, Ok(()) | Err(SeerrError::AlreadyRequested)) {
                    HUB.requested(kind, tmdb);
                }
                RequestsReply::Requested { kind, tmdb, result }
            }
            Self::Browse { filter, sort, page, gen } => {
                let result = seerr.browse(&filter, sort, page);
                RequestsReply::Browse { gen, sort, page, result }
            }
            Self::Genres { kind } => RequestsReply::Genres(seerr.genres(kind)),
            Self::Keywords { query, page, gen } => RequestsReply::Keywords { gen, page, result: seerr.keywords(&query, page) },
            Self::Scores { kind, tmdb } => {
                let seerr_scores = seerr.scores(kind, tmdb).unwrap_or_default();
                let scores = scores_filled(seerr_scores, || discover_scores(kind, tmdb));
                let scores = mdblist::fill(kind, tmdb, scores);
                RequestsReply::Scores { kind, tmdb, scores }
            }
            Self::List { key, skip } => {
                let result = mdblist::list(seerr, &key, skip);
                RequestsReply::List { key, skip, result }
            }
        }
    }
}

/// The person as M-Ray stored them, when Seerr cannot be reached or fails; otherwise Seerr's own
/// `error` stands.
fn stored_person(tmdb: u32, error: SeerrError) -> Result<(Bio, Vec<Credit>), SeerrError> {
    let link = plx_plex::plex::session::peek().mray();
    if !link.is_ready() {
        return Err(error);
    }
    fall_back_to(error, || plx_plex::plex::mray::Mray::new(&link, &plx_plex::plex::mray::CurlTransport).person(tmdb).ok())
}

/// `stored` stands in for an outage only, never for an answer Seerr gave (a refused sign-in, an
/// unknown person).
fn fall_back_to<T>(error: SeerrError, stored: impl FnOnce() -> Option<T>) -> Result<T, SeerrError> {
    match error {
        SeerrError::Unreachable | SeerrError::TimedOut | SeerrError::Refused => stored().ok_or(error),
        _ => Err(error),
    }
}

/// The titles and people M-Ray was already told the viewer looked at, this app run.
static OPENED: Mutex<Vec<(Option<Kind>, u32)>> = Mutex::new(Vec::new());

/// Tells M-Ray, once a run, that a Discover title (or, without a kind, a person) was opened, so it
/// keeps them for later. Nothing waits for it.
fn mray_opened(kind: Option<Kind>, tmdb: u32) {
    let link = plx_plex::plex::session::peek().mray();
    if !link.is_ready() {
        return;
    }
    {
        let mut told = OPENED.lock().unwrap_or_else(|e| e.into_inner());
        if told.contains(&(kind, tmdb)) {
            return;
        }
        told.push((kind, tmdb));
    }
    let _ = plx_base::task::spawn_small("mray-opened", move || {
        let _ = plx_plex::plex::mray::Mray::new(&link, &plx_plex::plex::mray::CurlTransport).opened(kind, tmdb);
    });
}

/// Answer even if neither a usable link nor a worker is available.
fn run(job: SeerrJob, reply: Sender<RequestsReply>) {
    let refused = job.failed(SeerrError::Unreachable);
    let back = reply.clone();
    let spawned = plx_base::task::spawn_small("seerr", move || {
        match Link::read(true) {
            Ok(link) => {
                let seerr = Seerr::new(&link.base, &link.cookie, &link.plex_token, &CurlTransport);
                let scored = matches!(&job, SeerrJob::Browse { filter, sort, .. } if mdblist::wants(filter, *sort));
                if scored {
                    if let SeerrJob::Browse { filter, sort, page, gen } = job {
                        mdblist::browse(&seerr, &filter, sort, page, gen, &reply);
                    }
                } else {
                    if matches!(job, SeerrJob::Browse { .. }) {
                        mdblist::unwant();
                    }
                    say(&reply, job.answer(&seerr));
                }
                link.keep(seerr.cookie());
            }
            Err(error) => {
                let _ = reply.send(job.failed(error));
            }
        }
        plx_machine::idle::invalidate();
    });
    if !spawned {
        let _ = back.send(refused);
        plx_machine::idle::invalidate();
    }
}

/// What waits to be read back as titles: a library item the server's feed finished importing, or
/// (`None`) the server's most recent additions.
static IMPORTED: Mutex<Vec<(ServerId, Option<String>)>> = Mutex::new(Vec::new());
static IMPORT_WORKER: AtomicBool = AtomicBool::new(false);
/// Entries waiting at once; a feed that outruns the reads loses the newest, and Seerr's own scan
/// still reports those.
const IMPORTED_MAX: usize = 64;

fn imported() -> std::sync::MutexGuard<'static, Vec<(ServerId, Option<String>)>> {
    IMPORTED.lock().unwrap_or_else(|e| e.into_inner())
}

fn start_import_worker() {
    if !IMPORT_WORKER.swap(true, Ordering::AcqRel) && !plx_base::task::spawn_small("imported", import_drain) {
        IMPORT_WORKER.store(false, Ordering::Release);
        imported().clear();
    }
}

fn requests_on() -> bool {
    plx_plex::plex::session::peek().seerr().is_ready()
}

/// What a server's feed said about its library this frame. A drop is forgotten at once; a finished
/// create is read back, off the frame loop, as the title it belongs to, so the Requests page and a
/// Discover title's page show it as available before Seerr's own library scan has. Nothing is read
/// while Requests is off: no page would show it.
pub(super) fn library_changed(sid: ServerId, entries: &[plx_plex::plex::notify::LibraryEntry]) {
    use plx_plex::plex::notify::LibraryState;
    let on = requests_on();
    let mut queue = imported();
    for e in entries {
        let waiting = |q: &Vec<(ServerId, Option<String>)>| q.iter().any(|(s, k)| *s == sid && k.as_deref() == Some(&e.item_id));
        match e.state {
            LibraryState::Deleted => plx_plex::plex::owned::forget(sid, &e.item_id),
            LibraryState::Created if on && queue.len() < IMPORTED_MAX && !waiting(&queue) => queue.push((sid, Some(e.item_id.clone()))),
            LibraryState::Created => {}
        }
    }
    let any = !queue.is_empty();
    drop(queue);
    if any {
        start_import_worker();
    }
}

/// Read what `sid` added most recently, once: the feed was closed (the app was in the background) or
/// a launch names a title and the library may have it already.
pub(super) fn scan_recent(sid: ServerId) {
    {
        let mut queue = imported();
        if queue.iter().any(|(s, k)| *s == sid && k.is_none()) {
            return;
        }
        queue.push((sid, None));
    }
    start_import_worker();
}

/// The least time between two looks for one title that is said to be there.
const SEEK_EVERY_SECS: u64 = 20;
type Sought = Option<((Kind, u32), u64)>;
static SOUGHT: Mutex<Sought> = Mutex::new(None);

fn may_seek(last: &mut Sought, title: (Kind, u32), now: u64) -> bool {
    if last.is_some_and(|(sought, at)| sought == title && now.abs_diff(at) < SEEK_EVERY_SECS) {
        return false;
    }
    *last = Some((title, now));
    true
}

/// Radarr has the film's file, or Seerr calls the title available, and nobody said where it is: the
/// feed was closed when it came, or the server never finished its record. Read what the server added
/// last, so the open page can go to the library's.
fn seek_arrival(kind: Kind, tmdb: u32) {
    if plx_plex::plex::owned::lookup(kind, tmdb).is_some() || plx_plex::plex::client_opt().is_none() {
        return;
    }
    if may_seek(&mut SOUGHT.lock().unwrap_or_else(|e| e.into_inner()), (kind, tmdb), seerr_cache::now()) {
        scan_recent(plx_plex::plex::current_server());
    }
}

/// The foreground after a closed feed: with Requests on, what was added meanwhile is read back.
pub(super) fn foregrounded(sids: &[ServerId]) {
    if requests_on() {
        for sid in sids {
            scan_recent(*sid);
        }
    }
}

fn import_drain() {
    loop {
        let batch = std::mem::take(&mut *imported());
        let mut news = false;
        let mut sids: Vec<ServerId> = Vec::new();
        for (sid, _) in &batch {
            if !sids.contains(sid) {
                sids.push(*sid);
            }
        }
        for sid in sids {
            let Some(client) = plx_plex::plex::client_for(sid) else { continue };
            let ids: Vec<String> = batch.iter().filter(|(s, _)| *s == sid).filter_map(|(_, k)| k.clone()).collect();
            let mut titles = plx_plex::plex::owned::resolve(client, &ids);
            if batch.iter().any(|(s, k)| *s == sid && k.is_none()) {
                titles.extend(plx_plex::plex::owned::resolve_recent(client));
            }
            let owner = plx_plex::plex::serverinfo::owned(sid);
            let (mut placed, mut mended) = (0, 0);
            for t in titles {
                // News comes once for an item, so a record the server cannot finish is not asked for again.
                if plx_plex::plex::owned::note(t.kind, t.tmdb, sid, &t.rk, t.whole) {
                    news = true;
                    placed += usize::from(t.gap.is_some());
                    mended += usize::from(owner && client.mend(&t));
                }
            }
            if placed > 0 {
                plx_base::eventlog::log(&format!("library: sid={} films placed by their folder={placed} mended={mended}", sid.raw()));
            }
        }
        if news {
            plx_machine::idle::invalidate();
        }
        IMPORT_WORKER.store(false, Ordering::Release);
        if imported().is_empty() || IMPORT_WORKER.swap(true, Ordering::AcqRel) {
            return;
        }
    }
}

fn say(reply: &Sender<RequestsReply>, answer: RequestsReply) {
    let _ = reply.send(answer);
    plx_machine::idle::invalidate();
}

/// The plex.tv client of the profile seated now, with the seat it speaks for. Both come from one
/// snapshot, so a profile switch cannot pair one profile's token with another's seat. `None` when
/// nobody is signed in to plex.tv.
fn account_client() -> Option<(Seat, plx_plex::plex::account::AccountClient)> {
    let profile = plx_plex::plex::session::current_snapshot();
    let credential = plx_plex::plex::session::plex_tv_credential(profile.user.as_ref()?)?;
    let client_id = plx_plex::plex::session::peek().client_id.clone();
    Some((profile.seat(), plx_plex::plex::account::AccountClient::new(&client_id, Some(&credential))))
}

/// The seated profile's title feedback; the default when nobody is seated.
fn seated_feedback() -> plx_plex::plex::session::TitleFeedback {
    plx_plex::plex::session::own_title_feedback(&plx_plex::plex::session::peek(), &plx_plex::plex::session::current_seat())
}

/// How long the watched set is held before plex.tv is read again.
const WATCHED_TTL_SECS: u64 = 15 * 60;

/// The watched set with the seat whose history it is and when it was read. Another seat (a profile
/// switch, a sign-out, a sign-in as someone else) never receives it.
type WatchedHeld = Option<(Seat, u64, Arc<WatchedSet>)>;

/// The watched set, one per process.
static WATCHED: Mutex<WatchedHeld> = Mutex::new(None);

fn watched_held(slot: &Mutex<WatchedHeld>, seat: &Seat, now: u64) -> Option<Arc<WatchedSet>> {
    let held = slot.lock().unwrap_or_else(|e| e.into_inner());
    held.as_ref()
        .filter(|(owner, at, _)| owner == seat && now.saturating_sub(*at) < WATCHED_TTL_SECS)
        .map(|(_, _, set)| set.clone())
}

/// Hold `set` for `seat`. An unseated process holds nothing: with no seat there is no way to tell
/// whose history it is.
fn watched_keep(slot: &Mutex<WatchedHeld>, seat: Seat, now: u64, set: Arc<WatchedSet>) {
    if seat != Seat::Unseated {
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some((seat, now, set));
    }
}

fn watched_clear(slot: &Mutex<WatchedHeld>) {
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Seerr's scores with the gaps filled from plex.tv's discover scores.
fn merge_scores(seerr: Scores, discover: Scores) -> Scores {
    Scores {
        imdb: seerr.imdb.or(discover.imdb),
        rt_critic: seerr.rt_critic.or(discover.rt_critic),
        rt_audience: seerr.rt_audience.or(discover.rt_audience),
        tmdb: seerr.tmdb.or(discover.tmdb),
        metacritic: seerr.metacritic.or(discover.metacritic),
    }
}

/// Whether Seerr's answer already holds the two scores the page leads with. Seerr's show endpoint
/// has no IMDb score, and a movie may carry only one of the two, so either one missing is a gap.
fn scores_complete(scores: &Scores) -> bool {
    scores.imdb.is_some() && scores.rt_critic.is_some()
}

/// Seerr's scores, with Discover asked (one lookup per Scores command, as before) only when Seerr
/// leaves a gap; Seerr's own values win.
fn scores_filled(seerr: Scores, discover: impl FnOnce() -> Option<Scores>) -> Scores {
    if scores_complete(&seerr) {
        return seerr;
    }
    discover().map_or(seerr, |found| merge_scores(seerr, found))
}

fn discover_scores(kind: Kind, tmdb: u32) -> Option<Scores> {
    let (_, account) = account_client()?;
    let mut transport = account.discover_transport();
    account.lookup(kind, tmdb, &mut transport).ok().flatten().map(|matched| matched.scores)
}

/// The trailers one source gave, by title, with when each was read (`None` for a title that has none).
/// Held so a page opened again, or the same title through another row, costs no lookup.
type HeldClips = Mutex<Vec<(String, Option<discover_titles::Clip>, u64)>>;

/// How long a title that has no trailer is left alone.
const CLIP_MISS_SECS: u64 = 10 * 60;
/// Titles kept at once per source; the oldest goes first.
const CLIPS_HELD_MAX: usize = 64;

/// The trailer held for `key`, else what `ask` finds, held in its turn. A source that could not be
/// asked has said nothing about the title, so that is not held and the next page asks again.
fn held_clip<E>(
    held: &HeldClips,
    keep_secs: u64,
    key: String,
    now: u64,
    ask: impl FnOnce() -> Result<Option<discover_titles::Clip>, E>,
) -> Option<discover_titles::Clip> {
    {
        let held = held.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, clip, at)) = held.iter().find(|(k, ..)| *k == key) {
            if now.saturating_sub(*at) < if clip.is_some() { keep_secs } else { CLIP_MISS_SECS } {
                return clip.clone();
            }
        }
    }
    let clip = ask().ok()?;
    let mut held = held.lock().unwrap_or_else(|e| e.into_inner());
    held.retain(|(k, ..)| *k != key);
    if held.len() >= CLIPS_HELD_MAX {
        held.remove(0);
    }
    held.push((key, clip.clone(), now));
    clip
}

/// How long the trailer Plex gave for a title is kept: its address carries no signature and does not
/// expire, and a day is soon enough for a newer one.
const PLEX_CLIP_SECS: u64 = 24 * 3600;
static PLEX_CLIPS: HeldClips = Mutex::new(Vec::new());

/// How long plex.tv is given before the one repeat of a trailer lookup it throttled or dropped.
const PLEX_REPEAT: std::time::Duration = std::time::Duration::from_millis(700);

/// The trailer Plex streams for a title the catalog can name: by `hex`, its id there, when the page
/// knows it, else by its TMDB id.
fn plex_trailer(kind: Kind, tmdb: u32, hex: &str) -> Option<discover_titles::Clip> {
    let key = if hex.is_empty() { format!("{}:{tmdb}", kind as u32) } else { hex.to_owned() };
    held_clip(&PLEX_CLIPS, PLEX_CLIP_SECS, key, seerr_cache::now(), || {
        let read = discover_trailer(kind, tmdb, hex);
        if !matches!(read, Err(DiscoverError::Transport | DiscoverError::Other(429 | 500..=599))) {
            return read;
        }
        std::thread::sleep(PLEX_REPEAT);
        discover_trailer(kind, tmdb, hex)
    })
}

/// The title on the account's catalog, its trailer there and the playlist that trailer redirects to.
/// `None` when Plex has none, or none sharp enough to play.
fn discover_trailer(kind: Kind, tmdb: u32, hex: &str) -> Result<Option<discover_titles::Clip>, DiscoverError> {
    let (_, account) = account_client().ok_or(DiscoverError::Unauthorized)?;
    let mut transport = account.discover_transport();
    let hex = if !hex.is_empty() {
        hex.to_owned()
    } else if let Some(matched) = account.lookup(kind, tmdb, &mut transport)? {
        matched.hex
    } else {
        return Ok(None);
    };
    let clip = account.trailer_clip(&hex, &mut transport)?;
    Ok(clip.filter(|clip| {
        // Read here, while the page settles, so a title Plex holds only in standard definition goes on
        // to YouTube's at once and not after a Load that fails. The player's own read decides about a
        // playlist this one could not get.
        plx_net::net::https_get_public_bounded(&clip.master, PLAYLIST_MAX)
            .map_or(true, |reply| sharp(&clip.master, &String::from_utf8_lossy(&reply.body)))
    }))
}

/// A trailer's list of renditions is under 3 KB.
const PLAYLIST_MAX: usize = 64 * 1024;

/// Whether the trailer's playlist `text` offers a rendition the player would take.
fn sharp(master: &str, text: &str) -> bool {
    let source = plx_plex::plex::Origin::parse_web(master)
        .and_then(|origin| plx_media::hls::Resource::new(origin, plx_plex::plex::StreamUrl::parse(master).path).ok());
    source.is_none_or(|source| !matches!(plx_media::hls::parse_public_master(&source, text), Err(plx_media::hls::Error::MissingVariant)))
}

/// One source's trailer. Plex's own is asked only for a title its catalog can `name`; YouTube's through
/// the viewer's Yattee Server is asked only when the page wants it, once Plex's has none or failed to play.
fn trailer_from(
    source: TrailerSource,
    named: bool,
    plex: impl FnOnce() -> Option<discover_titles::Clip>,
    youtube: impl FnOnce() -> Option<discover_titles::Clip>,
) -> Option<discover_titles::Clip> {
    match source {
        TrailerSource::Plex => named.then(plex).flatten(),
        TrailerSource::Yattee => youtube(),
    }
}

/// How long a trailer address the Yattee Server gave is kept: its relayed streams expire after six hours.
const YATTEE_CLIP_SECS: u64 = 5 * 3600;
/// Dropped with the link when it changes.
static YATTEE_CLIPS: HeldClips = Mutex::new(Vec::new());

pub(crate) fn forget_yattee_clips() {
    YATTEE_CLIPS.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// The trailer YouTube has for a title, played through the viewer's Yattee Server: nothing at all is
/// asked unless the feature is on and the link complete. `tmdb` is 0 for a library title the catalog
/// did not name; the title and year then decide.
fn yattee_trailer(kind: Kind, tmdb: u32, title: &str, year: u32, videos: &[plx_plex::plex::seerr::Video]) -> Option<discover_titles::Clip> {
    let link = plx_plex::plex::session::peek().yattee();
    let clip = yattee_clip(&link, &plx_plex::plex::yattee::CurlTransport, kind, tmdb, title, year, videos, seerr_cache::now())?;
    woven(clip, |video, audio| plx_media::pairserve::shared().map(|server| server.register(video, audio)))
}

/// The clip at the loopback address `register` gives for its video and audio files woven as one. With
/// no such address (the local server did not start) there is no clip: the 360p file with sound is
/// never played in its place.
fn woven(mut clip: discover_titles::Clip, register: impl FnOnce(&str, &str) -> Option<String>) -> Option<discover_titles::Clip> {
    let Some((video, audio)) = clip.split.take() else { return Some(clip) };
    clip.master = register(&video, &audio)?;
    Some(clip)
}

#[allow(clippy::too_many_arguments)]
fn yattee_clip(
    link: &plx_plex::plex::session::YatteeLink,
    transport: &impl plx_plex::plex::yattee::Transport,
    kind: Kind,
    tmdb: u32,
    title: &str,
    year: u32,
    videos: &[plx_plex::plex::seerr::Video],
    now: u64,
) -> Option<discover_titles::Clip> {
    if !link.is_ready() {
        return None;
    }
    let key = format!("{}:{tmdb}:{}:{year}", kind as u32, discover_titles::fold_title(title));
    held_clip(&YATTEE_CLIPS, YATTEE_CLIP_SECS, key, now, || {
        plx_plex::plex::yattee::Yattee::new(link, transport).trailer(title, year, videos).inspect_err(|error| {
            plx_base::eventlog::log(&format!("trailer: the YouTube trailer server could not be asked: {error:?}"));
        })
    })
}

/// The movies the account has watched: held for a while, read on its own worker on a miss.
/// Only one read of plex.tv's history runs at a time: a page opened again while one is out does not
/// start a second.
static WATCHED_READING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The watched set for the page: the copy held in memory, else the one on disk at once with a read of
/// plex.tv behind it, else the read itself (up to 80 sequential round trips, which is why the page
/// does not wait for this). The page is told again only when the read changes what it was given.
fn watched_worker(reply: Sender<RequestsReply>) {
    let seat = plx_plex::plex::session::current_seat();
    if let Some(set) = watched_held(&WATCHED, &seat, seerr_cache::now()) {
        say(&reply, RequestsReply::Watched(Some(set)));
        return;
    }
    let back = reply.clone();
    let spawned = plx_base::task::spawn_small("watched", move || {
        let paths = plx_base::paths::watched_cache_candidates();
        let saved = match &seat {
            Seat::Seated { user, stamp } => discover_titles::load_saved(&paths, user, stamp, seerr_cache::now()),
            Seat::Unseated => None,
        };
        let served = saved.map(|(set, at)| {
            let set = Arc::new(set);
            // Held with the age it was read at, so a copy past the hold is read again behind it.
            watched_keep(&WATCHED, seat.clone(), at, set.clone());
            say(&reply, RequestsReply::Watched(Some(set.clone())));
            set
        });
        // A copy already served is refreshed by one read at a time; a page with nothing to show waits on its own.
        let flagged = served.is_some();
        if flagged && WATCHED_READING.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return;
        }
        let read = account_client().and_then(|(seat, account)| {
            let mut transport = account.discover_transport();
            account.watched_movies(&mut transport).ok().map(|set| (seat, Arc::new(set)))
        });
        if flagged {
            WATCHED_READING.store(false, std::sync::atomic::Ordering::Release);
        }
        let now = seerr_cache::now();
        match (read, served) {
            (Some((seat, set)), served) => {
                watched_keep(&WATCHED, seat.clone(), now, set.clone());
                if let Seat::Seated { user, stamp } = &seat {
                    discover_titles::save_watched(&paths, user, stamp, now, &set);
                }
                if served.as_ref().map_or(true, |old| **old != *set) {
                    say(&reply, RequestsReply::Watched(Some(set)));
                }
            }
            // The copy on disk stands when plex.tv cannot be read; with none the page goes on without.
            (None, None) => say(&reply, RequestsReply::Watched(None)),
            (None, Some(_)) => {}
        }
    });
    if !spawned {
        say(&back, RequestsReply::Watched(None));
    }
}

/// The TMDB id of a plex.tv catalog item, read on its own worker: the library person page's credits
/// carry only the catalog id, and the Discover title page is addressed by TMDB id.
/// The answer is `None` while Discover is off or not linked: its pages cannot open then.
fn catalog_title_worker(hex: String, reply: Sender<RequestsReply>) {
    if key_now().is_err() {
        say(&reply, RequestsReply::CatalogTitle { hex, title: None });
        return;
    }
    let back = (hex.clone(), reply.clone());
    let spawned = plx_base::task::spawn_small("catalog-tmdb", move || {
        let title = account_client().and_then(|(_, account)| {
            let mut transport = account.discover_transport();
            account.title_of(&hex, &mut transport).ok().flatten()
        });
        say(&reply, RequestsReply::CatalogTitle { hex, title });
    });
    if !spawned {
        say(&back.1, RequestsReply::CatalogTitle { hex: back.0, title: None });
    }
}

/// One Mark command waiting for its write.
struct MarkJob {
    kind: Kind,
    tmdb: u32,
    watched: bool,
    reply: Sender<RequestsReply>,
}

impl MarkJob {
    fn answer(&self, written: bool) {
        say(&self.reply, RequestsReply::Marked { kind: self.kind, tmdb: self.tmdb, watched: self.watched, written });
    }
}

/// Mark writes wait in the order they were asked and one worker writes them one at a time: a quick
/// Undo used to start its own lookup and write beside the mark it takes back, and the account could
/// end watched while the local mark was gone.
struct MarkQueue {
    jobs: VecDeque<MarkJob>,
    /// A worker is writing the queue.
    draining: bool,
}

static MARKS: Mutex<MarkQueue> = Mutex::new(MarkQueue { jobs: VecDeque::new(), draining: false });

/// Queue `job`; `true` when the caller must start the worker that writes the queue.
fn mark_enqueue(queue: &Mutex<MarkQueue>, job: MarkJob) -> bool {
    let mut queue = queue.lock().unwrap_or_else(|e| e.into_inner());
    queue.jobs.push_back(job);
    !std::mem::replace(&mut queue.draining, true)
}

/// Write the queue front to back with `write`, answering each job, until it is empty. Whether the
/// queue is empty and the worker's end are settled under one lock, so a job queued meanwhile
/// either is seen here or starts a worker of its own.
fn mark_drain(queue: &Mutex<MarkQueue>, mut write: impl FnMut(&MarkJob) -> bool) {
    loop {
        let next = {
            let mut queue = queue.lock().unwrap_or_else(|e| e.into_inner());
            let next = queue.jobs.pop_front();
            queue.draining = next.is_some();
            next
        };
        let Some(job) = next else { return };
        job.answer(write(&job));
    }
}

/// Answer every waiting job as refused (no worker could be started) and leave the queue idle.
fn mark_refuse_all(queue: &Mutex<MarkQueue>) {
    let jobs = {
        let mut queue = queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.draining = false;
        std::mem::take(&mut queue.jobs)
    };
    for job in jobs {
        job.answer(false);
    }
}

/// The lookup and write of one Mark job on the account; the held watched set goes when a write lands.
fn mark_write(job: &MarkJob) -> bool {
    let written = account_client().is_some_and(|(_, account)| {
        let mut transport = account.discover_transport();
        let Ok(Some(found)) = account.lookup(job.kind, job.tmdb, &mut transport) else { return false };
        account.scrobble(&found.hex, job.watched, &mut transport).is_ok()
    });
    if written {
        watched_clear(&WATCHED);
    }
    written
}

/// Mark a movie watched or unwatched on the account. Shows are not marked here.
fn mark_worker(kind: Kind, tmdb: u32, watched: bool, reply: Sender<RequestsReply>) {
    let job = MarkJob { kind, tmdb, watched, reply };
    if matches!(kind, Kind::Tv) {
        job.answer(false);
        return;
    }
    if mark_enqueue(&MARKS, job) && !plx_base::task::spawn_small("mark", || mark_drain(&MARKS, mark_write)) {
        mark_refuse_all(&MARKS);
    }
}

/// Whether a progress call is out. One at a time across the Requests list's chips and a title page's
/// tracker: the TV's connections are few, and the page showing the numbers is the only thing that
/// wants them.
static PROGRESS_OUT: AtomicBool = AtomicBool::new(false);

/// The right to make the one progress call; given back when dropped, whatever the call did.
struct ProgressSlot;

impl ProgressSlot {
    fn take() -> Option<Self> {
        PROGRESS_OUT.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).ok().map(|_| Self)
    }
}

impl Drop for ProgressSlot {
    fn drop(&mut self) {
        PROGRESS_OUT.store(false, Ordering::Release);
    }
}

enum ProgressJob {
    Title(progress::Order),
    List { gen: u32, kind: Kind },
}

impl ProgressJob {
    fn answer(&self, blocked: Option<ProgressFail>) -> RequestsReply {
        match self {
            Self::Title(order) => {
                let outcome = blocked.map_or_else(|| progress_call(order), Err);
                RequestsReply::Progress { gen: order.gen, step: order.step, outcome }
            }
            Self::List { gen, kind } => {
                let result = blocked.map_or_else(|| progress_list(*kind), Err);
                RequestsReply::ProgressList { gen: *gen, kind: *kind, result }
            }
        }
    }
}

/// Progress uses a single slot; an occupied slot or failed spawn answers immediately.
fn progress_worker(job: ProgressJob, reply: Sender<RequestsReply>) {
    let Some(slot) = ProgressSlot::take() else {
        say(&reply, job.answer(Some(ProgressFail::Busy)));
        return;
    };
    let refused = job.answer(Some(ProgressFail::Failed));
    let back = reply.clone();
    let spawned = plx_base::task::spawn_small("progress", move || {
        let _slot = slot;
        say(&reply, job.answer(None));
    });
    if !spawned {
        say(&back, refused);
    }
}

fn progress_fail(error: SeerrError) -> ProgressFail {
    match error {
        SeerrError::NotSet => ProgressFail::NotSet,
        SeerrError::SignInRefused | SeerrError::Forbidden => ProgressFail::Refused,
        _ => ProgressFail::Failed,
    }
}

/// One step of a title's tracker: Seerr's title answer, the title's own app (its record, its queue), or NZBGet's live numbers.
fn progress_call(order: &progress::Order) -> progress::Outcome {
    if order.step == progress::Step::Seerr {
        let link = Link::read(true).map_err(progress_fail)?;
        let seerr = Seerr::new(&link.base, &link.cookie, &link.plex_token, &CurlTransport);
        let view = seerr.progress(order.key.kind, order.key.tmdb);
        link.keep(seerr.cookie());
        return view.map(progress::Answer::Seerr).map_err(progress_fail);
    }
    if order.step == progress::Step::Nzb {
        let link = plx_plex::plex::session::peek().nzbget();
        return progress::run_nzb(&link, &NzbGetCurl, order);
    }
    let link = plx_plex::plex::session::peek().arr(progress::arr_of(order.key.kind));
    let outcome = progress::run_arr(&link, &ArrCurl, order);
    if order.key.kind == Kind::Movie && matches!(&outcome, Ok(progress::Answer::Lookup(Some(film))) if film.have > 0) {
        seek_arrival(order.key.kind, order.key.tmdb);
    }
    outcome
}

/// The whole queue of the app that keeps `kind`'s downloads.
fn progress_list(kind: plx_plex::plex::seerr::Kind) -> Result<Vec<progress::Live>, ProgressFail> {
    let link = plx_plex::plex::session::peek().arr(progress::arr_of(kind));
    progress::run_list(&link, &ArrCurl, kind)
}


/// A Requests page listening to the hub: its answers become the replies the page reads on its tick.
struct Listener {
    reply: Sender<RequestsReply>,
    art: Option<plx_plex::plex::ServerId>,
}

impl Sink for Listener {
    fn take(&self, piece: Piece) -> bool {
        let answer = match piece {
            Piece::Ready(rules) => RequestsReply::Ready { rules, art: self.art, feedback: seated_feedback() },
            Piece::Mine(mine) => RequestsReply::Mine { skip: 0, result: Ok((mine.items, mine.more)) },
            Piece::Shelf(shelf, page) => RequestsReply::Shelf { shelf, page: 1, result: Ok(page) },
            Piece::Lost(Part::Mine, error) => RequestsReply::Mine { skip: 0, result: Err(error) },
            Piece::Lost(Part::Shelf(shelf), error) => RequestsReply::Shelf { shelf, page: 1, result: Err(error) },
            Piece::Failed(error) => RequestsReply::Failed(error),
        };
        let kept = self.reply.send(answer).is_ok();
        plx_machine::idle::invalidate();
        kept
    }
}

/// What the held answers belong to: the Seerr address and the seated account.
fn key_now() -> Result<Key, SeerrError> {
    let link = plx_plex::plex::session::peek().seerr();
    if !link.is_ready() {
        return Err(SeerrError::NotSet);
    }
    #[cfg(all(feature = "hostsim", feature = "devtriggers", not(all(target_os = "linux", target_arch = "arm"))))]
    if sim_link::base().is_some() {
        return Ok(Key { base: link.url, account: sim_link::ACCOUNT.into() });
    }
    let user = plx_plex::plex::session::current().ok_or(SeerrError::NoPlexAccount)?;
    Ok(Key { base: link.url, account: user.uuid })
}

/// Open the hub for `key` and start the worker when it needs one.
fn open_hub(key: &Key, sink: Option<Box<dyn Sink>>) {
    if HUB.open(key, sink, seerr_cache::now()) == Work::Start && !plx_base::task::spawn_small("seerr-sync", sync) {
        HUB.abandon();
    }
}

/// The hub's one worker: read the saved copy once, refresh when the held answers are old, save, and
/// go round again when a request or a profile change came in meanwhile.
fn sync() {
    let paths = plx_base::paths::requests_cache_candidates();
    loop {
        let Some(key) = HUB.key() else {
            HUB.abandon();
            break;
        };
        if HUB.disk_unread() {
            let now = seerr_cache::now();
            HUB.disk_read(seerr_cache::load(&paths, now), now);
        }
        let ok = HUB.wants_refresh(seerr_cache::now()) && refresh_once(&key);
        let done = HUB.finish(&key, ok, seerr_cache::now());
        if let Some(snapshot) = done.save {
            seerr_cache::save(&paths, &snapshot);
        }
        if !done.again {
            break;
        }
    }
    plx_machine::idle::invalidate();
}

/// One refresh against Seerr; whether every row was read.
fn refresh_once(key: &Key) -> bool {
    let link = match Link::read(true) {
        Ok(link) => link,
        Err(error) => {
            HUB.failed(key, error);
            return false;
        }
    };
    if link.base != key.base || link.account != key.account {
        // The account or address changed since the page opened: the next open reads for the new one.
        return false;
    }
    let login = Login { base: &link.base, cookie: &link.cookie, plex_token: &link.plex_token };
    let (ok, cookie) = seerr_cache::refresh(&HUB, key, &login, &CurlTransport, seerr_cache::now());
    link.keep(cookie);
    ok
}

/// Forget the answers held and the copy on disk (the address changed, or Requests was switched off
/// or forgotten): they list what the viewer asked for.
pub(crate) fn forget_held_answers() {
    HUB.clear();
    let paths = plx_base::paths::requests_cache_candidates();
    let watched = plx_base::paths::watched_cache_candidates();
    let _ = plx_base::storage_worker::submit_retained(move || {
        seerr_cache::purge(&paths);
        discover_titles::purge_saved(&watched);
    });
}

/// The app went to the background: drop the held answers the copy on disk still matches.
pub(crate) fn release_held_answers() {
    HUB.release(seerr_cache::now());
    mdblist::release();
    expire_request_cache();
}

fn expire_request_cache() -> bool {
    plx_base::storage_worker::submit(|| {
        let now = seerr_cache::now();
        HUB.expire(now);
        mdblist::expire(now);
        seerr_cache::expire(&plx_base::paths::requests_cache_candidates(), now);
        plx_platform::imgcache::prewarm();
    })
    .is_ok()
}

/// Not before this, so the warm-up never competes with starting the app.
const WARM_AFTER_MS: u32 = 8_000;
/// How often the warm-up looks for its moment.
const WARM_EVERY_MS: u32 = 1_000;
const CACHE_EXPIRY_EVERY_MS: u32 = 3600 * 1000;
/// Posters warmed ahead: the first row or two of the page, a screenful.
const WARM_ROWS: usize = 2;
const WARM_PER_ROW: usize = 6;
/// Frames a poster the cache keeps refusing is tried before it is left to load when drawn.
const WARM_TRIES: u32 = 120;

/// The Requests page prepared in the background (`Bridge::requests_warm`).
#[derive(Default)]
pub(super) struct RequestsWarm {
    /// The account and address answers were asked for: once each.
    started: Option<Key>,
    last_ms: u32,
    /// The answers the poster queue was made from.
    posters_from: u64,
    /// `(server, path, width, height)` of each poster still to warm, nearest first.
    posters: Vec<(u16, String, std::os::raw::c_int, std::os::raw::c_int)>,
    tries: u32,
    last_expiry_ms: Option<u32>,
}

/// Test connection on the Settings page: sign in and answer Seerr's version and the name it knows
/// the viewer as. A refused spawn drops the reply sender, which the page reads as "could not ask".
pub(crate) fn test_seerr(reply: Sender<Result<(plx_plex::plex::seerr::Status, plx_plex::plex::seerr::Me), SeerrError>>) {
    let _ = plx_base::task::spawn_small("seerr-test", move || {
        let answer = Link::read(false).and_then(|link| {
            let seerr = Seerr::new(&link.base, &link.cookie, &link.plex_token, &CurlTransport);
            let answer = seerr.status().and_then(|status| Ok((status, seerr.me()?)));
            link.keep(seerr.cookie());
            answer
        });
        let _ = reply.send(answer);
        plx_machine::idle::invalidate();
    });
}

#[path = "requests_mdblist.rs"]
mod mdblist;
pub(crate) use mdblist::{add_mdblist_list, forget_mdblist_answers, test_mdblist};

/// Whether something is playing or starting to: the warm-up stays out of the way.
fn playback_busy(d: &Dispatcher<AppHost>) -> bool {
    d.nav.top_page().is_some_and(|page| matches!(page.arg, AppArg::Player))
        || player_overlay_up(d)
        || plx_media::player::claim_hold::active()
}

impl Bridge {
    pub(crate) fn requests_command(&mut self, command: RequestsCmd) {
        match command {
            RequestsCmd::Open(reply) => {
                let art = self.stores.watchlist.view().art_server();
                match key_now() {
                    Ok(key) => open_hub(&key, Some(Box::new(Listener { reply, art }))),
                    Err(error) => say(&reply, RequestsReply::Failed(error)),
                }
            }
            RequestsCmd::Refresh => {
                if let Ok(key) = key_now() {
                    open_hub(&key, None);
                }
            }
            RequestsCmd::Shelf { shelf, page, reply } => run(SeerrJob::Shelf { shelf, page }, reply),
            RequestsCmd::Mine { skip, reply } => run(SeerrJob::Mine { skip }, reply),
            RequestsCmd::Search { query, page, reply } => run(SeerrJob::Search { query, page }, reply),
            RequestsCmd::Detail { kind, tmdb, reply } => {
                let art = self.stores.watchlist.view().art_server();
                mray_opened(Some(kind), tmdb);
                run(SeerrJob::Detail { kind, tmdb, art }, reply);
            }
            RequestsCmd::Person { tmdb, reply } => {
                let art = self.stores.watchlist.view().art_server();
                mray_opened(None, tmdb);
                run(SeerrJob::Person { tmdb, art }, reply);
            }
            RequestsCmd::CatalogTitle { hex, reply } => catalog_title_worker(hex, reply),
            RequestsCmd::Stills { tmdb, seasons, reply } => run(SeerrJob::Stills { tmdb, seasons }, reply),
            RequestsCmd::Trailer { video, reply } => {
                // The launch waits for the system's answer: off the frame thread, like every Seerr call.
                let back = reply.clone();
                let spawned = plx_base::task::spawn_small("trailer", move || {
                    let opened = plx_platform::tv::youtube::watch(&video);
                    say(&reply, RequestsReply::Trailer { opened });
                });
                if !spawned {
                    say(&back, RequestsReply::Trailer { opened: false });
                }
            }
            RequestsCmd::TrailerClip { source, kind, tmdb, hex, title, year, videos, reply } => {
                let back = reply.clone();
                let spawned = plx_base::task::spawn_small("trailer-clip", move || {
                    let named = tmdb != 0 || !hex.is_empty();
                    let clip = trailer_from(source, named, || plex_trailer(kind, tmdb, &hex), || yattee_trailer(kind, tmdb, &title, year, &videos));
                    // The page keeps its art in silence when no trailer is found; the log says so.
                    plx_base::eventlog::log(&format!(
                        "trailer: {source:?} {kind:?}/{tmdb} {}",
                        if clip.is_some() { "found" } else { "none" }
                    ));
                    say(&reply, RequestsReply::TrailerClip { source, kind, tmdb, clip });
                });
                if !spawned {
                    say(&back, RequestsReply::TrailerClip { source, kind, tmdb, clip: None });
                }
            }
            RequestsCmd::Request { kind, tmdb, seasons, reply } => run(SeerrJob::Request { kind, tmdb, seasons }, reply),
            RequestsCmd::Browse { filter, sort, page, gen, reply } => run(SeerrJob::Browse { filter, sort, page, gen }, reply),
            RequestsCmd::Art { reply } => say(&reply, RequestsReply::Art(self.stores.watchlist.view().art_server())),
            RequestsCmd::Genres { kind, reply } => run(SeerrJob::Genres { kind }, reply),
            RequestsCmd::Mdblist { reply } => say(&reply, RequestsReply::Mdblist(mdblist::setup())),
            RequestsCmd::List { key, skip, reply } => run(SeerrJob::List { key, skip }, reply),
            RequestsCmd::Keywords { query, page, gen, reply } => run(SeerrJob::Keywords { query, page, gen }, reply),
            RequestsCmd::Progress { order, reply } => progress_worker(ProgressJob::Title(order), reply),
            RequestsCmd::ProgressList { gen, kind, reply } => progress_worker(ProgressJob::List { gen, kind }, reply),
            RequestsCmd::Scores { kind, tmdb, reply } => run(SeerrJob::Scores { kind, tmdb }, reply),
            RequestsCmd::Watched { reply } => watched_worker(reply),
            RequestsCmd::Mark { kind, tmdb, watched, reply } => mark_worker(kind, tmdb, watched, reply),
            RequestsCmd::Feedback(change) => feedback_write(change),
        }
    }

    /// Prepare the Requests page while the app is idle: once the app has settled, ask for the
    /// answers the page opens on, then warm the first posters one per frame. Never while something
    /// is playing or starting to.
    pub(crate) fn requests_warm(&mut self, d: &Dispatcher<AppHost>, tick: Tick) {
        self.warm_requests_posters();
        if tick.ms < WARM_AFTER_MS || tick.ms.wrapping_sub(self.requests_warm.last_ms) < WARM_EVERY_MS {
            return;
        }
        self.requests_warm.last_ms = tick.ms;
        // Defer disk I/O until startup has settled, even if Requests itself is never opened.
        if self.requests_warm.last_expiry_ms.is_none_or(|ms| tick.ms.wrapping_sub(ms) >= CACHE_EXPIRY_EVERY_MS)
            && expire_request_cache()
        {
            self.requests_warm.last_expiry_ms = Some(tick.ms);
        }
        let Ok(key) = key_now() else { return };
        if self.requests_warm.started.as_ref() == Some(&key) || playback_busy(d) {
            return;
        }
        open_hub(&key, None);
        self.requests_warm.started = Some(key);
    }

    /// Hand the poster cache the first posters of the held answers, the way the page will ask for
    /// them, so they are decoded before the page is opened.
    fn warm_requests_posters(&mut self) {
        if self.requests_warm.started.is_none() {
            return;
        }
        let generation = HUB.generation();
        if generation != self.requests_warm.posters_from {
            let Some(server) = self.stores.watchlist.view().art_server() else { return };
            let posters = HUB
                .first_posters(WARM_ROWS, WARM_PER_ROW, seerr_cache::now())
                .iter()
                .filter_map(|url| {
                    let facts = plx_ui::tile::TileFacts { src: server.raw(), thumb: url, ..Default::default() };
                    let (srv, path, w, h) = plx_ui::widgets::card_art_request(&plx_ui::widgets::Art::Poster(Some(facts)))?;
                    Some((srv, path.to_owned(), w, h))
                })
                .collect();
            let warm = &mut self.requests_warm;
            warm.posters_from = generation;
            warm.posters = posters;
            warm.tries = 0;
        }
        let warm = &mut self.requests_warm;
        let Some((srv, path, w, h)) = warm.posters.first() else { return };
        match plx_ui::tex::warm_ahead_on(*srv, path, *w, *h, false) {
            plx_ui::tex::Warm::Full if warm.tries + 1 < WARM_TRIES => warm.tries += 1,
            _ => {
                warm.posters.remove(0);
                warm.tries = 0;
            }
        }
    }
}

/// Save one change to the seated profile's title feedback. The change is applied to the record the
/// profile holds when the write runs, not to the page's copy, so a page that is behind loses nothing.
fn feedback_write(change: plx_plex::plex::session::FeedbackChange) {
    let Some(write) = plx_plex::plex::session::ProfileWrite::capture() else { return };
    let now = seerr_cache::now();
    let _ = plx_base::storage_worker::submit_retained(move || {
        plx_plex::plex::session::persist_profile_title_feedback(&write, &change, now);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn seat(user: &str) -> Seat {
        Seat::Seated { user: user.into(), stamp: "account".into() }
    }

    #[test]
    fn feedback_changes_from_two_stale_pages_both_land() {
        use plx_plex::plex::session::{self, FeedbackChange, Signal};
        let _serial = plx_base::testlock::serial();
        let temp = session::TempSession::new("feedback-two-stale-pages");
        let stamp = temp.seated("kid", "account-token");
        let seat = Seat::Seated { user: "kid".into(), stamp };
        // Each page made its change from a copy that holds neither of the two.
        feedback_write(FeedbackChange::Record { kind: Kind::Movie, tmdb: 1, signal: Signal::NotInterested });
        feedback_write(FeedbackChange::Record { kind: Kind::Tv, tmdb: 2, signal: Signal::Watched });
        feedback_write(FeedbackChange::ShowWatched(true));
        plx_base::storage_worker::drain_for_test();

        let held = session::own_title_feedback(&session::load(), &seat);
        assert!(held.has(1, Kind::Movie, Signal::NotInterested));
        assert!(held.has(2, Kind::Tv, Signal::Watched));
        assert!(held.show_watched);
    }

    #[test]
    fn watched_cache_hits_expires_and_clears() {
        let slot = Mutex::new(None);
        assert!(watched_held(&slot, &seat("a"), 100).is_none());
        watched_keep(&slot, seat("a"), 100, Arc::new(WatchedSet::new()));
        assert!(watched_held(&slot, &seat("a"), 100 + WATCHED_TTL_SECS - 1).is_some());
        assert!(watched_held(&slot, &seat("a"), 100 + WATCHED_TTL_SECS).is_none());
        watched_clear(&slot);
        assert!(watched_held(&slot, &seat("a"), 100).is_none());
    }

    #[test]
    fn another_seat_never_receives_the_watched_set() {
        let slot = Mutex::new(None);
        watched_keep(&slot, seat("a"), 100, Arc::new(WatchedSet::new()));
        assert!(watched_held(&slot, &seat("b"), 100).is_none(), "another profile");
        let other_account = Seat::Seated { user: "a".into(), stamp: "other".into() };
        assert!(watched_held(&slot, &other_account, 100).is_none(), "the same profile of another sign-in");
        assert!(watched_held(&slot, &Seat::Unseated, 100).is_none(), "nobody seated");
        assert!(watched_held(&slot, &seat("a"), 100).is_some(), "the owner still has it");
        let empty = Mutex::new(None);
        watched_keep(&empty, Seat::Unseated, 100, Arc::new(WatchedSet::new()));
        assert!(watched_held(&empty, &Seat::Unseated, 100).is_none(), "an unseated read is not held");
    }

    #[test]
    fn seerr_scores_win_and_discover_fills_gaps() {
        // A show: Seerr has the critics score and no IMDb; Discover has both and only fills IMDb.
        let seerr = Scores { rt_critic: Some(88), ..Scores::default() };
        let discover = Scores { imdb: Some(78), rt_critic: Some(50), ..Scores::default() };
        let merged = scores_filled(seerr, || Some(discover));
        assert_eq!((merged.imdb, merged.rt_critic), (Some(78), Some(88)));
        // A movie with only IMDb gets the critics score from Discover.
        let merged = scores_filled(Scores { imdb: Some(70), ..Scores::default() }, || Some(discover));
        assert_eq!((merged.imdb, merged.rt_critic), (Some(70), Some(50)));
    }

    #[test]
    fn discover_is_asked_only_when_seerr_leaves_a_gap() {
        let complete = Scores { imdb: Some(70), rt_critic: Some(88), ..Scores::default() };
        assert_eq!(scores_filled(complete, || panic!("Seerr had both scores")), complete);
        let none = Scores::default();
        assert_eq!(scores_filled(none, || None), none, "no Discover match leaves Seerr's answer");
    }

    #[test]
    fn marks_are_written_in_the_order_asked_by_one_worker() {
        let queue = Mutex::new(MarkQueue { jobs: VecDeque::new(), draining: false });
        let (tx, rx) = channel();
        let job = |tmdb, watched| MarkJob { kind: Kind::Movie, tmdb, watched, reply: tx.clone() };
        assert!(mark_enqueue(&queue, job(1, true)), "the first mark starts the worker");
        assert!(!mark_enqueue(&queue, job(1, false)), "an Undo waits behind it");
        let mut written = Vec::new();
        mark_drain(&queue, |done| {
            written.push((done.tmdb, done.watched));
            if written.len() == 1 {
                // asked while the first write is out: queued behind the Undo, no second worker
                assert!(!mark_enqueue(&queue, job(2, true)));
            }
            true
        });
        assert_eq!(written, [(1, true), (1, false), (2, true)]);
        let answers: Vec<_> = rx.try_iter().collect();
        assert!(matches!(
            answers.as_slice(),
            [
                RequestsReply::Marked { tmdb: 1, watched: true, written: true, .. },
                RequestsReply::Marked { tmdb: 1, watched: false, written: true, .. },
                RequestsReply::Marked { tmdb: 2, watched: true, written: true, .. },
            ]
        ));
        assert!(mark_enqueue(&queue, job(3, true)), "an empty queue needs a worker again");
    }

    #[test]
    fn a_title_that_is_said_to_be_there_is_looked_for_once_in_a_while() {
        let (start, soon) = (1_000, 1_000 + SEEK_EVERY_SECS / 2);
        let mut last = None;
        assert!(may_seek(&mut last, (Kind::Movie, 7), start));
        assert!(!may_seek(&mut last, (Kind::Movie, 7), soon), "the page asks every few seconds");
        assert!(may_seek(&mut last, (Kind::Tv, 7), soon), "another title does not wait for it");
        assert!(may_seek(&mut last, (Kind::Tv, 7), soon + SEEK_EVERY_SECS));
        assert!(may_seek(&mut last, (Kind::Tv, 7), 5), "a clock set back does not hold the look up");
    }

    struct CountingYattee(std::cell::Cell<u32>);

    impl plx_plex::plex::yattee::Transport for CountingYattee {
        fn get(&self, _: &plx_plex::plex::session::YatteeLink, path: &str) -> Result<plx_plex::plex::yattee::Reply, plx_plex::plex::yattee::TransportError> {
            self.0.set(self.0.get() + 1);
            // every video is a trailer-sized one with a relayed 1080p picture and sound; every search finds the official upload
            let body = if path.starts_with("/api/v1/search") {
                serde_json::json!([{"type": "video", "videoId": "abcdefghijk", "title": "Hush | Official Trailer", "author": "Universal Pictures", "lengthSeconds": 90}])
            } else {
                serde_json::json!({"title": "Hush | Official Trailer", "lengthSeconds": 90, "adaptiveFormats": [
                    {"container": "mp4", "type": "video/mp4; codecs=\"avc1.640028\"", "height": 1080, "bitrate": "1274820", "url": "https://y.example.net/proxy/relay?v"},
                    {"container": "m4a", "type": "audio/m4a; codecs=\"mp4a.40.2\"", "height": 0, "bitrate": "129527", "url": "https://y.example.net/proxy/relay?a"}]})
            };
            Ok(plx_plex::plex::yattee::Reply { status: 200, body: body.to_string().into_bytes() })
        }
    }

    #[test]
    fn a_split_clip_plays_at_the_woven_address_and_has_no_clip_when_there_is_none() {
        let clip = || discover_titles::Clip { title: "T".into(), master: "https://y/v".into(), split: Some(("https://y/v".into(), "https://y/a".into())) };
        let sharp = woven(clip(), |v, a| Some(format!("http://127.0.0.1:1/{v}|{a}"))).unwrap();
        assert_eq!((sharp.master.as_str(), sharp.split), ("http://127.0.0.1:1/https://y/v|https://y/a", None));
        assert_eq!(woven(clip(), |_, _| None), None, "the 360p file is not a fallback");
        let plain = discover_titles::Clip { title: "T".into(), master: "https://p/m.m3u8".into(), split: None };
        assert_eq!(woven(plain.clone(), |_, _| panic!("nothing to weave")), Some(plain));
    }

    fn yattee_link(enabled: bool) -> plx_plex::plex::session::YatteeLink {
        plx_plex::plex::session::YatteeLink { url: "https://y.example.net".into(), username: "u".into(), password: "p".into(), enabled }
    }

    #[test]
    fn a_switched_off_or_unfinished_link_asks_the_server_nothing() {
        let server = CountingYattee(Default::default());
        let unfinished = plx_plex::plex::session::YatteeLink { password: String::new(), ..yattee_link(true) };
        for link in [yattee_link(false), unfinished, Default::default()] {
            assert_eq!(yattee_clip(&link, &server, Kind::Movie, 0, "Off Title", 2024, &[], 1_000), None);
        }
        assert_eq!(server.0.get(), 0);
    }

    #[test]
    fn a_found_trailer_is_held_for_hours_and_a_miss_for_minutes() {
        let server = CountingYattee(Default::default());
        let ask = |title: &str, now: u64| yattee_clip(&yattee_link(true), &server, Kind::Movie, 0, title, 2024, &[], now);
        let clip = ask("Hush", 1_000).expect("the official upload");
        assert_eq!(clip.master, "https://y.example.net/proxy/relay?v");
        let spent = server.0.get();
        assert_eq!(ask("Hush", 1_000 + YATTEE_CLIP_SECS - 1), Some(clip), "held: no call");
        assert_eq!(server.0.get(), spent);
        assert!(ask("Hush", 1_000 + YATTEE_CLIP_SECS).is_some());
        assert!(server.0.get() > spent, "expired: asked again, before the relay's own six hours");
        // a title the search cannot match is a miss, and is not searched for again at once
        assert_eq!(ask("Quiet Place", 5_000), None);
        let spent = server.0.get();
        assert_eq!(ask("Quiet Place", 5_000 + CLIP_MISS_SECS - 1), None);
        assert_eq!(server.0.get(), spent);
    }

    #[test]
    fn a_source_that_could_not_be_asked_is_asked_again_by_the_next_page() {
        static HELD: HeldClips = Mutex::new(Vec::new());
        let clip = discover_titles::Clip { title: "T".into(), master: "https://cdn/t".into(), split: None };
        let ask = |answer: Result<Option<discover_titles::Clip>, ()>| held_clip(&HELD, 100, "0:1".into(), 1_000, || answer);
        assert_eq!(ask(Err(())), None);
        assert_eq!(ask(Ok(Some(clip.clone()))), Some(clip.clone()), "nothing was held for the failure");
        assert_eq!(ask(Ok(None)), Some(clip), "held");
    }

    #[test]
    fn a_trailer_plex_has_only_in_standard_definition_is_no_trailer() {
        let master = "https://vod.plexvideos.com/t/a/main.m3u8";
        let list = |raster: &str| format!("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=900000,CODECS=\"mp4a.40.2,avc1.4D401F\",RESOLUTION={raster}\nhttps://vod.plexvideos.com/t/a/v0.m3u8\n");
        assert!(!sharp(master, &list("854x480")));
        assert!(sharp(master, &list("1920x800")));
        assert!(sharp(master, "not a playlist"), "the player's own read decides");
    }

    #[test]
    fn a_source_asks_only_itself_and_plex_only_for_a_title_it_can_name() {
        let clip = |name: &str| Some(discover_titles::Clip { title: name.into(), master: format!("https://{name}"), split: None });
        let asked = std::cell::Cell::new((0, 0));
        let from = |source, named| {
            asked.set((0, 0));
            let got = trailer_from(source, named, || { asked.set((asked.get().0 + 1, asked.get().1)); clip("plex") }, || { asked.set((asked.get().0, asked.get().1 + 1)); clip("youtube") });
            (got.map(|c| c.title), asked.get())
        };
        assert_eq!(from(TrailerSource::Plex, true), (Some("plex".into()), (1, 0)));
        assert_eq!(from(TrailerSource::Yattee, true), (Some("youtube".into()), (0, 1)));
        assert_eq!(from(TrailerSource::Plex, false), (None, (0, 0)));
    }
}
