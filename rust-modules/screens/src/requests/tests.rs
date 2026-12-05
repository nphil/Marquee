//! The Requests page: what lands on its rows, the search, Back, the strip and opening a title.
use super::cards_harness::{app, feedback, films_page, seats, sent, shelf, title, trending, watched, with_fx, Harness};
use super::*;
use crate::registry::{HomeTab, SearchReq};
use plx_plex::plex::seerr::{Asked, Badge, Have, MediaState, Page, SeerrError};
use plx_plex::plex::session::{FeedbackChange, Signal};

fn names(h: &Harness) -> Vec<(Lane, Vec<u32>)> {
    h.screen.shown().map(|r| (r.lane, r.cards.iter().map(|c| c.tmdb).collect())).collect()
}

fn row_of(h: &Harness, lane: Lane) -> &Row {
    h.screen.rows.iter().find(|r| r.lane == lane).unwrap()
}

#[test]
fn opening_the_page_asks_the_driver_once_and_seats_the_field() {
    let mut h = Harness::bare();
    let (out, _) = h.step_fx(ScreenEvent::Mount);
    assert!(matches!(
        app(&out).as_slice(),
        [
            AppFx::Requests(RequestsCmd::Open(_)),
            AppFx::Requests(RequestsCmd::Mdblist { .. }),
            AppFx::Requests(RequestsCmd::Watched { .. })
        ]
    ));
    assert!(seats(&out, FIELD), "focus lands on the field");
}

#[test]
fn shelves_land_in_order_and_only_rows_with_titles_show() {
    let mut h = Harness::new(vec![]);
    h.screen.receive(shelf(Discover::Shows, 1, 1, &[3]));
    h.screen.receive(shelf(Discover::Trending, 1, 1, &[1, 2]));
    h.screen.receive(shelf(Discover::Upcoming, 1, 1, &[]));
    assert_eq!(names(&h), [(Lane::Trending, vec![1, 2]), (Lane::Shows, vec![3])]);
}

#[test]
fn a_later_page_follows_the_row_and_repeats_nothing() {
    let mut h = Harness::new(vec![]);
    h.screen.receive(shelf(Discover::Movies, 1, 3, &[1, 2]));
    h.screen.receive(shelf(Discover::Movies, 2, 3, &[2, 3]));
    assert_eq!(names(&h), [(Lane::Movies, vec![1, 2, 3])]);
    let row = row_of(&h, Lane::Movies);
    assert!(row.more && row.pages == 2);
    // a first page again, over a row read further, patches it: what the viewer scrolled to stays
    h.screen.receive(shelf(Discover::Movies, 1, 1, &[9]));
    assert_eq!(names(&h), [(Lane::Movies, vec![9, 1, 2, 3])]);
    assert!(row_of(&h, Lane::Movies).pages == 2, "and the row is still read to its second page");
}

#[test]
fn a_title_keeps_its_element_when_its_row_is_read_again() {
    let mut h = Harness::new(vec![]);
    h.screen.receive(shelf(Discover::Movies, 1, 1, &[5, 6]));
    let before: Vec<u32> = h.screen.rows[2].cards.iter().map(|c| c.elem).collect();
    h.screen.receive(shelf(Discover::Movies, 1, 1, &[6, 5]));
    let after: Vec<u32> = h.screen.rows[2].cards.iter().map(|c| c.elem).collect();
    assert_eq!(before, [after[1], after[0]]);
}

#[test]
fn a_poster_shows_the_state_seerr_gives_it_or_the_one_of_a_request() {
    let mut h = Harness::new(vec![]);
    let mut asked = title(1);
    asked.state = MediaState { have: Have::Pending, downloading: false };
    let plain = title(2);
    h.screen.receive(RequestsReply::Shelf {
        shelf: Discover::Trending,
        page: 1,
        result: Ok(Page { items: vec![asked, plain], page: 1, pages: 1 }),
    });
    let cards = &h.screen.rows[1].cards;
    assert_eq!(cards[0].badge, Some(Badge::Requested));
    assert_eq!(cards[1].badge, None);
    h.screen.receive(RequestsReply::Mine { skip: 0, result: Ok((vec![Asked { title: title(7), badge: Some(Badge::Downloading) }], false)) });
    assert_eq!(h.screen.rows[0].cards[0].badge, Some(Badge::Downloading));
}

