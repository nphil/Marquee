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
fn loading(cast: usize, trivia: usize) -> Scene {
    Scene { phase: Phase::Loading, ..scene(vec![], cast, trivia) }
}
fn input(now: u32) -> Input<'static> {
    Input { now, on: true, paused: true, shown: true, rk: "42", position_ms: 61_000, picture: Rect::new(0.0, 0.0, SCR_W, SCR_H) }
}
/// Pause, wait out the debounce, deliver `s`, reach the time it shows.
fn shown(s: Scene) -> Model {
    let mut m = Model::new(false);
    assert!(m.tick(input(0)).is_none());
    let ask = m.tick(input(DEBOUNCE_MS)).expect("asks after the debounce");
    assert_eq!((ask.rk.as_str(), ask.position_ms), ("42", 61_000));
    m.deliver("42", 61_000, Ok(s), DEBOUNCE_MS + 50);
    m.tick(input(SHOW_MS));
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
fn asks_at_the_pause_shows_at_one_second_and_keeps_asking_for_45() {
    let mut m = Model::new(false);
    assert!(m.tick(input(0)).is_none());
    assert!(m.tick(input(DEBOUNCE_MS - 1)).is_none());
    assert!(m.tick(input(DEBOUNCE_MS)).is_some());
    m.deliver("42", 61_000, Ok(loading(5, 1)), 400);
    m.tick(input(SHOW_MS - 1));
    assert_eq!(m.view(), View::None, "nothing before one second");
    m.tick(input(SHOW_MS));
    assert_eq!((m.view(), m.cast().len(), m.trivia().len(), m.cast_open()), (View::Loading, 5, 1, false), "what arrived shows at once");
    let mut now = 400 + POLL_MS;
    while now < LIMIT_MS {
        assert!(m.tick(input(now)).is_some(), "re-asks at {now}");
        m.deliver("42", 61_000, Ok(loading(5, 1)), now);
        now += POLL_MS;
    }
    assert!(m.tick(input(LIMIT_MS)).is_none());
    assert_eq!((m.view(), m.finding(), m.cast().len()), (View::Cast, false, 5), "only the note leaves");
    assert!(!m.wants_fallback());
    m.deliver("42", 61_000, Ok(scene(vec![face(1, 0.2, 0.1, 0.9)], 2, 0)), LIMIT_MS + 1);
    assert_eq!(m.view(), View::Cast, "a late reply is dropped");
}

#[test]
fn an_error_after_a_loading_reply_keeps_what_arrived() {
    let mut m = Model::new(false);
    m.tick(input(0));
    m.tick(input(DEBOUNCE_MS));
    m.deliver("42", 61_000, Ok(loading(5, 1)), 400);
    m.tick(input(400 + POLL_MS));
    m.deliver("42", 61_000, Err(MrayError::Unreachable), 1500);
    assert_eq!((m.view(), m.cast().len(), m.wants_fallback()), (View::Cast, 5, false));
}

#[test]
fn a_stale_reply_is_dropped() {
    let mut m = Model::new(false);
    m.tick(input(0));
    m.tick(input(DEBOUNCE_MS));
    m.deliver("other", 61_000, Ok(scene(vec![face(1, 0.2, 0.1, 0.9)], 3, 1)), 1100);
    m.tick(input(1200));
    assert_eq!(m.view(), View::Loading);
    assert!(m.faces().is_empty());
}

#[test]
fn ok_stays_the_transports_until_the_viewer_enters() {
    let mut m = shown(scene(vec![face(1, 0.7, 0.10, 0.9)], 4, 2));
    assert_eq!((m.view(), m.focus), (View::Tags, Focus::Transport));
    assert_eq!(m.press(2000), Keyed::Pass);
    assert_eq!(m.key(Dir::Down, 2000), Keyed::Pass);
    assert!(!m.back(2000), "Back is the player's");
}

#[test]
fn up_enters_on_the_largest_face_and_walks_left_to_right() {
    let mut m = shown(scene(vec![face(1, 0.7, 0.10, 0.9), face(2, 0.1, 0.05, 0.9), face(3, 0.4, 0.08, 0.9)], 4, 2));
    assert!(m.recall(2000));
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
fn a_late_answer_never_moves_a_focus_the_viewer_set() {
    let mut m = Model::new(false);
    m.tick(input(0));
    m.tick(input(DEBOUNCE_MS));
    m.deliver("42", 61_000, Ok(loading(5, 1)), 400);
    m.tick(input(SHOW_MS));
    assert!(m.recall(1100));
    assert_eq!(m.focus, Focus::Dock);
    m.tick(input(400 + POLL_MS));
    m.deliver("42", 61_000, Ok(scene(vec![face(1, 0.2, 0.1, 0.9)], 5, 1)), 1500);
    assert_eq!((m.view(), m.focus, m.cast_open()), (View::Tags, Focus::Dock, false));
    // in the open row the person stays focused when the list is reordered
    m.press(1600);
    m.key(Dir::Right, 1600);
    m.key(Dir::Right, 1600);
    assert_eq!(m.focused_person().map(|p| p.tmdb), Some(102));
}

#[test]
fn face_boxes_are_placed_inside_the_films_own_picture() {
    let b = FaceBox { x: 0.5, y: 0.25, w: 0.1, h: 0.2 };
    let at = |picture| {
        let r = face_rect(&b, picture);
        (r.x.round(), r.y.round(), r.w.round(), r.h.round())
    };
    assert_eq!(at(Rect::new(0.0, 0.0, 1920.0, 1080.0)), (960.0, 270.0, 192.0, 216.0));
    // a 2.40:1 film: bars above and below
    assert_eq!(at(Rect::new(0.0, 140.0, 1920.0, 800.0)), (960.0, 340.0, 192.0, 160.0));
    // 4:3: bars at the sides
    assert_eq!(at(Rect::new(240.0, 0.0, 1440.0, 1080.0)), (960.0, 270.0, 144.0, 216.0));
}

#[test]
fn a_face_cropped_off_the_screen_gets_no_tag_and_joins_the_cast() {
    let mut m = Model::new(false);
    // Zoom: the picture is wider than the screen, so its left edge is off it
    let zoomed = Rect::new(-320.0, -180.0, 2560.0, 1440.0);
    let at = |now| Input { picture: zoomed, ..input(now) };
    m.tick(at(0));
    m.tick(at(DEBOUNCE_MS));
    m.deliver("42", 61_000, Ok(scene(vec![face(1, 0.0, 0.08, 0.9), face(2, 0.4, 0.08, 0.9)], 3, 0)), 400);
    m.tick(at(SHOW_MS));
    assert_eq!(m.faces().iter().map(|f| f.person.tmdb).collect::<Vec<_>>(), [2]);
    assert_eq!(m.cast().iter().map(|p| p.tmdb).collect::<Vec<_>>(), [1, 100, 101, 102]);
    // the picture mode changes under the pause: the tag comes back
    m.tick(input(SHOW_MS + 100));
    assert_eq!((m.faces().len(), m.cast().len()), (2, 3));
}

#[test]
fn low_confidence_faces_make_no_tags() {
    let m = shown(scene(vec![face(1, 0.2, 0.1, 0.79)], 5, 0));
    assert_eq!((m.view(), m.cast_open()), (View::Cast, true), "falls back to the cast row");
    assert!(m.faces().is_empty());
}

#[test]
fn no_faces_falls_back_to_the_cast_row_and_nothing_at_all_leaves_the_screen_alone() {
    let mut m = shown(scene(vec![], 5, 1));
    assert_eq!((m.view(), m.cast_open(), m.focus), (View::Cast, true, Focus::Transport));
    assert!(m.recall(2000));
    assert_eq!(m.focus, Focus::Cast(0));
    let mut m = shown(scene(vec![], 0, 0));
    assert_eq!(m.view(), View::None);
    assert!(!m.recall(2000));
}

#[test]
fn an_error_or_an_unavailable_reply_asks_for_the_titles_own_cast() {
    for reply in [Err(MrayError::Unreachable), Ok(Scene { phase: Phase::Unavailable, faces: vec![], cast: vec![], trivia: vec![] })] {
        let mut m = Model::new(false);
        m.tick(input(0));
        m.tick(input(DEBOUNCE_MS));
        m.deliver("42", 61_000, reply, 1200);
        assert_eq!(m.view(), View::None);
        assert!(m.wants_fallback() && m.timers_pending(1200));
        m.use_own_cast((1..=4).map(person).collect(), 1210);
        assert_eq!((m.view(), m.cast_open(), m.wants_fallback()), (View::Cast, true, false));
        assert!(m.trivia().is_empty() && m.faces().is_empty());
    }
}

#[test]
fn an_unavailable_reply_that_kept_its_cast_shows_that_cast() {
    let mut m = Model::new(false);
    m.tick(input(0));
    m.tick(input(DEBOUNCE_MS));
    let kept = Scene { phase: Phase::Unavailable, faces: vec![], cast: (1..=3).map(person).collect(), trivia: vec![] };
    m.deliver("42", 61_000, Ok(kept), 1200);
    assert_eq!((m.view(), m.wants_fallback()), (View::Cast, false));
}

#[test]
fn a_title_without_cast_leaves_the_pause_screen_alone() {
    let mut m = Model::new(false);
    m.tick(input(0));
    m.tick(input(DEBOUNCE_MS));
    m.deliver("42", 61_000, Err(MrayError::Failed), 1200);
    m.use_own_cast(vec![], 1210);
    assert_eq!((m.view(), m.wants_fallback()), (View::None, false));
}

#[test]
fn focus_path_dock_trivia_transport_and_back() {
    let mut m = shown(scene(vec![face(1, 0.2, 0.1, 0.9)], 6, 2));
    assert!(m.recall(1500));
    assert_eq!(m.key(Dir::Down, 2000), Keyed::Consumed);
    assert_eq!(m.focus, Focus::Dock);
    m.key(Dir::Right, 2000);
    assert_eq!(m.focus, Focus::Trivia);
    assert_eq!(m.press(2000), Keyed::Trivia, "OK pages the trivia");
    assert_eq!(m.trivia_index(), 1);
    assert!(m.trivia_fade(2000).is_some_and(|(from, t)| from == 0 && t == 0.0));
    assert!(m.trivia_fade(2000 + FOCUS_MS).is_none());
    assert_eq!(m.key(Dir::Down, 2000), Keyed::ToTransport);
    assert_eq!(m.focus, Focus::Transport);
    assert!(m.recall(2100));
    assert_eq!(m.focus, Focus::Tag(0));
    m.key(Dir::Down, 2200);
    assert_eq!(m.press(2200), Keyed::Consumed);
    assert_eq!((m.cast_open(), m.focus), (true, Focus::Cast(0)));
    assert_eq!(m.press(2300), Keyed::Person);
    assert_eq!(m.focused_person().map(|p| p.tmdb), Some(100));
    assert!(m.back(2400), "Back from inside hides M-Ray");
    assert_eq!((m.is_hidden(), m.focus), (true, Focus::Transport));
    assert!(!m.back(2500), "then Back is the player's");
}

#[test]
fn down_from_the_trivia_pill_with_the_row_open_never_lands_on_the_closed_dock() {
    let mut m = shown(scene(vec![face(1, 0.2, 0.1, 0.9)], 6, 2));
    m.recall(1500);
    m.key(Dir::Down, 1500);
    m.press(1500);
    for _ in 0..8 {
        m.key(Dir::Right, 1500);
    }
    assert_eq!(m.focus, Focus::Trivia);
    m.key(Dir::Up, 1500);
    assert_eq!(m.focus, Focus::Tag(0));
    m.key(Dir::Down, 1500);
    assert_eq!(m.focus, Focus::Cast(5), "the row is still open and takes focus back");
}

/// Every key sequence, over every kind of answer: what holds focus is always on screen.
#[test]
fn focus_is_never_on_something_that_is_not_drawn() {
    fn drawn(m: &Model) -> bool {
        let want = m.motion.wanted();
        let has = |slot: usize| want & (1 << slot) != 0;
        match m.focus {
            Focus::Transport => true,
            Focus::Tag(i) => i < m.faces().len() && has(i),
            Focus::Dock => has(P_DOCK) && !m.cast_open(),
            Focus::Cast(i) => has(P_CAST) && i < m.cast().len() && i >= cast_first(m.cast_at()),
            Focus::Trivia => has(P_TRIVIA),
        }
    }
    let scenes = [
        scene(vec![face(1, 0.2, 0.1, 0.9), face(2, 0.6, 0.1, 0.9)], 14, 2),
        scene(vec![face(1, 0.2, 0.1, 0.9)], 0, 0),
        scene(vec![], 3, 1),
        scene(vec![], 0, 2),
        loading(3, 1),
    ];
    for s in scenes {
        for seq in 0..6u32.pow(6) {
            let mut m = shown(s.clone());
            m.recall(1100);
            let mut n = seq;
            for step in 0..6 {
                let now = 1200 + step * 10;
                match n % 6 {
                    0 => drop(m.key(Dir::Left, now)),
                    1 => drop(m.key(Dir::Right, now)),
                    2 => drop(if m.holds_focus() { m.key(Dir::Up, now) == Keyed::Consumed } else { m.recall(now) }),
                    3 => drop(m.key(Dir::Down, now)),
                    4 => drop(m.press(now)),
                    _ => drop(m.back(now)),
                }
                n /= 6;
                m.tick(input(now + 1));
                assert!(drawn(&m), "{:?} after sequence {seq} step {step}", m.focus);
            }
        }
    }
}

#[test]
fn nothing_holds_focus_while_the_transport_is_away() {
    let mut m = shown(scene(vec![face(1, 0.2, 0.1, 0.9)], 2, 0));
    m.recall(1100);
    m.tick(Input { shown: false, ..input(1200) });
    assert!(!m.holds_focus());
    assert_eq!(m.press(1300), Keyed::Pass, "OK resumes");
}

#[test]
fn tags_that_arrive_late_still_enter() {
    let mut present = plx_machine::present::Present::new();
    let mut handle = plx_machine::machine::PresentHandle::of(&mut present);
    let mut motion = Motion::new(false);
    motion.aim(1 << P_DOCK, 0);
    let mut ms = 0;
    let mut frames = |motion: &mut Motion, n: u32| {
        for _ in 0..n {
            ms += 16;
            motion.step(plx_machine::machine::Tick { ms, dt_us: 16_000 }, &mut handle);
        }
    };
    frames(&mut motion, 120);
    assert_eq!(motion.alpha(P_DOCK), 1.0);
    motion.aim(1 << P_DOCK | 1, 120 * 16);
    frames(&mut motion, 1);
    assert!(motion.alpha(0) < 0.5 && motion.rise(0) > 0.0, "a tag enters when it arrives");
    assert_eq!(motion.alpha(P_DOCK), 1.0, "what was there stays");
    frames(&mut motion, 120);
    assert_eq!((motion.alpha(0), motion.animating()), (1.0, false));
}

#[test]
fn the_hint_chip_goes_six_seconds_after_the_last_key() {
    let mut m = shown(scene(vec![face(1, 0.2, 0.1, 0.9)], 2, 0));
    m.recall(2000);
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
    assert!(m.tick(input(6000 + DEBOUNCE_MS)).is_none());
    m.tick(input(6000 + SHOW_MS));
    assert_eq!(m.view(), View::Tags);
}

#[test]
fn a_seek_while_paused_asks_for_the_new_scene() {
    let mut m = shown(scene(vec![face(1, 0.2, 0.1, 0.9)], 2, 0));
    let moved = Input { position_ms: 600_000, ..input(3000) };
    assert!(m.tick(moved).is_none());
    assert!(m.tick(Input { now: 3000 + DEBOUNCE_MS, ..moved }).is_some());
}

#[test]
fn the_cache_is_bounded_and_keyed_by_the_frame() {
    let mut c = Cache::default();
    for i in 0..(CACHE_MAX as u64 + 5) {
        c.put("rk", i * 1000, scene(vec![], 1, 0));
    }
    assert_eq!(c.len(), CACHE_MAX);
    assert!(c.get("rk", 0).is_none());
    let newest = (CACHE_MAX as u64 + 4) * 1000;
    assert!(c.get("rk", newest + SAME_FRAME_MS).is_some());
    assert!(c.get("rk", newest + SAME_FRAME_MS + 1).is_none());
    assert!(c.get("other", newest).is_none());
}

#[test]
fn a_second_pause_seconds_later_asks_for_its_own_frame() {
    let mut m = shown(scene(vec![face(1, 0.2, 0.1, 0.9)], 2, 0));
    m.tick(Input { paused: false, ..input(2000) });
    let later = |now| Input { position_ms: 65_000, ..input(now) };
    assert!(m.tick(later(6000)).is_none());
    assert!(m.faces().is_empty(), "the first pause's tags are not this picture's");
    let ask = m.tick(later(6000 + DEBOUNCE_MS)).expect("asks again");
    assert_eq!(ask.position_ms, 65_000);
}

#[test]
fn a_jump_while_paused_drops_the_tags_at_once_and_the_same_frame_is_remembered() {
    let mut m = shown(scene(vec![face(1, 0.2, 0.1, 0.9)], 2, 0));
    let at = |position_ms, now| Input { position_ms, ..input(now) };
    // the playhead settling by a few frames is the same scene
    assert!(m.tick(at(61_000 + SAME_FRAME_MS, 2000)).is_none());
    assert_eq!(m.faces().len(), 1);
    assert!(m.tick(at(66_000, 2100)).is_none());
    assert_eq!((m.view(), m.faces().len(), m.cast().len()), (View::None, 0, 0));
    assert!(m.tick(at(66_000, 2100 + DEBOUNCE_MS)).is_some());
    // back to the very same position: from the cache, no ask
    m.tick(at(61_000, 3000));
    assert!(m.tick(at(61_000, 3000 + DEBOUNCE_MS)).is_none());
    m.tick(at(61_000, 3000 + SHOW_MS));
    assert_eq!(m.view(), View::Tags);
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
fn pieces_stand_above_the_transport_and_clear_of_captions() {
    let w = Widths { dock: 220.0, cast: 920.0, trivia: 760.0, trivia_h: 72.0, note: 300.0, hint: 260.0 };
    let z = layout_zones(800.0, None, false, w);
    assert!(z.dock.y + z.dock.h <= 800.0 && z.trivia.y + z.trivia.h <= 800.0);
    assert_eq!(z.trivia.x + z.trivia.w, SCR_W - MARGIN_X);
    assert!(z.cast_row.x + z.cast_row.w < z.trivia.x, "the row ends left of the trivia");
    let low = Rect::new(500.0, 690.0, 900.0, 100.0);
    let z = layout_zones(800.0, Some(low), false, w);
    for r in [z.dock, z.cast_row, z.trivia, z.note] {
        assert!(r.y + r.h <= low.y, "{r:?} under a two-line caption");
    }
    let high = Rect::new(700.0, 40.0, 500.0, 90.0);
    assert!(layout_zones(800.0, Some(high), false, w).hint.y >= high.y + high.h);
}
