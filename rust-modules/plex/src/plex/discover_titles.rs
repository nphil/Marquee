//! Title look-ups, watch history and the watched mark on the plex.tv account services, for the
//! Requests page. Written as an `impl AccountClient` block like `watchlist.rs`, on the same
//! transport shape: every call takes an injected [`DiscoverTransport`] (tests pass a canned one,
//! production passes [`AccountClient::discover_transport`]), the account token rides in the request
//! the live transport builds and never in a [`DiscoverRequest`], and logs name the endpoint shape and
//! status only. Every call is blocking; run it on a worker thread.
//!
//! Wire facts (measured):
//! * `GET {discover}/library/metadata/matches?type=1&guid=tmdb://<id>` finds a title by its TMDB id
//!   (`type=2` for a show; `type` is required and only the first `guid` is honoured). The answer is
//!   about 19 KB and carries the discover id (the 24-hex `ratingKey`) and the title's IMDb, Rotten
//!   Tomatoes and TMDB ratings.
//! * The watch history is GraphQL on `community.plex.tv/api` keyed by the account uuid; a page holds
//!   at most 100 entries (about 15 KB), newest first, with no type filter, so episodes and shows
//!   come with the movies.
//! * `PUT {discover}/actions/scrobble|unscrobble` marks a title watched or not on the account. It is
//!   a write: it passes [`write_gate`], so a dev build refuses it unless the owner armed it.
use super::account::{discover, discover_read_allowed, endpoint_shape, note_response_contact, plex_tv, stand_in_armed, AccountClient};
use super::seerr::{tenths, Kind, Scores};
use super::watchlist::write_gate;
use serde_json::{json, Value};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;

/// Its address is fixed (the mock serves no GraphQL), so a stand-in run must not dial it with the
/// mock's token: see [`AccountClient::discover_transport`].
const COMMUNITY: &str = "https://community.plex.tv/api";

/// Pages of history read at most (100 entries each).
pub const WATCH_PAGES_MAX: u32 = 80;

const PAGE_SIZE: u32 = 100;

const HISTORY_QUERY: &str = "query($u: ID!, $a: String) { user(id: $u) { watchHistory(first: 100, after: $a) { nodes { date metadataItem { id title year type } } pageInfo { hasNextPage endCursor } } } }";

/// Why a call did not produce its answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiscoverError {
    /// A malformed request: an id that is not a discover id.
    BadRequest,
    /// 401: the token is missing or refused.
    Unauthorized,
    /// 404.
    NotFound,
    /// No answer: offline, TLS, timeout.
    Transport,
    /// A `devtriggers` build refused the request: a write while the owner has not armed it, or a read
    /// on a dev-token boot with no stand-in armed.
    Refused,
    /// A 2xx whose body this module could not read.
    Unreadable,
    /// The GraphQL service answered with `errors`.
    Graphql,
    /// Any other non-2xx status.
    Other(u16),
}

/// A request as the transport sees it. Carries no credential.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoverRequest {
    /// `"GET"`, `"POST"` or `"PUT"`.
    pub method: &'static str,
    /// Absolute URL.
    pub url: String,
    /// The JSON body, when there is one.
    pub json: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiscoverResponse {
    pub status: u16,
    pub body: Vec<u8>,
    /// The `Location` of a redirect the transport did not follow.
    pub location: Option<String>,
}

/// The injectable request closure every call takes.
pub type DiscoverTransport<'a> = &'a mut dyn FnMut(&DiscoverRequest) -> Result<DiscoverResponse, DiscoverError>;

/// A title found by its TMDB id: its discover id and the scores the service holds for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Matched {
    /// The discover catalog id (24 hex digits), which [`AccountClient::scrobble`] takes.
    pub hex: String,
    pub scores: Scores,
}

/// A trailer Plex streams itself: its name and its HLS master playlist on Plex's own video CDN.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clip {
    pub title: String,
    /// `https://<host>.plexvideos.com/.../main.m3u8`. Public: it takes no token and carries none.
    pub master: String,
    /// A YouTube trailer relayed by Yattee Server also comes as two files at up to 1080p: the
    /// video-only one and the audio. `master` is then the 360p file with sound, kept as the fallback.
    /// Plex's own trailers have none.
    pub split: Option<(String, String)>,
}

/// The only hosts a trailer's playlist may sit on. The account token goes to the provider and is
/// never sent on to a redirect target, so the target is also held to Plex's own CDN.
const CDN_SUFFIX: &str = ".plexvideos.com";

/// A catalog id is exactly 24 hex digits.
fn is_hex_id(s: &str) -> bool {
    s.len() == 24 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Lowercase letters and digits only, so `Spider-Man: No Way Home` and `spider man no way home` agree.
pub fn fold_title(title: &str) -> String {
    title.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// The movies an account has watched, as folded title and year. At most
/// [`WATCH_PAGES_MAX`] pages of history feed it, so it holds at most a few thousand entries.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WatchedSet {
    seen: HashSet<(String, u16)>,
}

impl WatchedSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// A year of 0 is unknown and is not kept.
    pub fn insert(&mut self, title: &str, year: u16) {
        let folded = fold_title(title);
        if year != 0 && !folded.is_empty() {
            self.seen.insert((folded, year));
        }
    }

    /// Whether a movie with this title was watched in `year`, give or take one: catalogs disagree
    /// about a film's year by a release or festival season.
    pub fn contains(&self, title: &str, year: u16) -> bool {
        if year == 0 {
            return false;
        }
        let mut key = (fold_title(title), 0);
        if key.0.is_empty() {
            return false;
        }
        (year.saturating_sub(1)..=year.saturating_add(1)).any(|y| {
            key.1 = y;
            self.seen.contains(&key)
        })
    }

    pub fn len(&self) -> usize {
        self.seen.len()
    }

    pub fn is_empty(&self) -> bool {
        self.seen.is_empty()
    }
}

