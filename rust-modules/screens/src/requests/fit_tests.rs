//! **Every label of the Requests page fits where it stands, in every shipped language**: the menus,
//! the controls in the head and the Films status line. Widths are the
//! television's own, [`plx_base::fontcov::advances::ShippedMeasure`].
use super::cards_harness::Harness;
use super::*;
use plx_base::fontcov::advances::ShippedMeasure;
use plx_platform::i18n::{language_on_this_thread_for_test, msg, SHIPPED};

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
    use plx_ui::page_header::{OVERHANG, TEXT_X0, TEXT_X1};
    for language in SHIPPED {
        let _guard = language_on_this_thread_for_test(language);
        let tag = language.tag();
        // The worst read-out: a six-digit count with the plus a capped list carries.
        let readout = msg::requests_films_count("123456+");
        for open in [false, true] {
            for undo in [msg::requests_undo_watched(), msg::requests_undo_hidden()] {
                for sort in Sort::ALL {
                    let spec = header::Spec { open, query: "a long title of a film", caret: 4, readout: Some(&readout), clear: Some(msg::find_filtered_clear()), undo: Some(undo), sort: Some(layer::sort_label(sort)) };
                    let head = header::Head::new(&ShippedMeasure, &spec);
                    let elems: &[u32] = if open { &[FIELD, CLEAR, UNDO, SORT] } else { &[CLEAR, UNDO, SORT] };
                    let plates: Vec<Rect> = elems.iter().map(|e| head.plate(*e).unwrap()).collect();
                    let apart = plates.windows(2).all(|w| w[0].x + w[0].w <= w[1].x);
                    let open_fit = !open || plates[0].w >= 240.0;
                    let inside = open_fit && plates[0].x + OVERHANG >= TEXT_X0 - 0.5 && plates.last().map(|r| r.x + r.w - OVERHANG).unwrap() <= TEXT_X1 + 0.5;
                    assert!(apart && inside, "{tag}: the head controls overlap or leave the margins (open {open}: {plates:?})");
                }
            }
        }
    }
}

#[test]
fn the_sort_menu_covers_its_control_as_the_librarys_menu_does() {
    use plx_ui::consts::SAFE;
    let mut h = Harness::films_read(1);
    h.step_fx(ScreenEvent::Activate(SORT));
    let measure = h.cx().measure;
    let pill = plx_ui::widgets::focus_pill(h.screen.head_rect(measure, SORT, 0.0).unwrap());
    let panel = h.screen.layer.as_ref().unwrap().panel(measure);
    assert_eq!(panel.y, pill.y, "top edges flush");
    assert!(panel.x <= pill.x && panel.x + panel.w >= pill.x + pill.w, "the panel covers its control");
    assert!((panel.x + panel.w - (pill.x + pill.w)).abs() < 0.5, "hung from the control's outer (right) edge");
    assert!(panel.x >= SAFE.x && panel.y + panel.h <= SAFE.y + SAFE.h, "inside the safe frame");
}
