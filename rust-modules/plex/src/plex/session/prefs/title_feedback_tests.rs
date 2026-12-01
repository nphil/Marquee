//! The Requests page's per-title feedback: the pure record and its place in a profile's prefs.
use super::profile_prefs::*;
use super::title_feedback::*;
use super::Preferences;
use crate::plex::seerr::Kind;
use crate::plex::session::test_support::STAMP;
use serde_json::json;

const HOUR: u64 = 3600;

#[test]
fn a_repeat_replaces_its_time_and_moves_last() {
    let mut f = TitleFeedback::default();
    assert!(f.record(1, Kind::Movie, Signal::Watched, 10));
    assert!(f.record(2, Kind::Movie, Signal::Watched, 20));
    assert!(f.record(1, Kind::Movie, Signal::Watched, 30));
    let held: Vec<(u32, u64)> = f.signals().iter().map(|s| (s.tmdb, s.at)).collect();
    assert_eq!(held, vec![(2, 20), (1, 30)]);
    assert!(f.record(1, Kind::Tv, Signal::Watched, 40), "the same id of another kind is another title");
    assert!(f.record(1, Kind::Movie, Signal::NotInterested, 40), "another signal is another entry");
    assert_eq!(f.signals().len(), 4);
}

#[test]
fn opened_is_recorded_once_per_title_in_six_hours() {
    let mut f = TitleFeedback::default();
    assert!(f.record(1, Kind::Movie, Signal::Opened, 1000));
    assert!(!f.record(1, Kind::Movie, Signal::Opened, 1000 + 6 * HOUR - 1), "inside the window");
    assert_eq!(f.signals()[0].at, 1000, "a refused repeat leaves the time alone");
    assert!(f.record(2, Kind::Movie, Signal::Opened, 1001), "another title");
    assert!(f.record(1, Kind::Movie, Signal::Opened, 1000 + 6 * HOUR), "the window is over");
    assert!(f.record(1, Kind::Movie, Signal::Watched, 1000 + 6 * HOUR + 1), "only Opened is deduplicated");
    assert!(f.record(1, Kind::Movie, Signal::Watched, 1000 + 6 * HOUR + 2));
}

#[test]
fn a_change_follows_the_rules_of_record_and_undo() {
    let mut f = TitleFeedback::default();
    let watched = FeedbackChange::Record { kind: Kind::Movie, tmdb: 1, signal: Signal::Watched };
    assert!(f.apply(&watched, 10));
    assert!(f.apply(&watched, 20), "a repeat is a change: it replaces its time");
    assert_eq!(f.signals().iter().map(|s| s.at).collect::<Vec<_>>(), vec![20]);
    let opened = FeedbackChange::Record { kind: Kind::Movie, tmdb: 1, signal: Signal::Opened };
    assert!(f.apply(&opened, 30));
    assert!(!f.apply(&opened, 31), "an Opened inside its window is no change");

    let forget = FeedbackChange::Forget { kind: Kind::Movie, tmdb: 1, signal: Signal::Watched };
    assert!(f.apply(&forget, 40));
    assert!(!f.apply(&forget, 41), "forgetting what is not held is no change");
    assert!(!f.has(1, Kind::Movie, Signal::Watched) && f.has(1, Kind::Movie, Signal::Opened));

    assert!(f.apply(&FeedbackChange::ShowWatched(true), 50));
    assert!(!f.apply(&FeedbackChange::ShowWatched(true), 51), "the flag already there is no change");
    assert!(f.apply(&FeedbackChange::ShowWatched(false), 52));
    assert!(!f.show_watched);
}

#[test]
fn a_change_keeps_to_the_signal_bound() {
    let mut f = TitleFeedback::default();
    for tmdb in 0..TITLE_SIGNALS_MAX as u32 + 5 {
        f.apply(&FeedbackChange::Record { kind: Kind::Movie, tmdb, signal: Signal::Watched }, u64::from(tmdb));
    }
    assert_eq!(f.signals().len(), TITLE_SIGNALS_MAX);
    assert!(!f.has(0, Kind::Movie, Signal::Watched), "the oldest went first");
    assert!(f.has(TITLE_SIGNALS_MAX as u32 + 4, Kind::Movie, Signal::Watched));
}

