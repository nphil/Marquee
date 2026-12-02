//! **MDBList's HTTP API** (<https://api.mdblist.com>), as far as the Discover page needs it: the scores
//! it holds for a title (IMDb, Rotten Tomatoes, Metacritic, Letterboxd), the lists a viewer follows, and
//! the check that a key works. The contract is MDBList's published OpenAPI description:
//!
//! * the key travels as `?apikey=`; a missing or wrong one answers `401`, a blocked account or a
//!   supporter-only feature `403`, an unknown list `404`;
//! * `GET /user` answers the account's name, plan and how many calls it has used today;
//! * `POST /tmdb/movie/` with `{"ids":[…]}` (at most [`BATCH`]) answers one media object per known
//!   title, each with a `ratings` array of `{source, value, score, votes}`;
//! * `GET /lists/{id}` and `/lists/{user}/{slug}` answer a list's name, `…/items` its titles,
//!   `{movies, shows}` with each title's TMDB id under `ids`, and `next_cursor` while more follow;
//! * a free key has 1,000 calls a day (reset at 00:00 UTC) and every key 1,000 in any five minutes;
//!   `429` answers `Daily API limit exceeded!` or `API rate limit exceeded!`.
//!
//! The module is pure but for [`CurlTransport`]: everything else takes a [`Transport`], so the tests
//! drive the flows against a fake. The key only ever goes in the query of the one request the
//! transport makes: no value here holds it, [`Request`] does not carry it, and nothing logs a URL.
//!
//! **Every call is counted** ([`Budget`]): the day's calls are kept below the free allowance, a `429`
//! holds all calls until the allowance is back, and a refused call never reaches the network.

use super::bazarr::{enc, int, text};
pub use super::bazarr::TransportError;
use super::seerr::{tenths, Kind};
use super::session::ListEntry;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Mutex;

/// Where MDBList answers.
pub const HOST: &str = "https://api.mdblist.com";

/// Most ids one batch call takes: MDBList's own limit.
pub const BATCH: usize = 200;

// ---- transport -----------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Get,
    Post,
}

/// One request: `path` starts with `/` and carries its own query (never the key); `json` is a POST's body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub verb: Verb,
    pub path: String,
    pub json: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
}

pub trait Transport {
    /// Send `request` with the API key `key`.
    fn send(&self, key: &str, request: &Request) -> Result<Reply, TransportError>;
}

/// The real transport: libcurl through the `net` layer, verified against the TV's trust store and,
/// when that cannot verify the chain, the bundled public roots (as Seerr's).
pub struct CurlTransport {
    base: String,
}

impl CurlTransport {
    pub fn live() -> Self {
        Self { base: HOST.into() }
    }

    /// MDBList's stand-in at `base`: the simulator's loopback mock.
    pub fn at(base: &str) -> Self {
        Self { base: base.trim_end_matches('/').into() }
    }
}

impl Transport for CurlTransport {
    fn send(&self, key: &str, request: &Request) -> Result<Reply, TransportError> {
        use plx_net::net::{self, RequestError, Tls};
        let join = if request.path.contains('?') { '&' } else { '?' };
        let url = format!("{}{}{join}apikey={}", self.base, request.path, enc(key));
        let mut headers = vec!["Accept: application/json".to_string()];
        let body = request.json.as_ref().map(|json| {
            headers.push("Content-Type: application/json".to_string());
            json.clone().into_bytes()
        });
        let verb = match request.verb {
            Verb::Get => "GET",
            Verb::Post => "POST",
        };
        let reply = |resp: net::Resp| Reply { status: resp.status, body: resp.body };
        let failure = match net::request_evidence(&url, &headers, verb, body.as_deref(), net::API, false, Some(MAX_BODY), None) {
            Ok(resp) => return Ok(reply(resp)),
            Err(failure) => failure,
        };
        if failure.untrusted_chain().is_some() {
            let bundle = plx_base::paths::app_dir().join(net::keypin::ROOTS_FILE);
            if let Some(path) = bundle.to_str().filter(|_| bundle.is_file()) {
                if let Some(resp) = net::request_tls(&url, &headers, verb, body.as_deref(), net::API, false, Some(MAX_BODY), Tls::CaBundle(path)) {
                    return Ok(reply(resp));
                }
            }
        }
        match failure.cause {
            RequestError::TimedOut => Err(TransportError::TimedOut),
            RequestError::Transport => Err(TransportError::Unreachable),
        }
    }
}

/// The biggest body read: a batch of 200 titles with their ratings, or a thousand list entries.
const MAX_BODY: usize = 4 * 1024 * 1024;

