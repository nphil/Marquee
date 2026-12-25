use super::*;
use serde_json::json;
use std::cell::RefCell;

/// Answers each path with the canned reply for it; remembers every path asked.
struct Fake {
    answer: Box<dyn Fn(&str) -> Result<Reply, TransportError>>,
    asked: RefCell<Vec<String>>,
}

impl Transport for Fake {
    fn get(&self, _: &YatteeLink, path: &str) -> Result<Reply, TransportError> {
        self.asked.borrow_mut().push(path.to_string());
        (self.answer)(path)
    }
}

fn link() -> YatteeLink {
    YatteeLink { url: "https://yattee.example.net".into(), username: "u".into(), password: "p".into(), enabled: true }
}

fn reply(status: u16, body: Value) -> Result<Reply, TransportError> {
    Ok(Reply { status, body: body.to_string().into_bytes() })
}

fn video(key: &str, name: &str, kind: VideoKind) -> Video {
    Video { key: key.into(), name: name.into(), kind }
}

/// What `/api/v1/videos/{id}?proxy=true` answers: the 360p relay and the HLS manifest, which are never
/// played, and the sharp pair.
fn detail(title: &str, seconds: u64) -> Value {
    json!({
        "title": title, "lengthSeconds": seconds, "liveNow": false, "isUpcoming": false,
        "adaptiveFormats": adaptive()["adaptiveFormats"],
        "formatStreams": [
            {"itag": "602", "container": "hls", "type": "application/vnd.apple.mpegurl", "height": 144,
             "url": "https://manifest.googlevideo.com/api/manifest/hls_variant/x"},
            {"itag": "18", "container": "mp4", "type": "video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"", "height": 360,
             "url": "https://yattee.example.net/proxy/relay?url=abc&sig=s&exp=1"}
        ]
    })
}

fn result(id: &str, name: &str, author: &str, seconds: u64) -> Value {
    json!({"type": "video", "videoId": id, "title": name, "author": author, "lengthSeconds": seconds, "liveNow": false, "isUpcoming": false})
}

fn fake(answer: impl Fn(&str) -> Result<Reply, TransportError> + 'static) -> Fake {
    Fake { answer: Box::new(answer), asked: RefCell::default() }
}

const V1080: &str = "https://yattee.example.net/proxy/relay?v1080";
const A128: &str = "https://yattee.example.net/proxy/relay?a128";

#[test]
fn tmdbs_official_trailer_is_played_as_the_sharp_pair_with_no_search() {
    let f = fake(|path| match path {
        "/api/v1/videos/offTrailer1?proxy=true" => reply(200, detail("Weapons | Official Trailer", 116)),
        other => panic!("unexpected call {other}"),
    });
    let videos = [
        video("clip0000001", "Opening scene", VideoKind::Clip),
        video("teaser00001", "Teaser", VideoKind::Teaser),
        video("trailerAAAA", "Trailer 2", VideoKind::Trailer),
        video("offTrailer1", "Official Trailer", VideoKind::Trailer),
    ];
    let clip = Yattee::new(&link(), &f).trailer("Weapons", 2025, &videos).unwrap().expect("a clip");
    assert_eq!(clip, Clip { title: "Weapons | Official Trailer".into(), master: V1080.into(), split: Some((V1080.into(), A128.into())) });
    assert_eq!(f.asked.borrow().len(), 1);
}

#[test]
fn tmdb_picks_are_trailers_then_teasers_official_names_first_and_never_a_reaction() {
    let videos = [
        video("teaser00001", "Official Teaser", VideoKind::Teaser),
        video("plain000001", "Trailer", VideoKind::Trailer),
        video("react000001", "Official Trailer Reaction", VideoKind::Trailer),
        video("feat0000001", "Official Featurette", VideoKind::Featurette),
        video("offic000001", "Official Trailer", VideoKind::Trailer),
    ];
    let keys: Vec<&str> = tmdb_order(&videos).iter().map(|v| v.key.as_str()).collect();
    assert_eq!(keys, ["offic000001", "plain000001", "teaser00001"]);
}