#[test]
fn a_change_lands_on_the_record_the_profile_holds_now() {
    let mut records = Vec::new();
    let mark = |tmdb| FeedbackChange::Record { kind: Kind::Movie, tmdb, signal: Signal::NotInterested };
    // Two pages each sent a change made from a copy that lacks the other's.
    assert!(put_own_title_feedback_change(&mut records, "u", STAMP, &mark(1), 5));
    assert!(put_own_title_feedback_change(&mut records, "u", STAMP, &mark(2), 6));
    assert!(put_own_title_feedback_change(&mut records, "u", STAMP, &FeedbackChange::ShowWatched(true), 7));
    let held = own_prefs(&records, "u", STAMP).and_then(|p| p.title_feedback.clone()).unwrap();
    assert!(held.has(1, Kind::Movie, Signal::NotInterested) && held.has(2, Kind::Movie, Signal::NotInterested));
    assert!(held.show_watched);
    assert!(!put_own_title_feedback_change(&mut records, "u", "", &mark(3), 9), "no stamp, no write");
}

#[test]
fn undo_removes_one_signal_and_says_whether_it_was_there() {
    let mut f = TitleFeedback::default();
    f.record(1, Kind::Movie, Signal::Watched, 1);
    f.record(1, Kind::Movie, Signal::Requested, 2);
    assert!(f.undo(1, Kind::Movie, Signal::Watched));
    assert!(!f.undo(1, Kind::Movie, Signal::Watched));
    assert!(!f.undo(1, Kind::Tv, Signal::Requested));
    assert!(f.has(1, Kind::Movie, Signal::Requested));
    assert!(!f.has(1, Kind::Movie, Signal::Watched));
}

#[test]
fn only_watched_and_not_interested_exclude_a_title() {
    let mut f = TitleFeedback::default();
    for signal in [Signal::Requested, Signal::Opened] {
        f.record(1, Kind::Movie, signal, 1);
    }
    assert!(!f.excluded(1, Kind::Movie));
    f.record(1, Kind::Movie, Signal::NotInterested, 2);
    f.record(2, Kind::Tv, Signal::Watched, 3);
    assert!(f.excluded(1, Kind::Movie) && f.excluded(2, Kind::Tv));
    assert!(!f.excluded(1, Kind::Tv) && !f.excluded(3, Kind::Movie));
}

#[test]
fn over_the_cap_the_oldest_opened_goes_first_then_requested_then_any() {
    let mut f = TitleFeedback::default();
    f.record(1, Kind::Movie, Signal::Watched, 1);
    f.record(2, Kind::Movie, Signal::Requested, 2);
    f.record(3, Kind::Movie, Signal::Opened, 3);
    f.record(4, Kind::Movie, Signal::Opened, 4);
    for n in 0..(TITLE_SIGNALS_MAX - 4) as u32 {
        f.record(100 + n, Kind::Movie, Signal::NotInterested, 10 + u64::from(n));
    }
    assert_eq!(f.signals().len(), TITLE_SIGNALS_MAX);
    f.record(9000, Kind::Movie, Signal::Watched, 9000);
    assert_eq!(f.signals().len(), TITLE_SIGNALS_MAX);
    assert!(!f.has(3, Kind::Movie, Signal::Opened) && f.has(4, Kind::Movie, Signal::Opened), "the oldest Opened");
    f.record(9001, Kind::Movie, Signal::Watched, 9001);
    assert!(!f.has(4, Kind::Movie, Signal::Opened));
    f.record(9002, Kind::Movie, Signal::Watched, 9002);
    assert!(!f.has(2, Kind::Movie, Signal::Requested) && f.has(1, Kind::Movie, Signal::Watched), "then the oldest Requested");
    f.record(9003, Kind::Movie, Signal::Watched, 9003);
    assert!(!f.has(1, Kind::Movie, Signal::Watched), "then the oldest of any");
    assert_eq!(f.signals().len(), TITLE_SIGNALS_MAX);
}

