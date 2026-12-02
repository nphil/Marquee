use super::*;
use serde_json::json;
use std::cell::RefCell;

/// Answers each method with the next canned reply for it; remembers the bodies it was sent.
struct Fake {
    answer: Box<dyn Fn(&str) -> Result<Reply, TransportError>>,
    sent: RefCell<Vec<Value>>,
}

impl Transport for Fake {
    fn send(&self, _: &NzbGetLink, body: &str) -> Result<Reply, TransportError> {
        let sent: Value = serde_json::from_str(body).expect("the request is JSON");
        let method = sent["method"].as_str().unwrap_or_default().to_string();
        self.sent.borrow_mut().push(sent);
        (self.answer)(&method)
    }
}

fn ok(result: Value) -> Result<Reply, TransportError> {
    Ok(Reply { status: 200, body: json!({"version": "1.1", "result": result}).to_string().into_bytes() })
}

fn fake(groups: Value, status: Value) -> Fake {
    Fake {
        answer: Box::new(move |method| match method {
            "listgroups" => ok(groups.clone()),
            "status" => status.as_object().map_or(Err(TransportError::Unreachable), |_| ok(status.clone())),
            "version" => ok(json!("24.5")),
            other => panic!("unexpected call {other}"),
        }),
        sent: RefCell::default(),
    }
}

fn link() -> NzbGetLink {
    NzbGetLink { url: "http://192.168.1.5:6789".into(), username: "u".into(), password: "p".into() }
}

/// A group with its sizes in bytes; `active` is `ActiveDownloads`.
fn group(nzb_id: i64, drone: Option<&str>, size: u64, left: u64, paused: u64, active: i64) -> Value {
    let params: Vec<Value> = drone.map(|d| json!({"Name": "drone", "Value": d})).into_iter()
        .chain([json!({"Name": "*Unpack:Password", "Value": "x"})]).collect();
    json!({"NZBID": nzb_id, "ActiveDownloads": active, "Parameters": params,
           "FileSizeLo": size & 0xFFFF_FFFF, "FileSizeHi": size >> 32,
           "RemainingSizeLo": left & 0xFFFF_FFFF, "RemainingSizeHi": left >> 32,
           "PausedSizeLo": paused & 0xFFFF_FFFF, "PausedSizeHi": paused >> 32})
}

fn status(rate: u64, paused: bool) -> Value {
    json!({"DownloadRateLo": rate & 0xFFFF_FFFF, "DownloadRateHi": rate >> 32, "DownloadPaused": paused})
}

fn ids(of: &[&str]) -> Vec<String> {
    of.iter().map(|s| s.to_string()).collect()
}

fn view(fake: &Fake, wanted: &[&str]) -> View {
    NzbGet::new(&link(), fake).view(&ids(wanted)).expect("a view")
}

#[test]
fn base64_matches_the_rfc_vectors() {
    for (plain, coded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy"), ("user:pass", "dXNlcjpwYXNz")] {
        assert_eq!(base64(plain.as_bytes()), coded, "{plain}");
    }
}

#[test]
fn a_download_is_found_by_its_exact_id_alone() {
    let groups = json!([
        group(12, Some("ABCD"), 1000, 400, 0, 1),
        group(123, Some("abcd"), 2000, 2000, 0, 0),
        group(7, None, 3000, 300, 0, 0),
        group(8, Some("OTHER"), 100, 100, 0, 0),
    ]);
    let f = fake(groups, status(10, false));
    // the drone parameter is the id when there is one, the NZBID when there is none
    let v = view(&f, &["ABCD", "7"]);
    assert_eq!(v.reading("ABCD").map(|r| r.size), Some(1000));
    assert_eq!(v.reading("7").map(|r| r.size), Some(3000));
    // no prefix, case folding or NZBID of a group that has a drone: those are different downloads
    for near in ["ABC", "abcd", "12", "123", "OTHER", "BCD", ""] {
        assert_eq!(v.reading(near), None, "{near}");
    }
    assert_eq!(v.groups.len(), 2, "only the ids asked for are kept");
}

