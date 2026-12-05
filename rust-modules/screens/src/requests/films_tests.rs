//! The Films page: how a mood or the Refine sheet reads a list of films from Seerr, which the page
//! cuts into pages of two rows, counts, thins by what the viewer has watched and turns with the
//! arrow keys.
use super::cards_harness::{app, browse_reply, browses, feedback, films_page, seats, watched, with_fx, Harness, ReqHost};
use super::films::Note;
use super::layout::PAGE;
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

fn status(h: &Harness) -> &str {
    h.screen.status_text.to_str().unwrap()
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
fn the_page_reads_one_seerr_page_ahead_and_counts_from_seerrs_total() {
    let mut h = Harness::new(Vec::new());
    let out = h.pick_mood(2);
    let (_, sort, page, gen) = browses(&out).remove(0);
    h.screen.receive(browse_reply(gen, sort, page, 3, 55, &films_page(1)));
    let films = &h.screen.films;
    assert_eq!((films.row.cards.len(), films.count(), films.pages()), (PAGE, 55, 4));
    assert!(films.has_next());

    // The next frame reads the second Seerr page and seats the first poster.
    let out = h.tick_at(0);
    let (_, sort, page, gen) = browses(&out).remove(0);
    assert_eq!(page, 2);
    assert!(seats(&out, h.film(0)));
    assert_eq!(h.screen.count_text.to_str().unwrap(), msg::requests_films_count("55"));
    assert!(status(&h).contains(&msg::requests_matches_page("1", "4")));

    // Forty films are in hand: enough for two pages, so nothing more is read until a page turns.
    h.screen.receive(browse_reply(gen, sort, page, 3, 55, &films_page(2)));
    assert!(browses(&h.tick_at(0)).is_empty());
    let (_, out) = h.press_on(h.film(6), Key::Right);
    assert_eq!(pages_asked(&out), [3], "turning to page 2 reads ahead for page 3");
    h.tick_at(0);
    assert!(status(&h).contains(&msg::requests_matches_page("2", "4")));
    assert!(status(&h).starts_with('\u{2039}') && status(&h).ends_with('\u{203A}'), "arrows to both neighbours");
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
    assert_eq!((h.screen.films.count(), h.screen.films.pages()), (54, 4));
    assert_eq!(h.screen.count_text.to_str().unwrap(), msg::requests_films_count("54"));

    let (_, sort, page, gen) = browses(&out).remove(0);
    h.screen.receive(browse_reply(gen, sort, page, 2, 60, &films_page(2)));
    h.tick_at(0);
    assert!(h.screen.films.done);
    assert_eq!((h.screen.films.count(), h.screen.films.pages()), (34, 3));
    assert_eq!(h.screen.count_text.to_str().unwrap(), msg::requests_films_count("34"));
    assert!(status(&h).contains(&msg::requests_matches_page("1", "3")));
}

#[test]
fn a_list_seerr_cuts_short_says_so_in_its_page_count() {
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
    let pages = h.screen.films.pages().to_string();
    assert!(status(&h).contains(&msg::requests_matches_page_limit("1", &pages)));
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
fn a_page_of_mostly_watched_films_is_read_five_seerr_pages_at_a_time() {
    // Three films of each Seerr page are unwatched, two of the fifth: the first Films page is full
    // (fourteen) exactly when the fifth read lands, the last of the five reads one page turn gets.
    let hidden = |id: u32| (id - 1) % 20 >= if (id - 1) / 20 == 4 { 2 } else { 3 };
    let mut h = Harness::new(Vec::new());
    h.screen.receive(watched((1..=200).filter(|id| hidden(*id))));
    let out = h.pick_mood(2);
    assert_eq!(h.serve(out, 9), 5);
    let films = &h.screen.films;
    assert_eq!(films.shown.len(), PAGE);
    assert!(!films.has_next() && !films.done && films.pending.is_none());

    // Right off the end of the short list reads on, five more.
    let (taken, out) = h.press_on(h.film(6), Key::Right);
    assert_eq!(taken, Handled::Yes);
    assert_eq!(pages_asked(&out), [6]);
    let (_, sort, page, gen) = browses(&out).remove(0);
    h.screen.receive(browse_reply(gen, sort, page, 9, 180, &films_page(6)));
    assert!(h.screen.films.has_next());
}

#[test]
fn left_and_right_turn_the_page_at_its_edges_and_up_and_down_never_do() {
    let mut h = Harness::films_read(2);
    assert_eq!((h.screen.films.page, h.screen.films.pages()), (1, 3), "forty films: pages of 14, 14 and 12");

    // (key, the poster it is pressed on, the page after, the poster focus lands on); each starts where the last ended.
    let turns = [
        (Key::Right, 6, 2, 0),  // the end of a row: the next page, the same row
        (Key::Right, 13, 3, 7), // page 3 is shorter, so the last column falls back to the first
        (Key::Left, 7, 2, 13),  // the first column: the page before, the same row, its last column
        (Key::Left, 0, 1, 6),
    ];
    for (k, on, page, lands) in turns {
        let (taken, out) = h.press_on(h.film(on), k);
        assert_eq!(taken, Handled::Yes, "{k:?} on poster {on}");
        assert_eq!(h.screen.films.page, page, "{k:?} on poster {on}");
        assert!(seats(&out, h.film(lands)), "{k:?} on poster {on}");
    }

    // With nowhere to turn the key is the focus engine's.
    for (k, on) in [(Key::Left, 0), (Key::Right, 2)] {
        let (taken, out) = h.press_on(h.film(on), k);
        assert_eq!(taken, Handled::No, "{k:?} on poster {on}");
        assert!(out.is_empty(), "{k:?} on poster {on}");
    }
    assert_eq!(h.screen.films.page, 1);
    // Up from the first row and Down from the last stay on the page, from the middle one too.
    with_fx(&mut h, |s, fx| s.turn(2, (0, 0), fx));
    for (k, on) in [(Key::Up, 3), (Key::Down, 9)] {
        let (taken, out) = h.press_on(h.film(on), k);
        assert_eq!(taken, Handled::No, "{k:?} on poster {on}");
        assert!(out.is_empty(), "{k:?} on poster {on}");
        assert_eq!(h.screen.films.page, 2);
    }
    with_fx(&mut h, |s, fx| s.turn(3, (0, 0), fx));
    for (k, on) in [(Key::Right, 11), (Key::Down, 8)] {
        let (taken, _) = h.press_on(h.film(on), k);
        assert_eq!(taken, Handled::No, "{k:?} on poster {on}");
        assert_eq!(h.screen.films.page, 3);
    }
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
    let (_, _, next, old) = browses(&h.tick_at(0)).remove(0);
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
fn a_failed_read_ahead_is_tried_again_when_the_viewer_pages_past_the_end() {
    let mut h = Harness::new(Vec::new());
    let out = h.pick_mood(2);
    let (_, sort, page, gen) = browses(&out).remove(0);
    h.screen.receive(browse_reply(gen, sort, page, 3, 60, &films_page(1)));
    let (_, sort, page, gen) = browses(&h.tick_at(0)).remove(0);
    h.screen.receive(RequestsReply::Browse { gen, sort, page, result: Err(SeerrError::TimedOut) });
    assert!(h.screen.films.failed);

    // Page 1 is whole and page 2 holds the six films left; Right off the end of it reads on.
    h.press_on(h.film(6), Key::Right);
    assert_eq!(h.screen.films.page, 2);
    let (taken, out) = h.press_on(h.film(5), Key::Right);
    assert_eq!(taken, Handled::Yes);
    assert_eq!(pages_asked(&out), [2]);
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
    assert_eq!((films.shown.len(), films.count(), films.pages()), (14, 14, 1));

    // Switching the choice off lists them with the mark, and keeps the choice on the profile.
    let out = with_fx(&mut h, |s, fx| s.set_hide_watched(false, fx));
    assert_eq!(feedback(&out), [FeedbackChange::ShowWatched(true)]);
    let films = &h.screen.films;
    assert_eq!((films.shown.len(), films.count(), films.pages()), (20, 20, 2));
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
    let (_, sort, page, gen) = browses(&out).remove(0);
    h.screen.receive(browse_reply(gen, sort, page, 2, 40, &films_page(2)));
    h.tick_at(0);

    // Back turns to the first page, then leaves for the title the page was pushed over.
    h.press_on(h.film(6), Key::Right);
    assert_eq!(h.screen.films.page, 2);
    let (taken, out) = h.press_key(Key::Back);
    assert_eq!((taken, h.screen.films.page, app(&out).len()), (Handled::Yes, 1, 0));
    let (taken, out) = h.press_key(Key::Back);
    assert_eq!(taken, Handled::Yes);
    assert!(matches!(app(&out).as_slice(), [AppFx::Content(ContentReq::Back)]));
}

#[test]
fn down_and_up_in_the_grid_leave_the_page_where_it_is() {
    let mut h = Harness::films_read(2);
    let grid = Sec::Grid(h.screen.grid_gen);
    let line = layout::status_line(0.0);
    for (k, from, to) in [(Key::Down, 0, 7), (Key::Up, 7, 0), (Key::Down, 3, 10), (Key::Up, 10, 3)] {
        let (taken, _) = h.press_on(h.film(from), k);
        assert_eq!(taken, Handled::No, "{k:?} is the focus engine's");
        h.rest_on(h.film(to));
        for ms in 0..120 {
            h.tick_at(ms * 17);
        }
        let stack = &h.screen.stack;
        assert_eq!((stack.scroll(), stack.target()), (0.0, 0.0), "{k:?} to poster {to}");
        let painted = stack.grid(grid).unwrap().painted(plx_ui::Painter::root(), PAGE);
        assert_eq!(painted, 0..PAGE, "{k:?} to poster {to}: every poster is drawn");
        // The status line's text stays clear of the posters, the focused one's pop included.
        for i in 0..PAGE {
            let at = Focusable::<ReqHost>::place(&h.screen, &h.film(i), &h.cx(), At::Drawn).unwrap().rect;
            assert!(at.y >= line.cy() + plx_ui::theme::size::CAPTION as f32 / 2.0, "{k:?} to poster {to}: poster {i} covers the status line");
        }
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
    assert_eq!((films.shown.len(), films.count(), films.pages()), (16, 16, 2));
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
