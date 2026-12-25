//! **Yattee Server's API**, as far as a title's trailer needs it. The server speaks the Invidious API
//! (read live 2026-12-05):
//!
//! * `GET /api/v1/search?q=…&type=video` answers an array of videos, each with `videoId`, `title`,
//!   `author`, `lengthSeconds`, `liveNow` and `isUpcoming`.
//! * `GET /api/v1/videos/{id}?proxy=true` answers the video with `adaptiveFormats`: an H.264 video-only
//!   `mp4` (720p to 1080p taken) and an AAC `m4a`. With `proxy=true` the server rewrites each stream to
//!   its own `/proxy/relay?url=…&sig=…&exp=…`, which carries its signature in the address, takes no
//!   login, answers Range requests and expires after six hours; `media::pairmux` lays the two out as
//!   one file. The only whole file with sound, YouTube's 360p `mp4` (`formatStreams`), and the HLS
//!   master (video-only variants with separate audio renditions) are never used: a video with no sharp
//!   pair is no trailer.
//! * Credentials are an HTTP Basic header on the API calls; a wrong login answers `401`.
//!
//! Which video is a title's trailer is decided from what is known, never guessed: first the YouTube
//! videos TMDB lists for the title (Seerr hands over their type and name, not the `official` flag or the
//! date), then a search whose result must carry the title, say "official trailer", and come from a
//! studio's or network's own channel.
//!
//! Pure but for [`CurlTransport`]: everything else takes a [`Transport`], so the tests drive the flows
//! against a fake. The password only ever goes in a header; no value here holds it and nothing logs a URL.

pub use super::bazarr::TransportError;
use super::bazarr::enc;
use super::discover_titles::Clip;
use super::seerr::{Video, VideoKind};
use super::session::YatteeLink;
use serde_json::Value;

/// The product name: shown as is in every language.
pub const NAME: &str = "Yattee";

/// One reply of the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
}

pub trait Transport {
    /// GET `path_and_query` from the link's server, logged in as the link says.
    fn get(&self, link: &YatteeLink, path_and_query: &str) -> Result<Reply, TransportError>;
}

/// The real transport: libcurl through the `net` layer, verified against the TV's trust store and,
/// when that cannot verify the chain, the bundled public roots (as NZBGet's).
pub struct CurlTransport;