#[test]
fn a_title_the_library_gets_leaves_the_row_and_no_other_poster_moves() {
    let sid = plx_plex::plex::ServerId::UNSET;
    let (held, other) = (930_001, 930_002);
    let mut h = Harness::new(vec![]);
    let mut asked = title(held);
    asked.state = MediaState { have: Have::Processing, downloading: true };
    h.screen.receive(RequestsReply::Shelf {
        shelf: Discover::Trending,
        page: 1,
        result: Ok(Page { items: vec![asked, title(other)], page: 1, pages: 1 }),
    });
    let elems: Vec<u32> = row_of(&h, Lane::Trending).cards.iter().map(|c| c.elem).collect();
    h.tick_at(16);
    assert_eq!(row_of(&h, Lane::Trending).cards[0].badge, Some(Badge::Downloading), "nothing imported: the poster is as it was");

    plx_plex::plex::owned::note(Kind::Movie, held, sid, "930", true);
    let rev = h.screen.rev;
    h.tick_at(32);
    let row = row_of(&h, Lane::Trending);
    assert_eq!(row.cards.iter().map(|c| c.badge).collect::<Vec<_>>(), [None], "Discover offers no title the library holds");
    assert_eq!(row.cards.iter().map(|c| c.elem).collect::<Vec<_>>(), elems[1..], "focus on the poster that stays stays");
    assert!(h.screen.rev != rev, "and the page redraws");
    let rev = h.screen.rev;
    h.tick_at(48);
    assert_eq!(h.screen.rev, rev, "a frame with nothing new changes nothing");
    plx_plex::plex::owned::forget(sid, "930");
}

#[test]
fn an_answer_that_repeats_the_row_changes_nothing_and_leaves_a_page_in_flight_alone() {
    let mut h = Harness::new(vec![]);
    assert!(h.screen.receive(shelf(Discover::Movies, 1, 3, &[1, 2])), "the first landing is a change");
    let (rev, epoch) = (h.screen.rev, row_of(&h, Lane::Movies).epoch);
    h.screen.rows[2].asked = true;
    assert!(!h.screen.receive(shelf(Discover::Movies, 1, 3, &[1, 2])), "the refresh found the same titles");
    assert_eq!((h.screen.rev, row_of(&h, Lane::Movies).epoch), (rev, epoch), "so nothing redraws");
    assert!(row_of(&h, Lane::Movies).asked, "the next page already asked for is still awaited");
}

#[test]
fn a_refresh_changes_only_the_poster_that_changed_and_keeps_every_element() {
    let mut h = Harness::new(vec![]);
    h.screen.receive(shelf(Discover::Trending, 1, 3, &[1, 2, 3]));
    let elems: Vec<u32> = row_of(&h, Lane::Trending).cards.iter().map(|c| c.elem).collect();
    let mut asked = title(2);
    asked.state = MediaState { have: Have::Pending, downloading: false };
    let refreshed = RequestsReply::Shelf {
        shelf: Discover::Trending,
        page: 1,
        result: Ok(Page { items: vec![title(1), asked, title(3)], page: 1, pages: 3 }),
    };
    assert!(h.screen.receive(refreshed), "a poster now says Requested");
    let row = row_of(&h, Lane::Trending);
    assert_eq!(row.cards.iter().map(|c| c.elem).collect::<Vec<_>>(), elems, "no poster moved, so focus on any of them stays");
    assert_eq!(row.cards.iter().map(|c| c.badge).collect::<Vec<_>>(), [None, Some(Badge::Requested), None]);
}

#[test]
fn coming_back_from_a_title_asks_for_a_refresh_not_a_second_listener() {
    let mut h = Harness::new(vec![]);
    let (out, _) = h.step_fx(ScreenEvent::Uncover);
    let asked = app(&out);
    assert!(
        matches!(asked.as_slice(), [AppFx::Requests(RequestsCmd::Refresh), AppFx::Requests(RequestsCmd::Mdblist { .. })]),
        "one listener per page, however often it is uncovered"
    );
}

