//! The Films page: how a mood or the Refine menu reads a list of films from Seerr as the grid asks for
//! them, counts them and thins them by what the viewer has watched.
use super::cards_harness::{app, browse_reply, browses, feedback, films_page, seats, watched, with_fx, Harness, ReqHost};
use super::films::Note;
use super::layout::FIRST_FILL;
use super::*;
use plx_machine::machine::Stamped;
use plx_ui::screen::{At, Focusable};
use plx_platform::i18n::msg;
use plx_plex::plex::seerr::SeerrError;
use plx_plex::plex::session::FeedbackChange;

/// The Seerr pages the Films reads in `out` ask for.
fn pages_asked(out: &[Stamped<ReqHost>]) -> Vec<u32> {
    browses(out).into_iter().map(|b| b.2).collect()
}

#[test]
fn a_mood_press_reads_its_films_and_opens_the_page() {
    for (n, mood) in moods::MOODS.iter().enumerate() {
        let mut h = Harness::new(Vec::new());
        let out = h.pick_mood(n);
        let filter = Browse { genre: mood.genre, keywords: vec![mood.theme], ..Browse::default() };
        assert_eq!(browses(&out), [(filter, Sort::Popular, 1, h.screen.browse_gen)], "mood {n}");
        assert_eq!(h.screen.mode(), Mode::Films, "mood {n}");
        assert_eq!(h.screen.films.opener, MOODS, "mood {n}");
        let themes: Vec<_> = h.screen.selected_themes.iter().map(|k| (k.id, k.name.as_str())).collect();
        assert_eq!(themes, [(mood.theme, (mood.theme_name)())], "mood {n}");
        let kinds = if mood.genre.is_some() { "2" } else { "1" };
        assert_eq!(h.screen.refine_label.to_str().unwrap(), msg::requests_refine_count(kinds), "mood {n}");
    }
}

#[test]
fn the_list_is_read_as_the_grid_asks_and_counts_from_seerrs_total() {
    let mut h = Harness::new(Vec::new());
    let out = h.pick_mood(2);
    let (_, sort, page, gen) = browses(&out).remove(0);
    h.screen.receive(browse_reply(gen, sort, page, 3, 55, &films_page(1)));
    let films = &h.screen.films;
    assert_eq!((films.row.cards.len(), films.count()), (20, 55));

    // Twenty films fill the first three rows: nothing more is read, and the first poster is seated.
    let out = h.tick_at(0);
    assert!(browses(&out).is_empty());
    assert!(seats(&out, h.film(0)));
    assert_eq!(h.screen.count_text.to_str().unwrap(), msg::requests_films_count("55"));

    // Focus near the end of the list makes the grid ask for more, and the next Seerr page is read.
    h.rest_on(h.film(FIRST_FILL));
    let out = h.tick_at(17);
    assert_eq!(pages_asked(&out), [2]);
    let (_, sort, page, gen) = browses(&out).remove(0);
    h.screen.receive(browse_reply(gen, sort, page, 3, 55, &films_page(2)));
    assert_eq!(h.screen.films.row.cards.len(), 40, "the grid is one list, not pages");
}

#[test]
fn the_count_follows_seerrs_less_the_watched_until_the_last_page_is_read() {
    let mut h = Harness::new(Vec::new());
    h.screen.receive(watched(1..=6));
    let out = h.pick_mood(2);
    let (_, sort, page, gen) = browses(&out).remove(0);
    // Seerr counts 60 matches but gives two pages (forty films), six of the first twenty watched.
    h.screen.receive(browse_reply(gen, sort, page, 2, 60, &films_page(1)));
    let out = h.tick_at(0);
    assert_eq!(h.screen.films.count(), 54);
    assert_eq!(h.screen.count_text.to_str().unwrap(), msg::requests_films_count("54"));

    let (_, sort, page, gen) = browses(&out).remove(0);
    h.screen.receive(browse_reply(gen, sort, page, 2, 60, &films_page(2)));
    h.tick_at(0);
    assert!(h.screen.films.done);
    assert_eq!(h.screen.films.count(), 34);
    assert_eq!(h.screen.count_text.to_str().unwrap(), msg::requests_films_count("34"));
}

#[test]
fn a_list_seerr_cuts_short_says_so_with_a_plus_on_its_count() {
    let mut h = Harness::new(Vec::new());
    let out = h.pick_mood(2);
    let (_, sort, page, gen) = browses(&out).remove(0);
    let mut reply = browse_reply(gen, sort, page, 25, 500, &films_page(1));
    if let RequestsReply::Browse { result: Ok(found), .. } = &mut reply {
        found.capped = true;
    }
    h.screen.receive(reply);
    h.tick_at(0);
    assert!(h.screen.films.capped);
    let count = format!("{}+", h.screen.films.count());
    assert_eq!(h.screen.count_text.to_str().unwrap(), msg::requests_films_count(&count));
}