impl Transport for CurlTransport {
    fn get(&self, link: &YatteeLink, path_and_query: &str) -> Result<Reply, TransportError> {
        use plx_net::net::{self, RequestError, Tls};
        let url = format!("{}{path_and_query}", link.url.trim_end_matches('/'));
        let credentials = format!("{}:{}", link.username, link.password);
        let headers = vec![
            "Accept: application/json".to_string(),
            format!("Authorization: Basic {}", super::nzbget::base64(credentials.as_bytes())),
        ];
        let failure = match net::request_evidence(&url, &headers, "GET", None, net::API, false, Some(MAX_BODY), None) {
            Ok(resp) => return Ok(Reply { status: resp.status, body: resp.body }),
            Err(failure) => failure,
        };
        if failure.untrusted_chain().is_some() {
            let bundle = plx_base::paths::app_dir().join(net::keypin::ROOTS_FILE);
            if let Some(path) = bundle.to_str().filter(|_| bundle.is_file()) {
                if let Some(resp) = net::request_tls(&url, &headers, "GET", None, net::API, false, Some(MAX_BODY), Tls::CaBundle(path)) {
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

/// A search answers about twenty videos with all their thumbnails (20 KB measured) and a video's
/// own answer a few hundred KB with the recommendations; past this the read fails and the page keeps its art.
const MAX_BODY: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YatteeError {
    /// The server refused the login (401/403): trying again changes nothing.
    Refused,
    /// Nothing answered: no route, refused connection, too slow.
    Unreachable,
    /// Something answered, but not like Yattee Server.
    NotYattee,
    /// Yattee answered with an error, or an answer this reader cannot use.
    Failed,
}

/// A trailer shorter or longer than this is not one: teasers run from ten seconds, and past this are
/// the compilations and full-movie uploads.
const LENGTH_S: std::ops::RangeInclusive<u64> = 10..=420;

/// How many of TMDB's own picks are tried before a search: a removed or region-locked video is not the
/// end of the title's trailer, but the server is not asked all night.
const TMDB_TRIES: usize = 2;

pub struct Yattee<'a, T: Transport> {
    link: &'a YatteeLink,
    transport: &'a T,
}

impl<'a, T: Transport> Yattee<'a, T> {
    pub fn new(link: &'a YatteeLink, transport: &'a T) -> Self {
        Self { link, transport }
    }

    fn get(&self, path_and_query: &str) -> Result<Value, YatteeError> {
        let reply = self.transport.get(self.link, path_and_query).map_err(|_| YatteeError::Unreachable)?;
        match reply.status {
            200..=299 => serde_json::from_slice(&reply.body).map_err(|_| YatteeError::NotYattee),
            401 | 403 => Err(YatteeError::Refused),
            // A reverse proxy's own answer for a server that is not running behind it.
            502..=504 => Err(YatteeError::Unreachable),
            _ => Err(YatteeError::Failed),
        }
    }

    /// Log in and search once: the login works and the answer is a list of videos.
    pub fn test(&self) -> Result<(), YatteeError> {
        match self.get("/api/v1/search?q=trailer&type=video")? {
            Value::Array(_) => Ok(()),
            _ => Err(YatteeError::NotYattee),
        }
    }

    /// The trailer for a title, as a clip the player can open: TMDB's own pick first, else a checked search.
    /// `None` for a title that has none here; an error when the server could not be asked at all, which
    /// says nothing about the title.
    pub fn trailer(&self, title: &str, year: u32, tmdb_videos: &[Video]) -> Result<Option<Clip>, YatteeError> {
        for video in tmdb_order(tmdb_videos).into_iter().take(TMDB_TRIES) {
            if let Some(clip) = self.clip(&video.key)? {
                return Ok(Some(clip));
            }
        }
        let query = format!("{} {} official trailer", title.trim(), if year == 0 { String::new() } else { year.to_string() });
        let Some(found) = self.answer(&format!("/api/v1/search?q={}&type=video", enc(query.trim())))? else { return Ok(None) };
        search_pick(&found, title, year).map_or(Ok(None), |id| self.clip(&id))
    }

    /// One video's relayed stream, if it is a trailer-sized recording that is not live.
    fn clip(&self, id: &str) -> Result<Option<Clip>, YatteeError> {
        if !super::seerr::is_video_key(id) {
            return Ok(None);
        }
        let Some(video) = self.answer(&format!("/api/v1/videos/{id}?proxy=true"))? else { return Ok(None) };
        let playable = !flag(&video, "liveNow") && !flag(&video, "isUpcoming") && LENGTH_S.contains(&video["lengthSeconds"].as_u64().unwrap_or(0));
        let Some((picture, sound)) = split_of(self.link, &video).filter(|_| playable) else { return Ok(None) };
        // `master` is the picture file until the two are woven into one address (`app::requests::woven`)
        Ok(Some(Clip { title: video["title"].as_str().unwrap_or_default().to_string(), master: picture.clone(), split: Some((picture, sound)) }))
    }

    /// One call's answer; `None` when Yattee itself said no, as for a video that was removed.
    fn answer(&self, path_and_query: &str) -> Result<Option<Value>, YatteeError> {
        match self.get(path_and_query) {
            Ok(value) => Ok(Some(value)),
            Err(YatteeError::Failed) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// TMDB's videos for a title in the order to try them: trailers before teasers (nothing else is
/// a trailer), a name that says "official" before one that does not, and TMDB's own order within each.
/// Compilations of a different kind in a trailer's clothes are left out by name.
pub fn tmdb_order(videos: &[Video]) -> Vec<&Video> {
    const NOT_A_TRAILER: &[&str] = &["reaction", "review", "breakdown", "recap", "behind the scenes", "interview", "fan made", "fan-made"];
    let mut picks: Vec<(u8, &Video)> = videos
        .iter()
        .filter(|v| matches!(v.kind, VideoKind::Trailer | VideoKind::Teaser))
        .filter(|v| {
            let name = v.name.to_lowercase();
            !NOT_A_TRAILER.iter().any(|w| name.contains(w))
        })
        .map(|v| {
            let official = v.name.to_lowercase().contains("official");
            (u8::from(v.kind == VideoKind::Teaser) * 2 + u8::from(!official), v)
        })
        .collect();
    picks.sort_by_key(|(rank, _)| *rank);
    picks.into_iter().map(|(_, v)| v).collect()
}

/// The channel's words that mark a studio's, a distributor's or a network's own upload.
const OWN_CHANNEL: &[&str] = &[
    "warner", "disney", "netflix", "universal", "paramount", "lionsgate", "searchlight", "lucasfilm", "marvel", "pixar",
    "dreamworks", "legendary", "blumhouse", "miramax", "magnolia", "criterion", "crunchyroll", "funimation", "shudder",
    "peacock", "starz", "showtime", "sony", "pictures", "studios", "entertainment", "films", "mgm", "hbo", "fx", "amc",
    "a24", "ifc", "neon", "bbc", "itv", "max", "apple", "focus", "amazon", "hulu", "mubi", "primevideo", "sky",
];

/// The channel's words that mark a re-uploader, an aggregator or a commentator, whatever else the name says.
const NOT_OWN_CHANNEL: &[&str] = &[
    "ign", "rotten", "tomatoes", "movieclips", "joblo", "trailers", "trailer", "fandango", "reaction", "reacts", "review",
    "reviews", "fan", "fans",
];

/// Lowercase words, apostrophes dropped (`Don't` and `Dont` agree), everything else a break.
fn tokens(text: &str) -> Vec<String> {
    text.replace(['\'', '\u{2019}'], "")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn own_channel(author: &str) -> bool {
    let words = tokens(author);
    words.iter().any(|w| OWN_CHANNEL.iter().any(|k| w == k || (k.len() >= 5 && w.starts_with(k)))) && !words.iter().any(|w| NOT_OWN_CHANNEL.contains(&w.as_str()))
}

/// The year a video's title names, when it names one (`1999`..`2099`), so a remake's trailer does not pass for the original's.
fn named_year(title: &str) -> Option<u32> {
    tokens(title).iter().filter(|t| t.len() == 4).filter_map(|t| t.parse::<u32>().ok()).find(|y| (1900..2100).contains(y))
}

/// The id of the search result that is the title's own official trailer, if one is. The first
/// result (the server's relevance order) that passes every check wins: the title leads the video's
/// title, "official trailer" is in it, it is not live or upcoming and is trailer-sized, a year it
/// names is the title's (give or take one), and the channel is a studio's or network's own.
pub fn search_pick(results: &Value, title: &str, year: u32) -> Option<String> {
    let wanted = tokens(title);
    if wanted.is_empty() {
        return None;
    }
    results.as_array()?.iter().find_map(|r| {
        let name = tokens(r["title"].as_str()?);
        // the title, then what a trailer's name says next: a sequel's or a remake's name does not continue like this
        let continues = name.get(wanted.len()).is_some_and(|next| {
            matches!(next.as_str(), "official" | "trailer" | "teaser" | "final" | "new")
                || next.parse::<u32>().is_ok_and(|n| year != 0 && n.abs_diff(year) <= 1)
        });
        let ok = r["type"].as_str().is_none_or(|t| t == "video")
            && name.starts_with(&wanted)
            && continues
            && name.iter().any(|w| w == "official")
            && name.iter().any(|w| w == "trailer" || w == "teaser")
            && !name.iter().any(|w| matches!(w.as_str(), "reaction" | "reacts" | "review" | "breakdown" | "explained" | "recap" | "parody" | "fan"))
            && !flag(r, "liveNow")
            && !flag(r, "isUpcoming")
            && LENGTH_S.contains(&r["lengthSeconds"].as_u64().unwrap_or(0))
            && named_year(r["title"].as_str()?).is_none_or(|n| year == 0 || n.abs_diff(year) <= 1)
            && r["author"].as_str().is_some_and(own_channel);
        let id = r["videoId"].as_str()?;
        (ok && super::seerr::is_video_key(id)).then(|| id.to_string())
    })
}

/// The server's relay address of a stream, when it is the link's own server relaying it.
fn relayed<'v>(link: &YatteeLink, s: &'v Value) -> Option<&'v str> {
    let url = s["url"].as_str()?;
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let (authority, path) = rest.split_once('/')?;
    (authority.eq_ignore_ascii_case(link.host()?) && path.starts_with("proxy/")).then_some(url)
}

/// The least height a trailer is played at.
pub const MIN_HEIGHT: u64 = 720;

/// The tallest H.264 video-only `mp4` from 720p to 1080p and the best AAC `m4a`, both relayed by the
/// link's server: YouTube's sharp trailers, which come as two files. The set's decoder takes H.264 and
/// AAC only (no VP9 or AV1), 1080p is what the preview is sized for, and nothing below 720p is played.
pub fn split_of(link: &YatteeLink, video: &Value) -> Option<(String, String)> {
    let formats = video["adaptiveFormats"].as_array()?;
    let kind = |s: &Value| s["type"].as_str().unwrap_or_default().to_owned();
    let picture = formats
        .iter()
        .filter(|s| s["container"].as_str() == Some("mp4") && kind(s).contains("avc1"))
        .filter_map(|s| Some((s["height"].as_u64().filter(|h| (MIN_HEIGHT..=1080).contains(h))?, relayed(link, s)?)))
        .max_by_key(|(height, _)| *height)?;
    let sound = formats
        .iter()
        .filter(|s| s["container"].as_str() == Some("m4a") && kind(s).contains("mp4a.40.2"))
        .filter_map(|s| Some((s["bitrate"].as_str().and_then(|b| b.parse::<u64>().ok()).or(s["bitrate"].as_u64())?, relayed(link, s)?)))
        .max_by_key(|(bitrate, _)| *bitrate)?;
    Some((picture.1.to_owned(), sound.1.to_owned()))
}

#[cfg(test)]
#[path = "yattee_tests.rs"]
mod tests;
