//! A title the library does not hold, on the library's own page: routing, the Download pill and its sheets.
use super::tests::{apply_metadata_effects, clear, step, step_at, test_store, TestHost};
use super::*;
use crate::registry::{RequestsCmd, RequestsReply, TitlePage};
use plx_machine::machine::{InputEvent, Stamped, Tick};
use plx_plex::plex::progress::{self, Snapshot};
use plx_plex::plex::seerr::{self, Have, Kind, MediaState, Rules};

const WHOLE: Rules = Rules { partial: false, specials: false };
const PARTIAL: Rules = Rules { partial: true, specials: false };
const TMDB: u32 = 603;

fn season(number: u32, have: Have) -> seerr::Season {
    seerr::Season { number, episodes: 8, have, requested: false }
}

fn page(kind: Kind, have: Have, seasons: Vec<seerr::Season>, rules: Rules, plex: Option<(ServerId, String)>) -> TitlePage {
    let title = seerr::Title {
        kind,
        tmdb: TMDB,
        name: format!("Movie {TMDB}"),
        year: "2000".into(),
        poster: String::new(),
        backdrop: String::new(),
        overview: String::new(),
        state: MediaState { have, downloading: false },
        rating_tenths: 0,
        votes: 0,
        tv_movie: false,
    };
    let info = seerr::Info {
        people: vec![seerr::Person { id: 7, name: "Ada".into(), role: seerr::Role::Director, photo: String::new() }],
        ..Default::default()
    };
    TitlePage {
        detail: seerr::Detail {
            title, minutes: 100, genres: vec!["Drama".into()],
            keywords: vec![seerr::Keyword { id: 100, name: "Heist".into() }],
            seasons, requested: false, plex: None, info,
        },
        plex, rules, art: None,
    }
}

fn movie(have: Have) -> TitlePage { page(Kind::Movie, have, Vec::new(), WHOLE, None) }

fn show(seasons: Vec<seerr::Season>, rules: Rules) -> TitlePage { page(Kind::Tv, Have::Nothing, seasons, rules, None) }

fn three() -> Vec<seerr::Season> { (1..=3).map(|n| season(n, Have::Nothing)).collect() }

fn tick(screen: &mut DetailScreen, ms: u32) -> Vec<Stamped<TestHost>> {
    let (_, fx) = step_at(screen, &ScreenEvent::Tick(Tick { ms, dt_us: 16_667 }), None, ms);
    apply_metadata_effects(&fx);
    fx
}

/// The page mounted, entered and answered with `page`; the effects of the tick that took the answer.
fn opened(page: TitlePage) -> (DetailScreen, Vec<Stamped<TestHost>>) {
    clear();
    let kind = page.detail.title.kind;
    let mut screen = DetailScreen::foreign(EntryId(7), kind, TMDB);
    step(&mut screen, &ScreenEvent::Mount, None);
    let (_, fx) = step(&mut screen, &ScreenEvent::Enter(plx_ui::screen::Enter::Fresh {
        focus: plx_ui::screen::FocusTarget::ContainerGroup(plx_machine::machine::GroupId(0)),
    }), None);
    assert!(requests(&fx).iter().any(|c| matches!(c, RequestsCmd::Detail { tmdb: TMDB, .. })), "the page reads the title");
    screen.reply_tx.send(RequestsReply::Detail { kind, tmdb: TMDB, result: Ok(page) }).unwrap();
    let fx = tick(&mut screen, 16);
    step(&mut screen, &ScreenEvent::StoreChanged(StoreId::Metadata.ord(), 1), None);
    (screen, fx)
}

fn requests(fx: &[Stamped<TestHost>]) -> Vec<&RequestsCmd> {
    fx.iter().filter_map(|e| match &e.fx { Fx::App(AppFx::Requests(c)) => Some(c), _ => None }).collect()
}

fn content(fx: &[Stamped<TestHost>]) -> Vec<&ContentReq> {
    fx.iter().filter_map(|e| match &e.fx { Fx::App(AppFx::Content(c)) => Some(c), _ => None }).collect()
}

fn press(screen: &mut DetailScreen, elem: u32, ms: u32) -> Vec<Stamped<TestHost>> {
    step_at(screen, &ScreenEvent::Activate(elem), Some(elem), ms).1
}

fn key(screen: &mut DetailScreen, key: Key, ms: u32) -> Vec<Stamped<TestHost>> {
    let event = ScreenEvent::Input(InputEvent {
        at: Default::default(),
        source: plx_machine::machine::Source::Script,
        kind: InputKind::Key { key, sym: 0, wcode: 0, edge: Edge::Down, at_edge: false },
    });
    step_at(screen, &event, None, ms).1
}

fn foreign(screen: &DetailScreen) -> &foreign::Foreign { screen.foreign.as_ref().unwrap() }

