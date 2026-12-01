//! What the viewer tells the page about a poster: the hold menu's marks, the Undo pill that takes
//! the last one back, the scores read for the poster focus rests on, and the record the profile
//! hands over when the page opens.
use super::cards_harness::{app, browses, feedback, seats, sent, title, trending, watched, with_fx, Harness, ReqHost};
use super::layer::Value;
use super::layout::PAGE;
use super::taste::{Hold, UNDO_MS};
use super::*;
use plx_platform::i18n::msg;
use plx_plex::plex::seerr::{Asked, Page, Rules, Scores};
use plx_plex::plex::session::{FeedbackChange, Signal, TitleFeedback};
use plx_ui::cards::CardSource;
use plx_ui::screen::Focusable;

/// The marks a poster's hold menu offers, in order.
fn menu(h: &Harness, elem: u32) -> Vec<Hold> {
    h.screen
        .hold_rows(elem)
        .acts
        .into_iter()
        .map(|act| match act {
            Value::Hold(hold) => hold,
            other => panic!("{other:?} in a hold menu"),
        })
        .collect()
}

/// The words on a poster's hold menu rows, in order.
fn words(h: &Harness, elem: u32) -> Vec<String> {
    h.screen.hold_rows(elem).sections.iter().flat_map(|s| s.rows.iter().map(|r| r.label.clone())).collect()
}

fn asked(ids: &[u32]) -> RequestsReply {
    let items = ids.iter().map(|id| Asked { title: title(*id), badge: None }).collect();
    RequestsReply::Mine { skip: 0, result: Ok((items, false)) }
}

/// The scores the page asked the driver for in `out`.
fn scores_asked(out: &[plx_machine::machine::Stamped<ReqHost>]) -> Vec<(Kind, u32)> {
    app(out)
        .into_iter()
        .filter_map(|a| match a {
            AppFx::Requests(RequestsCmd::Scores { kind, tmdb, .. }) => Some((*kind, *tmdb)),
            _ => None,
        })
        .collect()
}

fn undo_text(h: &Harness) -> Option<&str> {
    h.screen.undo_label.as_ref().map(|label| label.to_str().unwrap())
}

#[test]
fn the_hold_menu_offers_only_what_applies_to_the_poster() {
    let mut h = Harness::new(vec![1]);
    h.screen.taste.feedback.record(5, Kind::Movie, Signal::Watched, 1);
    h.screen.taste.feedback.record(6, Kind::Movie, Signal::NotInterested, 1);
    h.screen.receive(watched([7]));
    h.screen.receive(asked(&[4, 5, 6, 7]));
    let show = Title { kind: Kind::Tv, ..title(9) };
    h.screen.receive(RequestsReply::Shelf { shelf: Discover::Shows, page: 1, result: Ok(Page { items: vec![show], page: 1, pages: 1 }) });
    let mine = |n: usize| h.screen.rows[0].cards[n].elem;
    let (trending_1, show_9) = (h.screen.rows[1].cards[0].elem, h.screen.rows[3].cards[0].elem);

    // A movie on a row that hides what is marked: open it, mark it watched, hide it.
    assert_eq!(menu(&h, trending_1), [Hold::Open, Hold::Watched, Hold::Hide]);
    assert_eq!(words(&h, trending_1), [msg::requests_open_title(), msg::requests_mark_watched(), msg::requests_not_interested()]);
    // A series cannot be marked watched.
    assert_eq!(menu(&h, show_9), [Hold::Open, Hold::Hide]);
    // The viewer's own requests list everything: no hiding there.
    assert_eq!(menu(&h, mine(0)), [Hold::Open, Hold::Watched]);
    // A mark already made is offered back instead; a movie the history says is watched needs no mark.
    assert_eq!(menu(&h, mine(1)), [Hold::Open, Hold::Unwatched]);
    assert_eq!(words(&h, mine(1)), [msg::requests_open_title(), msg::requests_watched_undo()]);
    assert_eq!(menu(&h, mine(2)), [Hold::Open, Hold::Watched, Hold::Unhide]);
    assert_eq!(words(&h, mine(2))[2], msg::requests_interested_again());
    assert_eq!(menu(&h, mine(3)), [Hold::Open]);
}

