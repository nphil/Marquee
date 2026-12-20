use super::*;
use plx_plex::plex::mray::{Source, Trivia};

fn person(id: u64) -> Person {
    Person { tmdb: id, name: format!("P{id}"), character: "C".into(), headshot: format!("/p{id}.jpg") }
}
fn face(id: u64, x: f32, w: f32, conf: f32) -> Face {
    Face { person: person(id), confidence: conf, bbox: FaceBox { x, y: 0.3, w, h: w * 1.6 } }
}
fn scene(faces: Vec<Face>, cast: usize, trivia: usize) -> Scene {
    Scene {
        phase: if faces.is_empty() { Phase::NoFaces } else { Phase::Ready },
        faces,
        cast: (100..100 + cast as u64).map(person).collect(),
        trivia: (0..trivia).map(|i| Trivia { text: format!("t{i}"), source: Source::Wikipedia }).collect(),
    }
}
fn input(now: u32) -> Input<'static> {
    Input { now, on: true, paused: true, shown: true, rk: "42", position_ms: 61_000 }
}
/// Pause, wait out the delay, deliver `s`.
fn shown(s: Scene) -> Model {
    let mut m = Model::new(false);
    assert!(m.tick(input(0)).is_none());
    let ask = m.tick(input(DELAY_MS)).expect("asks after the delay");
    assert_eq!((ask.rk.as_str(), ask.position_ms), ("42", 61_000));
    m.deliver("42", 61_000, Ok(s), DELAY_MS + 50);
    m
}

#[test]
fn off_or_playing_never_asks() {
    let mut m = Model::new(false);
    for now in [0, 1500, 5000] {
        assert!(m.tick(Input { on: false, ..input(now) }).is_none());
        assert!(m.tick(Input { paused: false, ..input(now) }).is_none());
    }
    assert_eq!(m.view(), View::None);
}

#[test]
fn asks_once_after_the_delay_and_polls_while_loading() {
    let mut m = Model::new(false);
    assert!(m.tick(input(0)).is_none());
    assert!(m.tick(input(DELAY_MS - 1)).is_none());
    assert!(m.tick(input(DELAY_MS)).is_some());
    assert_eq!(m.view(), View::Loading);
    assert!(m.tick(input(DELAY_MS + 500)).is_none(), "one ask in flight");
    let loading = Scene { phase: Phase::Loading, faces: vec![], cast: vec![], trivia: vec![] };
    m.deliver("42", 61_000, Ok(loading), DELAY_MS + 100);
    assert!(m.tick(input(DELAY_MS + 600)).is_none());
    assert!(m.tick(input(DELAY_MS + 100 + POLL_MS)).is_some(), "re-asks every second");
}

#[test]
fn a_stale_reply_is_dropped() {
    let mut m = Model::new(false);
    m.tick(input(0));
    m.tick(input(DELAY_MS));
    m.deliver("other", 61_000, Ok(scene(vec![face(1, 0.2, 0.1, 0.9)], 3, 1)), 1100);
    assert_eq!(m.view(), View::Loading);
}

#[test]
fn faces_start_on_the_largest_and_walk_left_to_right() {
    let mut m = shown(scene(vec![face(1, 0.7, 0.10, 0.9), face(2, 0.1, 0.05, 0.9), face(3, 0.4, 0.08, 0.9)], 4, 2));
    assert_eq!(m.view(), View::Tags);
    assert_eq!(m.focus, Focus::Tag(0));
    assert_eq!(m.key(Dir::Left, 2000), Keyed::Consumed);
    assert_eq!(m.focus, Focus::Tag(2));
    m.key(Dir::Left, 2000);
    assert_eq!(m.focus, Focus::Tag(1));
    m.key(Dir::Left, 2000);
    assert_eq!(m.focus, Focus::Tag(1), "stops at the left end");
    m.key(Dir::Right, 2000);
    m.key(Dir::Right, 2000);
    assert_eq!(m.focus, Focus::Tag(0));
}

#[test]
fn low_confidence_faces_make_no_tags() {
    let m = shown(scene(vec![face(1, 0.2, 0.1, 0.79)], 5, 0));
    assert_eq!(m.view(), View::Cast, "falls back to the cast row");
    assert_eq!(m.focus, Focus::Cast(0));
    assert!(m.faces().is_empty());
}

#[test]
fn no_faces_falls_back_to_the_cast_row_and_nothing_at_all_leaves_the_screen_alone() {
    let m = shown(scene(vec![], 5, 1));
    assert_eq!((m.view(), m.cast_open()), (View::Cast, true));
    let m = shown(scene(vec![], 0, 0));
    assert_eq!(m.view(), View::None);
}