fn snapshot(stage: progress::Stage) -> Snapshot {
    Snapshot {
        loading: false, stage: Some(stage), percent: Some(40), eta_s: None, client: None, library: None, seasons: Vec::new(),
        from: None, age_s: None, stale: false, not_sent: false, trouble: None,
        detail: progress::Detail { bytes: Some((400, 1000)), ..Default::default() },
    }
}

#[test]
fn a_title_the_library_holds_is_replaced_by_the_librarys_page_once() {
    let _guard = plx_base::testlock::serial();
    let owned = (ServerId::from_raw(3), "77".to_string());
    let (mut screen, fx) = opened(page(Kind::Movie, Have::All, Vec::new(), WHOLE, Some(owned.clone())));
    assert!(matches!(content(&fx).as_slice(),
        [ContentReq::Replace(ContentArg::Detail { sid, rk })] if (*sid, rk) == (owned.0, &owned.1)));
    assert!(content(&tick(&mut screen, 32)).is_empty(), "the swap is asked once");

    let (mut screen, fx) = opened(movie(Have::Nothing));
    assert!(content(&fx).is_empty(), "a title the library lacks stays on this page");
    assert!(content(&tick(&mut screen, 32)).is_empty());
    clear();
}

/// The import table is process-wide: a title put in it is taken out again, however the test ends.
struct Imported(ServerId, &'static str);

impl Drop for Imported {
    fn drop(&mut self) {
        plx_plex::plex::owned::forget(self.0, self.1);
    }
}

#[test]
fn a_title_that_finishes_importing_while_its_page_is_open_flips_to_the_librarys_page_once() {
    let _guard = plx_base::testlock::serial();
    let (mut screen, _) = opened(movie(Have::Processing));
    assert!(content(&tick(&mut screen, 32)).is_empty(), "nothing is imported yet: the page stays");

    let sid = ServerId::from_raw(3);
    let _imported = Imported(sid, "88");
    assert!(plx_plex::plex::owned::note(Kind::Movie, TMDB, sid, "88", true));
    let fx = tick(&mut screen, 48);
    assert!(matches!(content(&fx).as_slice(), [ContentReq::Replace(ContentArg::Detail { sid: s, rk })] if *s == sid && rk == "88"),
        "the Download pill gives way to the library's page, where Play is");
    assert!(content(&tick(&mut screen, 64)).is_empty(), "the swap is asked once");
    clear();
}

#[test]
fn a_covered_page_is_not_swapped_until_it_is_on_screen_again() {
    let _guard = plx_base::testlock::serial();
    let (mut screen, _) = opened(movie(Have::Processing));
    screen.foreign.as_mut().unwrap().hide();
    let sid = ServerId::from_raw(3);
    let _imported = Imported(sid, "89");
    plx_plex::plex::owned::note(Kind::Movie, TMDB, sid, "89", true);
    assert!(content(&tick(&mut screen, 32)).is_empty(), "the page above is not disturbed");
    screen.foreign.as_mut().unwrap().show(40);
    assert!(matches!(content(&tick(&mut screen, 48)).as_slice(), [ContentReq::Replace(ContentArg::Detail { rk, .. })] if rk == "89"));
    clear();
}

#[test]
fn a_title_the_library_lacks_reads_as_a_library_page_without_library_rows() {
    let _guard = plx_base::testlock::serial();
    let (screen, _) = opened(show(three(), PARTIAL));
    let meta = test_store().view();
    let d = screen.detail(meta).expect("the page's detail is installed");
    assert!(d.external.is_some());
    assert_eq!(d.seasons.iter().map(|s| s.index).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(d.cast.len(), 1);
    assert!(!screen.tracks_available(meta) && !d.has_own_file(), "no file, so no versions, audio or watch rows");
    clear();
}

#[test]
fn the_download_pill_asks_once_and_follows_the_title_into_the_library() {
    let _guard = plx_base::testlock::serial();
    let _en = plx_platform::i18n::language_on_this_thread_for_test(plx_platform::i18n::Preference::En);
    let (mut screen, _) = opened(movie(Have::Nothing));
    assert_eq!(foreign(&screen).get(), Some(hero::Get::Download));

    let fx = press(&mut screen, hero::ELEM_PLAY, 400);
    assert!(matches!(requests(&fx).as_slice(), [RequestsCmd::Request { tmdb: TMDB, seasons, .. }] if seasons.is_empty()));
    assert_eq!(foreign(&screen).get(), Some(hero::Get::Sending));
    assert!(requests(&press(&mut screen, hero::ELEM_PLAY, 500)).is_empty(), "a second press asks nothing");

    // Seerr took it: the page reads the title again and shows it as asked for.
    screen.reply_tx.send(RequestsReply::Requested { kind: Kind::Movie, tmdb: TMDB, result: Ok(()) }).unwrap();
    let fx = tick(&mut screen, 600);
    assert!(requests(&fx).iter().any(|c| matches!(c, RequestsCmd::Detail { .. })));
    screen.reply_tx.send(RequestsReply::Detail { kind: Kind::Movie, tmdb: TMDB, result: Ok(movie(Have::Pending)) }).unwrap();
    tick(&mut screen, 700);
    assert_eq!(foreign(&screen).get(), Some(hero::Get::Asked));

    // The download starts: the pill is the bar, and the info segment and the pill both open the sheet.
    screen.foreign.as_mut().unwrap().apply(snapshot(progress::Stage::Downloading));
    assert_eq!(foreign(&screen).get(), Some(hero::Get::Downloading));
    assert!(!foreign(&screen).sheet().is_open());
    press(&mut screen, hero::ELEM_INFO, 800);
    assert!(foreign(&screen).sheet().is_open() && !foreign(&screen).sheet_lines().is_empty());

    // Back closes the sheet before it leaves the page.
    assert!(content(&key(&mut screen, Key::Back, 900)).is_empty());
    assert!(!foreign(&screen).sheet().is_open());
    assert!(matches!(content(&key(&mut screen, Key::Back, 1000)).as_slice(), [ContentReq::Back]));

    // A problem reads as one, and the fill is gone.
    screen.foreign.as_mut().unwrap().apply(snapshot(progress::Stage::Failed));
    assert_eq!(foreign(&screen).get(), Some(hero::Get::Problem));
    assert_eq!(foreign(&screen).fill(), 0.0);
    clear();
}

#[test]
fn a_show_on_a_server_that_takes_some_seasons_asks_which_before_it_requests() {
    let _guard = plx_base::testlock::serial();
    let (mut screen, _) = opened(show(three(), PARTIAL));
    let fx = press(&mut screen, hero::ELEM_PLAY, 400);
    assert!(requests(&fx).is_empty(), "nothing is asked before the choice");
    assert_eq!(foreign(&screen).picker().unwrap().chosen(), [1, 2, 3], "every season starts checked");

    // Uncheck season 2, then Download.
    key(&mut screen, Key::Down, 1000);
    key(&mut screen, Key::Ok, 1010);
    key(&mut screen, Key::Down, 1020);
    key(&mut screen, Key::Down, 1030);
    let fx = key(&mut screen, Key::Ok, 1040);
    assert!(matches!(requests(&fx).as_slice(), [RequestsCmd::Request { seasons, .. }] if seasons == &[1, 3]));
    assert!(foreign(&screen).picker().is_none());
    assert_eq!(foreign(&screen).get(), Some(hero::Get::Sending));

    // Back closes the choice and stays on the page.
    let (mut screen, _) = opened(show(three(), PARTIAL));
    press(&mut screen, hero::ELEM_PLAY, 400);
    assert!(content(&key(&mut screen, Key::Back, 900)).is_empty());
    assert!(foreign(&screen).picker().is_none());
    clear();
}

#[test]
fn a_whole_series_server_or_a_single_free_season_requests_without_asking_which() {
    let _guard = plx_base::testlock::serial();
    let (mut screen, _) = opened(show(three(), WHOLE));
    let fx = press(&mut screen, hero::ELEM_PLAY, 400);
    assert!(matches!(requests(&fx).as_slice(), [RequestsCmd::Request { seasons, .. }] if seasons == &[1, 2, 3]));
    assert!(foreign(&screen).picker().is_none());

    let one_free = vec![season(1, Have::All), season(2, Have::Nothing), season(3, Have::All)];
    let (mut screen, _) = opened(show(one_free, PARTIAL));
    let fx = press(&mut screen, hero::ELEM_PLAY, 400);
    assert!(matches!(requests(&fx).as_slice(), [RequestsCmd::Request { seasons, .. }] if seasons == &[2]));
    clear();
}

#[test]
fn cast_opens_the_person_page_and_a_theme_chip_the_themed_list() {
    let _guard = plx_base::testlock::serial();
    let (mut screen, _) = opened(movie(Have::Nothing));
    let fx = press(&mut screen, cast::elem(0).unwrap(), 400);
    assert!(matches!(content(&fx).as_slice(), [ContentReq::Push(ContentArg::RequestPerson { tmdb: 7 })]));
    let fx = press(&mut screen, about::THEME_ELEM_START, 410);
    assert!(matches!(content(&fx).as_slice(), [ContentReq::Push(ContentArg::RequestTheme { id: 100, name })] if name == "Heist"));
    clear();
}

#[test]
fn a_title_that_cannot_be_read_shows_its_failure_and_installs_nothing() {
    let _guard = plx_base::testlock::serial();
    clear();
    let mut screen = DetailScreen::foreign(EntryId(7), Kind::Movie, TMDB);
    step(&mut screen, &ScreenEvent::Mount, None);
    screen.reply_tx.send(RequestsReply::Detail { kind: Kind::Movie, tmdb: TMDB, result: Err(seerr::SeerrError::Unreachable) }).unwrap();
    let fx = tick(&mut screen, 16);
    assert!(matches!(foreign(&screen).failure(), Some(seerr::SeerrError::Unreachable)));
    assert!(screen.detail(test_store().view()).is_none());
    assert!(!fx.iter().any(|e| matches!(e.fx, Fx::App(AppFx::Store(..)))));
}
