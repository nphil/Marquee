//! **Every label of the Requests page fits where it stands, in every shipped language**: the sheet's
//! pages, the menus, the controls in the head and the Films status line. Widths are the
//! television's own, [`plx_base::fontcov::advances::ShippedMeasure`].
use super::cards_harness::{with_fx, Harness};
use super::refine::{Bound, Pane};
use super::*;
use plx_base::fontcov::advances::ShippedMeasure;
use plx_platform::i18n::{language_on_this_thread_for_test, msg, SHIPPED};
use plx_plex::plex::mdblist::Floors;
use plx_plex::plex::seerr::Genre;
use plx_ui::theme::{size, space};

fn every_page() -> Vec<Pane> {
    let mut panes = vec![
        Pane::Main,
        Pane::Moods,
        Pane::Genre,
        Pane::Years,
        Pane::Range,
        Pane::Decades(Bound::Start),
        Pane::Year(Bound::Start, 2000),
        Pane::Themes,
        Pane::Find,
        Pane::Rating,
        Pane::Language,
        Pane::Length,
    ];
    panes.extend((0..refine::FAMILIES.len()).map(Pane::Family));
    panes.extend(refine::Source::ALL.map(Pane::Floor));
    panes
}

/// The page with every kind of filter set, so the main list shows the longest read-outs it can.
fn filtered() -> Harness {
    let mut h = Harness::new(Vec::new());
    h.screen.receive(RequestsReply::Genres(Ok(vec![Genre { id: 35, name: "Comedy".into() }])));
    let themes: Vec<Keyword> = moods::MOODS.iter().take(3).map(|m| Keyword { id: m.theme, name: (m.theme_name)().to_owned() }).collect();
    h.screen.browse = Browse {
        genre: Some(35),
        keywords: themes.iter().map(|k| k.id).collect(),
        from: Some(1920),
        to: Some(1929),
        language: Some("fr"),
        runtime_min: Some(91),
        runtime_max: Some(120),
        min_score: Some(70),
        few_votes: true,
        floors: Floors { imdb: Some(75), tomatoes: Some(80), metacritic: Some(60) },
    };
    h.screen.selected_themes = themes;
    // MDBList on: the score rows of the main list, the score pages and the rating orders
    h.screen.mdblist = plx_plex::plex::mdblist::Setup { ready: true, ..Default::default() };
    h.screen.relabel();
    h
}

#[test]
fn every_sheet_page_fits_its_column_in_every_language() {
    let mut out = Vec::new();
    for language in SHIPPED {
        let _guard = language_on_this_thread_for_test(language);
        let mut h = filtered();
        h.step_fx(ScreenEvent::Activate(REFINE));
        for pane in every_page() {
            with_fx(&mut h, |s, fx| s.show_pane(pane, None, fx));
            let table = &h.screen.layer.as_ref().unwrap().table;
            out.extend(table.app_fit_failures(layout::SHEET_W, &format!("{} {pane:?}", language.tag())));
        }
    }
    plx_ui::table::assert_no_fit_failures(&out);
}

#[test]
fn the_sort_and_hold_menus_fit_their_panels_in_every_language() {
    let mut out = Vec::new();
    for language in SHIPPED {
        let _guard = language_on_this_thread_for_test(language);
        let tag = language.tag();
        let mut h = Harness::films_read(1);
        h.step_fx(ScreenEvent::Activate(SORT));
        let table = &h.screen.layer.as_ref().unwrap().table;
        out.extend(table.app_fit_failures(plx_ui::table::MENU_MAX_W, &format!("{tag} sort")));
        out.extend(table.app_fit_failures_hugged(&format!("{tag} sort")));

        h.press_key(Key::Back);
        let poster = h.film(0);
        h.hold_on(poster);
        let table = &h.screen.layer.as_ref().unwrap().table;
        out.extend(table.app_fit_failures(plx_ui::table::MENU_MAX_W, &format!("{tag} hold")));
        out.extend(table.app_fit_failures_hugged(&format!("{tag} hold")));
    }
    plx_ui::table::assert_no_fit_failures(&out);
}

#[test]
fn the_head_controls_fit_between_the_margins_in_every_language() {
    let c = |text: &str| CString::new(text).unwrap();
    let right = SCR_W - layout::FIELD.x + 0.5;
    for language in SHIPPED {
        let _guard = language_on_this_thread_for_test(language);
        let tag = language.tag();
        let refine = c(&msg::requests_refine_count("6"));
        let moods = msg::requests_moods_c();
        for (open, undo) in [false, true].into_iter().flat_map(|open| [(open, msg::requests_undo_watched()), (open, msg::requests_undo_hidden())]) {
            for sort in Sort::ALL {
                let (undo, sort) = (c(undo), c(refine::sort_label(sort)));
                let head = layout::head(&ShippedMeasure, open, Some(refine.as_c_str()), Some(moods), Some(undo.as_c_str()), Some(sort.as_c_str()));
                let (refine, moods, undo, sort) = (head.refine.unwrap(), head.moods.unwrap(), head.undo.unwrap(), head.sort.unwrap());
                let field = if open { head.field } else { layout::ICON };
                let after_field = refine.x >= field.x + field.w && (!open || field.w >= layout::FIELD_MIN_W);
                // An open field hides the filter words, so only the pills have to stand apart.
                let before_undo = if open { moods.x + moods.w <= undo.x } else { moods.x + moods.w <= head.words.x && head.words.x + head.words.w <= undo.x };
                let apart = refine.x + refine.w <= moods.x && before_undo && undo.x + undo.w <= sort.x;
                assert!(after_field && apart && sort.x + sort.w <= right, "{tag}: the head controls overlap or leave the margins (open {open}: refine {refine:?}, moods {moods:?}, words {:?}, undo {undo:?}, sort {sort:?})", head.words);
            }
        }
    }
}

#[test]
fn the_films_status_line_fits_beside_the_count_in_every_language() {
    // The worst read-out: a six-digit count of films on the last of 8819 pages, as `sync_status` words it.
    let room = SCR_W - 2.0 * layout::FIELD.x;
    for language in SHIPPED {
        let _guard = language_on_this_thread_for_test(language);
        let count = msg::requests_films_count("123456");
        for place in [msg::requests_matches_page("8819", "8819"), msg::requests_matches_page_limit("8819", "8819")] {
            let status = format!("\u{2039}  {place}  \u{203A}");
            let used = ShippedMeasure.width_str(&status, size::BODY, false) + space::LG + ShippedMeasure.width_str(&count, size::BODY, true);
            assert!(used <= room, "{}: the status line and the count need {used}px of {room}px", language.tag());
        }
    }
}