#[test]
fn a_list_with_no_films_says_so_and_focus_goes_to_refine() {
    let mut h = Harness::new(Vec::new());
    let out = h.pick_mood(2);
    assert_eq!(h.screen.films.note(), Some(Note::Working));
    let (_, sort, page, gen) = browses(&out).remove(0);
    h.screen.receive(browse_reply(gen, sort, page, 1, 0, &[]));
    assert_eq!(h.screen.films.note(), Some(Note::Empty));
    assert!(seats(&h.tick_at(0), REFINE), "the viewer can loosen the filter");
}

#[test]
fn a_list_of_mostly_watched_films_is_read_on_until_it_fills_the_first_rows() {
    // Three films of each Seerr page are unwatched: the first three rows take six reads.
    let mut h = Harness::new(Vec::new());
    h.screen.receive(watched((1..=400).filter(|id| (id - 1) % 20 >= 3)));
    let out = h.pick_mood(2);
    assert_eq!(h.serve(out, 12), 6);
    let films = &h.screen.films;
    assert_eq!(films.shown.len(), FIRST_FILL);
    assert!(!films.done && films.pending.is_none());
}

#[test]
fn a_reply_for_a_list_the_page_has_since_left_is_dropped() {
    let mut h = Harness::new(Vec::new());
    let out = h.pick_mood(2);
    let (_, sort, page, gen) = browses(&out).remove(0);
    let reply = |gen, sort, page| browse_reply(gen, sort, page, 3, 55, &films_page(page));
    // Another generation, another order and a page that is not the next one are all refused.
    for (gen, sort, page) in [(gen - 1, sort, page), (gen, Sort::TopRated, page), (gen, sort, page + 1)] {
        assert!(!h.screen.receive(reply(gen, sort, page)));
    }
    assert!(h.screen.films.row.held.is_empty());
    assert!(h.screen.receive(reply(gen, sort, page)));
    assert_eq!(h.screen.films.row.held.len(), 20);
    assert!(!h.screen.receive(reply(gen, sort, page)), "an answer is taken once");

    // A new order starts the list over; the old order's next page no longer fits it.
    let out = with_fx(&mut h, |s, fx| {
        s.films.want(40);
        s.fill_films(fx);
    });
    let (_, _, next, old) = browses(&out).remove(0);
    with_fx(&mut h, |s, fx| s.set_sort(Sort::TopRated, fx));
    assert!(h.screen.films.row.held.is_empty());
    assert!(!h.screen.receive(reply(old, sort, next)));
    assert!(h.screen.films.row.held.is_empty());
}

#[test]
fn a_failed_read_says_so_and_retry_reads_the_first_page_again() {
    let mut h = Harness::new(Vec::new());
    let out = h.pick_mood(2);
    let (_, sort, page, gen) = browses(&out).remove(0);
    assert!(h.screen.receive(RequestsReply::Browse { gen, sort, page, result: Err(SeerrError::Unreachable) }));
    assert_eq!(h.screen.films.note(), Some(Note::Failed));

    // It is not asked again by itself, and focus goes to Retry.
    let out = h.tick_at(0);
    assert!(browses(&out).is_empty());
    assert!(seats(&out, RETRY));
    let (out, _) = h.step_fx(ScreenEvent::Activate(RETRY));
    assert_eq!(pages_asked(&out), [1]);
    assert_eq!(h.screen.films.note(), Some(Note::Working));
}

#[test]
fn a_failed_read_ahead_is_tried_again_when_the_grid_asks_again() {
    let mut h = Harness::new(Vec::new());
    let out = h.pick_mood(2);
    let (_, sort, page, gen) = browses(&out).remove(0);
    h.screen.receive(browse_reply(gen, sort, page, 3, 60, &films_page(1)));
    h.tick_at(0);
    h.rest_on(h.film(FIRST_FILL));
    let (_, sort, page, gen) = browses(&h.tick_at(17)).remove(0);
    h.screen.receive(RequestsReply::Browse { gen, sort, page, result: Err(SeerrError::TimedOut) });
    assert!(h.screen.films.failed);

    // The grid's own retry asks for the cards again, and that reads on.
    let asked = (1..40).map(|n| pages_asked(&h.tick_at(n * 1_000))).find(|asked| !asked.is_empty());
    assert_eq!(asked, Some(vec![2]));
    assert!(!h.screen.films.failed);
}

