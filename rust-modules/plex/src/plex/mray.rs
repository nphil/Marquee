//! **M-Ray's API**: the viewer's own service that names who is on screen when a film is paused
//! (Settings > Integrations > M-Ray). Every `/v1/*` call carries `Authorization: Bearer <token>`.
//!
//! * `GET /v1/scene?item=<ratingKey>&t=<ms>&wait=<ms>` answers `{status, faces[], cast[], trivia[]}`;
//!   `status` is `loading` (ask again in a second), `ready`, `no_faces` or `unavailable`.
//! * `GET /v1/trivia?item=<ratingKey>` answers a title's trivia lines; `POST /v1/trivia/shown` tells
//!   the service which were on screen long enough to read.
//! * `POST /v1/opened` asks it to store a title or person the viewer looked at; `GET /v1/person`
//!   answers what it stored about a person, for when Seerr cannot.
//! * `GET /v1/photos` answers a performer's photos ([`photos`]).
//! * `GET /v1/status` answers the service's state, also while it is off.
//! * `POST /v1/enable` and `POST /v1/disable` switch the service and answer the status.
//!
//! Pure but for [`CurlTransport`]: the parsers and the client take a [`Transport`], so the tests drive
//! them against a fake. The token only ever goes in a header; nothing here logs a URL.

pub mod photos;

pub use super::bazarr::TransportError;
use super::seerr::{Bio, Credit, Kind};
use super::session::MrayLink;
use serde_json::Value;

/// The product name: shown as is in every language.
pub const NAME: &str = "M-Ray";

/// A scene lists at most five faces and two trivia lines; the cast row is a film's billing.
const MAX_FACES: usize = 5;
pub const MAX_TRIVIA: usize = 2;
pub const MAX_CAST: usize = 40;
/// Lines asked for a title: more than a playback ever shows.
const TRIVIA_LIMIT: usize = 12;
/// A scene answer is a few KB, a busy performer's credits a few hundred; past this the read fails
/// and the screen stays as it was.
const MAX_BODY: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
}

pub trait Transport {
    /// `method` `path_and_query` on the link's service with its token; `body` is JSON.
    fn send(&self, link: &MrayLink, method: &str, path_and_query: &str, body: Option<&[u8]>) -> Result<Reply, TransportError>;
}

/// The real transport: libcurl through the `net` layer, verified against the TV's trust store and,
/// when that cannot verify the chain, the bundled public roots.
pub struct CurlTransport;

