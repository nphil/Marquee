//! The Download button's state, fill and details sheet, from what the sources report.
use super::*;
use plx_plex::plex::progress::Detail;
use plx_platform::i18n::{language_on_this_thread_for_test, Preference};

pub(crate) fn snap(stage: Stage, percent: Option<u8>, bytes: Option<(u64, u64)>) -> Snapshot {
    Snapshot {
        loading: false, stage: Some(stage), percent, eta_s: None, client: None, library: None, seasons: Vec::new(),
        from: None, age_s: None, stale: false, not_sent: false, trouble: None,
        detail: Detail { bytes, ..Detail::default() },
    }
}

#[test]
fn every_stage_maps_to_what_the_button_does() {
    use Flight::{Active, Asked, None as Idle, Problem, Waiting};
    let table = [
        (Stage::Requested, Asked), (Stage::Approved, Waiting), (Stage::Queued, Active), (Stage::Downloading, Active),
        (Stage::Paused, Active), (Stage::Finishing, Active), (Stage::Importing, Active), (Stage::Imported, Active),
        (Stage::Attention, Problem), (Stage::Failed, Problem),
        (Stage::Partial, Idle), (Stage::Declined, Idle), (Stage::Available, Idle),
    ];
    for (stage, flight) in table {
        assert_eq!(super::flight(Some(stage)), flight, "{stage:?}");
    }
    assert_eq!(super::flight(None), Idle);
}

#[test]
fn the_fill_follows_bytes_and_never_goes_back() {
    let mut fill = Fill::default();
    fill.aim(&snap(Stage::Downloading, None, Some((400, 1000))));
    for _ in 0..600 { fill.step(1.0 / 60.0); }
    assert!((fill.shown() - 0.4).abs() < 0.001);
    // A source that lags behind another reports fewer bytes: the bar stays where it was.
    fill.aim(&snap(Stage::Downloading, Some(30), Some((300, 1000))));
    assert!(!fill.step(1.0 / 60.0));
    assert!((fill.shown() - 0.4).abs() < 0.001);
    // Every step of a rising aim only ever moves forward.
    fill.aim(&snap(Stage::Downloading, None, Some((900, 1000))));
    let mut last = fill.shown();
    while fill.step(1.0 / 60.0) {
        assert!(fill.shown() >= last);
        last = fill.shown();
    }
    assert!((fill.shown() - 0.9).abs() < 0.001);
    // Once the bytes are in, the bar is full while the rest of the work goes on.
    fill.aim(&snap(Stage::Importing, None, None));
    while fill.step(1.0 / 60.0) {}
    assert_eq!(fill.shown(), 1.0);
}

#[test]
fn the_fill_asks_for_frames_only_while_it_moves() {
    let mut fill = Fill::default();
    assert!(!fill.step(1.0 / 60.0), "an empty bar at rest asks for nothing");
    fill.aim(&snap(Stage::Downloading, Some(50), None));
    assert!(fill.step(1.0 / 60.0));
    for _ in 0..600 { fill.step(1.0 / 60.0); }
    assert!(!fill.step(1.0 / 60.0), "a landed bar asks for nothing");
    fill.clear();
    assert_eq!(fill.shown(), 0.0);
}

#[test]
fn a_percentage_without_bytes_still_fills_and_a_queued_download_does_not() {
    let mut fill = Fill::default();
    fill.aim(&snap(Stage::Queued, Some(0), None));
    assert!(!fill.step(1.0 / 60.0));
    fill.aim(&snap(Stage::Downloading, Some(25), None));
    for _ in 0..600 { fill.step(1.0 / 60.0); }
    assert!((fill.shown() - 0.25).abs() < 0.001);
}

#[test]
fn the_sheet_says_awaiting_approval_when_seerr_has_not_approved() {
    let _en = language_on_this_thread_for_test(Preference::En);
    let rows = lines(&snap(Stage::Requested, None, None), Kind::Movie);
    assert_eq!(rows.first(), Some(&Line::Head(msg::requests_dl_awaiting().into())));
    assert!(rows.iter().any(|l| matches!(l, Line::Step { mark: Mark::Now, .. })));
}