#[test]
fn a_row_that_failed_is_settled_and_a_failed_open_stops_every_row() {
    let mut h = Harness::new(vec![]);
    h.screen.receive(RequestsReply::Shelf { shelf: Discover::Shows, page: 1, result: Err(SeerrError::Unreachable) });
    assert!(h.screen.rows[3].loaded && h.screen.shown().count() == 0);
    h.screen.receive(RequestsReply::Failed(SeerrError::SignInRefused));
    assert_eq!(h.screen.phase, Phase::Failed);
    assert!(h.screen.settled());
}

#[test]
fn the_rows_show_before_the_watch_history_lands_and_it_takes_watched_titles_out_in_place() {
    let mut h = Harness::bare();
    h.step_fx(ScreenEvent::Mount);
    h.screen.receive(trending(&[1, 2]));
    assert_eq!(names(&h), [(Lane::Trending, vec![1, 2])], "the rows do not wait for plex.tv");
    h.screen.receive(watched([2]));
    assert_eq!(names(&h), [(Lane::Trending, vec![1])]);
}

#[test]
fn a_history_landing_leaves_the_focused_lane_as_it_is_until_focus_moves_out_of_it() {
    let mut h = Harness::bare();
    h.step_fx(ScreenEvent::Mount);
    h.screen.receive(trending(&[1, 2, 3]));
    h.screen.receive(shelf(Discover::Movies, 1, 1, &[7, 8]));
    let (second, movie) = (row_of(&h, Lane::Trending).cards[1].elem, row_of(&h, Lane::Movies).cards[0].elem);
    h.rest_on(second);
    h.tick_at(0);
    h.screen.receive(watched([1, 2, 7]));
    let ids = |h: &Harness, lane| row_of(h, lane).cards.iter().map(|c| c.tmdb).collect::<Vec<_>>();
    assert_eq!(ids(&h, Lane::Trending), [1, 2, 3], "the row under focus keeps its posters, marked");
    assert!(row_of(&h, Lane::Trending).cards[0].watched);
    assert_eq!(ids(&h, Lane::Movies), [8], "another row takes them out at once");
    assert_eq!(h.screen.find_card(second).map(|c| c.tmdb), Some(2), "the poster focus rests on has not moved");

    h.rest_on(movie);
    h.tick_at(16);
    assert_eq!(ids(&h, Lane::Trending), [3], "focus left the row, so it takes them out");
}

/// The pages the landing asks for after the first of Movies, with the `hidden` titles taken off it.
fn read_on(hidden: impl IntoIterator<Item = u32>) -> (Vec<u32>, usize) {
    let mut h = Harness::new(vec![]);
    h.screen.receive(watched(hidden));
    h.screen.receive(shelf(Discover::Movies, 1, 9, &films_page(1)));
    let mut asked = Vec::new();
    for _ in 0..8 {
        let out = h.tick_at(0);
        let page = app(&out).into_iter().find_map(|a| match a {
            AppFx::Requests(RequestsCmd::Shelf { shelf: Discover::Movies, page, .. }) => Some(*page),
            _ => None,
        });
        let Some(page) = page else { break };
        asked.push(page);
        h.screen.receive(shelf(Discover::Movies, page, 9, &films_page(page)));
    }
    (asked, row_of(&h, Lane::Movies).cards.len())
}

#[test]
fn a_row_left_empty_by_what_is_hidden_reads_on_until_it_has_a_screenful_or_a_sixth_page() {
    // A row with no poster has no shelf to ask with, so the page asks for it, up to the sixth page.
    assert_eq!(read_on(1..=200), (vec![2, 3, 4, 5, 6], 0));
    // Twenty films on the third page are more than a screenful: nothing more is asked.
    assert_eq!(read_on((1..=200).filter(|id| !(41..=60).contains(id))), (vec![2, 3], 20));
}