// ---- why a call did not produce what was asked ------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MdbError {
    /// No key set.
    NotSet,
    Unreachable,
    TimedOut,
    /// MDBList refused the key.
    BadKey,
    /// The account may not do that: a blocked account, a private list, a supporter-only feature.
    Forbidden,
    /// No such list.
    NotFound,
    /// The day's calls are spent (or the share this app keeps below MDBList's own limit): back at 00:00 UTC.
    DailyLimit,
    /// Too many calls in a short while: a few minutes.
    Busy,
    /// It answered, but not like MDBList.
    NotMdblist,
    /// MDBList failed (a `5xx`).
    Down,
}

/// What the Discover page says when MDBList cannot be used: one word per cause the viewer can act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The key does not work: check it in Settings.
    Key,
    /// The day's allowance is spent.
    Limit,
    /// MDBList did not answer, or answered wrongly.
    Down,
}

impl Fault {
    pub fn of(error: MdbError) -> Self {
        match error {
            MdbError::NotSet | MdbError::BadKey | MdbError::Forbidden => Fault::Key,
            MdbError::DailyLimit | MdbError::Busy => Fault::Limit,
            MdbError::Unreachable | MdbError::TimedOut | MdbError::NotFound | MdbError::NotMdblist | MdbError::Down => Fault::Down,
        }
    }
}

// ---- the scores ----------------------------------------------------------------------------------

/// The scores of one title from the sources MDBList carries; each may be missing. A score of 0 is a
/// source with nothing to say: MDBList sends 0 or null for a title it has no score of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ratings {
    /// IMDb, tenths (78 is 7.8).
    #[serde(default, rename = "i", skip_serializing_if = "Option::is_none")]
    pub imdb: Option<u16>,
    /// Rotten Tomatoes critics, percent.
    #[serde(default, rename = "t", skip_serializing_if = "Option::is_none")]
    pub tomatoes: Option<u8>,
    /// Rotten Tomatoes audience, percent.
    #[serde(default, rename = "a", skip_serializing_if = "Option::is_none")]
    pub audience: Option<u8>,
    #[serde(default, rename = "m", skip_serializing_if = "Option::is_none")]
    pub metacritic: Option<u8>,
    /// Letterboxd, percent (stars times 20).
    #[serde(default, rename = "l", skip_serializing_if = "Option::is_none")]
    pub letterboxd: Option<u8>,
}

/// A positive number a rating entry carries under `key` (as a number or a numeric string).
fn positive(entry: &Value, key: &str) -> Option<f64> {
    let n = match entry.get(key)? {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse().ok()?,
        _ => return None,
    };
    (n.is_finite() && n > 0.0).then_some(n)
}

/// A 0-100 score: the entry's normalised `score`, else its `value` when that is out of a hundred.
fn percent(entry: &Value) -> Option<u8> {
    [positive(entry, "score"), positive(entry, "value")]
        .into_iter()
        .flatten()
        .find(|n| *n <= 100.0)
        .map(|n| n.round() as u8)
}

impl Ratings {
    pub fn is_empty(&self) -> bool {
        *self == Ratings::default()
    }

    /// The scores of a media object: its `ratings` array, entries `{source, value, score}`.
    pub fn of(media: &Value) -> Self {
        let mut ratings = Self::default();
        let Some(entries) = media.get("ratings").and_then(Value::as_array) else { return ratings };
        for entry in entries {
            match entry.get("source").and_then(Value::as_str).unwrap_or("") {
                // `score` is the stars out of ten times ten: 8.6 is 86.
                "imdb" => {
                    ratings.imdb = positive(entry, "score")
                        .filter(|n| *n <= 100.0)
                        .map(|n| n.round() as u16)
                        .or_else(|| positive(entry, "value").filter(|n| *n <= 10.0).map(tenths))
                }
                "tomatoes" => ratings.tomatoes = percent(entry),
                "popcorn" | "tomatoesaudience" => ratings.audience = percent(entry),
                "metacritic" => ratings.metacritic = percent(entry),
                // Only `score` reads the same in every answer: `value` is out of ten in a batch and out of five in a single title's.
                "letterboxd" => ratings.letterboxd = positive(entry, "score").filter(|n| *n <= 100.0).map(|n| n.round() as u8),
                _ => {}
            }
        }
        ratings
    }
}

/// The lowest score a title may have from each source for the listing to keep it. A title with no
/// score from a source with a floor does not clear it: it cannot be said to be at least that good.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Floors {
    /// IMDb, tenths (70 is 7.0).
    pub imdb: Option<u8>,
    /// Rotten Tomatoes critics, percent.
    pub tomatoes: Option<u8>,
    pub metacritic: Option<u8>,
}

impl Floors {
    pub fn is_empty(&self) -> bool {
        *self == Floors::default()
    }

    /// How many floors are set.
    pub fn count(&self) -> usize {
        usize::from(self.imdb.is_some()) + usize::from(self.tomatoes.is_some()) + usize::from(self.metacritic.is_some())
    }

