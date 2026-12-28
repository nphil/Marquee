use super::*;
use plx_plex::plex::mray::Source;

const MIN: u64 = 60_000;

fn lines(n: u64) -> TitleTrivia {
    let lines = (1..=n).map(|id| Trivia { id: Some(id), text: format!("Line {id}"), source: Source::Reddit }).collect();
    TitleTrivia { lines, checking: false }
}

/// A title played up to the playhead `until`, looked at twice a second from wall time `from`; `clear` says
/// whether the screen is free at a playhead. Returns each card's (playhead, line) and each report.
fn play(
    card: &mut Card, rk: &str, episode: bool, duration_ms: u64, until: u64, from: u32, clear: impl Fn(u64) -> bool,
) -> (Vec<(u64, u64)>, Vec<u64>) {
    let (mut cards, mut reports, mut up) = (Vec::new(), Vec::new(), None);
    for pos in (0..until).step_by(500) {
        let now = from + pos as u32;
        let w = Watch { now, rk, episode, position_ms: pos, duration_ms, clear: clear(pos) };
        match card.tick(w, |t| !t.text.is_empty()) {
            Act::Ask => card.deliver(rk, Ok(lines(9))),
            Act::Shown(id) => reports.push(id),
            Act::None => {}
        }
        let id = card.line().and_then(|t| t.id);
        if let Some(id) = id.filter(|_| id != up) {
            cards.push((pos, id));
        }
        up = id;
    }
    (cards, reports)
}

#[test]
fn an_episode_gets_two_cards_and_a_film_three_spread_inside_the_allowed_stretch() {
    for (episode, duration, count) in [(true, 45 * MIN, 2), (false, 120 * MIN, 3), (true, 90 * MIN, 3)] {
        let (cards, reports) = play(&mut Card::default(), "41", episode, duration, duration, 0, |_| true);
        assert_eq!(cards.len(), count, "{duration}");
        assert!(cards.iter().all(|&(at, _)| at >= NOT_BEFORE_MS && (at + 12_000) * 10 < duration * 9), "{cards:?}");
        assert!(cards.windows(2).all(|w| w[1].0 - w[0].0 >= u64::from(BETWEEN_MS)), "{cards:?}");
        assert_eq!(reports, cards.iter().map(|c| c.1).collect::<Vec<_>>(), "each line reported once");
    }
}

#[test]
fn the_next_title_of_a_binge_picks_other_moments_and_keeps_the_gap() {
    let mut card = Card::default();
    let (first, _) = play(&mut card, "101", true, 30 * MIN, 30 * MIN, 0, |_| true);
    let (second, _) = play(&mut card, "102", true, 30 * MIN, 30 * MIN, (30 * MIN) as u32, |_| true);
    assert_ne!(first[0].0, second[0].0);
    let gap = 30 * MIN + second[0].0 - first.last().unwrap().0;
    assert!(gap >= u64::from(BETWEEN_MS), "{gap}");
}

#[test]
fn a_busy_screen_holds_the_card_back_and_sends_a_shown_one_away_unreported() {
    let (cards, _) = play(&mut Card::default(), "41", false, 120 * MIN, 120 * MIN, 0, |_| false);
    assert!(cards.is_empty());

    let mut card = Card::default();
    let (cards, _) = play(&mut Card::default(), "41", false, 120 * MIN, 120 * MIN, 0, |_| true);
    let start = cards[0].0;
    // a HUD one second after the card came
    let hud = |pos: u64| pos < start + 1000 || (pos >= start + 5000 && pos < start + 3 * MIN);
    let (cards, reports) = play(&mut card, "41", false, 120 * MIN, start + 4 * MIN, 0, hud);
    assert_eq!((cards.len(), reports.len()), (1, 0), "gone before it could be read");
    assert!(card.line().is_none());
}

#[test]
fn a_seek_sends_the_card_away_and_the_next_waits_for_the_screen_to_settle() {
    let mut card = Card::default();
    let (usual, _) = play(&mut Card::default(), "41", false, 120 * MIN, 120 * MIN, 0, |_| true);
    play(&mut card, "41", false, 120 * MIN, usual[0].0 + 1000, 0, |_| true);
    let now = usual[0].0 as u32 + 1500;
    card.tick(Watch { now, rk: "41", episode: false, position_ms: 90 * MIN, duration_ms: 120 * MIN, clear: true }, |_| true);
    assert_eq!(card.presence(now + EXIT_MS), 0.0);
}

#[test]
fn a_pause_that_showed_a_line_keeps_the_card_away_and_its_line_off_it() {
    let mut card = Card::default();
    let (usual, _) = play(&mut Card::default(), "41", false, 120 * MIN, 120 * MIN, 0, |_| true);
    let at = usual[0].0 as u32;
    card.pause_showed(1, at - MIN as u32);
    let (cards, _) = play(&mut card, "41", false, 120 * MIN, 120 * MIN, 0, |_| true);
    assert!(cards[0].0 >= u64::from(at - MIN as u32 + AFTER_PAUSE_MS), "{cards:?}");
    assert!(cards.iter().all(|c| c.1 != 1), "{cards:?}");
}

#[test]
fn a_line_that_does_not_fit_is_passed_over_and_an_unanswering_service_is_not_asked_again() {
    let mut card = Card::default();
    let watch = |now, position_ms| Watch { now, rk: "41", episode: false, position_ms, duration_ms: 120 * MIN, clear: true };
    assert_eq!(card.tick(watch(0, 0), |_| true), Act::None);
    assert_eq!(card.tick(watch(ASK_AFTER_MS, MIN), |_| true), Act::Ask);
    card.deliver("41", Ok(lines(2)));
    // the jump there, then the screen settling
    for wait in [0, 500, SETTLE_MS + 500] {
        card.tick(watch(30 * MIN as u32 + wait, 40 * MIN + u64::from(wait)), |t| t.id != Some(1));
    }
    assert_eq!(card.line().and_then(|t| t.id), Some(2));

    let mut card = Card::default();
    card.tick(watch(0, 0), |_| true);
    assert_eq!(card.tick(watch(ASK_AFTER_MS, MIN), |_| true), Act::Ask);
    card.deliver("41", Err(MrayError::Failed));
    assert_eq!(card.tick(watch(20 * MIN as u32, 40 * MIN), |_| true), Act::None);
}

#[test]
fn the_card_moves_only_on_the_way_in_and_out() {
    let mut card = Card::default();
    let (usual, _) = play(&mut Card::default(), "41", false, 120 * MIN, 120 * MIN, 0, |_| true);
    play(&mut card, "41", false, 120 * MIN, 120 * MIN, 0, |_| true);
    assert!(card.line().is_none() && !card.moving(u32::MAX));

    let mut card = Card::default();
    play(&mut card, "41", false, 120 * MIN, usual[0].0 + 500, 0, |_| true);
    let start = usual[0].0 as u32;
    let stay = stay_ms(card.line().unwrap().text.chars().count());
    assert!(card.moving(start + 100) && !card.moving(start + ENTER_MS) && !card.moving(start + stay - EXIT_MS - 1));
    assert!(card.moving(start + stay - 100));
    assert_eq!((card.presence(start), card.presence(start + ENTER_MS), card.presence(start + stay)), (0.0, 1.0, 0.0));
    assert!((STAY_MIN_MS..=STAY_MAX_MS).contains(&stay_ms(0)) && stay_ms(500) == STAY_MAX_MS);
}