#[test]
fn not_interested_takes_the_film_off_the_page_and_undo_puts_it_back() {
    let mut h = Harness::films_read(1);
    assert_eq!((h.screen.films.count(), h.screen.films.pages()), (20, 2));
    let fourth = h.film(3);
    let out = h.hold_on(fourth);
    assert_eq!(h.screen.layer.as_ref().map(|l| l.kind), Some(LayerKind::Hold(fourth)));
    assert!(seats(&out, layer::elem(0)), "focus goes into the menu");

    let out = h.choose(Value::Hold(Hold::Hide));
    assert_eq!(feedback(&out), [FeedbackChange::Record { kind: Kind::Movie, tmdb: 4, signal: Signal::NotInterested }]);
    assert!(sent(&out).is_empty());
    assert!(h.screen.layer.is_none());
    // The film is off the page, the next one has taken its place and has focus.
    let films = &h.screen.films;
    assert_eq!((films.count(), films.pages(), films.row.cards.len()), (19, 2, PAGE));
    assert!(films.row.cards.iter().all(|c| c.tmdb != 4));
    assert_eq!(films.row.cards[3].tmdb, 5);
    assert!(seats(&out, h.film(3)));
    // The Undo pill offers to take it back.
    assert_eq!(undo_text(&h), Some(msg::requests_undo_hidden()));
    assert!(h.screen.head_has(UNDO));

    let (out, _) = h.step_fx(ScreenEvent::Activate(UNDO));
    assert_eq!(feedback(&out), [FeedbackChange::Forget { kind: Kind::Movie, tmdb: 4, signal: Signal::NotInterested }]);
    assert!(sent(&out).is_empty());
    assert_eq!((h.screen.films.count(), h.screen.films.row.cards[3].tmdb), (20, 4));
    assert!(seats(&out, fourth), "focus goes back to the film");
    assert!(h.screen.undo.is_none() && undo_text(&h).is_none() && !h.screen.head_has(UNDO));
}

#[test]
fn marking_a_movie_watched_tells_the_server_and_undo_takes_it_back() {
    let mut h = Harness::new(vec![1, 2, 3]);
    let [_, second, third] = [0, 1, 2].map(|n| h.screen.rows[1].cards[n].elem);
    h.hold_on(second);
    let out = h.choose(Value::Hold(Hold::Watched));
    assert_eq!(feedback(&out), [FeedbackChange::Record { kind: Kind::Movie, tmdb: 2, signal: Signal::Watched }]);
    assert!(matches!(sent(&out).as_slice(), [AppFx::Requests(RequestsCmd::Mark { kind: Kind::Movie, tmdb: 2, watched: true, .. })]));
    let on_row = |h: &Harness| h.screen.rows[1].cards.iter().map(|c| c.tmdb).collect::<Vec<_>>();
    assert_eq!(on_row(&h), [1, 3]);
    assert_eq!(undo_text(&h), Some(msg::requests_undo_watched()));
    assert!(seats(&out, third), "focus goes to the poster that took its place");

    let (out, _) = h.step_fx(ScreenEvent::Activate(UNDO));
    assert_eq!(feedback(&out), [FeedbackChange::Forget { kind: Kind::Movie, tmdb: 2, signal: Signal::Watched }]);
    assert!(matches!(sent(&out).as_slice(), [AppFx::Requests(RequestsCmd::Mark { kind: Kind::Movie, tmdb: 2, watched: false, .. })]));
    assert_eq!(on_row(&h), [1, 2, 3]);
    assert!(seats(&out, second));
}

#[test]
fn open_in_the_hold_menu_opens_the_title_and_keeps_focus_on_its_poster() {
    let mut h = Harness::new(vec![1, 2]);
    let second = h.screen.rows[1].cards[1].elem;
    h.hold_on(second);
    let out = h.choose(Value::Hold(Hold::Open));
    assert!(h.screen.layer.is_none());
    assert!(seats(&out, second));
    assert_eq!(feedback(&out), [FeedbackChange::Record { kind: Kind::Movie, tmdb: 2, signal: Signal::Opened }]);
    assert!(matches!(sent(&out).as_slice(), [AppFx::Content(ContentReq::Push(ContentArg::RequestTitle { kind: Kind::Movie, tmdb: 2 }))]));
    assert!(h.screen.undo.is_none(), "opening is not a mark to take back");
}

#[test]
fn a_hold_menu_whose_poster_went_away_just_closes() {
    let mut h = Harness::new(vec![1, 2]);
    let second = h.screen.rows[1].cards[1].elem;
    h.hold_on(second);
    h.screen.receive(trending(&[1]));
    let out = h.choose(Value::Hold(Hold::Hide));
    assert!(h.screen.layer.is_none());
    assert!(app(&out).is_empty() && h.screen.undo.is_none(), "nothing was marked");
}