#[test]
fn a_dead_tmdb_pick_falls_to_the_next_then_to_a_search_whose_result_is_checked() {
    let f = fake(|path| {
        if path.starts_with("/api/v1/search?q=Weapons%202025%20official%20trailer&type=video") {
            return reply(200, json!([
                result("ignAAAAAAAA", "Weapons - Official Trailer #2 (2025)", "IGN", 121),
                result("oldAAAAAAAA", "Weapons Official Trailer (1999)", "Warner Bros.", 100),
                result("longAAAAAAA", "Weapons | Official Trailer", "Warner Bros.", 3000),
                result("goodAAAAAAA", "Weapons | Official Trailer", "Warner Bros.", 116),
            ]));
        }
        match path {
            "/api/v1/videos/goodAAAAAAA?proxy=true" => reply(200, detail("Weapons | Official Trailer", 116)),
            p if p.starts_with("/api/v1/videos/") => reply(500, json!({})),
            other => panic!("unexpected call {other}"),
        }
    });
    let videos = [video("dead0000001", "Official Trailer", VideoKind::Trailer), video("dead0000002", "Trailer", VideoKind::Trailer), video("dead0000003", "Trailer 3", VideoKind::Trailer)];
    let clip = Yattee::new(&link(), &f).trailer("Weapons", 2025, &videos).unwrap().expect("a clip");
    assert_eq!(clip.master, V1080);
    // two tries of TMDB's list (the third is never asked), the search, the search's one pick
    assert_eq!(f.asked.borrow().len(), 4);
}

#[test]
fn a_search_result_is_refused_unless_every_check_passes() {
    let r = |name: &str, author: &str, seconds: u64| json!([result("abcdefghijk", name, author, seconds)]);
    let pick = |v: Value| search_pick(&v, "Dune", 2021);
    assert_eq!(pick(r("Dune | Official Trailer", "Warner Bros. Pictures", 150)).as_deref(), Some("abcdefghijk"));
    assert_eq!(pick(r("DUNE – Official Trailer (2021)", "Warner Bros. Pictures", 150)).as_deref(), Some("abcdefghijk"));
    assert_eq!(pick(r("Dune (1984) | Official Trailer", "Universal Pictures", 150)), None, "another year's film");
    assert_eq!(pick(r("Dune Official Trailer Reaction", "Warner Bros.", 150)), None, "the title leads but it is not the trailer");
    assert_eq!(pick(r("Dune | Official Trailer", "Rotten Tomatoes Trailers", 150)), None, "an aggregator");
    assert_eq!(pick(r("Dune | Official Trailer", "Some Fan Channel", 150)), None, "not a studio's channel");
    assert_eq!(pick(r("Dune | Official Trailer", "Warner Bros.", 5)), None, "too short");
    assert_eq!(pick(r("Dune: Part Two | Official Trailer", "Warner Bros.", 150)), None, "a sequel shares the lead");
    assert_eq!(pick(r("Making of Dune | Official Trailer", "Warner Bros.", 150)), None, "the title must lead");
    assert_eq!(search_pick(&r("Dune | Official Trailer", "Warner Bros.", 150), "", 2021), None);
}

#[test]
fn a_live_or_upcoming_video_is_not_played_even_when_it_is_the_tmdb_pick() {
    let f = fake(|_| {
        let mut live = detail("Official Trailer", 116);
        live["liveNow"] = json!(true);
        reply(200, live)
    });
    let videos = [video("liveAAAAAAA", "Official Trailer", VideoKind::Trailer)];
    assert_eq!(Yattee::new(&link(), &f).trailer("X", 0, &videos), Ok(None));
}

#[test]
fn a_video_with_only_the_360p_file_or_nothing_above_480p_is_no_trailer() {
    let only_360 = |mut d: Value| {
        d.as_object_mut().unwrap().remove("adaptiveFormats");
        d
    };
    let videos = [video("offTrailer1", "Official Trailer", VideoKind::Trailer)];
    let ask = |d: Value| {
        let f = fake(move |path| if path.starts_with("/api/v1/videos/") { reply(200, d.clone()) } else { reply(200, json!([])) });
        Yattee::new(&link(), &f).trailer("Weapons", 2025, &videos).expect("the server answered")
    };
    assert_eq!(ask(only_360(detail("t", 100))), None, "the 360p file with sound is never the fallback");
    let mut sd = detail("t", 100);
    sd["adaptiveFormats"].as_array_mut().unwrap().retain(|s| s["height"].as_u64().unwrap_or(0) < 700 && s["container"] != "webm");
    assert_eq!(ask(sd), None, "no sharp picture, no trailer");
}

