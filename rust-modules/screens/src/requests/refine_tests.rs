//! The Refine sheet and the Sort menu: how each page picks a filter and reads the films behind it,
//! and how Back steps out of what is open.
use super::cards_harness::{app, browse_reply, browses, feedback, seats, typed, with_fx, Harness, ReqHost};
use super::layer::Value;
use super::refine::{Bound, Pane};
use super::*;
use plx_machine::machine::Stamped;
use plx_platform::i18n::msg;
use plx_plex::plex::seerr::{Genre, Page, SeerrError};
use plx_plex::plex::session::FeedbackChange;

fn sheet_pane(h: &Harness) -> Pane {
    match h.screen.layer.as_ref().map(|l| l.kind) {
        Some(LayerKind::Sheet(pane)) => pane,
        other => panic!("no sheet is open: {other:?}"),
    }
}

/// The page with its sheet open on the main list.
fn sheet() -> Harness {
    let mut h = Harness::new(Vec::new());
    h.step_fx(ScreenEvent::Activate(REFINE));
    h
}

fn comedy() -> RequestsReply {
    RequestsReply::Genres(Ok(vec![Genre { id: 35, name: "Comedy".into() }]))
}

fn refine_text(h: &Harness) -> &str {
    h.screen.refine_label.to_str().unwrap()
}

/// The themes picked, as (id, name) in the order the filter holds them.
fn names(h: &Harness) -> Vec<(u32, &str)> {
    h.screen.selected_themes.iter().map(|k| (k.id, k.name.as_str())).collect()
}

/// `out` holds exactly one read of the first page, for `filter`.
fn reads(h: &Harness, out: &[Stamped<ReqHost>], filter: Browse) {
    assert_eq!(browses(out), [(filter, Sort::Popular, 1, h.screen.browse_gen)]);
}

#[test]
fn the_all_themes_row_of_the_moods_sheet_opens_the_themes_and_back_steps_out_to_the_moods_and_the_pill() {
    let mut h = Harness::new(Vec::new());
    h.step_fx(ScreenEvent::Activate(MOODS));
    assert_eq!(sheet_pane(&h), Pane::Moods);
    let out = h.choose(Value::Open(Pane::Themes));
    assert_eq!(sheet_pane(&h), Pane::Themes);
    assert!(browses(&out).is_empty() && !h.screen.films.open, "no films are read until a theme is picked");
    let (taken, _) = h.press_key(Key::Back);
    assert_eq!((taken, sheet_pane(&h)), (Handled::Yes, Pane::Moods));
    let (_, out) = h.press_key(Key::Back);
    assert!(h.screen.layer.is_none() && seats(&out, MOODS));
}

#[test]
fn the_moods_sheet_groups_the_moods_under_their_families_and_a_pick_returns_to_the_pill_from_the_films() {
    let mut h = Harness::new(Vec::new());
    h.step_fx(ScreenEvent::Activate(MOODS));
    let layer = h.screen.layer.as_ref().unwrap();
    let headers: Vec<&str> = layer.table.sections.iter().map(|s| s.header.as_str()).collect();
    assert_eq!(headers[0], msg::requests_family_capers(), "the first family leads the list");
    assert!(headers.len() > 2 && headers.last() == Some(&""), "families, then the unheaded All themes row");
    assert_eq!(layer.acts.iter().filter(|a| matches!(a, Value::Mood(_))).count(), moods::MOODS.len());
    h.choose(Value::Mood(2));
    assert!(h.screen.layer.is_none() && h.screen.films.open);
    let (_, out) = h.press_key(Key::Back);
    assert_eq!(h.screen.mode(), Mode::Landing);
    assert!(seats(&out, MOODS));
}

#[test]
fn themes_picked_in_the_sheet_read_the_films_behind_it_and_keep_their_names_in_id_order() {
    let mut h = sheet();
    assert_eq!(sheet_pane(&h), Pane::Main);
    assert_eq!(refine_text(&h), msg::requests_refine());
    h.choose(Value::Open(Pane::Themes));
    h.choose(Value::Open(Pane::Family(0)));
    let out = h.choose(Value::Theme(10051));
    reads(&h, &out, Browse { keywords: vec![10051], ..Browse::default() });
    assert!(h.screen.films.open && h.screen.films.opener == REFINE);
    assert_eq!(sheet_pane(&h), Pane::Family(0), "the sheet stays for the next theme");
    assert_eq!(names(&h), [(10051, msg::requests_mood_heist())]);
    assert_eq!(refine_text(&h), msg::requests_refine_count("1"));
    assert_eq!(h.screen.pane_rows(Pane::Family(0), (None, None)).checked(), Some(0));

    h.choose(Value::Theme(9728));
    assert_eq!(h.screen.browse.keywords, [9728, 10051]);
    assert_eq!(names(&h), [(9728, msg::requests_theme_caper()), (10051, msg::requests_mood_heist())]);
    h.choose(Value::Theme(9728));
    assert_eq!(names(&h), [(10051, msg::requests_mood_heist())], "a theme picked again is taken off");

    h.press_key(Key::Back);
    assert_eq!(sheet_pane(&h), Pane::Themes);
    let out = h.choose(Value::ClearThemes);
    reads(&h, &out, Browse::default());
    assert!(h.screen.selected_themes.is_empty());
    assert_eq!(refine_text(&h), msg::requests_refine());
}

