//! **NZBGet's JSON-RPC API**, as far as a request's live download progress needs it. The contract is
//! NZBGet's own documentation (`/jsonrpc`, read 2026-11-26) and the way Radarr and Sonarr read it
//! (`Nzbget.cs` in both):
//!
//! * `POST /jsonrpc` with `{"method": …, "params": [ … ], "id": 1}`; parameters are positional.
//!   Credentials go in an HTTP Basic header; a wrong login answers `401`. A restricted user may read
//!   the queue.
//! * `listgroups` (one parameter, `0`: no log entries) answers every download in the queue. Each has
//!   `NZBID`, `FileSize`, `RemainingSize` and `PausedSize` (each as `…Lo` / `…Hi`, 32 bits apiece, in
//!   bytes), `ActiveDownloads` and `Parameters`, a list of `{Name, Value}`. Radarr and Sonarr add a
//!   random `drone` parameter when they hand a download over and keep it as the download's id
//!   (`downloadId` of their queue records); a download added by anything else has none and is known by its
//!   `NZBID`. [`Group::id`] is exactly that id.
//! * `status` answers the global `DownloadRateLo` / `DownloadRateHi` (bytes per second, 32 bits each;
//!   older servers only `DownloadRate`) and `DownloadPaused`.
//! * `version` answers the server's version string.
//!
//! The size arithmetic is Radarr's, so the numbers do not jump when the page changes source: a group
//! is **paused** when the whole server is, or when every byte left is paused; its bytes left are then
//! `RemainingSize`, otherwise `RemainingSize − PausedSize` (paused parity files are not waited for);
//! it is **queued** while nothing of it is being fetched and bytes are left, and **downloading**
//! otherwise (a group with no bytes left is being unpacked or moved).
//!
//! Matching is by the exact id only, never by name. The time left is a group's bytes left over the
//! server's rate, which is the rate of every active download together, so it is given only for a group
//! that is downloading, alone, while the rate is above zero.
//!
//! Pure but for [`CurlTransport`]: everything else takes a [`Transport`], so the tests drive the flows
//! against a fake. The password only ever goes in a header; no value here holds it and nothing logs a URL.

pub use super::bazarr::TransportError;
use super::session::NzbGetLink;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::Value;

/// The product name: shown as is in every language.
pub const NAME: &str = "NZBGet";

/// One reply of the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
}

pub trait Transport {
    /// POST `body` (JSON) to the link's `/jsonrpc`.
    fn send(&self, link: &NzbGetLink, body: &str) -> Result<Reply, TransportError>;
}

/// The real transport: libcurl through the `net` layer, verified against the TV's trust store and,
/// when that cannot verify the chain, the bundled public roots (as Radarr's).
pub struct CurlTransport;

impl Transport for CurlTransport {
    fn send(&self, link: &NzbGetLink, body: &str) -> Result<Reply, TransportError> {
        use plx_net::net::{self, RequestError, Tls};
        let url = format!("{}/jsonrpc", link.url.trim_end_matches('/'));
        let mut headers = vec!["Accept: application/json".to_string(), "Content-Type: application/json".to_string()];
        if !link.username.is_empty() || !link.password.is_empty() {
            headers.push(format!("Authorization: Basic {}", base64(format!("{}:{}", link.username, link.password).as_bytes())));
        }
        let body = body.as_bytes();
        let failure = match net::request_evidence(&url, &headers, "POST", Some(body), net::API, false, Some(MAX_BODY), None) {
            Ok(resp) => return Ok(Reply { status: resp.status, body: resp.body }),
            Err(failure) => failure,
        };
        if failure.untrusted_chain().is_some() {
            let bundle = plx_base::paths::app_dir().join(net::keypin::ROOTS_FILE);
            if let Some(path) = bundle.to_str().filter(|_| bundle.is_file()) {
                if let Some(resp) = net::request_tls(&url, &headers, "POST", Some(body), net::API, false, Some(MAX_BODY), Tls::CaBundle(path)) {
                    return Ok(Reply { status: resp.status, body: resp.body });
                }
            }
        }
        match failure.cause {
            RequestError::TimedOut => Err(TransportError::TimedOut),
            RequestError::Transport => Err(TransportError::Unreachable),
        }
    }
}

/// `listgroups` has no filter and a group with many files is a few kilobytes, so a long queue is the
/// biggest answer; past this the read fails and the page keeps Radarr's and Sonarr's numbers.
const MAX_BODY: usize = 4 * 1024 * 1024;