    pub fn clears(&self, ratings: &Ratings) -> bool {
        self.imdb.is_none_or(|min| ratings.imdb.is_some_and(|score| score >= u16::from(min)))
            && self.tomatoes.is_none_or(|min| ratings.tomatoes.is_some_and(|score| score >= min))
            && self.metacritic.is_none_or(|min| ratings.metacritic.is_some_and(|score| score >= min))
    }
}

// ---- lists ---------------------------------------------------------------------------------------

/// A list on MDBList, by the address it is read at: its number (`1234`) or its owner and name
/// (`user/slug`), always one of the two and always made of characters a path may carry.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ListRef(String);

/// Characters a user name or a list's slug is made of.
fn name_part(part: &str) -> bool {
    !part.is_empty() && part.len() <= 80 && part != "." && part != ".." && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

impl ListRef {
    /// A list as a viewer names it: `1234`, `user/slug`, or the address of its page
    /// (`https://mdblist.com/lists/user/slug`, with or without the scheme, `www.` or a trailing slash).
    pub fn parse(typed: &str) -> Option<Self> {
        let typed = typed.trim();
        let typed = typed.split(['?', '#']).next().unwrap_or("").trim_end_matches('/');
        let rest = ["https://", "http://", ""]
            .iter()
            .find_map(|scheme| typed.strip_prefix(scheme))
            .unwrap_or(typed);
        let rest = rest.strip_prefix("www.").unwrap_or(rest);
        let path = match rest.strip_prefix("mdblist.com/") {
            Some(path) => path.strip_prefix("lists/")?,
            None => rest.strip_prefix("lists/").unwrap_or(rest),
        };
        let parts: Vec<&str> = path.split('/').collect();
        match parts.as_slice() {
            [id] if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) => {
                id.parse::<u32>().ok().filter(|id| *id > 0).map(|id| Self(id.to_string()))
            }
            [user, slug] if name_part(user) && name_part(slug) => Some(Self(format!("{user}/{slug}"))),
            _ => None,
        }
    }

    /// The form the link keeps it in: `1234` or `user/slug`.
    pub fn key(&self) -> &str {
        &self.0
    }

    /// A list kept by [`ListRef::key`]; `None` for anything that is not one.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::parse(key).filter(|list| list.0 == key)
    }

    fn path(&self) -> String {
        match self.0.split_once('/') {
            Some((user, slug)) => format!("/lists/{}/{}", enc(user), enc(slug)),
            None => format!("/lists/{}", self.0),
        }
    }
}

/// A list's own facts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListInfo {
    pub name: String,
    /// The MDBList user the list belongs to.
    pub owner: String,
}

/// One title of a list: what Seerr is asked for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListItem {
    pub kind: Kind,
    pub tmdb: u32,
}

/// Titles a list call answers at once: MDBList's own largest.
pub const LIST_CHUNK: u32 = 1000;

/// One call's titles of a list, in the list's order, and the offset the next call goes on from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListPage {
    pub items: Vec<ListItem>,
    pub next: Option<u32>,
}

/// What MDBList says about the key's owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub name: String,
    /// The calls the key may make a day.
    pub daily: u32,
    /// The calls made today (by anything using the key).
    pub used: u32,
    /// How many lists of the account's own the plan lets Discover follow, and how many of other users'.
    pub own_lists: u32,
    pub external_lists: u32,
}

/// What the Discover page needs to know when it opens.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Setup {
    /// Switched on and a key held: the Refine sheet offers MDBList's filters and sorts.
    pub ready: bool,
    /// Why it cannot be used just now, when it was tried and failed.
    pub fault: Option<Fault>,
    /// The lists the viewer follows, in the order they were added.
    pub lists: Vec<ListEntry>,
}

impl Setup {
    /// MDBList's rows are on offer: switched on and working as far as is known.
    pub fn usable(&self) -> bool {
        self.ready && self.fault.is_none()
    }
}

// ---- the budget of calls -----------------------------------------------------------------------------

/// What a free MDBList plan lets an account follow: lists of its own, and lists of other users.
pub const FREE_OWN_LISTS: u32 = 4;
pub const FREE_EXTERNAL_LISTS: u32 = 1;

/// Free keys may make this many calls a day.
const DAILY_FREE: u32 = 1000;
/// The share of the allowance this app uses, so that nothing else using the key finds it spent.
const DAILY_SHARE_PERCENT: u32 = 90;
/// How long a `429` for the short window holds calls.
const BUSY_HOLD_SECS: u64 = 300;
const DAY_SECS: u64 = 86_400;

/// How many calls the day has had and whether MDBList asked for quiet. It is the one place that
/// decides whether a call may go out; its numbers are kept with the scores ([`super::mdblist_cache`])
/// so that a restart does not forget the day.
pub struct Budget {
    state: Mutex<BudgetState>,
}