#[test]
fn a_removed_video_is_a_miss_and_a_server_that_is_down_is_not() {
    let videos = [video("offTrailer1", "Official Trailer", VideoKind::Trailer)];
    let ask = |status: u16| {
        let f = fake(move |path| if path.starts_with("/api/v1/videos/") { reply(status, json!({"detail": "x"})) } else { reply(200, json!([])) });
        Yattee::new(&link(), &f).trailer("Weapons", 2025, &videos)
    };
    assert_eq!(ask(404), Ok(None));
    assert_eq!(ask(502), Err(YatteeError::Unreachable), "the reverse proxy answered for a stopped server");
    assert_eq!(ask(401), Err(YatteeError::Refused));
}

#[test]
fn the_test_tells_a_refused_login_from_something_that_is_not_yattee() {
    let answer = |status, body: Value| fake(move |_| reply(status, body.clone()));
    assert_eq!(Yattee::new(&link(), &answer(200, json!([]))).test(), Ok(()));
    assert_eq!(Yattee::new(&link(), &answer(401, json!({"detail": "Authentication required"}))).test(), Err(YatteeError::Refused));
    assert_eq!(Yattee::new(&link(), &answer(200, json!({"hello": 1}))).test(), Err(YatteeError::NotYattee));
    assert_eq!(Yattee::new(&link(), &fake(|_| Err(TransportError::Unreachable))).test(), Err(YatteeError::Unreachable));
}

fn adaptive() -> Value {
    let f = |itag: &str, container: &str, kind: &str, height: u64, bitrate: &str, url: &str| {
        json!({"itag": itag, "container": container, "type": kind, "height": height, "bitrate": bitrate, "url": url})
    };
    let host = "https://yattee.example.net/proxy/relay?";
    json!({"adaptiveFormats": [
        f("137", "mp4", "video/mp4; codecs=\"avc1.640028\"", 1080, "1274820", &format!("{host}v1080")),
        f("136", "mp4", "video/mp4; codecs=\"avc1.4D401F\"", 720, "498309", &format!("{host}v720")),
        f("401", "mp4", "video/mp4; codecs=\"av01.0.12M.08\"", 2160, "9000000", &format!("{host}av1")),
        f("248", "webm", "video/webm; codecs=\"vp9\"", 1080, "1500000", &format!("{host}vp9")),
        f("264", "mp4", "video/mp4; codecs=\"avc1.640033\"", 1440, "3000000", &format!("{host}v1440")),
        f("139", "m4a", "audio/m4a; codecs=\"mp4a.40.5\"", 0, "48000", &format!("{host}a48")),
        f("140", "m4a", "audio/m4a; codecs=\"mp4a.40.2\"", 0, "129527", &format!("{host}a128")),
        f("251", "webm", "audio/webm; codecs=\"opus\"", 0, "140000", &format!("{host}opus")),
    ]})
}

#[test]
fn the_sharp_pair_is_the_tallest_h264_up_to_1080p_with_the_best_aac_never_vp9_av1_or_opus() {
    let l = link();
    let (v, a) = split_of(&l, &adaptive()).unwrap();
    assert_eq!((v.as_str(), a.as_str()), ("https://yattee.example.net/proxy/relay?v1080", "https://yattee.example.net/proxy/relay?a128"));
    let mut foreign = adaptive();
    foreign["adaptiveFormats"][0]["url"] = json!("https://rr1.googlevideo.com/videoplayback?x");
    assert_eq!(split_of(&l, &foreign).unwrap().0, "https://yattee.example.net/proxy/relay?v720", "only the server's own relay is taken");
    let mut silent = adaptive();
    silent["adaptiveFormats"].as_array_mut().unwrap().retain(|s| s["container"] != "m4a");
    assert_eq!(split_of(&l, &silent), None, "a video with no sound is no pair");
    let mut soft = adaptive();
    soft["adaptiveFormats"].as_array_mut().unwrap().retain(|s| s["height"].as_u64().unwrap_or(0) != 1080 && s["height"].as_u64().unwrap_or(0) != 720);
    assert_eq!(split_of(&l, &soft), None, "below 720p is not a trailer to play");
}