#[test]
fn a_season_pack_is_one_download() {
    // one group however many episodes Sonarr's records name it for: its id is read once
    let f = fake(json!([group(40, Some("PACK"), 24_000_000_000, 6_000_000_000, 0, 3)]), status(1_000_000, false));
    let v = view(&f, &["PACK", "PACK", "PACK"]);
    assert_eq!(v.groups.len(), 1);
    assert_eq!(v.reading("PACK").map(|r| (r.size, r.left)), Some((24_000_000_000, 6_000_000_000)));
}

#[test]
fn sizes_are_exact_beyond_32_bits_and_paused_parity_is_not_waited_for() {
    let size = (5u64 << 32) + 123;
    let f = fake(json!([group(1, Some("A"), size, size - 1000, 400, 1)]), status(0, false));
    let r = view(&f, &["A"]).reading("A").unwrap();
    assert_eq!((r.size, r.left, r.phase), (size, size - 1400, Phase::Downloading));
}

#[test]
fn paused_and_queued_are_told_as_radarr_tells_them() {
    let f = fake(json!([group(1, Some("ALLPAUSED"), 100, 60, 60, 0), group(2, Some("WAIT"), 100, 100, 0, 0), group(3, Some("UNPACK"), 100, 0, 0, 0), group(4, Some("MOVE"), 100, 0, 0, 1)]), status(5, false));
    let v = view(&f, &["ALLPAUSED", "WAIT", "UNPACK", "MOVE"]);
    assert_eq!(v.reading("ALLPAUSED").map(|r| (r.phase, r.left)), Some((Phase::Paused, 60)));
    assert_eq!(v.reading("WAIT").map(|r| r.phase), Some(Phase::Queued));
    assert_eq!(v.reading("UNPACK").map(|r| (r.phase, r.left)), Some((Phase::Downloading, 0)), "no bytes left: unpacking, not waiting");
    let paused = fake(json!([group(1, Some("A"), 100, 50, 0, 1)]), status(5, true));
    assert_eq!(view(&paused, &["A"]).reading("A").map(|r| (r.phase, r.left, r.eta_s)), Some((Phase::Paused, 50, None)), "the whole server is paused");
}

#[test]
fn a_group_without_sizes_is_not_read() {
    let f = fake(json!([{"NZBID": 9, "Parameters": [{"Name": "drone", "Value": "A"}]}, group(10, Some("B"), 0, 0, 0, 0)]), status(5, false));
    let v = view(&f, &["A", "B"]);
    assert_eq!((v.reading("A"), v.reading("B")), (None, None));
}

#[test]
fn time_left_is_bytes_left_over_the_rate_only_while_it_moves() {
    let one = |rate: u64, active: i64| view(&fake(json!([group(1, Some("A"), 10_000, 5_000, 0, active)]), status(rate, false)), &["A"]).reading("A").unwrap().eta_s;
    assert_eq!(one(100, 1), Some(50));
    assert_eq!(one(300, 1), Some(17), "rounded up: a started second is a second left");
    assert_eq!(one(0, 1), None, "nothing is estimated while the rate is zero");
    assert_eq!(one(100, 0), None, "a queued download has no time left yet");

    // another group is fetching too: the rate is shared, so no time is promised for either
    let both = fake(json!([group(1, Some("A"), 10_000, 5_000, 0, 1), group(2, Some("B"), 10_000, 9_000, 0, 1)]), status(100, false));
    assert_eq!(view(&both, &["A", "B"]).reading("A").unwrap().eta_s, None);
    // a group the page did not ask for still counts as running
    assert_eq!(view(&both, &["A"]).reading("A").unwrap().eta_s, None);

    // the rate cannot be read: the sizes are still given
    let blind = fake(json!([group(1, Some("A"), 10_000, 5_000, 0, 1)]), Value::Null);
    let r = view(&blind, &["A"]).reading("A").unwrap();
    assert_eq!((r.size, r.left, r.eta_s), (10_000, 5_000, None));
}