#[test]
fn watched_films_are_left_out_until_the_viewer_asks_for_them() {
    let mut h = Harness::new(Vec::new());
    h.screen.receive(watched(1..=6));
    let out = h.pick_mood(2);
    let (_, sort, page, gen) = browses(&out).remove(0);
    // One Seerr page of twenty films, six of them watched.
    h.screen.receive(browse_reply(gen, sort, page, 1, 20, &films_page(1)));
    let films = &h.screen.films;
    assert_eq!((films.shown.len(), films.count()), (14, 14));

    // Switching the choice off lists them with the mark, and keeps the choice on the profile.
    let out = with_fx(&mut h, |s, fx| s.set_hide_watched(false, fx));
    assert_eq!(feedback(&out), [FeedbackChange::ShowWatched(true)]);
    let films = &h.screen.films;
    assert_eq!((films.shown.len(), films.count()), (20, 20));
    assert_eq!(films.row.cards.iter().filter(|c| c.watched).count(), 6);

    let out = with_fx(&mut h, |s, fx| s.set_hide_watched(true, fx));
    assert_eq!(feedback(&out), [FeedbackChange::ShowWatched(false)]);
    assert_eq!(h.screen.films.shown.len(), 14);
}

#[test]
fn the_films_page_reads_at_once_and_the_history_takes_watched_films_out_when_it_lands() {
    let mut h = Harness::new(Vec::new());
    let out = with_fx(&mut h, |s, fx| s.ask_history(fx));
    assert!(matches!(app(&out).as_slice(), [AppFx::Requests(RequestsCmd::Watched { .. })]));

    // A mood pressed now does not wait for it.
    let out = h.pick_mood(2);
    assert_eq!(h.serve(out, 1), 1);
    assert_eq!(h.screen.films.shown.len(), 20);

    h.screen.receive(watched([1, 2]));
    assert_eq!(h.screen.films.shown.len(), 18);
}

#[test]
fn a_theme_chip_opens_the_films_page_of_that_theme_and_back_leaves_for_the_title() {
    let mut h = Harness::themed(Keyword { id: 10051, name: "Heist".into() });
    assert_eq!(h.screen.mode(), Mode::Films);
    let (filter, sort, page, gen) = browses(&h.tick_at(0)).remove(0);
    assert_eq!((filter, page), (Browse { keywords: vec![10051], ..Browse::default() }, 1));
    h.screen.receive(browse_reply(gen, sort, page, 2, 40, &films_page(1)));
    let out = h.tick_at(0);
    assert!(seats(&out, h.film(0)), "focus lands on the first poster");
    let (taken, out) = h.press_key(Key::Back);
    assert_eq!(taken, Handled::Yes);
    assert!(matches!(app(&out).as_slice(), [AppFx::Content(ContentReq::Back)]));
}

#[test]
fn the_grid_scrolls_a_row_at_a_time_like_the_librarys_and_stays_clear_of_the_status_line() {
    let mut h = Harness::films_read(2);
    let line = layout::status_line(0.0);
    // (poster focus rests on, whether the page has scrolled to bring its row to the top).
    for (poster, scrolled) in [(0, false), (7, true), (13, true), (3, false)] {
        h.rest_on(h.film(poster));
        for ms in 0..120 {
            h.tick_at(ms * 17);
        }
        let stack = &h.screen.stack;
        assert_eq!(stack.target() > 0.0, scrolled, "poster {poster}");
        assert!((stack.scroll() - stack.target()).abs() < 0.5, "poster {poster}: the scroll has settled");
        let at = Focusable::<ReqHost>::place(&h.screen, &h.film(poster), &h.cx(), At::Drawn).unwrap().rect;
        assert!(at.y >= line.cy() + plx_ui::theme::size::CAPTION as f32 / 2.0, "poster {poster} covers the status line");
    }
}

#[test]
fn real_films_only_leaves_out_tv_movies_and_the_count_follows() {
    let mut h = Harness::new(Vec::new());
    let out = h.pick_mood(2);
    let (_, sort, page, gen) = browses(&out).remove(0);
    let mut reply = browse_reply(gen, sort, page, 1, 20, &films_page(1));
    // Films 5, 10, 15 and 20 are filed under TV Movie.
    if let RequestsReply::Browse { result: Ok(read), .. } = &mut reply {
        read.titles.items.iter_mut().for_each(|t| t.tv_movie = t.tmdb % 5 == 0);
    }
    let reply_again = match &reply {
        RequestsReply::Browse { page, sort, result: Ok(read), .. } => (*sort, *page, read.clone()),
        _ => unreachable!(),
    };
    h.screen.receive(reply);
    let films = &h.screen.films;
    assert_eq!((films.shown.len(), films.count()), (16, 16));
    assert!(films.row.cards.iter().all(|c| !c.tv_movie));

    // Switching the floor off asks again, without the floor, and lists them.
    let off = Browse { genre: h.screen.browse.genre, keywords: h.screen.browse.keywords.clone(), all_films: true, ..Browse::default() };
    let out = with_fx(&mut h, |s, fx| s.set_filter(off, fx));
    let (_, _, _, gen) = browses(&out).remove(0);
    let (sort, page, read) = reply_again;
    h.screen.receive(RequestsReply::Browse { gen, sort, page, result: Ok(read) });
    let films = &h.screen.films;
    assert_eq!((films.shown.len(), films.count()), (20, 20));
}