struct BudgetState {
    /// The UTC day (days since 1970) `calls` counts.
    day: u64,
    calls: u32,
    /// The key's daily allowance, as MDBList last said (`/user`).
    daily: u32,
    /// No calls until this Unix second, and why.
    hold: Option<(u64, MdbError)>,
}

impl Budget {
    pub const fn new() -> Self {
        Self { state: Mutex::new(BudgetState { day: 0, calls: 0, daily: DAILY_FREE, hold: None }) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BudgetState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Start of the budget's new day when `now` is one: the count and the hold of the old day go.
    fn rolled(state: &mut BudgetState, now: u64) {
        let day = now / DAY_SECS;
        if state.day != day {
            state.day = day;
            state.calls = 0;
            state.hold = state.hold.filter(|(until, _)| *until > now);
        }
    }

    /// Reserve one call at `now` (Unix seconds), or say why none may go out.
    pub fn admit(&self, now: u64) -> Result<(), MdbError> {
        let mut state = self.lock();
        Self::rolled(&mut state, now);
        if let Some((until, why)) = state.hold {
            if now < until {
                return Err(why);
            }
            state.hold = None;
        }
        if state.calls >= state.daily * DAILY_SHARE_PERCENT / 100 {
            return Err(MdbError::DailyLimit);
        }
        state.calls += 1;
        Ok(())
    }

    /// MDBList answered `429`: hold every call until the allowance is back.
    pub fn refused(&self, now: u64, why: MdbError) {
        let mut state = self.lock();
        Self::rolled(&mut state, now);
        let until = match why {
            MdbError::DailyLimit => (now / DAY_SECS + 1) * DAY_SECS,
            _ => now + BUSY_HOLD_SECS,
        };
        state.hold = Some((until, why));
    }

    /// Take over what MDBList says the key has used (`/user`): never fewer than counted here.
    pub fn learned(&self, now: u64, daily: u32, used: u32) {
        let mut state = self.lock();
        Self::rolled(&mut state, now);
        if daily > 0 {
            state.daily = daily;
        }
        state.calls = state.calls.max(used);
    }

    /// The calls of `now`'s day counted so far, and that day.
    pub fn counted(&self, now: u64) -> (u64, u32) {
        let mut state = self.lock();
        Self::rolled(&mut state, now);
        (state.day, state.calls)
    }

    /// Start from what an earlier run counted. Only the same UTC day's count is kept.
    pub fn restore(&self, now: u64, day: u64, calls: u32) {
        let mut state = self.lock();
        Self::rolled(&mut state, now);
        if state.day == day {
            state.calls = state.calls.max(calls);
        }
    }

    /// Forget everything: the key changed, so what was counted and held was another account's.
    pub fn reset(&self) {
        *self.lock() = BudgetState { day: 0, calls: 0, daily: DAILY_FREE, hold: None };
    }
}

impl Default for Budget {
    fn default() -> Self {
        Self::new()
    }
}

// ---- the calls ---------------------------------------------------------------------------------------

/// One run of calls under one key. Every call is admitted by the budget first.
pub struct Mdblist<'a, T: Transport> {
    key: &'a str,
    http: &'a T,
    budget: &'a Budget,
    /// The time, in Unix seconds.
    now: &'a (dyn Fn() -> u64 + Sync),
}

impl<'a, T: Transport> Mdblist<'a, T> {
    pub fn new(key: &'a str, http: &'a T, budget: &'a Budget, now: &'a (dyn Fn() -> u64 + Sync)) -> Self {
        Self { key, http, budget, now }
    }

    fn send(&self, request: Request) -> Result<Value, MdbError> {
        if self.key.is_empty() {
            return Err(MdbError::NotSet);
        }
        let now = (self.now)();
        self.budget.admit(now)?;
        let reply = self.http.send(self.key, &request).map_err(|e| match e {
            TransportError::Unreachable => MdbError::Unreachable,
            TransportError::TimedOut => MdbError::TimedOut,
        })?;
        match reply.status {
            200..=299 => serde_json::from_slice(&reply.body).map_err(|_| MdbError::NotMdblist),
            401 => Err(MdbError::BadKey),
            // MDBList refuses an unknown key with a 403 and {"error":"Invalid API key"}; any other 403 is the account's or the site's own refusal.
            403 if body_says(&reply.body, "api key") => Err(MdbError::BadKey),
            403 => Err(MdbError::Forbidden),
            404 => Err(MdbError::NotFound),
            429 => {
                let why = if body_says(&reply.body, "daily") { MdbError::DailyLimit } else { MdbError::Busy };
                self.budget.refused(now, why);
                Err(why)
            }
            500..=599 => Err(MdbError::Down),
            _ => Err(MdbError::NotMdblist),
        }
    }