#[test]
fn an_error_or_an_unavailable_reply_asks_for_the_titles_own_cast() {
    for reply in [Err(MrayError::Unreachable), Ok(Scene { phase: Phase::Unavailable, faces: vec![], cast: vec![], trivia: vec![] })] {
        let mut m = Model::new(false);
        m.tick(input(0));
        m.tick(input(DELAY_MS));
        m.deliver("42", 61_000, reply, 1200);
        assert_eq!(m.view(), View::None);
        assert!(m.wants_fallback() && m.timers_pending(1200));
        m.use_own_cast((1..=4).map(person).collect(), 1210);
        assert_eq!((m.view(), m.cast_open(), m.own_cast(), m.wants_fallback()), (View::Cast, true, true, false));
        assert_eq!(m.focus, Focus::Cast(0));
        assert!(m.trivia().is_empty() && m.faces().is_empty());
    }
}

#[test]
fn an_unavailable_reply_that_kept_its_cast_shows_that_cast() {
    let mut m = Model::new(false);
    m.tick(input(0));
    m.tick(input(DELAY_MS));
    let kept = Scene { phase: Phase::Unavailable, faces: vec![], cast: (1..=3).map(person).collect(), trivia: vec![] };
    m.deliver("42", 61_000, Ok(kept), 1200);
    assert_eq!((m.view(), m.wants_fallback(), m.own_cast()), (View::Cast, false, false));
}

#[test]
fn a_title_without_cast_leaves_the_pause_screen_alone() {
    let mut m = Model::new(false);
    m.tick(input(0));
    m.tick(input(DELAY_MS));
    m.deliver("42", 61_000, Err(MrayError::Failed), 1200);
    m.use_own_cast(vec![], 1210);
    assert_eq!((m.view(), m.wants_fallback()), (View::None, false));
}

#[test]
fn focus_path_dock_trivia_transport_and_back() {
    let mut m = shown(scene(vec![face(1, 0.2, 0.1, 0.9)], 6, 2));
    assert_eq!(m.key(Dir::Down, 2000), Keyed::Consumed);
    assert_eq!(m.focus, Focus::Dock);
    m.key(Dir::Right, 2000);
    assert_eq!(m.focus, Focus::Trivia);
    assert_eq!(m.press(2000), Keyed::Trivia, "OK pages the trivia");
    assert_eq!(m.trivia_index(), 1);
    assert_eq!(m.key(Dir::Down, 2000), Keyed::ToTransport);
    assert_eq!(m.focus, Focus::Transport);
    // Up from the transport brings it back on the tags
    assert!(m.recall(2100));
    assert_eq!(m.focus, Focus::Tag(0));
    m.key(Dir::Down, 2200);
    assert_eq!(m.press(2200), Keyed::Consumed);
    assert!(m.cast_open());
    assert_eq!(m.focus, Focus::Cast(0));
    assert!(matches!(m.press(2300), Keyed::Person(100)));
    assert!(m.back(2400), "Back closes the row");
    assert!(!m.cast_open());
    assert_eq!(m.focus, Focus::Dock);
    assert!(m.back(2500), "the next Back hides M-Ray");
    assert!(m.is_hidden());
    assert!(!m.back(2600), "then Back is the player's");
}

#[test]
fn pressing_a_tag_names_its_person() {
    let mut m = shown(scene(vec![face(77, 0.2, 0.1, 0.9)], 2, 0));
    assert_eq!(m.press(2000), Keyed::Person(77));
}

#[test]
fn the_hint_chip_goes_six_seconds_after_the_last_key() {
    let mut m = shown(scene(vec![face(1, 0.2, 0.1, 0.9)], 2, 0));
    m.key(Dir::Right, 3000);
    assert!(m.hint_visible(3000 + HINT_MS - 1));
    assert!(!m.hint_visible(3000 + HINT_MS));
}

#[test]
fn resuming_resets_and_keeps_the_cache() {
    let mut m = shown(scene(vec![face(1, 0.2, 0.1, 0.9)], 2, 0));
    m.hide();
    assert!(m.is_hidden());
    m.tick(Input { paused: false, ..input(5000) });
    assert!(!m.is_hidden());
    assert_eq!(m.cache_len(), 1);
    // paused again at the same scene: no ask, straight from the cache
    m.tick(input(6000));
    assert!(m.tick(input(6000 + DELAY_MS)).is_none());
    assert_eq!(m.view(), View::Tags);
}

#[test]
fn a_seek_while_paused_asks_for_the_new_scene() {
    let mut m = shown(scene(vec![face(1, 0.2, 0.1, 0.9)], 2, 0));
    let moved = Input { position_ms: 600_000, ..input(3000) };
    assert!(m.tick(moved).is_none());
    assert!(m.tick(Input { now: 3000 + DELAY_MS, ..moved }).is_some());
}