#[test]
fn the_requests_and_a_search_list_a_watched_title_with_its_mark_while_the_other_rows_hide_it() {
    let mut h = Harness::new(vec![]);
    h.screen.receive(watched([7]));
    h.screen.receive(trending(&[7, 8]));
    h.screen.receive(RequestsReply::Mine { skip: 0, result: Ok((vec![Asked { title: title(7), badge: None }], false)) });
    assert_eq!(names(&h), [(Lane::Mine, vec![7]), (Lane::Trending, vec![8])]);
    assert!(row_of(&h, Lane::Mine).cards[0].watched);

    h.screen.query = TextBuffer::new("seven".into(), 5);
    with_fx(&mut h, |s, fx| s.commit(fx));
    h.screen.receive(RequestsReply::Search { query: "seven".into(), page: 1, result: Ok(Page { items: vec![title(7)], page: 1, pages: 1 }) });
    assert_eq!(names(&h), [(Lane::Results, vec![7])]);
    assert!(h.screen.results[0].cards[0].watched);
}

#[test]
fn committing_words_searches_and_empty_words_end_the_search() {
    let mut h = Harness::new(vec![1, 2]);
    h.screen.query = TextBuffer::new("  dune ".into(), 7);
    let out = with_fx(&mut h, |s, fx| s.commit(fx));
    let sent: Vec<_> = app(&out);
    assert!(matches!(sent.as_slice(), [AppFx::Requests(RequestsCmd::Search { query, page: 1, .. })] if query == "dune"));
    assert!(h.screen.searching);
    h.screen.receive(RequestsReply::Search { query: "dune".into(), page: 1, result: Ok(Page { items: vec![title(44)], page: 1, pages: 1 }) });
    assert_eq!(names(&h), [(Lane::Results, vec![44])], "the results stand alone");
    // an answer for words that are no longer the search is dropped
    h.screen.receive(RequestsReply::Search { query: "old".into(), page: 1, result: Ok(Page { items: vec![title(45)], page: 1, pages: 1 }) });
    assert_eq!(names(&h), [(Lane::Results, vec![44])]);
    h.screen.query.clear();
    with_fx(&mut h, |s, fx| s.commit(fx));
    assert!(h.screen.results.is_empty());
    assert_eq!(names(&h), [(Lane::Trending, vec![1, 2])], "the browse rows are back");
}

#[test]
fn a_search_shows_its_films_and_series_as_counted_sections() {
    let mut h = Harness::new(vec![1]);
    h.screen.query = TextBuffer::new("dune".into(), 4);
    with_fx(&mut h, |s, fx| s.commit(fx));
    let show = Title { kind: Kind::Tv, ..title(9) };
    let items = vec![title(44), show, title(45)];
    h.screen.receive(RequestsReply::Search { query: "dune".into(), page: 1, result: Ok(Page { items, page: 1, pages: 1 }) });
    assert_eq!(names(&h), [(Lane::Results, vec![44, 45]), (Lane::ResultsTv, vec![9])]);
    let counts: Vec<_> = h.screen.results.iter().map(|r| r.count.to_str().unwrap().to_owned()).collect();
    assert_eq!(counts, [plx_platform::i18n::msg::browse_search_count(2), plx_platform::i18n::msg::browse_search_count(1)]);
    assert_eq!(h.screen.search_title.to_str().unwrap(), "dune");
}

#[test]
fn back_leaves_a_shown_search_first_and_the_page_second() {
    let mut h = Harness::new(vec![1]);
    h.screen.query = TextBuffer::new("dune".into(), 4);
    with_fx(&mut h, |s, fx| s.commit(fx));
    assert!(!h.screen.results.is_empty());
    let (_, out) = h.press_key(Key::Back);
    assert!(h.screen.results.is_empty() && h.screen.query.text().is_empty());
    assert!(seats(&out, FIELD));
    assert!(!app(&out).iter().any(|a| matches!(a, AppFx::Search(SearchReq::Back))), "the page stays");
    let (_, out) = h.press_key(Key::Back);
    assert!(app(&out).iter().any(|a| matches!(a, AppFx::Search(SearchReq::Back))));
}