    fn get(&self, path: String) -> Result<Value, MdbError> {
        self.send(Request { verb: Verb::Get, path, json: None })
    }

    /// `GET /user`: the key's owner, and the calls the key has used today.
    pub fn account(&self) -> Result<Account, MdbError> {
        let v = self.get("/user".into())?;
        let name = text(&v, "username");
        if name.is_empty() {
            return Err(MdbError::NotMdblist);
        }
        let daily = u32::try_from(int(&v, "api_requests")).unwrap_or(0);
        let used = u32::try_from(int(&v, "api_requests_count")).unwrap_or(0);
        self.budget.learned((self.now)(), daily, used);
        // the plan's own words; a free plan's numbers when an answer lacks them
        let limit = |key: &str, free: u32| v.get("limits").and_then(|l| l.get(key)).and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).unwrap_or(free);
        Ok(Account { name, daily, used, own_lists: limit("lists", FREE_OWN_LISTS), external_lists: limit("external_lists", FREE_EXTERNAL_LISTS) })
    }

    /// The scores of up to [`BATCH`] titles in one call, by TMDB id. A title MDBList does not know is
    /// left out of the answer.
    pub fn ratings(&self, kind: Kind, ids: &[u32]) -> Result<Vec<(u32, Ratings)>, MdbError> {
        let media = match kind {
            Kind::Movie => "movie",
            Kind::Tv => "show",
        };
        let body = json!({ "ids": ids }).to_string();
        let v = self.send(Request { verb: Verb::Post, path: format!("/tmdb/{media}/"), json: Some(body) })?;
        let found = v.as_array().ok_or(MdbError::NotMdblist)?;
        Ok(found.iter().filter_map(|media| Some((media_tmdb(media)?, Ratings::of(media)))).collect())
    }

    /// `GET /lists/…`: the list's name. A list the key may not read is [`MdbError::NotFound`] or
    /// [`MdbError::Forbidden`].
    pub fn list_info(&self, list: &ListRef) -> Result<ListInfo, MdbError> {
        let v = self.get(list.path())?;
        let one = v.as_array().and_then(|all| all.first()).unwrap_or(&v);
        let name = text(one, "name");
        if name.trim().is_empty() {
            return Err(MdbError::NotMdblist);
        }
        Ok(ListInfo { name, owner: text(one, "user_name") })
    }

    /// One call's titles of a list, from title number `offset` on (the `next` of the call before).
    pub fn list_items(&self, list: &ListRef, offset: u32) -> Result<ListPage, MdbError> {
        let v = self.get(format!("{}/items?limit={LIST_CHUNK}&offset={offset}", list.path()))?;
        if !v.is_object() {
            return Err(MdbError::NotMdblist);
        }
        let entries = |key: &str| v.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let side = |key: &str, kind: Kind| -> Vec<(i64, ListItem)> {
            entries(key)
                .iter()
                .enumerate()
                .filter_map(|(at, entry)| {
                    let tmdb = list_tmdb(entry)?;
                    // A mixed list keeps its own order across the two kinds by `rank`.
                    let rank = entry.get("rank").and_then(Value::as_i64).unwrap_or(at as i64 + 1);
                    Some((rank, ListItem { kind, tmdb }))
                })
                .collect()
        };
        let mut items = side("movies", Kind::Movie);
        items.extend(side("shows", Kind::Tv));
        items.sort_by_key(|(rank, _)| *rank);
        // The offset counts every entry the call answered, also one without a TMDB id.
        let answered = u32::try_from(entries("movies").len() + entries("shows").len()).unwrap_or(u32::MAX);
        let more = v.get("pagination").and_then(|p| p.get("has_more")).and_then(Value::as_bool).unwrap_or(false);
        let next = (more && answered > 0).then(|| offset.saturating_add(answered));
        Ok(ListPage { items: items.into_iter().map(|(_, item)| item).collect(), next })
    }
}

/// Whether the `error` of an answer's body names `word` (without case).
fn body_says(body: &[u8], word: &str) -> bool {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("error").and_then(Value::as_str).map(|e| e.to_ascii_lowercase().contains(word)))
        .unwrap_or(false)
}

fn positive_id(v: Option<&Value>) -> Option<u32> {
    match v? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .and_then(|id| u32::try_from(id).ok())
    .filter(|id| *id > 0)
}

/// The TMDB id a media object of a batch answer carries.
fn media_tmdb(media: &Value) -> Option<u32> {
    positive_id(media.get("tmdbid")).or_else(|| positive_id(media.get("tmdb_id"))).or_else(|| positive_id(media.get("ids").and_then(|ids| ids.get("tmdb"))))
}