#[test]
fn a_single_choice_sets_the_filter_reads_the_films_and_returns_to_the_main_list() {
    let cases = [
        (Pane::Genre, Value::Genre(Some(35)), Browse { genre: Some(35), ..Browse::default() }),
        (Pane::Years, Value::Years((Some(1920), Some(1929))), Browse { from: Some(1920), to: Some(1929), ..Browse::default() }),
        (Pane::Rating, Value::Rating(Some(70)), Browse { min_score: Some(70), ..Browse::default() }),
        (Pane::Language, Value::Language(Some("fr")), Browse { language: Some("fr"), ..Browse::default() }),
        (Pane::Length, Value::Length(Some(91), Some(120)), Browse { runtime_min: Some(91), runtime_max: Some(120), ..Browse::default() }),
    ];
    for (pane, value, filter) in cases {
        let mut h = sheet();
        h.screen.receive(comedy());
        h.choose(Value::Open(pane));
        assert_eq!(sheet_pane(&h), pane);
        let out = h.choose(value);
        reads(&h, &out, filter);
        assert_eq!(sheet_pane(&h), Pane::Main, "{pane:?}");
        assert_eq!(refine_text(&h), msg::requests_refine_count("1"), "{pane:?}");
    }
}

#[test]
fn a_custom_year_range_applies_only_when_asked() {
    let mut h = sheet();
    h.choose(Value::Open(Pane::Years));
    h.choose(Value::Open(Pane::Range));
    h.choose(Value::Open(Pane::Decades(Bound::Start)));
    h.choose(Value::Open(Pane::Year(Bound::Start, 2000)));
    let gen = h.screen.browse_gen;
    let out = h.choose(Value::Year(Bound::Start, Some(2000)));
    // The pick lands in the draft; the filter and the films behind the sheet wait for Apply.
    assert_eq!(sheet_pane(&h), Pane::Range);
    assert_eq!(h.screen.layer.as_ref().unwrap().draft, (Some(2000), None));
    assert!(browses(&out).is_empty() && h.screen.browse_gen == gen && h.screen.browse.from.is_none());

    h.choose(Value::Open(Pane::Decades(Bound::End)));
    h.choose(Value::Open(Pane::Year(Bound::End, 2010)));
    h.choose(Value::Year(Bound::End, Some(2014)));
    assert_eq!(h.screen.layer.as_ref().unwrap().draft, (Some(2000), Some(2014)));
    let out = h.choose(Value::ApplyRange);
    reads(&h, &out, Browse { from: Some(2000), to: Some(2014), ..Browse::default() });
    assert_eq!(sheet_pane(&h), Pane::Main);
}

#[test]
fn the_real_films_switch_flips_in_place_and_is_no_kind_of_filter() {
    let mut h = sheet();
    h.choose(Value::Open(Pane::Rating));
    let out = h.choose(Value::RealFilms);
    assert_eq!(sheet_pane(&h), Pane::Rating, "the sheet stays on its page");
    reads(&h, &out, Browse { all_films: true, ..Browse::default() });
    assert!(h.screen.is_filtered() && h.screen.filter_count() == 0);
    assert_eq!(refine_text(&h), msg::requests_refine());
    let out = h.choose(Value::RealFilms);
    reads(&h, &out, Browse::default());
    assert!(!h.screen.is_filtered());
}

#[test]
fn clear_all_drops_every_filter_and_does_nothing_when_none_is_set() {
    let mut h = sheet();
    h.choose(Value::Open(Pane::Language));
    h.choose(Value::Language(Some("fr")));
    h.choose(Value::Open(Pane::Rating));
    h.choose(Value::RealFilms);
    h.press_key(Key::Back);
    h.choose(Value::Open(Pane::Themes));
    h.choose(Value::Open(Pane::Family(0)));
    h.choose(Value::Theme(10051));
    h.press_key(Key::Back);
    h.press_key(Key::Back);
    assert_eq!((sheet_pane(&h), h.screen.filter_count()), (Pane::Main, 2));

    let old = h.screen.browse_gen;
    let out = h.choose(Value::ClearAll);
    reads(&h, &out, Browse::default());
    assert!(h.screen.selected_themes.is_empty() && !h.screen.is_filtered());
    assert_eq!(refine_text(&h), msg::requests_refine());
    assert!(!h.screen.receive(browse_reply(old, Sort::Popular, 1, 1, 1, &[2])), "the answer for the old filter is dropped");
    assert!(h.choose(Value::ClearAll).is_empty());
}