#[test]
fn the_cache_is_bounded_and_bucketed() {
    let mut c = Cache::default();
    for i in 0..(CACHE_MAX as u64 + 5) {
        c.put("rk", i, scene(vec![], 1, 0));
    }
    assert_eq!(c.len(), CACHE_MAX);
    assert!(c.get("rk", 0).is_none());
    assert!(c.get("rk", CACHE_MAX as u64 + 4).is_some());
    assert_eq!(bucket(9_999), bucket(0));
    assert_ne!(bucket(10_000), bucket(0));
}

fn size() -> (f32, f32) {
    (300.0, TAG_H)
}

#[test]
fn a_tag_sits_right_of_its_face_when_there_is_room() {
    let face = Rect::new(400.0, 300.0, 160.0, 220.0);
    let t = place_tags(&[(face, size())], &[]);
    assert_eq!(t[0].side, Side::Right);
    assert!(t[0].rect.x >= face.x + face.w);
}

#[test]
fn a_tag_flips_left_at_the_right_edge_and_below_when_both_sides_are_blocked() {
    let face = Rect::new(1500.0, 300.0, 160.0, 220.0);
    let t = place_tags(&[(face, size())], &[]);
    assert_eq!(t[0].side, Side::Left);
    assert!(t[0].rect.x + t[0].rect.w <= face.x);
    let wide = Rect::new(900.0, 300.0, 160.0, 220.0);
    let t = place_tags(&[(wide, (300.0, TAG_H))], &[Rect::new(1060.0, 0.0, 800.0, 1080.0), Rect::new(500.0, 200.0, 400.0, 400.0)]);
    assert_ne!(t[0].side, Side::Right);
}

#[test]
fn tags_clear_every_face_the_margins_and_each_other() {
    let faces = [
        (Rect::new(300.0, 300.0, 140.0, 200.0), size()),
        (Rect::new(520.0, 320.0, 140.0, 200.0), size()),
        (Rect::new(1650.0, 300.0, 150.0, 210.0), size()),
        (Rect::new(120.0, 700.0, 150.0, 200.0), size()),
    ];
    let keep = [Rect::new(0.0, 900.0, 1920.0, 180.0)];
    let tags = place_tags(&faces, &keep);
    for (i, t) in tags.iter().enumerate() {
        assert!(inside_safe(t.rect), "tag {i} inside the safe area: {:?}", t.rect);
        for (f, _) in &faces {
            assert_eq!(overlap(t.rect, *f), 0.0, "tag {i} off every face");
        }
        for k in &keep {
            assert_eq!(overlap(t.rect, *k), 0.0, "tag {i} off the transport");
        }
        for u in tags.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, u)| u) {
            assert_eq!(overlap(t.rect, u.rect), 0.0, "tags {i} apart");
        }
    }
}

#[test]
fn face_boxes_scale_to_the_frame() {
    let r = face_rect(&FaceBox { x: 0.5, y: 0.25, w: 0.1, h: 0.2 });
    assert_eq!((r.x, r.y, r.w, r.h), (960.0, 270.0, 192.0, 216.0));
}

#[test]
fn zones_stand_above_the_transport() {
    let z = layout_zones(800.0, Widths { dock: 220.0, cast: 900.0, trivia: 520.0, trivia_h: 72.0, hint: 460.0 });
    assert!(z.dock.y + z.dock.h <= 800.0 && z.trivia.y + z.trivia.h <= 800.0);
    assert_eq!(z.trivia.x + z.trivia.w, SCR_W - MARGIN_X);
}

#[test]
fn loading_gives_up_after_the_timeout_and_stops_asking() {
    let mut m = Model::new(false);
    m.tick(input(0));
    assert!(m.tick(input(DELAY_MS)).is_some());
    assert!(m.tick(input(DELAY_MS + LOAD_TIMEOUT_MS - 1)).is_none());
    assert_eq!(m.view(), View::Loading);
    assert!(m.timers_pending(DELAY_MS + LOAD_TIMEOUT_MS));
    assert!(m.tick(input(DELAY_MS + LOAD_TIMEOUT_MS)).is_none());
    assert_eq!(m.view(), View::None);
    assert!(m.wants_fallback(), "the timeout falls back to the titles own cast");
    let late = Scene { phase: Phase::Ready, faces: vec![], cast: vec![], trivia: vec![] };
    m.deliver("42", 61_000, Ok(late), DELAY_MS + LOAD_TIMEOUT_MS + 1);
    assert_eq!(m.view(), View::None, "a late reply is dropped");
    assert!(m.tick(input(DELAY_MS + 3 * LOAD_TIMEOUT_MS)).is_none());
}