/// The TMDB id a list entry carries: `ids.tmdb`, or the entry's own `id`, which a list sets to it.
fn list_tmdb(entry: &Value) -> Option<u32> {
    positive_id(entry.get("ids").and_then(|ids| ids.get("tmdb"))).or_else(|| positive_id(entry.get("id")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    const DAY: u64 = 20_000 * DAY_SECS;

    /// A fake MDBList: answers by exact path (query included, key excluded), records every request.
    struct Fake {
        routes: Vec<(String, u16, String)>,
        seen: Mutex<Vec<Request>>,
        keys: Mutex<Vec<String>>,
    }

    impl Fake {
        fn new(routes: &[(&str, u16, &str)]) -> Self {
            Self {
                routes: routes.iter().map(|(p, s, b)| (p.to_string(), *s, b.to_string())).collect(),
                seen: Mutex::new(Vec::new()),
                keys: Mutex::new(Vec::new()),
            }
        }
        fn calls(&self) -> usize {
            self.seen.lock().unwrap().len()
        }
    }

    impl Transport for Fake {
        fn send(&self, key: &str, request: &Request) -> Result<Reply, TransportError> {
            self.seen.lock().unwrap().push(request.clone());
            self.keys.lock().unwrap().push(key.to_string());
            match self.routes.iter().find(|(p, _, _)| *p == request.path) {
                Some((_, status, body)) => Ok(Reply { status: *status, body: body.clone().into_bytes() }),
                None => Ok(Reply { status: 404, body: b"{}".to_vec() }),
            }
        }
    }

    fn at(now: &AtomicU64) -> impl Fn() -> u64 + Sync + '_ {
        move || now.load(Ordering::Relaxed)
    }

    #[test]
    fn ratings_read_each_source_on_its_own_scale() {
        let batch: Value = serde_json::from_str(include_str!("../../../../tests/fixtures/mdblist/batch.json")).unwrap();
        let found = |at: usize| Ratings::of(&batch[at]);
        let full = found(0);
        assert_eq!((full.imdb, full.tomatoes, full.audience, full.metacritic, full.letterboxd), (Some(92), Some(97), Some(98), Some(100), Some(90)));
        // Sources without a score are null, and a title may have only some of them.
        let part = found(1);
        assert_eq!((part.imdb, part.tomatoes, part.audience, part.metacritic, part.letterboxd), (Some(64), None, None, None, Some(68)));
        assert!(found(2).is_empty());
        // Letterboxd's `value` is out of five in a single title's answer: its `score` is the same in both.
        let single: Value = serde_json::json!({"ratings":[{"source":"letterboxd","value":4.2,"score":84}]});
        assert_eq!(Ratings::of(&single).letterboxd, Some(84));
        assert_eq!(media_tmdb(&batch[0]), Some(238), "a batch answer names its title by ids.tmdb");
    }

    #[test]
    fn a_missing_zero_or_impossible_score_is_unknown_not_a_score() {
        let media: Value = serde_json::from_str(
            r#"{"ratings":[
                {"source":"imdb","value":null,"score":null},
                {"source":"tomatoes","value":0,"score":0},
                {"source":"metacritic","value":730,"score":null},
                {"source":"letterboxd","score":"x"}]}"#,
        )
        .unwrap();
        assert!(Ratings::of(&media).is_empty());
        assert!(Ratings::of(&serde_json::json!({})).is_empty(), "no ratings array at all");
        // Only the normalised score is there for IMDb: 78 of 100 is 7.8.
        let only_score: Value = serde_json::json!({"ratings":[{"source":"imdb","value":null,"score":78}]});
        assert_eq!(Ratings::of(&only_score).imdb, Some(78));
    }

    #[test]
    fn a_floor_is_cleared_only_by_a_score_at_least_that_high_and_unknown_fails_it() {
        let floors = Floors { imdb: Some(70), tomatoes: Some(80), metacritic: None };
        let r = |imdb, tomatoes| Ratings { imdb, tomatoes, ..Ratings::default() };
        assert!(floors.clears(&r(Some(70), Some(80))), "equal clears");
        assert!(!floors.clears(&r(Some(69), Some(95))));
        assert!(!floors.clears(&r(None, Some(95))), "no IMDb score cannot be 'at least 7.0'");
        assert!(!floors.clears(&r(Some(90), None)));
        assert!(Floors::default().clears(&Ratings::default()), "no floors keeps everything");
        assert_eq!((floors.count(), Floors::default().count()), (2, 0));
    }

    #[test]
    fn a_list_is_named_by_number_owner_and_slug_or_the_address_of_its_page() {
        let key = |typed: &str| ListRef::parse(typed).map(|l| l.key().to_string());
        assert_eq!(key("1234"), Some("1234".into()));
        assert_eq!(key(" https://mdblist.com/lists/linaspurinis/top-watched-movies-of-the-week/ "), Some("linaspurinis/top-watched-movies-of-the-week".into()));
        assert_eq!(key("mdblist.com/lists/user/slug?sort=rank#top"), Some("user/slug".into()));
        assert_eq!(key("http://www.mdblist.com/lists/user/slug"), Some("user/slug".into()));
        assert_eq!(key("user/slug"), Some("user/slug".into()));
        for junk in ["", "0", "-4", "a b/c", "../x", "user/..", "https://example.com/lists/a/b", "a/b/c", "https://mdblist.com/lists/", "99999999999"] {
            assert_eq!(key(junk), None, "{junk:?}");
        }
        assert_eq!(ListRef::from_key("user/slug").map(|l| l.path()), Some("/lists/user/slug".into()));
        assert_eq!(ListRef::from_key("https://mdblist.com/lists/user/slug"), None, "a kept key is already the short form");
    }

    #[test]
    fn a_batch_asks_for_the_ids_once_and_sends_the_key_only_to_the_transport() {
        let fake = Fake::new(&[(
            "/tmdb/movie/",
            200,
            r#"[{"tmdbid":603,"ratings":[{"source":"imdb","value":8.7}]},{"ids":{"tmdb":13},"ratings":[]},{"title":"no id"}]"#,
        )]);
        let budget = Budget::new();
        let clock = AtomicU64::new(DAY);
        let now = at(&clock);
        let mdb = Mdblist::new("secret-key", &fake, &budget, &now);
        let got = mdb.ratings(Kind::Movie, &[603, 13, 5]).unwrap();
        assert_eq!(got.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [603, 13], "5 is unknown to MDBList and an entry without an id is skipped");
        assert_eq!(got[0].1.imdb, Some(87));
        let seen = fake.seen.lock().unwrap();
        assert_eq!(seen[0].json.as_deref(), Some(r#"{"ids":[603,13,5]}"#));
        assert!(!format!("{:?}", seen[0]).contains("secret-key"), "the request never holds the key");
        assert_eq!(*fake.keys.lock().unwrap(), ["secret-key"]);
    }

    #[test]
    fn errors_map_to_plain_reasons_and_a_missing_key_never_leaves() {
        let routes = [
            ("/user", 403, r#"{"error":"Invalid API key"}"#),
            ("/lists/1", 403, r#"{"title":"Error 1010: Access denied","cloudflare_error":true}"#),
            ("/lists/2", 404, r#"{"error":"List Not found"}"#),
            ("/lists/3", 500, "{}"),
            ("/lists/4", 200, "not json"),
            ("/lists/5", 401, "{}"),
        ];
        let fake = Fake::new(&routes);
        let budget = Budget::new();
        let clock = AtomicU64::new(DAY);
        let now = at(&clock);
        let mdb = Mdblist::new("k", &fake, &budget, &now);
        assert_eq!(mdb.account(), Err(MdbError::BadKey));
        let list = |n: &str| mdb.list_info(&ListRef::parse(n).unwrap());
        assert_eq!(list("1"), Err(MdbError::Forbidden));
        assert_eq!(list("2"), Err(MdbError::NotFound));
        assert_eq!(list("3"), Err(MdbError::Down));
        assert_eq!(list("4"), Err(MdbError::NotMdblist));
        assert_eq!(list("5"), Err(MdbError::BadKey));
        let none = Mdblist::new("", &fake, &budget, &now);
        let before = fake.calls();
        assert_eq!(none.account(), Err(MdbError::NotSet));
        assert_eq!(fake.calls(), before, "no key, no call");
        assert_eq!([Fault::of(MdbError::BadKey), Fault::of(MdbError::Busy), Fault::of(MdbError::Down)], [Fault::Key, Fault::Limit, Fault::Down]);
    }

    #[test]
    fn a_429_holds_every_call_until_the_window_or_the_day_is_over() {
        let fake = Fake::new(&[("/user", 429, r#"{"error":"API rate limit exceeded!"}"#), ("/lists/1", 429, r#"{"error":"Daily API limit exceeded!"}"#)]);
        let budget = Budget::new();
        let clock = AtomicU64::new(DAY + 10 * 3600);
        let now = at(&clock);
        let mdb = Mdblist::new("k", &fake, &budget, &now);
        assert_eq!(mdb.account(), Err(MdbError::Busy));
        assert_eq!(fake.calls(), 1);
        assert_eq!(mdb.account(), Err(MdbError::Busy), "held: refused without a call");
        assert_eq!(fake.calls(), 1);
        clock.fetch_add(BUSY_HOLD_SECS, Ordering::Relaxed);
        assert_eq!(mdb.list_info(&ListRef::parse("1").unwrap()), Err(MdbError::DailyLimit));
        assert_eq!(fake.calls(), 2, "the hold of the short window was over");
        clock.fetch_add(14 * 3600 - BUSY_HOLD_SECS - 1, Ordering::Relaxed);
        assert_eq!(mdb.account(), Err(MdbError::DailyLimit), "a second before 00:00 UTC");
        assert_eq!(fake.calls(), 2);
        clock.fetch_add(1, Ordering::Relaxed);
        assert_eq!(mdb.account(), Err(MdbError::Busy), "a new day lifts the hold; the fake still says 429");
        assert_eq!(fake.calls(), 3);
    }

    #[test]
    fn the_day_keeps_a_share_of_the_allowance_and_a_new_day_starts_again() {
        let budget = Budget::new();
        let share = DAILY_FREE * DAILY_SHARE_PERCENT / 100;
        for _ in 0..share {
            assert_eq!(budget.admit(DAY), Ok(()));
        }
        assert_eq!(budget.admit(DAY + 5), Err(MdbError::DailyLimit));
        assert_eq!(budget.counted(DAY), (DAY / DAY_SECS, share));
        assert_eq!(budget.admit(DAY + DAY_SECS), Ok(()), "00:00 UTC");
        assert_eq!(budget.counted(DAY + DAY_SECS).1, 1);
        // Another run of the app counted 40 calls today: only today's count is taken over.
        let restored = Budget::new();
        restored.restore(DAY, DAY / DAY_SECS - 1, 500);
        assert_eq!(restored.counted(DAY).1, 0, "yesterday's count is no count");
        restored.restore(DAY, DAY / DAY_SECS, 40);
        assert_eq!(restored.counted(DAY).1, 40);
        // MDBList knows of more calls than were counted here (another app uses the key).
        restored.learned(DAY, 1000, 920);
        assert_eq!(restored.counted(DAY).1, 920);
        assert_eq!(restored.admit(DAY), Err(MdbError::DailyLimit));
    }

    #[test]
    fn the_account_answer_names_the_key_owner_and_teaches_the_budget() {
        let user = include_str!("../../../../tests/fixtures/mdblist/user.json");
        let info = include_str!("../../../../tests/fixtures/mdblist/list_info.json");
        let fake = Fake::new(&[("/user", 200, user), ("/lists/9", 200, info)]);
        let budget = Budget::new();
        let clock = AtomicU64::new(DAY);
        let now = at(&clock);
        let mdb = Mdblist::new("k", &fake, &budget, &now);
        assert_eq!(mdb.account(), Ok(Account { name: "viewer".into(), daily: 1000, used: 11, own_lists: 4, external_lists: 1 }));
        assert_eq!(budget.counted(DAY).1, 11, "MDBList's count is taken over when it is higher than this app's own");
        assert_eq!(mdb.list_info(&ListRef::parse("9").unwrap()), Ok(ListInfo { name: "Top Watched Movies of The Week / >60".into(), owner: "owner".into() }));
    }

    #[test]
    fn list_items_come_in_the_lists_own_order_across_movies_and_shows_and_page_by_offset() {
        let real = include_str!("../../../../tests/fixtures/mdblist/list_items.json");
        let mixed = r#"{"movies":[{"id":11,"rank":1,"ids":{"tmdb":11}},{"id":12,"rank":3,"ids":{"tmdb":12}},{"id":0,"rank":9,"ids":{}}],
                        "shows":[{"id":21,"rank":2,"ids":{"tmdb":21}}],"pagination":{"has_more":true}}"#;
        let fake = Fake::new(&[
            ("/lists/9/items?limit=1000&offset=0", 200, real),
            ("/lists/user/slug/items?limit=1000&offset=0", 200, mixed),
            ("/lists/user/slug/items?limit=1000&offset=4", 200, r#"{"movies":[],"shows":[],"pagination":{"has_more":false}}"#),
        ]);
        let budget = Budget::new();
        let clock = AtomicU64::new(DAY);
        let now = at(&clock);
        let mdb = Mdblist::new("k", &fake, &budget, &now);
        let first = mdb.list_items(&ListRef::parse("9").unwrap(), 0).unwrap();
        assert_eq!(first.items.iter().map(|i| i.tmdb).collect::<Vec<_>>(), [803796, 899112, 466272]);
        assert_eq!(first.next, Some(3), "more is said to follow");
        let list = ListRef::parse("user/slug").unwrap();
        let page = mdb.list_items(&list, 0).unwrap();
        assert_eq!(page.items, [ListItem { kind: Kind::Movie, tmdb: 11 }, ListItem { kind: Kind::Tv, tmdb: 21 }, ListItem { kind: Kind::Movie, tmdb: 12 }]);
        assert_eq!(page.next, Some(4), "the entry without a TMDB id still counts toward the offset");
        let last = mdb.list_items(&list, page.next.unwrap()).unwrap();
        assert_eq!((last.items.len(), last.next), (0, None));
    }
}