#[test]
fn the_sheet_gives_nzbgets_figures_the_apps_words_and_a_row_per_season() {
    let _en = language_on_this_thread_for_test(Preference::En);
    let mut snapshot = snap(Stage::Downloading, Some(40), Some((400_000_000, 1_000_000_000)));
    snapshot.detail.speed = Some(20_000_000);
    snapshot.detail.post = Some(Post { stage: PostStage::Unpacking, percent: Some(42) });
    snapshot.detail.notes = vec!["No files found are eligible for import".into()];
    snapshot.detail.indexer = Some("NZBgeek".into());
    snapshot.detail.asked_on = Some("2026-11-30T10:00:00.000Z".into());
    snapshot.seasons = vec![plx_plex::plex::progress::SeasonRow { number: 2, stage: Stage::Downloading, percent: Some(40), eta_s: Some(90), have: None }];
    let rows = lines(&snapshot, Kind::Tv);
    let value = |label: &str| rows.iter().find_map(|l| match l { Line::Row(name, value) if *name == label => Some(value.clone()), _ => None });
    assert!(value(msg::requests_dl_speed()).is_some_and(|v| v.contains("MB")));
    assert!(value(msg::requests_dl_processing()).is_some_and(|v| v.contains("42")));
    assert_eq!(value(msg::requests_dl_indexer()).as_deref(), Some("NZBgeek"));
    assert!(rows.contains(&Line::Warn("No files found are eligible for import".into())), "the app's own words, unchanged");
    assert!(rows.iter().any(|l| matches!(l, Line::Season(name, _) if name.contains('2'))));
    let when = rows.iter().find_map(|l| match l { Line::Step { when: Some(w), .. } => Some(w.clone()), _ => None });
    assert!(when.is_some(), "Seerr's request date is on the timeline");
    // Nothing reported, nothing said: a snapshot without a speed has no speed row.
    let quiet = lines(&snap(Stage::Queued, None, None), Kind::Movie);
    assert!(!quiet.iter().any(|l| matches!(l, Line::Row(name, _) if *name == msg::requests_dl_speed())));
}

#[test]
fn a_problem_marks_its_timeline_step_bad() {
    let rows = lines(&snap(Stage::Failed, None, None), Kind::Movie);
    assert!(rows.iter().any(|l| matches!(l, Line::Step { mark: Mark::Bad, .. })));
    assert!(!rows.iter().any(|l| matches!(l, Line::Step { mark: Mark::Now, .. })));
}

#[test]
fn the_sheet_opens_steps_through_its_rows_and_ignores_the_opening_press() {
    let rows = lines(&snap(Stage::Downloading, Some(40), Some((1_000, 4_000))), Kind::Movie);
    let mut sheet = Sheet::default();
    assert!(!sheet.is_open() && !sheet.step(0.016));
    sheet.open(1_000, Rect::new(100.0, 300.0, 300.0, 56.0), &rows);
    assert!(sheet.is_open());
    assert!(!sheet.press_closes(1_100), "the press that opened it is still arriving");
    assert!(sheet.press_closes(1_400));
    sheet.scroll(false);
    assert_eq!(sheet.state().1, 0, "nothing above the first row");
    sheet.scroll(true);
    assert_eq!(sheet.state().1, 1);
    sheet.set_lines(&rows);
    assert_eq!(sheet.state().1, 1, "new figures keep focus where it is");
    sheet.close();
    assert!(!sheet.is_open() && !sheet.step(0.016), "a closed sheet asks for no frames");
}

/// Over a title page's hero the sheet covers the text column whole, so no synopsis line runs out
/// from under its edge, and keeps clear of the people column and the control that opened it.
#[test]
fn the_sheet_covers_the_hero_text_column_and_clears_the_people_and_its_opener() {
    use plx_ui::detail_layout::{hero_chain, people_top, HERO_TEXT_W, PEOPLE_MAX_LINES, TITLE_BOTTOM};
    let chain = hero_chain(102.0, true, &plx_ui::fixture::FixtureMeasure);
    let opener = Rect::new(MARGIN_X, chain.btn_y, 300.0, 56.0);
    let rows = lines(&snap(Stage::Downloading, Some(40), Some((1_000, 4_000))), Kind::Movie);
    let mut sheet = Sheet::default();
    sheet.open(1_000, opener, &rows);
    let f = sheet.frame();
    let top = TITLE_BOTTOM - plx_ui::theme::logo::HERO_BAND_H;
    let column = Rect::new(MARGIN_X, top, HERO_TEXT_W, chain.facts_y - top);
    assert!(f.x <= column.x && f.x + f.w >= column.x + column.w, "the panel spans the text column: {f:?}");
    assert!(f.y <= column.y && f.y + f.h >= column.y + column.h, "the panel covers the title to the facts: {f:?}");
    assert!(f.y + f.h <= opener.y, "the opener stays in view");
    assert!(f.y >= SAFE.y, "inside the safe frame");
    let people_x = SCR_W - MARGIN_X - PEOPLE_W;
    let people_y = people_top(chain.btn_y, PEOPLE_MAX_LINES, size::CAPTION as f32);
    assert!(f.x + f.w < people_x || f.y + f.h < people_y, "the people column stays clear");
}