impl Transport for CurlTransport {
    fn send(&self, link: &MrayLink, method: &str, path_and_query: &str, body: Option<&[u8]>) -> Result<Reply, TransportError> {
        use plx_net::net::{self, RequestError, Tls};
        let url = format!("{}{path_and_query}", link.url.trim_end_matches('/'));
        let mut headers = vec!["Accept: application/json".to_string(), format!("Authorization: Bearer {}", link.token)];
        if body.is_some() {
            headers.push("Content-Type: application/json".into());
        }
        let failure = match net::request_evidence(&url, &headers, method, body, net::API, false, Some(MAX_BODY), None) {
            Ok(resp) => return Ok(Reply { status: resp.status, body: resp.body }),
            Err(failure) => failure,
        };
        if failure.untrusted_chain().is_some() {
            let bundle = plx_base::paths::app_dir().join(net::keypin::ROOTS_FILE);
            if let Some(path) = bundle.to_str().filter(|_| bundle.is_file()) {
                if let Some(resp) = net::request_tls(&url, &headers, method, body, net::API, false, Some(MAX_BODY), Tls::CaBundle(path)) {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MrayError {
    /// The service refused the token (401/403).
    Refused,
    Unreachable,
    /// Something answered, but not like M-Ray.
    NotMray,
    Failed,
}

/// A normalised box, top-left origin, fractions of the frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceBox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    pub tmdb: u64,
    pub name: String,
    pub character: String,
    /// The headshot's address on TMDB's image host; the player loads it through the image cache.
    pub headshot: String,
    /// The character is named in the subtitles around this frame.
    pub mentioned: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Face {
    pub person: Person,
    pub confidence: f32,
    pub bbox: FaceBox,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Wikipedia,
    Fandom,
    Reddit,
    /// A line the owner wrote: it names no source.
    Mine,
}

impl Source {
    /// The site's own name, the same in every language; `None` where no source line is drawn.
    pub fn name(self) -> Option<&'static str> {
        match self {
            Source::Wikipedia => Some("Wikipedia"),
            Source::Fandom => Some("Fandom"),
            Source::Reddit => Some("Reddit"),
            Source::Mine => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trivia {
    /// The line's number at the service, for the "shown" report; an older service sends none.
    pub id: Option<u64>,
    pub text: String,
    pub source: Source,
}

/// A title's lines for the card shown while it plays.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TitleTrivia {
    /// The lines not shown lately, best next first.
    pub lines: Vec<Trivia>,
    /// The service is still collecting: asking again later may bring lines.
    pub checking: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Loading,
    Ready,
    NoFaces,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub phase: Phase,
    pub faces: Vec<Face>,
    pub cast: Vec<Person>,
    pub trivia: Vec<Trivia>,
}

/// The faces below this are not shown as tags, whatever the service sends.
pub const MIN_CONFIDENCE: f32 = 0.80;

fn person(v: &Value) -> Option<Person> {
    let headshot = v.get("headshot_url")?.as_str().filter(|s| !s.is_empty())?;
    Some(Person {
        tmdb: v.get("tmdb_person_id")?.as_u64()?,
        name: v.get("name")?.as_str().filter(|s| !s.is_empty())?.to_string(),
        character: v.get("character").and_then(Value::as_str).unwrap_or("").to_string(),
        headshot: headshot.to_string(),
        mentioned: v.get("mentioned").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// A scene out of the service's JSON. Entries without a headshot, a name or an id are dropped; faces
/// need a box inside the frame.
pub fn parse_scene(body: &[u8]) -> Result<Scene, MrayError> {
    let v: Value = serde_json::from_slice(body).map_err(|_| MrayError::NotMray)?;
    let phase = match v.get("status").and_then(Value::as_str).ok_or(MrayError::NotMray)? {
        "loading" => Phase::Loading,
        "ready" => Phase::Ready,
        "no_faces" => Phase::NoFaces,
        "unavailable" => Phase::Unavailable,
        _ => return Err(MrayError::NotMray),
    };
    let list = |name: &str| v.get(name).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let faces = list("faces")
        .iter()
        .filter_map(|f| {
            let b = f.get("box")?;
            let n = |k: &str| b.get(k).and_then(Value::as_f64).map(|x| x as f32);
            let bbox = FaceBox { x: n("x")?, y: n("y")?, w: n("w")?, h: n("h")? };
            let inside = bbox.w > 0.0 && bbox.h > 0.0 && bbox.x >= 0.0 && bbox.y >= 0.0 && bbox.x + bbox.w <= 1.001 && bbox.y + bbox.h <= 1.001;
            let confidence = f.get("confidence").and_then(Value::as_f64)? as f32;
            (inside && confidence >= MIN_CONFIDENCE).then(|| Some(Face { person: person(f)?, confidence, bbox }))?
        })
        .take(MAX_FACES)
        .collect();
    let cast = list("cast").iter().filter_map(person).take(MAX_CAST).collect();
    let trivia = list("trivia").iter().filter_map(trivia_line).take(MAX_TRIVIA).collect();
    Ok(Scene { phase, faces, cast, trivia })
}

/// One trivia entry; `None` without text or from a source this app cannot name.
fn trivia_line(t: &Value) -> Option<Trivia> {
    let text = t.get("text")?.as_str().map(str::trim).filter(|s| !s.is_empty())?;
    let source = match t.get("source").and_then(Value::as_str)? {
        "wikipedia" => Source::Wikipedia,
        "fandom" => Source::Fandom,
        "reddit" => Source::Reddit,
        "mine" => Source::Mine,
        _ => return None,
    };
    Some(Trivia { id: t.get("id").and_then(Value::as_u64), text: text.to_string(), source })
}

/// `GET /v1/trivia`: only lines that are fresh and can be reported as shown.
pub fn parse_trivia(body: &[u8]) -> Result<TitleTrivia, MrayError> {
    let v: Value = serde_json::from_slice(body).map_err(|_| MrayError::NotMray)?;
    let checking = match v.get("status").and_then(Value::as_str).ok_or(MrayError::NotMray)? {
        "checking" => true,
        "ready" | "none" => false,
        _ => return Err(MrayError::NotMray),
    };
    let lines = v
        .get("trivia")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|t| t.get("fresh").and_then(Value::as_bool) == Some(true))
        .filter_map(trivia_line)
        .filter(|t| t.id.is_some())
        .take(TRIVIA_LIMIT)
        .collect();
    Ok(TitleTrivia { lines, checking })
}

/// The Amazon recognition helper's state, as the settings page shows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Amazon {
    pub configured: bool,
    pub enabled: bool,
    pub used: u32,
    pub limit: u32,
    pub stopped: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// The service itself is on (the NAS side of the switch).
    pub enabled: bool,
    pub amazon: Amazon,
}

pub fn parse_status(body: &[u8]) -> Result<Status, MrayError> {
    let v: Value = serde_json::from_slice(body).map_err(|_| MrayError::NotMray)?;
    let enabled = v.get("enabled").and_then(Value::as_bool).ok_or(MrayError::NotMray)?;
    let a = v.get("amazon");
    let flag = |k: &str| a.and_then(|a| a.get(k)).and_then(Value::as_bool).unwrap_or(false);
    let num = |k: &str| a.and_then(|a| a.get(k)).and_then(Value::as_u64).map_or(0, |n| n.min(u32::MAX as u64) as u32);
    Ok(Status {
        enabled,
        amazon: Amazon { configured: flag("configured"), enabled: flag("enabled"), used: num("used"), limit: num("limit"), stopped: flag("stopped") },
    })
}

/// The first video packet of a video-copying conversion, as the player labels it, and its byte
/// size. The service finds that packet in the file and so cuts the frame on screen, which such a
/// conversion (starting on an earlier keyframe) puts behind the playhead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keyframe {
    pub ms: u64,
    pub size: u64,
}

fn keyframe_query(kf: Option<Keyframe>) -> String {
    kf.map_or_else(String::new, |k| format!("&kf={}&kfsize={}", k.ms, k.size))
}

/// A rating key as a query value.
fn query_key(rating_key: &str) -> String {
    rating_key.chars().filter(char::is_ascii_alphanumeric).collect()
}

pub struct Mray<'a, T: Transport> {
    link: &'a MrayLink,
    transport: &'a T,
}

impl<'a, T: Transport> Mray<'a, T> {
    pub fn new(link: &'a MrayLink, transport: &'a T) -> Self {
        Self { link, transport }
    }

    fn call(&self, method: &str, path: &str, body: Option<&[u8]>) -> Result<Vec<u8>, MrayError> {
        let reply = self.transport.send(self.link, method, path, body).map_err(|_| MrayError::Unreachable)?;
        match reply.status {
            200..=299 => Ok(reply.body),
            401 | 403 => Err(MrayError::Refused),
            _ => Err(MrayError::Failed),
        }
    }

    /// The scene at `position_ms` of the title `rating_key`. The service holds the request up to a
    /// second and a half before it answers `loading`.
    pub fn scene(&self, rating_key: &str, position_ms: u64, kf: Option<Keyframe>) -> Result<Scene, MrayError> {
        let (key, kf) = (query_key(rating_key), keyframe_query(kf));
        parse_scene(&self.call("GET", &format!("/v1/scene?item={key}&t={position_ms}&wait=1500{kf}"), None)?)
    }

    /// Asks the service to get the title `rating_key` ready, so the first pause answers sooner.
    pub fn prepare(&self, rating_key: &str, kf: Option<Keyframe>) -> Result<(), MrayError> {
        let (key, kf) = (query_key(rating_key), keyframe_query(kf));
        self.call("POST", &format!("/v1/prepare?item={key}{kf}"), Some(b"{}")).map(drop)
    }

    /// The trivia of title `rating_key`, for the card shown while it plays.
    pub fn trivia(&self, rating_key: &str) -> Result<TitleTrivia, MrayError> {
        let key = query_key(rating_key);
        parse_trivia(&self.call("GET", &format!("/v1/trivia?item={key}&limit={TRIVIA_LIMIT}"), None)?)
    }

    /// These lines were on screen long enough to read.
    pub fn trivia_shown(&self, ids: &[u64]) -> Result<(), MrayError> {
        let body = serde_json::json!({ "ids": ids }).to_string();
        self.call("POST", "/v1/trivia/shown", Some(body.as_bytes())).map(drop)
    }

    /// The viewer looked at this title, or at this person (`None`): the service stores it.
    pub fn opened(&self, kind: Option<Kind>, tmdb: u32) -> Result<(), MrayError> {
        let kind = match kind {
            Some(Kind::Movie) => "movie",
            Some(Kind::Tv) => "tv",
            None => "person",
        };
        let body = serde_json::json!({ "kind": kind, "tmdb": tmdb }).to_string();
        self.call("POST", "/v1/opened", Some(body.as_bytes())).map(drop)
    }

    /// What the service stored about the person `tmdb`, read as Seerr's answers are.
    pub fn person(&self, tmdb: u32) -> Result<(Bio, Vec<Credit>), MrayError> {
        let body = self.call("GET", &format!("/v1/person?id={tmdb}"), None)?;
        super::seerr::stored_person(&body).ok_or(MrayError::NotMray)
    }

    pub fn status(&self) -> Result<Status, MrayError> {
        parse_status(&self.call("GET", "/v1/status", None)?)
    }

    /// Switch the service on or off; it answers its new state.
    pub fn set_enabled(&self, on: bool) -> Result<Status, MrayError> {
        let path = if on { "/v1/enable" } else { "/v1/disable" };
        parse_status(&self.call("POST", path, Some(b"{}"))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const SCENE: &str = r#"{"status":"ready","item":{"rating_key":"102"},"frame":{"position_ms":1,"width":1920,"height":1080},
      "faces":[{"tmdb_person_id":1,"name":"Ann","character":"Eve","headshot_url":"https://image.tmdb.org/t/p/w185/a.jpg","confidence":0.93,"box":{"x":0.1,"y":0.2,"w":0.1,"h":0.2},"voice":false},
               {"tmdb_person_id":2,"name":"Low","character":"X","headshot_url":"https://i/b.jpg","confidence":0.5,"box":{"x":0.5,"y":0.2,"w":0.1,"h":0.2}},
               {"tmdb_person_id":3,"name":"Out","character":"X","headshot_url":"https://i/c.jpg","confidence":0.9,"box":{"x":0.95,"y":0.2,"w":0.2,"h":0.2}}],
      "cast":[{"tmdb_person_id":5,"name":"Bob","character":"Max","headshot_url":"https://i/d.jpg","order":0},
              {"tmdb_person_id":6,"name":"NoPic","character":"Y","headshot_url":"","order":1}],
      "trivia":[{"text":" Shot in one take. ","source":"wikipedia","url":"https://w"},{"text":"x","source":"imdb","url":""}]}"#;

    #[test]
    fn a_scene_keeps_confident_boxed_faces_and_drops_entries_it_cannot_show() {
        let s = parse_scene(SCENE.as_bytes()).unwrap();
        assert_eq!(s.phase, Phase::Ready);
        assert_eq!(s.faces.len(), 1);
        assert_eq!(s.faces[0].person.name, "Ann");
        assert_eq!(s.faces[0].bbox, FaceBox { x: 0.1, y: 0.2, w: 0.1, h: 0.2 });
        assert_eq!(s.cast.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Bob"]);
        assert_eq!(s.trivia, vec![Trivia { id: None, text: "Shot in one take.".into(), source: Source::Wikipedia }]);
    }

    #[test]
    fn trivia_for_playback_keeps_only_fresh_numbered_lines_from_known_sources() {
        let got = parse_trivia(
            br#"{"status":"ready","trivia":[
              {"id":1,"text":"a","source":"reddit","url":"u","fresh":true},
              {"id":2,"text":"b","source":"mine","url":"","fresh":true},
              {"id":3,"text":"seen","source":"fandom","url":"u","fresh":false},
              {"text":"no number","source":"wikipedia","fresh":true},
              {"id":5,"text":"x","source":"imdb","fresh":true}]}"#,
        )
        .unwrap();
        assert_eq!(got.lines.iter().map(|t| (t.id, t.source)).collect::<Vec<_>>(), [(Some(1), Source::Reddit), (Some(2), Source::Mine)]);
        assert!(!got.checking);
        assert_eq!((Source::Reddit.name(), Source::Mine.name()), (Some("Reddit"), None));
        assert!(parse_trivia(br#"{"status":"checking","trivia":[]}"#).unwrap().checking);
        assert_eq!(parse_trivia(br#"{"error":"not found"}"#), Err(MrayError::NotMray));
    }

    #[test]
    fn statuses_and_junk() {
        let un = parse_scene(br#"{"status":"unavailable","reason":"disabled","faces":[],"cast":[],"trivia":[]}"#).unwrap();
        assert_eq!((un.phase, un.faces.len()), (Phase::Unavailable, 0));
        assert_eq!(parse_scene(br#"{"status":"loading"}"#).unwrap().phase, Phase::Loading);
        assert_eq!(parse_scene(br#"{"status":"weird"}"#), Err(MrayError::NotMray));
        assert_eq!(parse_scene(b"<html>"), Err(MrayError::NotMray));
    }

    #[test]
    fn status_reads_the_amazon_block() {
        let s = parse_status(br#"{"ok":true,"enabled":true,"amazon":{"configured":true,"enabled":true,"used":412,"limit":1000,"stopped":false}}"#).unwrap();
        assert_eq!(s, Status { enabled: true, amazon: Amazon { configured: true, enabled: true, used: 412, limit: 1000, stopped: false } });
        assert!(!parse_status(br#"{"enabled":false}"#).unwrap().amazon.configured);
    }

    struct Fake(RefCell<Vec<String>>, u16, &'static str);
    impl Transport for Fake {
        fn send(&self, _: &MrayLink, method: &str, path: &str, _: Option<&[u8]>) -> Result<Reply, TransportError> {
            self.0.borrow_mut().push(format!("{method} {path}"));
            Ok(Reply { status: self.1, body: self.2.as_bytes().to_vec() })
        }
    }

    #[test]
    fn the_client_builds_its_paths_and_maps_refusals() {
        let link = MrayLink { url: "https://m".into(), token: "t".into(), enabled: true, ..Default::default() };
        let ok = Fake(RefCell::new(vec![]), 200, r#"{"status":"loading"}"#);
        Mray::new(&link, &ok).scene("10/2?x", 5000, None).unwrap();
        assert_eq!(ok.0.borrow()[0], "GET /v1/scene?item=102x&t=5000&wait=1500");
        let kf = Some(Keyframe { ms: 4083, size: 912 });
        Mray::new(&link, &ok).scene("102", 5000, kf).unwrap();
        Mray::new(&link, &ok).prepare("102", kf).unwrap();
        assert_eq!(ok.0.borrow()[1], "GET /v1/scene?item=102&t=5000&wait=1500&kf=4083&kfsize=912");
        assert_eq!(ok.0.borrow()[2], "POST /v1/prepare?item=102&kf=4083&kfsize=912");
        let no = Fake(RefCell::new(vec![]), 401, "");
        assert_eq!(Mray::new(&link, &no).status(), Err(MrayError::Refused));
    }
}