/// How long a saved watched set is used at all; the page reads plex.tv again behind it once it is
/// older than the in-memory hold.
pub const SAVED_KEEP_SECS: u64 = 24 * 60 * 60;
/// The file format, so a later change can refuse an older file.
const SAVED_FORMAT: u32 = 1;
/// A saved set is at most this large. Eighty pages of history hold a few thousand movies, about
/// 200 KB; anything bigger is not ours and is not read.
const SAVED_MAX_BYTES: u64 = 1 << 20;

/// One account's watched set as kept on disk, so the page can filter on its first frame.
#[derive(Serialize, Deserialize)]
struct SavedWatched {
    format: u32,
    user: String,
    stamp: String,
    /// Unix seconds when plex.tv was read.
    at: u64,
    set: WatchedSet,
}

static SAVED_IO: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The set saved for this profile (`user` under the account `stamp`) and when it was read, from the
/// first of `paths` that holds one. Another profile's file, a file past [`SAVED_KEEP_SECS`] and one
/// this build does not read are not returned; the last two are deleted.
pub fn load_saved(paths: &[PathBuf], user: &str, stamp: &str, now: u64) -> Option<(WatchedSet, u64)> {
    let _io = SAVED_IO.lock().unwrap_or_else(|e| e.into_inner());
    paths.iter().find_map(|path| {
        if std::fs::metadata(path).ok()?.len() > SAVED_MAX_BYTES {
            let _ = std::fs::remove_file(path);
            return None;
        }
        let saved = std::fs::read(path).ok().and_then(|b| serde_json::from_slice::<SavedWatched>(&b).ok());
        let Some(saved) = saved.filter(|s| s.format == SAVED_FORMAT && now.saturating_sub(s.at) < SAVED_KEEP_SECS) else {
            let _ = std::fs::remove_file(path);
            return None;
        };
        (saved.user == user && saved.stamp == stamp).then_some((saved.set, saved.at))
    })
}

/// Save the set read at `at` for this profile to the first of `paths` that takes it (owner-only: it
/// lists what the viewer watched).
pub fn save_watched(paths: &[PathBuf], user: &str, stamp: &str, at: u64, set: &WatchedSet) -> bool {
    let saved = SavedWatched { format: SAVED_FORMAT, user: user.into(), stamp: stamp.into(), at, set: set.clone() };
    let Ok(json) = serde_json::to_vec(&saved) else { return false };
    if json.len() as u64 > SAVED_MAX_BYTES {
        return false;
    }
    let _io = SAVED_IO.lock().unwrap_or_else(|e| e.into_inner());
    paths.iter().any(|path| super::seerr_cache::write_private(path, &json).is_ok())
}

/// Remove every saved set of `paths`.
pub fn purge_saved(paths: &[PathBuf]) {
    let _io = SAVED_IO.lock().unwrap_or_else(|e| e.into_inner());
    for path in paths {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(super::seerr_cache::temp_path(path));
    }
}