/// RFC 4648 base64, for the Basic header only.
pub(super) fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() { ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NzbError {
    /// The server refused the login (401/403): trying again changes nothing.
    Refused,
    /// Nothing answered: no route, refused connection, too slow.
    Unreachable,
    /// Something answered, but not like NZBGet's JSON-RPC.
    NotNzbGet,
    /// NZBGet answered with an error, or an answer this reader cannot use.
    Failed,
}

/// What one group is doing, as Radarr and Sonarr name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Paused,
    Queued,
    Downloading,
}

/// What NZBGet is doing to a download once the bytes are in (`Status` of a `listgroups` entry).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostStage {
    Waiting,
    /// Reading the parity files.
    Loading,
    Verifying,
    Repairing,
    Unpacking,
    /// Renaming and moving the files into place.
    Moving,
    Script,
    Finished,
}

impl PostStage {
    fn of(status: &str) -> Option<PostStage> {
        Some(match status {
            "PP_QUEUED" => PostStage::Waiting,
            "LOADING_PARS" => PostStage::Loading,
            "VERIFYING_SOURCES" | "VERIFYING_REPAIRED" => PostStage::Verifying,
            "REPAIRING" => PostStage::Repairing,
            "UNPACKING" => PostStage::Unpacking,
            "RENAMING" | "MOVING" => PostStage::Moving,
            "EXECUTING_SCRIPT" => PostStage::Script,
            "PP_FINISHED" => PostStage::Finished,
            _ => return None,
        })
    }
}

/// The post-processing of a download and how far the current step is, when NZBGet says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Post {
    pub stage: PostStage,
    pub percent: Option<u8>,
}

/// One download of the queue that Radarr or Sonarr know, by the id they keep.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// The `drone` parameter, else the `NZBID`.
    pub id: String,
    pub size: u64,
    /// Bytes still to fetch, parity files that were paused left out.
    pub left: u64,
    pub phase: Phase,
    /// Something of it is being fetched right now.
    active: bool,
    post: Option<Post>,
    /// How much of the article set is intact, in thousandths (1000 is all of it).
    health: Option<u16>,
}

/// The server's queue, cut down to the ids that were asked for, and its rate.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    groups: Vec<Group>,
    /// Bytes per second of everything downloading now; `None` when `status` could not be read.
    rate: Option<u64>,
    /// How many groups of the whole queue are being fetched right now.
    active: u32,
}

/// What the page shows of one download.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub size: u64,
    pub left: u64,
    pub phase: Phase,
    /// Seconds left: `left / rate`, only while this download is the one running and the rate is above
    /// zero. `None` is "nothing estimated", never "done".
    pub eta_s: Option<u32>,
    /// Bytes a second, while this is the one download running and NZBGet reports a rate.
    pub speed: Option<u64>,
    pub post: Option<Post>,
    pub health: Option<u16>,
}

impl View {
    /// The download with exactly this id, if the queue holds one with a size.
    pub fn reading(&self, id: &str) -> Option<Reading> {
        let group = self.groups.iter().find(|g| g.id == id).filter(|g| g.size > 0)?;
        let rate = self.rate.filter(|&r| r > 0);
        let (eta_s, speed) = match rate {
            Some(rate) if group.phase == Phase::Downloading && group.active && self.active == 1 && group.left > 0 => {
                (Some(group.left.div_ceil(rate).clamp(1, u32::MAX as u64) as u32), Some(rate))
            }
            _ => (None, None),
        };
        Some(Reading { size: group.size, left: group.left, phase: group.phase, eta_s, speed, post: group.post, health: group.health })
    }
}

#[derive(Deserialize)]
struct Envelope<T> {
    result: Option<T>,
    error: Option<Value>,
}

#[derive(Deserialize)]
struct RawParam {
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "Value", default)]
    value: Value,
}

#[derive(Deserialize)]
struct RawGroup {
    #[serde(rename = "NZBID", default)]
    nzb_id: i64,
    #[serde(rename = "FileSizeLo")]
    size_lo: Option<u64>,
    #[serde(rename = "FileSizeHi")]
    size_hi: Option<u64>,
    #[serde(rename = "RemainingSizeLo")]
    left_lo: Option<u64>,
    #[serde(rename = "RemainingSizeHi")]
    left_hi: Option<u64>,
    #[serde(rename = "PausedSizeLo")]
    paused_lo: Option<u64>,
    #[serde(rename = "PausedSizeHi")]
    paused_hi: Option<u64>,
    #[serde(rename = "ActiveDownloads", default)]
    active_downloads: i64,
    #[serde(rename = "Parameters", default)]
    parameters: Vec<RawParam>,
    #[serde(rename = "Status", default)]
    status: String,
    #[serde(rename = "PostStageProgress")]
    post_progress: Option<u32>,
    #[serde(rename = "Health")]
    health: Option<u32>,
}