#[test]
fn every_filter_set_goes_into_each_read() {
    let mut h = sheet();
    h.screen.receive(comedy());
    for (pane, value) in [
        (Pane::Genre, Value::Genre(Some(35))),
        (Pane::Years, Value::Years((Some(1920), Some(1929)))),
        (Pane::Language, Value::Language(Some("fr"))),
        (Pane::Length, Value::Length(Some(1), Some(90))),
    ] {
        h.choose(Value::Open(pane));
        h.choose(value);
    }
    h.choose(Value::Open(Pane::Themes));
    h.choose(Value::Open(Pane::Family(1)));
    h.choose(Value::Theme(10123));
    let out = h.choose(Value::Theme(8201));
    let filter = Browse {
        genre: Some(35),
        keywords: vec![8201, 10123],
        from: Some(1920),
        to: Some(1929),
        language: Some("fr"),
        runtime_min: Some(1),
        runtime_max: Some(90),
        ..Browse::default()
    };
    reads(&h, &out, filter);
    assert_eq!(refine_text(&h), msg::requests_refine_count("5"));
}

#[test]
fn the_watched_row_switches_hiding_on_the_profile_and_the_sheet_stays() {
    let mut h = sheet();
    assert!(h.screen.taste.hiding());
    let out = h.choose(Value::HideWatched);
    assert_eq!(feedback(&out), [FeedbackChange::ShowWatched(true)]);
    assert!(!h.screen.taste.hiding() && sheet_pane(&h) == Pane::Main);
    let out = h.choose(Value::HideWatched);
    assert_eq!(feedback(&out), [FeedbackChange::ShowWatched(false)]);
    assert!(h.screen.taste.hiding());
}

#[test]
fn show_results_opens_the_films_or_seats_their_first_poster() {
    let mut h = sheet();
    let out = h.choose(Value::Show);
    reads(&h, &out, Browse::default());
    assert!(h.screen.layer.is_none() && h.screen.films.open && h.screen.films.opener == REFINE);

    // With the films already open behind a filter, focus goes to the first poster.
    let mut h = sheet();
    h.choose(Value::Open(Pane::Language));
    let out = h.choose(Value::Language(Some("fr")));
    h.serve(out, 1);
    let out = h.choose(Value::Show);
    assert!(h.screen.layer.is_none() && seats(&out, h.film(0)));
}

#[test]
fn a_theme_is_searched_by_typing_then_ok_and_only_the_latest_answer_counts() {
    let mut h = sheet();
    h.choose(Value::Open(Pane::Themes));
    h.choose(Value::Open(Pane::Find));
    assert!(h.screen.editing && h.screen.keyboard_up());
    h.step_fx(typed("sea"));
    assert_eq!((h.screen.theme_input.text(), h.screen.query.text()), ("sea", ""), "the words go to the sheet, not the page's search");
    let (_, out) = h.press_key(Key::Ok);
    let gen = h.screen.keyword_gen;
    assert!(matches!(
        app(&out).as_slice(),
        [AppFx::Requests(RequestsCmd::Keywords { query, page: 1, gen: asked, .. })] if query == "sea" && *asked == gen
    ));
    assert!(!h.screen.editing);

    let found = |gen, page| RequestsReply::Keywords {
        gen,
        page,
        result: Ok(Page { items: vec![Keyword { id: 18, name: "Sea".into() }], page, pages: 2 }),
    };
    assert!(!h.screen.receive(found(gen - 1, 1)) && !h.screen.receive(found(gen, 2)));
    assert!(h.screen.receive(found(gen, 1)));
    assert!(h.screen.probe_line().ends_with("keyword_results=1"));

    let out = h.choose(Value::Theme(18));
    reads(&h, &out, Browse { keywords: vec![18], ..Browse::default() });
    assert_eq!(names(&h), [(18, "Sea")]);
    // Back to the list of themes drops the search.
    h.press_key(Key::Back);
    assert!(h.screen.keyword_search.is_none() && h.screen.theme_input.text().is_empty());
}