#[test]
fn the_rate_reads_the_old_single_field_when_the_wide_ones_are_missing() {
    let f = fake(json!([group(1, Some("A"), 10_000, 5_000, 0, 1)]), json!({"DownloadRate": 250}));
    assert_eq!(view(&f, &["A"]).reading("A").unwrap().eta_s, Some(20));
}

#[test]
fn calls_use_the_documented_methods_and_positional_parameters() {
    let f = fake(json!([]), status(1, false));
    view(&f, &["A"]);
    let sent = f.sent.borrow();
    assert_eq!(sent[0], json!({"method": "listgroups", "params": [0], "id": 1}));
    assert_eq!(sent[1], json!({"method": "status", "params": [], "id": 1}));
}

#[test]
fn answers_are_sorted_into_what_the_page_can_do_about_them() {
    let with = |reply: Result<Reply, TransportError>| {
        let f = Fake { answer: Box::new(move |_| reply.clone()), sent: RefCell::default() };
        NzbGet::new(&link(), &f).view(&[]).unwrap_err()
    };
    let status = |status: u16, body: &str| Ok(Reply { status, body: body.as_bytes().to_vec() });
    assert_eq!(with(status(401, "")), NzbError::Refused);
    assert_eq!(with(status(403, "")), NzbError::Refused);
    assert_eq!(with(Err(TransportError::Unreachable)), NzbError::Unreachable);
    assert_eq!(with(Err(TransportError::TimedOut)), NzbError::Unreachable);
    assert_eq!(with(status(200, "<html>hello</html>")), NzbError::NotNzbGet);
    assert_eq!(with(status(200, "{}")), NzbError::NotNzbGet);
    assert_eq!(with(status(404, "")), NzbError::NotNzbGet);
    assert_eq!(with(status(500, "")), NzbError::Failed);
    assert_eq!(with(status(200, r#"{"error":{"name":"JSONRPCError","code":1,"message":"x"}}"#)), NzbError::Failed);
    assert_eq!(with(status(200, r#"{"error":{"code":401}}"#)), NzbError::Refused);
}

#[test]
fn the_test_reads_the_queue_and_the_version() {
    let f = fake(json!([]), Value::Null);
    assert_eq!(NzbGet::new(&link(), &f).test().as_deref(), Ok("24.5"));
    // a login that cannot read the queue is no use, whatever else it may do
    let denied = Fake {
        answer: Box::new(|method| if method == "listgroups" { Ok(Reply { status: 401, body: Vec::new() }) } else { ok(json!("24.5")) }),
        sent: RefCell::default(),
    };
    assert_eq!(NzbGet::new(&link(), &denied).test(), Err(NzbError::Refused));
}

#[test]
fn post_processing_health_and_speed_are_read_from_the_group() {
    let mut done = group(1, Some("ABC"), 1_000, 0, 0, 0);
    done["Status"] = json!("UNPACKING");
    done["PostStageProgress"] = json!(420);
    done["Health"] = json!(998);
    let read = view(&fake(json!([done]), status(0, false)), &["ABC"]).reading("ABC").expect("held");
    assert_eq!((read.post, read.health, read.speed), (Some(Post { stage: PostStage::Unpacking, percent: Some(42) }), Some(998), None));
    let mut waiting = group(2, Some("W"), 1_000, 0, 0, 0);
    waiting["Status"] = json!("PP_QUEUED");
    waiting["PostStageProgress"] = json!(500);
    let read = view(&fake(json!([waiting]), status(0, false)), &["W"]).reading("W").expect("held");
    assert_eq!(read.post, Some(Post { stage: PostStage::Waiting, percent: None }), "a step that has not begun has no progress");
    let mut running = group(3, Some("RUN"), 1_000, 400, 0, 1);
    running["Status"] = json!("DOWNLOADING");
    let read = view(&fake(json!([running]), status(250, false)), &["RUN"]).reading("RUN").expect("held");
    assert_eq!((read.speed, read.post), (Some(250), None), "the rate is the download's own only while it is the one running");
}