#[test]
fn up_from_the_search_field_goes_to_the_strip_unless_the_page_was_pushed_over_a_title() {
    let mut h = Harness::new(vec![1]);
    let (taken, out) = h.press_on(FIELD, Key::Up);
    assert_eq!(taken, Handled::Yes);
    assert!(seats(&out, plx_ui::widgets::TAB_KEY_REQUESTS));

    let mut h = Harness::themed(Keyword { id: 10051, name: "Heist".into() });
    let (taken, out) = h.press_on(FIELD, Key::Up);
    assert_eq!(taken, Handled::No, "a page pushed over a title has no strip");
    assert!(out.is_empty());
}

#[test]
fn the_header_has_no_search_control_at_rest_and_the_strips_search_opens_the_field() {
    use plx_ui::widgets::TAB_KEY_SEARCH;
    let mut h = Harness::new(vec![1]);
    let measure = &plx_ui::fixture::FixtureMeasure;
    assert!(h.screen.head_rect(measure, FIELD, 0.0).is_none(), "Search stands in the top-right pill, not on the header");
    assert!(!h.screen.head_has(FIELD));
    let (out, _) = h.step_fx(ScreenEvent::Activate(TAB_KEY_SEARCH));
    assert!(app(&out).is_empty(), "Discover searches its own titles");
    assert!(h.screen.editing && h.screen.field_open());
    assert!(h.screen.head_rect(measure, FIELD, 0.0).is_some());
}

#[test]
fn an_empty_field_closes_when_focus_leaves_it() {
    use plx_ui::widgets::TAB_KEY_SEARCH;
    let mut h = Harness::new(vec![1]);
    h.step_fx(ScreenEvent::Activate(TAB_KEY_SEARCH));
    let poster = h.screen.rows.iter().find_map(|r| r.cards.first()).expect("a poster").elem;
    h.focus_elem(poster, plx_ui::screen::By::Dir);
    assert!(!h.screen.editing && !h.screen.field_open());
}

#[test]
fn a_page_pushed_over_a_title_raises_its_header_to_the_top_margin() {
    let h = Harness::films_read(1);
    assert_eq!(h.screen.head_rect(h.cx().measure, SORT, 0.0).map(|r| r.y), Some(plx_ui::page_header::TOP + plx_ui::page_header::NAMELESS_DY));

    let h = Harness::themed(Keyword { id: 10051, name: "Heist".into() });
    assert_eq!(h.screen.head_rect(h.cx().measure, SORT, 0.0).map(|r| r.y), Some(plx_ui::consts::MARGIN_Y + plx_ui::page_header::NAMELESS_DY));
    assert_eq!(h.screen.head_height(), layout::FILMS_HEAD_H - layout::PUSHED_LIFT);
}

#[test]
fn the_strip_goes_to_its_tab_and_the_requests_mark_stays_put() {
    use plx_ui::widgets::{TAB_KEY_HOME, TAB_KEY_REQUESTS};
    let mut h = Harness::new(vec![1]);
    let (out, _) = h.step_fx(ScreenEvent::Activate(TAB_KEY_HOME));
    assert!(matches!(app(&out).as_slice(), [AppFx::Search(SearchReq::Tab(HomeTab::Home))]));
    let (out, _) = h.step_fx(ScreenEvent::Activate(TAB_KEY_REQUESTS));
    assert!(app(&out).is_empty());
}

#[test]
fn a_poster_opens_its_title_page_and_records_that_it_was_opened() {
    let mut h = Harness::new(vec![11, 12]);
    let elem = h.screen.rows[1].cards[1].elem;
    let (out, _) = h.step_fx(ScreenEvent::Activate(elem));
    assert_eq!(feedback(&out), [FeedbackChange::Record { kind: Kind::Movie, tmdb: 12, signal: Signal::Opened }]);
    assert!(matches!(sent(&out).as_slice(), [AppFx::Content(ContentReq::Push(ContentArg::RequestTitle { kind: Kind::Movie, tmdb: 12 }))]));
    // Opened again within six hours, it is only opened.
    let (out, _) = h.step_fx(ScreenEvent::Activate(elem));
    assert!(matches!(app(&out).as_slice(), [AppFx::Content(ContentReq::Push(ContentArg::RequestTitle { tmdb: 12, .. }))]));
}