#[test]
fn genres_that_could_not_be_read_are_asked_for_again_from_the_genre_page() {
    let mut h = sheet();
    h.screen.receive(RequestsReply::Genres(Err(SeerrError::Unreachable)));
    h.choose(Value::Open(Pane::Genre));
    let out = h.choose(Value::RetryGenres);
    assert!(matches!(app(&out).as_slice(), [AppFx::Requests(RequestsCmd::Genres { .. })]));
    h.screen.receive(comedy());
    let out = h.choose(Value::Genre(Some(35)));
    reads(&h, &out, Browse { genre: Some(35), ..Browse::default() });
}

#[test]
fn the_sort_menu_reorders_the_films_and_starts_the_list_again() {
    let mut h = Harness::films_read(1);
    let (out, _) = h.step_fx(ScreenEvent::Activate(SORT));
    assert_eq!(h.screen.layer.as_ref().map(|l| l.kind), Some(LayerKind::Sort));
    assert!(seats(&out, layer::elem(0)), "focus is on the order in use");

    let out = h.choose(Value::Sort(Sort::TopRated));
    assert_eq!(browses(&out), [(h.screen.browse.clone(), Sort::TopRated, 1, h.screen.browse_gen)]);
    assert!(h.screen.layer.is_none() && seats(&out, SORT));
    assert_eq!(h.screen.sort_label.to_str().unwrap(), msg::requests_sort_rated());
    assert!(h.screen.films.row.held.is_empty());

    h.step_fx(ScreenEvent::Activate(SORT));
    assert!(browses(&h.choose(Value::Sort(Sort::TopRated))).is_empty(), "the order in use is no change");
}

#[test]
fn back_closes_the_innermost_thing_first() {
    let mut h = Harness::films_read(2);
    // A hold menu closes onto its poster.
    let poster = h.film(2);
    h.hold_on(poster);
    let (taken, out) = h.press_key(Key::Back);
    assert_eq!(taken, Handled::Yes);
    assert!(h.screen.layer.is_none() && seats(&out, poster));

    // A sheet steps back through the pages it was drilled into, then closes onto its pill.
    h.step_fx(ScreenEvent::Activate(REFINE));
    h.choose(Value::Open(Pane::Themes));
    h.choose(Value::Open(Pane::Family(0)));
    for want in [Pane::Themes, Pane::Main] {
        h.press_key(Key::Back);
        assert_eq!(sheet_pane(&h), want);
    }
    let (_, out) = h.press_key(Key::Back);
    assert!(h.screen.layer.is_none() && seats(&out, REFINE));

    // A later page of films returns to the first, which leaves for the landing and drops the filter.
    with_fx(&mut h, |s, fx| s.turn(2, (0, 0), fx));
    let (_, out) = h.press_key(Key::Back);
    assert_eq!(h.screen.films.page, 1);
    assert!(seats(&out, h.film(0)));
    with_fx(&mut h, |s, fx| s.set_sort(Sort::TopRated, fx));
    let (taken, out) = h.press_key(Key::Back);
    assert_eq!(taken, Handled::Yes);
    assert_eq!(h.screen.mode(), Mode::Landing);
    assert!(h.screen.browse.is_empty() && h.screen.selected_themes.is_empty() && h.screen.films.sort == Sort::Popular);
    assert!(seats(&out, MOODS));
}

#[test]
fn the_probe_line_and_the_canon_follow_the_films_the_layers_and_the_page_turns() {
    let line = Harness::new(vec![1]).screen.probe_line();
    assert!(line.starts_with("requests entry="), "{line}");
    assert!(line.contains("films=false page=1 total=- layer=None keyword_results=0"), "{line}");

    let mut h = Harness::films_read(1);
    let line = h.screen.probe_line();
    assert!(line.contains("films=true page=1 total=20 layer=None"), "{line}");
    let mut canon = LogicalState::hash(&h.screen);
    let mut moved = |h: &Harness, probe: &str| {
        let line = h.screen.probe_line();
        assert!(line.contains(probe), "{line}");
        let now = LogicalState::hash(&h.screen);
        assert_ne!(now, canon, "{probe}");
        canon = now;
    };
    h.step_fx(ScreenEvent::Activate(REFINE));
    moved(&h, "layer=Sheet:main");
    h.choose(Value::Open(Pane::Themes));
    moved(&h, "layer=Sheet:themes");
    h.press_key(Key::Back);
    h.press_key(Key::Back);
    moved(&h, "layer=None");
    h.step_fx(ScreenEvent::Activate(SORT));
    moved(&h, "layer=Sort");
    h.press_key(Key::Back);
    let poster = h.film(0);
    h.hold_on(poster);
    moved(&h, "layer=Hold");
    h.press_key(Key::Back);
    with_fx(&mut h, |s, fx| s.turn(2, (0, 0), fx));
    moved(&h, "page=2");
}