#[derive(Deserialize)]
struct RawStatus {
    #[serde(rename = "DownloadRateLo")]
    rate_lo: Option<u64>,
    #[serde(rename = "DownloadRateHi")]
    rate_hi: Option<u64>,
    /// Before NZBGet 24.2, and still sent as a deprecated 32-bit twin.
    #[serde(rename = "DownloadRate")]
    rate: Option<u64>,
    #[serde(rename = "DownloadPaused", default)]
    paused: bool,
}

/// A 64-bit size from its two 32-bit halves.
fn wide(lo: Option<u64>, hi: Option<u64>) -> Option<u64> {
    lo.map(|lo| (hi.unwrap_or(0) << 32) | (lo & 0xFFFF_FFFF))
}

impl RawGroup {
    /// The id Radarr and Sonarr keep for this download.
    fn id(&self) -> String {
        self.parameters
            .iter()
            .find(|p| p.name == "drone")
            .and_then(|p| p.value.as_str())
            .filter(|v| !v.is_empty())
            .map_or_else(|| self.nzb_id.to_string(), str::to_string)
    }

    fn into_group(self, id: String, server_paused: bool) -> Option<Group> {
        let size = wide(self.size_lo, self.size_hi)?;
        let remaining = wide(self.left_lo, self.left_hi)?;
        let paused = wide(self.paused_lo, self.paused_hi).unwrap_or(0);
        let active = self.active_downloads > 0;
        let post = PostStage::of(&self.status).map(|stage| Post {
            stage,
            percent: self.post_progress.filter(|_| stage != PostStage::Waiting).map(|n| (n / 10).min(100) as u8),
        });
        let health = self.health.map(|h| h.min(1000) as u16);
        Some(if server_paused || (remaining == paused && remaining != 0) {
            Group { id, size, left: remaining, phase: Phase::Paused, active, post, health }
        } else {
            let left = remaining.saturating_sub(paused);
            let phase = if !active && remaining != 0 { Phase::Queued } else { Phase::Downloading };
            Group { id, size, left, phase, active, post, health }
        })
    }
}

pub struct NzbGet<'a, T: Transport> {
    link: &'a NzbGetLink,
    http: &'a T,
}

impl<'a, T: Transport> NzbGet<'a, T> {
    pub fn new(link: &'a NzbGetLink, http: &'a T) -> Self {
        Self { link, http }
    }

    /// One call and its `result`.
    fn call<R: DeserializeOwned>(&self, method: &str, params: &str) -> Result<R, NzbError> {
        let body = format!(r#"{{"method":"{method}","params":{params},"id":1}}"#);
        let reply = self.http.send(self.link, &body).map_err(|_| NzbError::Unreachable)?;
        match reply.status {
            401 | 403 => return Err(NzbError::Refused),
            200..=299 => {}
            500..=599 => return Err(NzbError::Failed),
            _ => return Err(NzbError::NotNzbGet),
        }
        let envelope: Envelope<R> = serde_json::from_slice(&reply.body).map_err(|_| NzbError::NotNzbGet)?;
        match (envelope.result, envelope.error) {
            (Some(result), _) => Ok(result),
            (None, Some(error)) => Err(match error.get("code").and_then(Value::as_i64) {
                Some(401 | 403) => NzbError::Refused,
                _ => NzbError::Failed,
            }),
            (None, None) => Err(NzbError::NotNzbGet),
        }
    }

    /// The server's version, which proves the address, the login and the API are right: the Test row.
    /// The queue is read too, because that is the call the page needs and a login that may not read it
    /// is no use here.
    pub fn test(&self) -> Result<String, NzbError> {
        let _: Vec<RawGroup> = self.call("listgroups", "[0]")?;
        self.call("version", "[]")
    }

    /// The downloads whose id is in `wanted` (exact matches only), and the server's rate. A `status`
    /// that cannot be read costs the rate and so the time left, not the sizes.
    pub fn view(&self, wanted: &[String]) -> Result<View, NzbError> {
        let raw: Vec<RawGroup> = self.call("listgroups", "[0]")?;
        let status: Option<RawStatus> = self.call("status", "[]").ok();
        let server_paused = status.as_ref().is_some_and(|s| s.paused);
        let rate = status.and_then(|s| wide(s.rate_lo, s.rate_hi).or(s.rate));
        let active = raw.iter().filter(|g| g.active_downloads > 0).count() as u32;
        let groups = raw
            .into_iter()
            .filter_map(|g| {
                let id = g.id();
                wanted.iter().any(|w| *w == id).then(|| g.into_group(id, server_paused)).flatten()
            })
            .collect();
        Ok(View { groups, rate, active })
    }
}

#[cfg(test)]
#[path = "nzbget_tests.rs"]
mod tests;