#[test]
fn the_end_of_a_row_asks_for_its_next_page_once() {
    let mut h = Harness::new(vec![]);
    h.screen.receive(shelf(Discover::Movies, 1, 3, &[1, 2]));
    let out = with_fx(&mut h, |s, fx| {
        s.want(Lane::Movies, fx);
        s.want(Lane::Movies, fx);
    });
    let sent: Vec<_> = app(&out);
    assert!(matches!(sent.as_slice(), [AppFx::Requests(RequestsCmd::Shelf { shelf: Discover::Movies, page: 2, .. })]));
}

#[test]
fn the_page_state_moves_with_what_lands() {
    let mut h = Harness::new(vec![]);
    let before = LogicalState::hash(&h.screen);
    h.screen.receive(shelf(Discover::Movies, 1, 1, &[1]));
    assert_ne!(LogicalState::hash(&h.screen), before);
    let mut probe = String::new();
    LogicalState::probe(&h.screen, &mut probe);
    assert!(probe.starts_with("requests "));
}

#[test]
fn the_strips_refine_and_moods_glyphs_open_the_panel_over_discover_with_its_filter() {
    use crate::registry::find::{FindPane, FindScope};
    use plx_ui::widgets::{TAB_KEY_MOODS, TAB_KEY_REFINE};
    let mut h = Harness::new(vec![1]);
    h.pick_mood(2);
    for (key, want) in [(TAB_KEY_REFINE, FindPane::Refine), (TAB_KEY_MOODS, FindPane::Moods)] {
        let (out, _) = h.step_fx(ScreenEvent::Activate(key));
        let [AppFx::Content(ContentReq::Find(arg))] = app(&out).as_slice() else { panic!("one panel request: {:?}", app(&out).len()) };
        assert_eq!((arg.scope, arg.pane), (FindScope::Discover, want));
        assert_eq!(arg.filter, h.screen.find_filter(), "the panel opens on the filter the page holds");
    }
    assert_eq!(<RequestsScreen as plx_ui::screen::Screen<cards_harness::ReqHost>>::find(&h.screen), Some(1), "the Refine glyph carries the count");
}

#[test]
fn the_panel_narrows_the_page_in_place_and_back_clears_the_filter_before_leaving() {
    use crate::registry::find::FindFilter;
    let mut h = Harness::new(vec![1]);
    assert!(!h.screen.films.open);
    h.pick_mood(2);
    assert_eq!(h.screen.mode(), Mode::Films, "the grid of this page shows the filtered titles");
    assert!(h.screen.clear_shown() && h.screen.head_has(CLEAR));
    // The panel clearing everything returns the page to its shelves.
    h.step_fx(ScreenEvent::App(crate::registry::AppMsg::FindApply(FindFilter::default())));
    assert_eq!(h.screen.mode(), Mode::Landing);
    assert!(h.screen.browse.is_empty() && h.screen.selected_themes.is_empty());
    // Back clears a filter first, and only then leaves the page.
    h.pick_mood(2);
    let at = h.screen.home_elem();
    let (_, out) = h.press_on(at, Key::Back);
    assert!(app(&out).is_empty(), "the first Back only clears");
    assert_eq!(h.screen.mode(), Mode::Landing);
    assert!(h.screen.browse.is_empty());
    let at = h.screen.home_elem();
    let (_, out) = h.press_on(at, Key::Back);
    assert!(matches!(app(&out).as_slice(), [AppFx::Search(SearchReq::Back)]), "the second leaves");
}

#[test]
fn discover_offers_new_titles_only() {
    let mut h = Harness::new(Vec::new());
    h.screen.receive(shelf(Discover::Movies, 1, 1, &[1, 2, 3]));
    let before = h.screen.rows.iter().map(|r| r.cards.len()).sum::<usize>();
    for row in &mut h.screen.rows {
        for card in &mut row.held {
            if card.tmdb == 2 {
                card.badge = Some(Badge::Available);
            }
        }
    }
    h.screen.relist_quiet();
    let after: Vec<u32> = h.screen.rows.iter().flat_map(|r| r.cards.iter().map(|c| c.tmdb)).collect();
    assert!(before > 0 && !after.contains(&2), "a title the library holds is not offered: {after:?}");
    assert!(after.contains(&1) && after.contains(&3));
}