#[test]
fn the_record_round_trips_through_json_and_a_default_writes_nothing_extra() {
    let mut f = TitleFeedback { show_watched: true, ..TitleFeedback::default() };
    f.record(603, Kind::Movie, Signal::NotInterested, 5);
    let v = serde_json::to_value(&f).unwrap();
    assert_eq!(v["signals"][0]["signal"], "not_interested");
    assert_eq!(serde_json::from_value::<TitleFeedback>(v).unwrap(), f);
    assert_eq!(serde_json::to_value(TitleFeedback::default()).unwrap(), json!({ "signals": [] }));
}

#[test]
fn an_unknown_signal_costs_only_its_own_entry() {
    let f: TitleFeedback = serde_json::from_value(json!({ "signals": [
        { "tmdb": 1, "kind": "Movie", "signal": "watched", "at": 1 },
        { "tmdb": 2, "kind": "Movie", "signal": "from_a_later_build", "at": 2 },
        { "tmdb": 3, "kind": "Tv", "signal": "requested", "at": 3 },
    ] })).unwrap();
    assert_eq!(f.signals().iter().map(|s| s.tmdb).collect::<Vec<_>>(), vec![1, 3]);
    let p: Preferences = serde_json::from_value(json!({ "profile_prefs": [
        { "user": "", "account": STAMP, "prefs": { "title_feedback": "garbage" } }] })).unwrap();
    assert_eq!(own_prefs(&p.profile_prefs, "", STAMP).and_then(|p| p.title_feedback.clone()), None, "a garbled record reads as none");
}

#[test]
fn a_profile_keeps_its_own_feedback_and_a_default_record_stores_none() {
    let mut mine = TitleFeedback::default();
    mine.record(1, Kind::Movie, Signal::Watched, 1);
    let mut records = Vec::new();
    assert!(put_own_title_feedback(&mut records, "a", STAMP, &mine));
    assert!(!put_own_title_feedback(&mut records, "a", STAMP, &mine), "already held");
    assert_eq!(own_prefs(&records, "a", STAMP).and_then(|p| p.title_feedback.clone()), Some(mine.clone()));
    assert_eq!(own_prefs(&records, "b", STAMP).and_then(|p| p.title_feedback.clone()), None, "another profile has its own");
    assert!(!put_own_title_feedback(&mut records, "a", "", &TitleFeedback::default()), "an empty stamp records nothing");
    assert!(put_own_title_feedback(&mut records, "a", STAMP, &TitleFeedback::default()));
    assert!(records.is_empty(), "a default record leaves no profile record behind");
    assert!(!put_own_title_feedback(&mut records, "a", STAMP, &TitleFeedback::default()), "nothing to clear");
}

/// The document guard gives up `Opened` signals before any remembered choice, oldest first from the
/// profile holding the most signals, and touches nothing else in the record.
#[test]
fn the_guard_sheds_opened_signals_first_from_the_largest_profile() {
    let signal = |tmdb: u32, kind: &str, at: u64| json!({"tmdb": tmdb, "kind": "movie", "signal": kind, "at": at});
    let profile = |user: &str, signals: Vec<serde_json::Value>| {
        json!({"user": user, "account": STAMP, "prefs": {"title_feedback": {"signals": signals, "show_watched": true}}})
    };
    let held = json!({
        "profile_prefs": [
            profile("a", vec![signal(1, "watched", 1), signal(2, "opened", 2), signal(3, "opened", 3)]),
            profile("b", vec![signal(4, "opened", 4)]),
        ],
        "track_memory": [],
    });

    let mut one = held.clone();
    let mut asked = 0;
    let shed = super::shed_memory(&mut one, |_| {
        asked += 1;
        asked == 1
    });
    assert_eq!(shed, vec![("title_feedback", 1)]);
    assert_eq!(one["profile_prefs"][0]["prefs"]["title_feedback"]["signals"], json!([signal(1, "watched", 1), signal(3, "opened", 3)]));
    assert_eq!(one["profile_prefs"][1], held["profile_prefs"][1]);

    let mut all = held;
    let shed = super::shed_memory(&mut all, |_| true);
    assert_eq!(shed, vec![("title_feedback", 3)], "the Watched signal and the other keys are never shed");
    assert_eq!(all["profile_prefs"][0]["prefs"]["title_feedback"], json!({"signals": [signal(1, "watched", 1)], "show_watched": true}));
    assert_eq!(all["profile_prefs"][1]["prefs"]["title_feedback"], json!({"show_watched": true}));
}