#[test]
fn the_undo_pill_leaves_after_eight_seconds_and_focus_on_it_falls_back_to_refine() {
    let mut h = Harness::new(vec![1, 2]);
    let second = h.screen.rows[1].cards[1].elem;
    h.hold_on(second);
    h.choose(Value::Hold(Hold::Hide));
    h.rest_on(UNDO);
    h.tick_at(UNDO_MS - 1);
    assert!(h.screen.undo.is_some() && h.screen.head_has(UNDO));
    assert_eq!(Focusable::<ReqHost>::reconcile(&h.screen, h.key(UNDO), &h.cx()).elem, UNDO);

    h.tick_at(UNDO_MS);
    assert!(h.screen.undo.is_none() && undo_text(&h).is_none() && !h.screen.head_has(UNDO));
    h.tick_at(UNDO_MS);
    assert_eq!(Focusable::<ReqHost>::reconcile(&h.screen, h.key(UNDO), &h.cx()).elem, REFINE);
}

#[test]
fn resting_on_a_poster_asks_for_its_scores_once_and_the_caption_shows_them() {
    let mut h = Harness::new(vec![1, 2]);
    let [first, second] = [0, 1].map(|n| h.screen.rows[1].cards[n].elem);
    h.rest_on(first);
    assert!(scores_asked(&h.tick_at(SCORES_MS - 1)).is_empty(), "a poster only passed over is not asked for");
    assert_eq!(scores_asked(&h.tick_at(SCORES_MS)), [(Kind::Movie, 1)]);
    // Resting on it again asks nothing, and the poster focus left in between is never asked for.
    h.rest_on(second);
    h.rest_on(first);
    assert!(scores_asked(&h.tick_at(2 * SCORES_MS)).is_empty());
    assert!(!h.screen.scores.asked(Kind::Movie, 2));

    let scores = Scores { imdb: Some(78), rt_critic: Some(91), ..Scores::default() };
    h.screen.receive(RequestsReply::Scores { kind: Kind::Movie, tmdb: 1, scores });
    let cards = h.screen.cards_of(h.screen.sec(Lane::Trending)).unwrap();
    let caption = CardSource::<ReqHost>::label(&cards, 0).caption;
    assert_eq!(caption.as_ref().map(|c| c.to_str().unwrap()), Some(taste::caption("2000", Some(&scores)).as_str()));
    let caption = CardSource::<ReqHost>::label(&cards, 1).caption;
    assert_eq!(caption.as_ref().map(|c| c.to_str().unwrap()), Some("2000"), "a poster without scores shows its year");
}

#[test]
fn the_profile_record_is_taken_from_the_first_ready_answer_only() {
    let mut h = Harness::new(vec![5, 6]);
    let mut record = TitleFeedback::default();
    record.record(5, Kind::Movie, Signal::NotInterested, 10);
    let ready = |feedback| RequestsReply::Ready { rules: Rules::default(), art: None, feedback };
    assert!(h.screen.receive(ready(record)));
    assert!(h.screen.taste.feedback.has(5, Kind::Movie, Signal::NotInterested));
    assert_eq!(h.screen.rows[1].cards.iter().map(|c| c.tmdb).collect::<Vec<_>>(), [6], "what it hides is gone at once");

    // Later answers carry the driver's copy, which the page's own marks have outrun.
    assert!(!h.screen.receive(ready(TitleFeedback::default())));
    assert!(h.screen.taste.feedback.has(5, Kind::Movie, Signal::NotInterested));
}

#[test]
fn a_change_made_before_the_profile_record_arrives_is_still_sent() {
    let mut h = Harness::new(vec![5, 6]);
    assert!(!h.screen.adopted);
    let out = with_fx(&mut h, |s, fx| s.set_hide_watched(false, fx));
    assert_eq!(feedback(&out), [FeedbackChange::ShowWatched(true)]);
    let out = with_fx(&mut h, |s, fx| s.open_title(Kind::Movie, 5, fx));
    assert_eq!(feedback(&out), [FeedbackChange::Record { kind: Kind::Movie, tmdb: 5, signal: Signal::Opened }]);
}

#[test]
fn the_wait_for_the_watch_history_starts_at_the_clock_the_page_mounts_on() {
    const START: u32 = 1_000_000;
    let mut h = Harness::bare();
    // The app has run for a while when the page opens, and no tick has reached the page yet.
    h.tick_at(START);
    h.screen.now_ms = 0;
    h.step(ScreenEvent::Mount);
    let (out, _) = h.step_fx(ScreenEvent::Activate(moods::elem(2)));
    assert!(browses(&out).is_empty());

    assert!(browses(&h.tick_at(START + taste::HISTORY_MS - 1)).is_empty());
    assert!(matches!(h.screen.taste.history, taste::History::Loading));
    assert_eq!(h.screen.films.note(), Some(films::Note::Working));
    h.tick_at(START + taste::HISTORY_MS);
    assert!(matches!(h.screen.taste.history, taste::History::Unavailable));
}