/// Run one request and map the status to a typed answer; failures are logged by shape.
fn call(req: DiscoverTransport, method: &'static str, url: String, json: Option<String>)
    -> Result<DiscoverResponse, DiscoverError>
{
    let request = DiscoverRequest { method, url, json };
    let line = |outcome: String| format!("discover: {method} {} -> {outcome}", endpoint_shape(&request.url));
    match req(&request) {
        Ok(response) if (200..300).contains(&response.status) => Ok(response),
        Ok(response) => {
            plx_base::eventlog::log(&line(format!("HTTP {}", response.status)));
            Err(match response.status {
                400 => DiscoverError::BadRequest,
                401 => DiscoverError::Unauthorized,
                404 => DiscoverError::NotFound,
                other => DiscoverError::Other(other),
            })
        }
        Err(e) => {
            if e != DiscoverError::Refused {
                plx_base::eventlog::log(&line("no answer".into()));
            }
            Err(e)
        }
    }
}

/// One GET whose answer is the redirect itself: the target a credentialed request points at, read
/// without following it, so the credential never travels past the host that was asked.
fn redirect_of(req: DiscoverTransport, url: String) -> Result<String, DiscoverError> {
    let request = DiscoverRequest { method: "GET", url, json: None };
    let line = |outcome: String| format!("discover: GET {} -> {outcome}", endpoint_shape(&request.url));
    match req(&request) {
        Ok(DiscoverResponse { status: 301 | 302 | 303 | 307 | 308, location: Some(to), .. }) => Ok(to),
        Ok(response) => {
            plx_base::eventlog::log(&line(format!("HTTP {}", response.status)));
            Err(match response.status {
                401 => DiscoverError::Unauthorized,
                404 => DiscoverError::NotFound,
                _ => DiscoverError::Unreadable,
            })
        }
        Err(e) => {
            if e != DiscoverError::Refused {
                plx_base::eventlog::log(&line("no answer".into()));
            }
            Err(e)
        }
    }
}

/// Is this a playlist on Plex's CDN a trailer may be played from: `https`, a `.plexvideos.com`
/// host with no userinfo or port, an `.m3u8` path and no query?
fn is_cdn_playlist(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    host.len() > CDN_SUFFIX.len()
        && host.ends_with(CDN_SUFFIX)
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && path.ends_with(".m3u8")
        && !path.contains(['?', '#'])
}

/// The trailer to play from an extras body: the first `trailer` item that is not a teaser, else the
/// first trailer; the key of its HLS part under the title's own `extras`.
fn trailer_of(body: &Value, hex: &str) -> Result<Option<(String, String)>, DiscoverError> {
    let container = body.get("MediaContainer").ok_or(DiscoverError::Unreadable)?;
    let Some(items) = container.get("Metadata").and_then(Value::as_array) else { return Ok(None) };
    let prefix = format!("/library/metadata/{hex}/extras/");
    let mut found = items
        .iter()
        .filter(|item| item.get("subtype").and_then(Value::as_str) == Some("trailer"))
        .filter_map(|item| {
            let title = item.get("title").and_then(Value::as_str).unwrap_or_default();
            let part = item.pointer("/Media/0/Part/0/key").and_then(Value::as_str)?;
            (part.starts_with(&prefix) && part.ends_with("/hls.m3u8") && !part.contains(['?', '#']))
                .then(|| (title.to_string(), part.to_string()))
        })
        .collect::<Vec<_>>();
    let teaser = |title: &str| title.to_ascii_lowercase().contains("teaser");
    let pick = found.iter().position(|(title, _)| !teaser(title)).unwrap_or(0);
    Ok((!found.is_empty()).then(|| found.swap_remove(pick)))
}

fn parse(response: &DiscoverResponse) -> Result<Value, DiscoverError> {
    serde_json::from_slice(&response.body).map_err(|_| DiscoverError::Unreadable)
}

/// A rating on the service's 0-10 scale as a percent (9.8 is 98).
fn percent(value: f64) -> u8 {
    (value * 10.0).round().clamp(0.0, 100.0) as u8
}

/// The scores in a match's `Rating` list. Rotten Tomatoes marks tell critic from audience by their
/// `type`, and by the image when a rating has none: `rotten`, `ripe` and `certified*` are the critic
/// marks, `spilled` and `upright` the audience marks.
fn scores_of(ratings: &[Value]) -> Scores {
    let mut scores = Scores::default();
    for rating in ratings {
        let (Some(image), Some(value)) = (
            rating.get("image").and_then(Value::as_str),
            rating.get("value").and_then(Value::as_f64).filter(|v| (0.0..=10.0).contains(v)),
        ) else {
            continue;
        };
        if image.starts_with("imdb://") {
            scores.imdb = Some(tenths(value));
        } else if image.starts_with("themoviedb://") {
            scores.tmdb = Some(tenths(value));
        } else if let Some(mark) = image.strip_prefix("rottentomatoes://image.rating.") {
            let critic = match rating.get("type").and_then(Value::as_str) {
                Some("critic") => true,
                Some("audience") => false,
                _ => !matches!(mark, "spilled" | "upright"),
            };
            if critic {
                scores.rt_critic = Some(percent(value));
            } else {
                scores.rt_audience = Some(percent(value));
            }
        }
    }
    scores
}

/// The first match of a `/library/metadata/matches` body; `None` when there is none.
fn matched_of(body: &Value) -> Result<Option<Matched>, DiscoverError> {
    let container = body.get("MediaContainer").ok_or(DiscoverError::Unreadable)?;
    let Some(first) = container.get("Metadata").and_then(Value::as_array).and_then(|m| m.first()) else {
        return Ok(None);
    };
    let Some(hex) = first.get("ratingKey").and_then(Value::as_str).filter(|k| is_hex_id(k)) else {
        return Ok(None);
    };
    let ratings = first.get("Rating").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    Ok(Some(Matched { hex: hex.to_string(), scores: scores_of(ratings) }))
}

/// One page of history: the movies in it, whether another page follows and the cursor for it.
struct HistoryPage {
    movies: Vec<(String, u16)>,
    next: Option<String>,
}

fn history_page(response: &DiscoverResponse) -> Result<HistoryPage, DiscoverError> {
    let body = parse(response)?;
    if body.get("errors").is_some_and(|e| !e.is_null()) {
        return Err(DiscoverError::Graphql);
    }
    let history = body.pointer("/data/user/watchHistory").filter(|h| h.is_object()).ok_or(DiscoverError::Unreadable)?;
    let nodes = history.get("nodes").and_then(Value::as_array).ok_or(DiscoverError::Unreadable)?;
    let movies = nodes
        .iter()
        .filter_map(|n| n.get("metadataItem"))
        .filter(|m| m.get("type").and_then(Value::as_str) == Some("MOVIE"))
        .filter_map(|m| {
            let title = m.get("title").and_then(Value::as_str)?;
            let year = m.get("year").and_then(Value::as_u64).and_then(|y| u16::try_from(y).ok())?;
            Some((title.to_string(), year))
        })
        .collect();
    let info = history.get("pageInfo");
    let more = info.and_then(|p| p.get("hasNextPage")).and_then(Value::as_bool).unwrap_or(false);
    let next = info.and_then(|p| p.get("endCursor")).and_then(Value::as_str).filter(|_| more).map(str::to_string);
    Ok(HistoryPage { movies, next })
}

impl AccountClient {
    /// The live transport for this client: libcurl HTTPS with the account headers and token. A
    /// `PUT` passes [`write_gate`], so a `devtriggers` build refuses it with
    /// [`DiscoverError::Refused`] unless the discover stand-in or the owner's live switch is armed.
    /// The community GraphQL host is refused while a stand-in is armed.
    pub fn discover_transport(&self) -> impl FnMut(&DiscoverRequest) -> Result<DiscoverResponse, DiscoverError> + '_ {
        move |req: &DiscoverRequest| -> Result<DiscoverResponse, DiscoverError> {
            if req.method == "GET" && req.url.starts_with(&discover()) && !discover_read_allowed(&req.url) {
                return Err(DiscoverError::Refused);
            }
            if req.url == COMMUNITY && stand_in_armed() {
                return Err(DiscoverError::Refused);
            }
            let live_write = write_gate(req.method, &req.url, "discover").map_err(|_| DiscoverError::Refused)?;
            let mut headers = self.headers();
            if req.json.is_some() {
                headers.push("Content-Type: application/json".to_string());
            }
            let write = req.method == "PUT";
            let body: Option<&[u8]> = match &req.json {
                Some(json) => Some(json.as_bytes()),
                None => write.then_some(b"".as_slice()),
            };
            let response = plx_net::net::request_evidence(&req.url, &headers, req.method, body,
                plx_net::net::API, false, None, None);
            note_response_contact(&req.url, &response);
            if write {
                let tag = if live_write { "LIVE " } else { "" };
                let outcome = match &response {
                    Ok(r) => format!("HTTP {}", r.status),
                    Err(f) => f.status.map_or_else(|| "no answer".to_string(), |s| format!("HTTP {s}")),
                };
                plx_base::eventlog::log(&format!("discover: {tag}PUT {} -> {outcome}", endpoint_shape(&req.url)));
            }
            match response {
                Ok(r) => Ok(DiscoverResponse { status: r.status, body: r.body, location: r.location }),
                // A refusal whose body did not finish is still an authoritative status; a 2xx that
                // did not finish is not an answer.
                Err(f) => match f.status {
                    Some(status) if !(200..300).contains(&status) => Ok(DiscoverResponse { status, body: Vec::new(), location: None }),
                    _ => Err(DiscoverError::Transport),
                },
            }
        }
    }

    /// The title with this TMDB id in the discover catalog, with its scores. `None` when the
    /// catalog has no match.
    pub fn lookup(&self, kind: Kind, tmdb: u32, req: DiscoverTransport) -> Result<Option<Matched>, DiscoverError> {
        let ty = match kind {
            Kind::Movie => 1,
            Kind::Tv => 2,
        };
        let url = format!("{}/library/metadata/matches?type={ty}&guid=tmdb://{tmdb}", discover());
        matched_of(&parse(&call(req, "GET", url, None)?)?)
    }

    /// The trailer Plex itself streams for the discover title `hex`: the title of the first real
    /// (not teaser) trailer and the CDN playlist it redirects to. `None` when the title has none.
    ///
    /// Two requests: the title's extras, then the trailer's HLS part, whose redirect is read and not
    /// followed, since the account token rides that request and the CDN needs none.
    pub fn trailer_clip(&self, hex: &str, req: DiscoverTransport) -> Result<Option<Clip>, DiscoverError> {
        if !is_hex_id(hex) {
            return Err(DiscoverError::BadRequest);
        }
        let base = discover();
        let extras = call(&mut *req, "GET", format!("{base}/library/metadata/{hex}/extras"), None)?;
        let Some((title, part)) = trailer_of(&parse(&extras)?, hex)? else { return Ok(None) };
        let master = redirect_of(req, format!("{base}{part}"))?;
        if !is_cdn_playlist(&master) {
            plx_base::eventlog::log("discover: trailer redirect left Plex's video host; not played");
            return Ok(None);
        }
        Ok(Some(Clip { title, master, split: None }))
    }

    /// The kind and TMDB id of the discover item with this catalog id, from its `type` and `Guid`s.
    /// `None` when the item carries no TMDB id; a person's credit lists only the catalog id.
    pub fn title_of(&self, hex: &str, req: DiscoverTransport) -> Result<Option<(Kind, u32)>, DiscoverError> {
        if !is_hex_id(hex) {
            return Ok(None);
        }
        let body = parse(&call(req, "GET", format!("{}/library/metadata/{hex}", discover()), None)?)?;
        let item = body.pointer("/MediaContainer/Metadata/0").ok_or(DiscoverError::Unreadable)?;
        let guids = item.get("Guid").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let kind = if item.get("type").and_then(Value::as_str) == Some("show") { Kind::Tv } else { Kind::Movie };
        Ok(guids.iter().find_map(|g| g.get("id")?.as_str()?.strip_prefix("tmdb://")?.parse().ok()).map(|tmdb| (kind, tmdb)))
    }

    /// The movies the account has watched, from its newest history back [`WATCH_PAGES_MAX`] pages.
    /// A page that fails after the first ends the read with what was gathered; the first page
    /// failing is the error.
    pub fn watched_movies(&self, req: DiscoverTransport) -> Result<WatchedSet, DiscoverError> {
        let started = std::time::Instant::now();
        let user = parse(&call(req, "GET", format!("{}/api/v2/user", plex_tv()), None)?)?;
        let uuid = user.get("uuid").and_then(Value::as_str).filter(|u| !u.is_empty()).ok_or(DiscoverError::Unreadable)?;
        let mut set = WatchedSet::new();
        let mut cursor: Option<String> = None;
        let mut pages = 0;
        for page in 0..WATCH_PAGES_MAX {
            pages = page + 1;
            let body = json!({ "query": HISTORY_QUERY, "variables": { "u": uuid, "a": cursor } }).to_string();
            let read = call(&mut *req, "POST", COMMUNITY.to_string(), Some(body))
                .and_then(|response| history_page(&response));
            let read = match read {
                Ok(read) => read,
                Err(_) if page > 0 => break,
                Err(e) => return Err(e),
            };
            for (title, year) in &read.movies {
                set.insert(title, *year);
            }
            match read.next {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        // The page does not wait for this read; the line says how long it takes on the account.
        plx_base::eventlog::log(&format!("discover: watched history pages={pages} titles={} ms={}", set.len(), started.elapsed().as_millis()));
        Ok(set)
    }

    /// Mark the title with this discover id watched or not on the account. A write: behind
    /// [`write_gate`] on the live transport.
    pub fn scrobble(&self, hex: &str, watched: bool, req: DiscoverTransport) -> Result<(), DiscoverError> {
        if !is_hex_id(hex) {
            return Err(DiscoverError::BadRequest);
        }
        let action = if watched { "scrobble" } else { "unscrobble" };
        let url = format!("{}/actions/{action}?identifier=tv.plex.provider.discover&key={hex}", discover());
        call(req, "PUT", url, None).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::super::account::REAL_DISCOVER as DISCOVER;
    use super::*;

    const HEX: &str = "5d776824999c4a001f9a1b2c";

    fn client() -> AccountClient {
        AccountClient::new("test-client", Some("TOKEN-SECRET-123"))
    }

    fn ok(body: &str) -> Result<DiscoverResponse, DiscoverError> {
        Ok(DiscoverResponse { status: 200, body: body.as_bytes().to_vec(), location: None })
    }

    fn status(code: u16) -> Result<DiscoverResponse, DiscoverError> {
        Ok(DiscoverResponse { status: code, body: b"{}".to_vec(), location: None })
    }

    /// Run `f` against a closure that answers `replies` in order and records every request.
    fn run<T>(replies: Vec<Result<DiscoverResponse, DiscoverError>>,
        f: impl FnOnce(&AccountClient, DiscoverTransport) -> T) -> (T, Vec<DiscoverRequest>)
    {
        let mut seen = Vec::new();
        let mut queue = replies.into_iter();
        let out = {
            let mut transport = |r: &DiscoverRequest| {
                seen.push(r.clone());
                queue.next().expect("more requests than canned replies")
            };
            f(&client(), &mut transport)
        };
        (out, seen)
    }

    fn matches_body(ratings: &str) -> String {
        format!(r#"{{"MediaContainer":{{"Metadata":[{{"ratingKey":"{HEX}","Rating":{ratings},"Guid":[{{"id":"tmdb://1"}}]}}]}}}}"#)
    }

    #[test]
    fn a_lookup_asks_by_tmdb_guid_with_the_kinds_type_and_maps_every_rating() {
        let body = matches_body(r#"[
            {"image":"imdb://image.rating","value":7.8,"type":"audience"},
            {"image":"rottentomatoes://image.rating.ripe","value":9.8,"type":"critic"},
            {"image":"rottentomatoes://image.rating.upright","value":8.6,"type":"audience"},
            {"image":"themoviedb://image.rating","value":7.6,"type":"audience"}]"#);
        let (found, seen) = run(vec![ok(&body)], |c, t| c.lookup(Kind::Movie, 603, t));
        assert_eq!(found, Ok(Some(Matched {
            hex: HEX.into(),
            scores: Scores { imdb: Some(78), rt_critic: Some(98), rt_audience: Some(86), tmdb: Some(76), ..Scores::default() },
        })));
        assert_eq!(seen[0].method, "GET");
        assert_eq!(seen[0].url, format!("{DISCOVER}/library/metadata/matches?type=1&guid=tmdb://603"));
        let (_, seen) = run(vec![ok(&body)], |c, t| c.lookup(Kind::Tv, 7, t));
        assert!(seen[0].url.ends_with("?type=2&guid=tmdb://7"));
    }

    #[test]
    fn a_catalog_item_names_its_kind_and_tmdb_id() {
        let body = format!(r#"{{"MediaContainer":{{"Metadata":[{{"ratingKey":"{HEX}","type":"show","Guid":[{{"id":"imdb://tt1"}},{{"id":"tmdb://603"}}]}}]}}}}"#);
        let (found, seen) = run(vec![ok(&body)], |c, t| c.title_of(HEX, t));
        assert_eq!(found, Ok(Some((Kind::Tv, 603))));
        assert_eq!(seen[0].url, format!("{DISCOVER}/library/metadata/{HEX}"));
        let bare = format!(r#"{{"MediaContainer":{{"Metadata":[{{"ratingKey":"{HEX}","Guid":[{{"id":"imdb://tt1"}}]}}]}}}}"#);
        assert_eq!(run(vec![ok(&bare)], |c, t| c.title_of(HEX, t)).0, Ok(None));
        assert_eq!(run(vec![], |c, t| c.title_of("603", t)).0, Ok(None), "not a catalog id: nothing is asked");
        assert_eq!(run(vec![status(404)], |c, t| c.title_of(HEX, t)).0, Err(DiscoverError::NotFound));
    }

    #[test]
    fn rotten_tomatoes_marks_fall_back_to_the_image_when_a_rating_has_no_type() {
        let rotten = scores_of(&serde_json::from_str::<Vec<Value>>(r#"[
            {"image":"rottentomatoes://image.rating.rotten","value":2.0},
            {"image":"rottentomatoes://image.rating.spilled","value":3.0}]"#).unwrap());
        assert_eq!((rotten.rt_critic, rotten.rt_audience), (Some(20), Some(30)));
        let certified = scores_of(&serde_json::from_str::<Vec<Value>>(r#"[
            {"image":"rottentomatoes://image.rating.certified.fresh","value":9.1},
            {"image":"rottentomatoes://image.rating.upright","value":8.0,"type":"audience"}]"#).unwrap());
        assert_eq!((certified.rt_critic, certified.rt_audience), (Some(91), Some(80)));
        let drift = scores_of(&serde_json::from_str::<Vec<Value>>(r#"[
            {"image":"imdb://image.rating","value":"n/a"},{"image":"imdb://image.rating","value":12.0},{"value":5.0},
            {"image":"fandango://x","value":5.0}]"#).unwrap());
        assert!(drift.is_empty());
    }

    #[test]
    fn a_lookup_without_a_usable_match_is_none_and_a_drifted_body_is_unreadable() {
        let empty = r#"{"MediaContainer":{"size":0}}"#;
        assert_eq!(run(vec![ok(empty)], |c, t| c.lookup(Kind::Movie, 1, t)).0, Ok(None));
        let no_key = r#"{"MediaContainer":{"Metadata":[{"ratingKey":"123"}]}}"#;
        assert_eq!(run(vec![ok(no_key)], |c, t| c.lookup(Kind::Movie, 1, t)).0, Ok(None));
        assert_eq!(run(vec![ok("{}")], |c, t| c.lookup(Kind::Movie, 1, t)).0, Err(DiscoverError::Unreadable));
        assert_eq!(run(vec![status(401)], |c, t| c.lookup(Kind::Movie, 1, t)).0, Err(DiscoverError::Unauthorized));
        assert_eq!(run(vec![status(503)], |c, t| c.lookup(Kind::Movie, 1, t)).0, Err(DiscoverError::Other(503)));
        let ratings_missing = r#"{"MediaContainer":{"Metadata":[{"ratingKey":"5d776824999c4a001f9a1b2c"}]}}"#;
        let got = run(vec![ok(ratings_missing)], |c, t| c.lookup(Kind::Movie, 1, t)).0.unwrap().unwrap();
        assert!(got.scores.is_empty());
    }

    #[test]
    fn titles_match_across_punctuation_case_and_one_year() {
        assert_eq!(fold_title("Spider-Man: No Way Home"), fold_title("spider man no way home"));
        assert_eq!(fold_title("Amélie"), "amélie");
        let mut set = WatchedSet::new();
        assert!(set.is_empty());
        set.insert("Spider-Man: No Way Home", 2021);
        set.insert("Unknown Year", 0);
        set.insert("   ", 2000);
        assert_eq!(set.len(), 1);
        assert!(set.contains("spider man no way home", 2021));
        assert!(set.contains("SPIDER-MAN NO WAY HOME", 2022));
        assert!(set.contains("Spider-Man: No Way Home", 2020));
        assert!(!set.contains("Spider-Man: No Way Home", 2023));
        assert!(!set.contains("Spider-Man", 2021));
        assert!(!set.contains("Spider-Man: No Way Home", 0), "year 0 never matches");
        assert!(!set.contains("!!!", 2021));
    }

    fn history(nodes: &str, next: Option<&str>) -> String {
        let page = match next {
            Some(c) => format!(r#"{{"hasNextPage":true,"endCursor":"{c}"}}"#),
            None => r#"{"hasNextPage":false,"endCursor":null}"#.to_string(),
        };
        format!(r#"{{"data":{{"user":{{"watchHistory":{{"nodes":[{nodes}],"pageInfo":{page}}}}}}}}}"#)
    }

    fn node(kind: &str, title: &str, year: u32) -> String {
        format!(r#"{{"date":"2026-01-01T00:00:00Z","metadataItem":{{"id":"{HEX}","title":"{title}","year":{year},"type":"{kind}"}}}}"#)
    }

    const USER: &str = r#"{"id":1,"uuid":"abc123def456"}"#;

    #[test]
    fn watch_history_pages_by_cursor_keeps_only_movies_and_stops_at_the_last_page() {
        let first = history(&[node("MOVIE", "Get Out", 2017), node("EPISODE", "Pilot", 2008), node("SHOW", "Lost", 2004)].join(","), Some("c1"));
        let last = history(&[node("MOVIE", "Heat", 1995), node("SEASON", "Season 1", 2004)].join(","), None);
        let (set, seen) = run(vec![ok(USER), ok(&first), ok(&last)], |c, t| c.watched_movies(t));
        let set = set.unwrap();
        assert_eq!(set.len(), 2);
        assert!(set.contains("get out", 2017) && set.contains("Heat", 1995));
        assert!(!set.contains("Pilot", 2008) && !set.contains("Lost", 2004) && !set.contains("Season 1", 2004));
        assert_eq!(seen.len(), 3);
        assert_eq!((seen[0].method, seen[0].url.as_str()), ("GET", "https://plex.tv/api/v2/user"));
        assert_eq!((seen[1].method, seen[1].url.as_str()), ("POST", COMMUNITY));
        let sent: Value = serde_json::from_str(seen[1].json.as_deref().unwrap()).unwrap();
        assert_eq!(sent["query"], HISTORY_QUERY);
        assert_eq!(sent["variables"], json!({ "u": "abc123def456", "a": null }));
        let sent: Value = serde_json::from_str(seen[2].json.as_deref().unwrap()).unwrap();
        assert_eq!(sent["variables"]["a"], "c1");
        assert!(seen.iter().all(|r| !format!("{r:?}").contains("TOKEN-SECRET")), "no request carries the token");
    }

    #[test]
    fn watch_history_stops_at_the_page_cap_even_when_more_is_claimed() {
        let page = history(&node("MOVIE", "Again", 2000), Some("more"));
        let replies = std::iter::once(ok(USER)).chain((0..WATCH_PAGES_MAX).map(|_| ok(&page))).collect();
        let (set, seen) = run(replies, |c, t| c.watched_movies(t));
        assert_eq!(set.unwrap().len(), 1);
        assert_eq!(seen.len(), 1 + WATCH_PAGES_MAX as usize);
    }

    #[test]
    fn a_failed_first_page_is_an_error_and_a_later_one_keeps_what_was_read() {
        let first = history(&node("MOVIE", "Get Out", 2017), Some("c1"));
        let (set, _) = run(vec![ok(USER), ok(&first), status(500)], |c, t| c.watched_movies(t));
        assert_eq!(set.unwrap().len(), 1);
        let errors = r#"{"errors":[{"message":"boom"}],"data":null}"#;
        let (set, _) = run(vec![ok(USER), ok(&first), ok(errors)], |c, t| c.watched_movies(t));
        assert_eq!(set.unwrap().len(), 1, "a GraphQL error on a later page is partial too");
        assert_eq!(run(vec![ok(USER), ok(errors)], |c, t| c.watched_movies(t)).0, Err(DiscoverError::Graphql));
        assert_eq!(run(vec![ok(USER), status(500)], |c, t| c.watched_movies(t)).0, Err(DiscoverError::Other(500)));
        assert_eq!(run(vec![status(401)], |c, t| c.watched_movies(t)).0, Err(DiscoverError::Unauthorized));
        assert_eq!(run(vec![ok(r#"{"id":1}"#)], |c, t| c.watched_movies(t)).0, Err(DiscoverError::Unreadable), "no uuid");
        let null_user = r#"{"data":{"user":null}}"#;
        assert_eq!(run(vec![ok(USER), ok(null_user)], |c, t| c.watched_movies(t)).0, Err(DiscoverError::Unreadable));
    }

    #[test]
    fn scrobble_is_a_put_to_the_action_for_the_direction_and_only_for_a_discover_id() {
        let (done, seen) = run(vec![status(200)], |c, t| c.scrobble(HEX, true, t));
        assert_eq!(done, Ok(()));
        assert_eq!(seen[0].method, "PUT");
        assert_eq!(seen[0].url, format!("{DISCOVER}/actions/scrobble?identifier=tv.plex.provider.discover&key={HEX}"));
        let (_, seen) = run(vec![status(200)], |c, t| c.scrobble(HEX, false, t));
        assert_eq!(seen[0].url, format!("{DISCOVER}/actions/unscrobble?identifier=tv.plex.provider.discover&key={HEX}"));
        let (bad, seen) = run(Vec::new(), |c, t| c.scrobble("not-a-key", true, t));
        assert_eq!(bad, Err(DiscoverError::BadRequest));
        assert!(seen.is_empty(), "a bad id never reaches the transport");
    }

    #[test]
    fn a_refused_write_is_an_error_after_one_request() {
        let (done, seen) = run(vec![Err(DiscoverError::Refused)], |c, t| c.scrobble(HEX, true, t));
        assert_eq!(done, Err(DiscoverError::Refused));
        assert_eq!(seen.len(), 1);
        assert_eq!(super::super::watchlist::write_gate("GET", DISCOVER, "test"), Ok(false), "the gate never refuses a read");
    }

    #[test]
    fn the_community_host_is_not_dialled_while_a_stand_in_is_armed() {
        if !plx_base::devtrig::ENABLED {
            return;
        }
        plx_base::devtrig::with_private_triggers(|| {
            std::fs::write(plx_base::devtrig::path("discover"), "http://127.0.0.1:41999").unwrap();
            let account = client();
            let mut live = account.discover_transport();
            let history = DiscoverRequest { method: "POST", url: COMMUNITY.into(), json: Some("{}".into()) };
            assert_eq!(live(&history), Err(DiscoverError::Refused));
        });
    }

    const CDN: &str = "https://vod-content.plexvideos.com/trailers/6806be6e7cacf4714440dfa4/b625a093/main.m3u8";

    fn extras(items: &[(&str, &str, &str)]) -> String {
        let items: Vec<String> = items.iter().map(|(subtype, title, id)| format!(
            r#"{{"subtype":"{subtype}","title":"{title}","Media":[{{"Part":[{{"key":"/library/metadata/{HEX}/extras/{id}/parts/hls.m3u8"}}]}}]}}"#)).collect();
        format!(r#"{{"MediaContainer":{{"Metadata":[{}]}}}}"#, items.join(","))
    }

    fn redirect(to: Option<&str>) -> Result<DiscoverResponse, DiscoverError> {
        Ok(DiscoverResponse { status: 302, body: Vec::new(), location: to.map(str::to_string) })
    }

    #[test]
    fn a_trailer_is_the_first_real_trailer_and_the_token_only_ever_rides_the_provider_requests() {
        let body = extras(&[("sceneOrSample", "Clip", "a1"), ("trailer", "Film (Teaser Trailer)", "b2"), ("trailer", "Film", "c3"), ("trailer", "Film (Trailer 2)", "d4")]);
        let (clip, seen) = run(vec![ok(&body), redirect(Some(CDN))], |c, t| c.trailer_clip(HEX, t));
        assert_eq!(clip, Ok(Some(Clip { title: "Film".into(), master: CDN.into(), split: None })));
        assert_eq!(seen.len(), 2, "the CDN is never asked by this layer");
        assert_eq!(seen[0].url, format!("{DISCOVER}/library/metadata/{HEX}/extras"));
        assert_eq!(seen[1].url, format!("{DISCOVER}/library/metadata/{HEX}/extras/c3/parts/hls.m3u8"));
        assert!(seen.iter().all(|r| r.url.starts_with(DISCOVER) && r.method == "GET"));
    }

    #[test]
    fn only_teasers_still_play_the_first_of_them_and_no_trailer_is_none() {
        let teasers = extras(&[("trailer", "Film (Teaser)", "b2"), ("trailer", "Film (Teaser 2)", "c3")]);
        let (clip, seen) = run(vec![ok(&teasers), redirect(Some(CDN))], |c, t| c.trailer_clip(HEX, t));
        assert_eq!(clip.unwrap().unwrap().title, "Film (Teaser)");
        assert!(seen[1].url.contains("/extras/b2/"));
        let none = extras(&[("sceneOrSample", "Clip", "a1")]);
        let (clip, seen) = run(vec![ok(&none)], |c, t| c.trailer_clip(HEX, t));
        assert_eq!(clip, Ok(None));
        assert_eq!(seen.len(), 1, "no trailer, no second request");
    }

    #[test]
    fn a_redirect_off_plexs_video_hosts_is_not_played() {
        let body = extras(&[("trailer", "Film", "c3")]);
        for target in [
            "http://vod-content.plexvideos.com/t/main.m3u8",
            "https://evil.example/t/main.m3u8",
            "https://vod-content.plexvideos.com.evil.example/t/main.m3u8",
            "https://user@vod-content.plexvideos.com/t/main.m3u8",
            "https://vod-content.plexvideos.com:8443/t/main.m3u8",
            "https://vod-content.plexvideos.com/t/main.m3u8?X-Plex-Token=x",
            "https://vod-content.plexvideos.com/t/video.mp4",
        ] {
            let (clip, _) = run(vec![ok(&body), redirect(Some(target))], |c, t| c.trailer_clip(HEX, t));
            assert_eq!(clip, Ok(None), "{target}");
        }
        let (clip, _) = run(vec![ok(&body), redirect(None)], |c, t| c.trailer_clip(HEX, t));
        assert_eq!(clip, Err(DiscoverError::Unreadable), "a part that does not redirect is no trailer");
    }

    #[test]
    fn an_extra_outside_the_title_or_not_hls_is_not_a_trailer() {
        let foreign = format!(r#"{{"MediaContainer":{{"Metadata":[{{"subtype":"trailer","title":"T","Media":[{{"Part":[{{"key":"/library/metadata/ffffffffffffffffffffffff/extras/x/parts/hls.m3u8"}}]}}]}},{{"subtype":"trailer","title":"U","Media":[{{"Part":[{{"key":"/library/metadata/{HEX}/extras/y/file.mp4"}}]}}]}}]}}}}"#);
        let (clip, seen) = run(vec![ok(&foreign)], |c, t| c.trailer_clip(HEX, t));
        assert_eq!(clip, Ok(None));
        assert_eq!(seen.len(), 1);
        let (bad, seen) = run(vec![], |c, t| c.trailer_clip("../x", t));
        assert_eq!(bad, Err(DiscoverError::BadRequest));
        assert!(seen.is_empty());
    }

    #[test]
    fn a_saved_watched_set_is_served_to_its_own_profile_for_a_day_and_then_dropped() {
        let dir = plx_base::testscratch::process_dir("watched-saved");
        let paths = [dir.join("a.json"), dir.join("b.json")];
        let mut set = WatchedSet::new();
        set.insert("Heat", 1995);
        assert!(save_watched(&paths, "kid", "stamp", 1_000, &set));

        let (held, at) = load_saved(&paths, "kid", "stamp", 1_000 + SAVED_KEEP_SECS - 1).unwrap();
        assert!(held.contains("heat", 1995));
        assert_eq!(at, 1_000);
        assert!(load_saved(&paths, "dad", "stamp", 1_001).is_none(), "another profile");
        assert!(load_saved(&paths, "kid", "other-signin", 1_001).is_none(), "another sign-in");
        assert!(load_saved(&paths, "kid", "stamp", 1_000 + SAVED_KEEP_SECS).is_none(), "a day old");
        assert!(!paths[0].exists(), "an expired copy is deleted, not kept");

        assert!(save_watched(&paths, "kid", "stamp", 2_000, &set));
        purge_saved(&paths);
        assert!(load_saved(&paths, "kid", "stamp", 2_001).is_none());
    }

    #[test]
    fn a_saved_watched_file_past_the_size_cap_is_not_read() {
        let dir = plx_base::testscratch::process_dir("watched-saved-cap");
        let path = dir.join("big.json");
        std::fs::write(&path, vec![b' '; SAVED_MAX_BYTES as usize + 1]).unwrap();
        assert!(load_saved(&[path.clone()], "kid", "stamp", 1).is_none());
        assert!(!path.exists());
    }
}
