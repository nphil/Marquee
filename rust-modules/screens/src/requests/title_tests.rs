//! Commands, focus and words of the Requests title page. No command reaches a server.
use super::super::cards_harness::{title, ReqHost};
use super::super::{Mode, RequestsScreen, FIELD, STRIP};
use super::*;
use plx_machine::machine::{FocusKey, FocusRead, InputEvent, InputOwner, InstanceId, MachineId, Measure, Source, Stamped};
use plx_plex::plex::discover_titles::WatchedSet;
use plx_plex::plex::seerr::{Detail, Have, InPlex, MediaState, Rules, Season, Still, Video, VideoKind};
use plx_plex::plex::ServerId;
use plx_platform::i18n::{language_on_this_thread_for_test, Preference, SHIPPED};
use plx_ui::fixture::FixtureMeasure;
use plx_ui::theme::{self, size};
use std::sync::Arc;

const ENTRY: EntryId = EntryId(1);
const WHOLE: Rules = Rules { partial: false, specials: false };
const PARTIAL: Rules = Rules { partial: true, specials: false };
const NOW: Tick = Tick { ms: 0, dt_us: 16_667 };

fn season(number: u32, have: Have) -> Season {
    Season { number, episodes: 8, have, requested: false }
}

fn page(kind: Kind, have: Have, requested: bool, seasons: Vec<Season>, rules: Rules) -> TitlePage {
    let mut t = title(603);
    t.kind = kind;
    t.state = MediaState { have, downloading: false };
    TitlePage {
        detail: Detail { title: t, minutes: 100, genres: vec!["Drama".into()], keywords: Vec::new(), seasons, requested, plex: None, info: Default::default() },
        plex: None,
        rules,
        art: None,
    }
}

fn movie(have: Have, requested: bool) -> TitlePage { page(Kind::Movie, have, requested, Vec::new(), WHOLE) }

fn show(seasons: Vec<Season>, rules: Rules) -> TitlePage { page(Kind::Tv, Have::Nothing, false, seasons, rules) }

fn cx(elem: Option<u32>) -> Cx<'static, ReqHost> {
    Cx {
        views: (), tick: NOW, measure: &FixtureMeasure, press: Default::default(), owner: InputOwner::Entry(ENTRY),
        focus: FocusRead { current: elem.map(|elem| FocusKey { entry: ENTRY, elem }), ..Default::default() },
    }
}

fn step<M: Machine<ReqHost, Ev = ScreenEvent<ReqHost>>>(screen: &mut M, ev: ScreenEvent<ReqHost>) -> Vec<Stamped<ReqHost>> {
    step_with_focus(screen, ev, None).1
}

fn step_with_focus<M: Machine<ReqHost, Ev = ScreenEvent<ReqHost>>>(
    screen: &mut M, ev: ScreenEvent<ReqHost>, elem: Option<u32>,
) -> (Handled, Vec<Stamped<ReqHost>>) {
    let mut out = Vec::new();
    let mut present = plx_machine::present::Present::new();
    let mut fx = Effects::new(&mut out, MachineId::Instance(InstanceId(1)), &mut present);
    let handled = Machine::<ReqHost>::step(screen, &ev, &cx(elem), &mut fx);
    (handled, out)
}

fn commands(out: &[Stamped<ReqHost>]) -> Vec<&RequestsCmd> {
    out.iter().filter_map(|e| match &e.fx {
        Fx::App(AppFx::Requests(RequestsCmd::Progress { .. } | RequestsCmd::Scores { .. } | RequestsCmd::TrailerClip { .. })) => None,
        Fx::App(AppFx::Requests(c)) => Some(c),
        _ => None,
    }).collect()
}

fn opened(title: TitlePage) -> TitleScreen {
    let mut screen = TitleScreen::new(ENTRY, title.detail.title.kind, title.detail.title.tmdb);
    let out = step(&mut screen, ScreenEvent::Mount);
    assert!(matches!(commands(&out).as_slice(), [RequestsCmd::Detail { tmdb: 603, .. }]));
    answer(&mut screen, title);
    screen
}

fn answer(screen: &mut TitleScreen, title: TitlePage) -> Vec<Stamped<ReqHost>> {
    let (kind, tmdb) = (title.detail.title.kind, title.detail.title.tmdb);
    screen.tx.send(RequestsReply::Detail { kind, tmdb, result: Ok(title) }).unwrap();
    step(screen, ScreenEvent::Tick(NOW))
}

fn press(screen: &mut TitleScreen, elem: u32) -> Vec<Stamped<ReqHost>> { step(screen, ScreenEvent::Activate(elem)) }
fn label(screen: &TitleScreen) -> &str { screen.actions()[0].word() }
fn has(screen: &TitleScreen, elem: u32) -> bool { screen.actions().iter().any(|a| a.act.elem() == Some(elem)) }

fn key_press(key: Key) -> ScreenEvent<ReqHost> {
    ScreenEvent::Input(InputEvent {
        at: NOW, source: Source::Sdl,
        kind: InputKind::Key { key, sym: 0, wcode: 0, edge: Edge::Down, at_edge: false },
    })
}

/// `page` with its keywords, numbered from 100.
fn with_keywords(mut page: TitlePage, names: &[&str]) -> TitlePage {
    page.detail.keywords = names.iter().zip(100..).map(|(name, id)| Keyword { id, name: (*name).into() }).collect();
    page
}

fn pushes(out: &[Stamped<ReqHost>]) -> Vec<&ContentArg> {
    out.iter().filter_map(|e| match &e.fx {
        Fx::App(AppFx::Content(ContentReq::Push(arg))) => Some(arg),
        _ => None,
    }).collect()
}

fn leaves(out: &[Stamped<ReqHost>]) -> usize {
    out.iter().filter(|e| matches!(e.fx, Fx::App(AppFx::Content(ContentReq::Back)))).count()
}

fn section_keys(screen: &TitleScreen) -> Vec<Sec> {
    let mut sections = Vec::new();
    StackPage::<ReqHost>::sections(screen, &cx(None), &mut sections);
    sections.iter().map(|s| s.key).collect()
}

#[test]
fn a_movie_that_can_be_asked_for_sends_one_request_and_only_one() {
    let _en = language_on_this_thread_for_test(Preference::En);
    let mut screen = opened(movie(Have::Nothing, false));
    assert_eq!(label(&screen), "Download");
    let out = press(&mut screen, REQUEST);
    assert!(matches!(commands(&out).as_slice(), [RequestsCmd::Request { kind: Kind::Movie, tmdb: 603, seasons, .. }] if seasons.is_empty()));
    assert_eq!(screen.sent, Sent::Sending);
    assert!(commands(&press(&mut screen, REQUEST)).is_empty());
}

#[test]
fn a_title_seerr_already_has_offers_nothing_to_request() {
    let _en = language_on_this_thread_for_test(Preference::En);
    for page in [movie(Have::Pending, false), movie(Have::Processing, false), movie(Have::Nothing, true)] {
        let mut screen = opened(page);
        assert_eq!(label(&screen), "Already requested");
        assert!(commands(&press(&mut screen, REQUEST)).is_empty());
        assert_eq!(screen.sent, Sent::Idle);
    }
    let mut have = opened(movie(Have::All, false));
    assert_eq!(label(&have), "Already available");
    assert!(commands(&press(&mut have, REQUEST)).is_empty());
    let blocked = opened(movie(Have::Blocklisted, false));
    assert!(!has(&blocked, REQUEST));
}

#[test]
fn a_title_in_plex_offers_play_which_opens_it() {
    let mut with_plex = movie(Have::All, false);
    let sid = ServerId::from_raw(0);
    with_plex.detail.plex = Some(InPlex { machine: "m".into(), rating_key: "42".into() });
    with_plex.plex = Some((sid, "42".into()));
    let mut screen = opened(with_plex);
    assert!(has(&screen, PLAY));
    let out = press(&mut screen, PLAY);
    assert!(out.iter().any(|e| {
        matches!(&e.fx, Fx::App(AppFx::Content(ContentReq::Push(ContentArg::Detail { rk, .. }))) if rk == "42")
    }));
    assert!(!has(&opened(movie(Have::Nothing, false)), PLAY));
}

#[test]
fn a_series_offers_its_missing_seasons_all_chosen_and_requests_the_chosen() {
    let seasons = vec![season(1, Have::All), season(2, Have::Nothing), season(3, Have::Nothing), season(4, Have::Pending)];
    let mut screen = opened(show(seasons, PARTIAL));
    assert_eq!(screen.cards_of(Sec::Seasons).unwrap().cards.len(), 4);
    press(&mut screen, SEASON);
    press(&mut screen, SEASON + 3);
    assert_eq!(screen.picked, [2, 3], "owned and pending seasons do not toggle");
    press(&mut screen, SEASON + 1);
    assert_eq!(screen.picked, [3]);
    assert!(matches!(commands(&press(&mut screen, REQUEST)).as_slice(), [RequestsCmd::Request { kind: Kind::Tv, seasons, .. }] if seasons == &[3]));
}

#[test]
fn with_no_season_chosen_request_does_nothing() {
    let mut screen = opened(show(vec![season(1, Have::Nothing)], PARTIAL));
    press(&mut screen, SEASON);
    assert!(screen.picked.is_empty());
    assert!(!screen.actions()[0].enabled);
    assert!(commands(&press(&mut screen, REQUEST)).is_empty());
    assert_eq!(screen.sent, Sent::Idle);
}

#[test]
fn a_server_that_takes_whole_series_only_shows_no_picker() {
    let mut screen = opened(show(vec![season(1, Have::Nothing), season(2, Have::Nothing)], WHOLE));
    assert!(screen.cards_of(Sec::Seasons).is_none());
    assert!(matches!(commands(&press(&mut screen, REQUEST)).as_slice(), [RequestsCmd::Request { seasons, .. }] if seasons == &[1, 2]));
}

#[test]
fn a_series_with_every_season_asked_for_says_so() {
    let _en = language_on_this_thread_for_test(Preference::En);
    let seasons = vec![season(1, Have::All), season(2, Have::Pending)];
    let mut screen = opened(show(seasons, PARTIAL));
    assert_eq!(label(&screen), "Already requested");
    assert!(commands(&press(&mut screen, REQUEST)).is_empty());
}

#[test]
fn a_request_that_went_through_reads_the_title_again() {
    let mut screen = opened(movie(Have::Nothing, false));
    press(&mut screen, REQUEST);
    screen.tx.send(RequestsReply::Requested { kind: Kind::Movie, tmdb: 603, result: Ok(()) }).unwrap();
    let out = step(&mut screen, ScreenEvent::Tick(NOW));
    assert_eq!(screen.sent, Sent::Done);
    assert!(matches!(commands(&out).as_slice(), [RequestsCmd::Detail { .. }]));
    answer(&mut screen, movie(Have::Pending, false));
    assert!(!has(&screen, REQUEST));
}

#[test]
fn a_request_taken_meanwhile_reads_the_title_again() {
    let mut screen = opened(movie(Have::Nothing, false));
    press(&mut screen, REQUEST);
    screen.tx.send(RequestsReply::Requested { kind: Kind::Movie, tmdb: 603, result: Err(SeerrError::AlreadyRequested) }).unwrap();
    assert!(matches!(commands(&step(&mut screen, ScreenEvent::Tick(NOW))).as_slice(), [RequestsCmd::Detail { .. }]));
}

#[test]
fn a_failed_read_says_why_and_a_failed_request_keeps_the_page() {
    let mut screen = TitleScreen::new(ENTRY, Kind::Movie, 603);
    screen.tx.send(RequestsReply::Detail { kind: Kind::Movie, tmdb: 603, result: Err(SeerrError::Unreachable) }).unwrap();
    step(&mut screen, ScreenEvent::Tick(NOW));
    assert!(matches!(screen.load, Load::Failed(SeerrError::Unreachable)) && screen.actions().is_empty());

    let mut screen = opened(movie(Have::Nothing, false));
    press(&mut screen, REQUEST);
    screen.tx.send(RequestsReply::Requested { kind: Kind::Movie, tmdb: 603, result: Err(SeerrError::Forbidden) }).unwrap();
    step(&mut screen, ScreenEvent::Tick(NOW));
    assert_eq!(screen.sent, Sent::Failed(SeerrError::Forbidden));
    assert!(screen.actions()[0].enabled);
}

fn trailer() -> Video {
    Video { key: "dQw4w9WgXcQ".into(), name: "Official Trailer".into(), kind: VideoKind::Trailer }
}

#[test]
fn a_video_tile_opens_youtube_only_on_an_explicit_press_and_the_hero_has_no_trailer_button() {
    let mut screen = TitleScreen::new(ENTRY, Kind::Movie, 603);
    let mut with = movie(Have::Nothing, false);
    with.detail.info.videos.push(trailer());
    with.art = Some(ServerId::from_raw(0));
    assert!(matches!(commands(&step(&mut screen, ScreenEvent::Mount)).as_slice(), [RequestsCmd::Detail { .. }]));
    assert!(commands(&answer(&mut screen, with)).is_empty());
    assert!(screen.cards_of(Sec::Videos).is_some());
    assert!(matches!(commands(&press(&mut screen, VIDEO)).as_slice(), [RequestsCmd::Trailer { video, .. }] if video == "dQw4w9WgXcQ"));
    assert!(commands(&press(&mut screen, VIDEO)).is_empty());
    screen.tx.send(RequestsReply::Trailer { opened: false }).unwrap();
    step(&mut screen, ScreenEvent::Tick(NOW));
    assert!(screen.trailer_failed);

    let mut without = movie(Have::Nothing, false);
    without.art = Some(ServerId::from_raw(0));
    let mut screen = opened(without);
    assert!(screen.cards_of(Sec::Videos).is_none());
    assert!(commands(&press(&mut screen, VIDEO)).is_empty());
}

fn trailer_asks(out: &[Stamped<ReqHost>]) -> usize {
    out.iter().filter(|e| matches!(e.fx, Fx::App(AppFx::Requests(RequestsCmd::TrailerClip { kind: Kind::Movie, tmdb: 603, .. })))).count()
}

#[test]
fn plexs_trailer_is_asked_for_once_per_visit_and_not_at_all_with_autoplay_off() {
    let _guard = plx_base::testlock::serial();
    plx_media::player::preview::restore_trailer_autoplay(true);
    let mut screen = TitleScreen::new(ENTRY, Kind::Movie, 603);
    step(&mut screen, ScreenEvent::Mount);
    assert_eq!(trailer_asks(&answer(&mut screen, movie(Have::Nothing, false))), 1);
    assert_eq!(trailer_asks(&answer(&mut screen, movie(Have::Pending, false))), 0, "a re-read does not ask again");

    plx_media::player::preview::restore_trailer_autoplay(false);
    let mut quiet = TitleScreen::new(ENTRY, Kind::Movie, 603);
    step(&mut quiet, ScreenEvent::Mount);
    assert_eq!(trailer_asks(&answer(&mut quiet, movie(Have::Nothing, false))), 0);
    plx_media::player::preview::restore_trailer_autoplay(true);
}

#[test]
fn only_the_actions_are_the_hero_and_the_rows_below_it_are_not() {
    assert!(in_hero(PLAY) && in_hero(REQUEST) && in_hero(HERO_READ));
    assert!(!in_hero(ABOUT) && !in_hero(THEME) && !in_hero(SEASON) && !in_hero(CAST) && !in_hero(VIDEO) && !in_hero(STILL));
}

#[test]
fn a_series_shows_a_still_shelf_only_after_real_art_arrives() {
    let mut page = show(vec![season(0, Have::Nothing), season(1, Have::Nothing), season(4, Have::Nothing)], PARTIAL);
    page.art = Some(ServerId::from_raw(0));
    let mut screen = TitleScreen::new(ENTRY, Kind::Tv, 603);
    let out = answer(&mut screen, page);
    assert!(matches!(commands(&out).as_slice(), [RequestsCmd::Stills { tmdb: 603, seasons, .. }] if seasons == &[1, 4]));
    assert!(screen.cards_of(Sec::Episodes).is_none());
    screen.tx.send(RequestsReply::Stills { tmdb: 603, result: Ok(vec![Still {
        season: 4, episode: 1, name: "Premiere".into(), image: "https://image.tmdb.org/t/p/w780/episode.jpg".into(),
    }]) }).unwrap();
    step(&mut screen, ScreenEvent::Tick(NOW));
    assert_eq!(screen.cards_of(Sec::Episodes).unwrap().cards.len(), 1);
}

#[test]
fn about_owns_the_plot_and_hero_only_shows_a_distinct_tagline() {
    for (plot, pages) in [
        ("A short plot.".to_owned(), false),
        (format!("{}Final sentence.", "A long plot with several details to read. ".repeat(60)), true),
    ] {
        let mut page = movie(Have::Nothing, false);
        page.detail.title.overview = plot.clone();
        page.detail.info.tagline = format!("  {}  ", plot.replace(' ', "  "));
        let screen = opened(page.clone());
        let ready = screen.ready().unwrap();
        assert!(ready.about(), "the plot makes About reachable even without credits");
        assert_eq!(ready.about_overview(), Some(plot.as_str()));
        assert!(!ready.show_tagline, "do not repeat the plot as a tagline");
        assert_eq!(ready.about_flow.pages > 1, pages);

        page.detail.info.tagline = "A distinct tagline.".into();
        page.detail.info.directors.push("Ian Hubert".into());
        let screen = opened(page);
        let ready = screen.ready().unwrap();
        assert!(ready.show_tagline);
        assert!(ready.facts.iter().any(|fact| fact.value == "Ian Hubert"));
    }
}

#[test]
fn about_pages_to_the_end_and_yields_to_focus_at_both_edges() {
    let mut page = show(vec![season(1, Have::Nothing)], PARTIAL);
    page.detail.title.overview = format!("{}Final sentence.", "A long plot with several details to read. ".repeat(60));
    let mut screen = opened(page);
    let flow = screen.ready().unwrap().about_flow;
    assert!(flow.pages > 2);
    assert_eq!(screen.focus_sections().collect::<Vec<_>>(), [Sec::Hero, Sec::About, Sec::Seasons]);

    let arrow = |screen: &mut TitleScreen, key, elem| step_with_focus(screen, key_press(key), Some(elem)).0;
    assert!(matches!(arrow(&mut screen, Key::Down, REQUEST), Handled::No));
    for n in 2..=flow.pages {
        assert!(matches!(arrow(&mut screen, Key::Down, ABOUT), Handled::Yes));
        assert_eq!(screen.about_scroll.page, n);
    }
    assert_eq!(prose_scroll::scroll_at(screen.about_scroll.page, flow.max_scroll, about::STEP), flow.max_scroll);
    assert!(matches!(arrow(&mut screen, Key::Down, ABOUT), Handled::No));
    for n in (1..flow.pages).rev() {
        assert!(matches!(arrow(&mut screen, Key::Up, ABOUT), Handled::Yes));
        assert_eq!(screen.about_scroll.page, n);
    }
    assert!(matches!(arrow(&mut screen, Key::Up, ABOUT), Handled::No));
}

#[test]
fn a_theme_chip_opens_the_films_of_its_keyword() {
    let mut screen = opened(with_keywords(movie(Have::Nothing, false), &["Heist", "Time travel", "Neo-noir"]));
    for (n, (id, name)) in [(100, "Heist"), (101, "Time travel"), (102, "Neo-noir")].into_iter().enumerate() {
        let out = press(&mut screen, THEME + n as u32);
        assert_eq!(pushes(&out), [&ContentArg::RequestTheme { id, name: name.into() }]);
    }
    assert!(pushes(&press(&mut screen, THEME + 3)).is_empty(), "past the last chip nothing opens");
}

#[test]
fn a_title_without_keywords_has_no_themes_row() {
    let mut screen = opened(movie(Have::Nothing, false));
    assert_eq!(section_keys(&screen), [Sec::Hero]);
    assert_eq!(screen.focus_sections().collect::<Vec<_>>(), [Sec::Hero]);
    assert!(pushes(&press(&mut screen, THEME)).is_empty());
}

#[test]
fn the_themes_row_is_one_down_from_the_hero_and_steps_sideways() {
    let screen = opened(with_keywords(show(vec![season(1, Have::Nothing)], PARTIAL), &["Heist", "Mafia"]));
    assert_eq!(section_keys(&screen), [Sec::Hero, Sec::Themes, Sec::Seasons]);
    let mut links = Vec::new();
    Screen::<ReqHost>::links(&screen, &mut links);
    let link = |from: Sec, dir, to: Sec| Link { from: from.group(), dir, to: to.group() };
    assert_eq!(links, [
        link(Sec::Hero, Dir::Down, Sec::Themes), link(Sec::Themes, Dir::Up, Sec::Hero),
        link(Sec::Themes, Dir::Down, Sec::Seasons), link(Sec::Seasons, Dir::Up, Sec::Themes),
    ]);
    let side = |at, dir| StackPage::<ReqHost>::plain_step(&screen, Sec::Themes, at, dir);
    assert_eq!([side(0, Dir::Left), side(0, Dir::Right), side(1, Dir::Right), side(1, Dir::Left)], [None, Some(1), None, Some(0)]);
    assert_eq!(StackPage::<ReqHost>::plain_elem(&screen, Sec::Themes, 1), Some(THEME + 1));
}

#[test]
fn the_themes_row_keeps_to_one_line_and_opens_only_what_it_shows() {
    let names: Vec<String> = (0..12).map(|n| format!("A fairly long theme name {n}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut screen = opened(with_keywords(movie(Have::Nothing, false), &names));
    let shown = screen.themes().len();
    assert!((1..12).contains(&shown), "{shown} chips");
    assert!(themes::rects(screen.themes(), 0.0).all(|r| r.x >= MARGIN_X && r.x + r.w <= SCR_W - MARGIN_X));
    assert!(pushes(&press(&mut screen, THEME + shown as u32)).is_empty());
}

#[test]
fn a_theme_page_opens_on_its_films_and_back_from_the_first_page_leaves() {
    let heist = Keyword { id: 9715, name: "Heist".into() };
    let mut screen = RequestsScreen::themed(ENTRY, InstanceId(1), heist.clone());
    assert_eq!(screen.mode(), Mode::Films);
    assert_eq!(screen.browse.keywords, [heist.id]);
    assert_eq!(screen.selected_themes, [heist]);
    assert!(screen.words.to_str().is_ok_and(|words| words.contains("Heist")));
    assert_ne!(screen.refine_label.to_str().unwrap(), msg::requests_refine());

    // The list waits for the watch history, then reads page 1 of that theme.
    screen.receive(RequestsReply::Watched(Some(Arc::new(WatchedSet::new()))));
    let reads: Vec<_> = commands(&step(&mut screen, ScreenEvent::Tick(NOW))).into_iter().filter_map(|c| match c {
        RequestsCmd::Browse { filter, page, .. } => Some((filter.keywords.clone(), *page)),
        _ => None,
    }).collect();
    assert_eq!(reads, [(vec![9715], 1)]);

    // Back turns to the first page, and from there leaves for the title below.
    screen.films.page = 2;
    let (taken, out) = step_with_focus(&mut screen, key_press(Key::Back), None);
    assert!(matches!(taken, Handled::Yes) && screen.films.page == 1 && leaves(&out) == 0);
    let (taken, out) = step_with_focus(&mut screen, key_press(Key::Back), None);
    assert!(matches!(taken, Handled::Yes));
    assert_eq!(leaves(&out), 1);
    assert!(!out.iter().any(|e| matches!(e.fx, Fx::App(AppFx::Search(_)))), "the tab page's Back is not this page's");
}

#[test]
fn a_theme_page_has_no_tab_strip_to_go_up_to() {
    let mut pushed = RequestsScreen::themed(ENTRY, InstanceId(1), Keyword { id: 9715, name: "Heist".into() });
    let mut tab = RequestsScreen::new(ENTRY, InstanceId(1));
    let strip_links = |screen: &RequestsScreen| {
        let mut links = Vec::new();
        Screen::<ReqHost>::links(screen, &mut links);
        links.iter().filter(|l| l.from == STRIP || l.to == STRIP).count()
    };
    assert_eq!((strip_links(&tab) > 0, strip_links(&pushed)), (true, 0));
    let up = |screen: &mut RequestsScreen| step_with_focus(screen, key_press(Key::Up), Some(FIELD)).0;
    assert!(matches!(up(&mut tab), Handled::Yes), "a tab page sends Up from the field to its strip");
    assert!(matches!(up(&mut pushed), Handled::No), "a theme page has none: Up is left to the focus engine");
}

#[test]
fn translated_title_controls_and_feedback_fit() {
    let _guard = plx_base::testlock::serial();
    let mut in_plex = movie(Have::All, false);
    in_plex.plex = Some((ServerId::from_raw(0), "1".into()));
    let mut requestable = movie(Have::Nothing, false);
    requestable.detail.info.videos.push(trailer());
    let many: Vec<String> = (0..12).map(|n| format!("Theme number {n}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let long = "A theme with a name far longer than the row it sits in ".repeat(8);
    let pages = [movie(Have::Pending, false), movie(Have::All, false), movie(Have::Blocklisted, false), in_plex,
        requestable, show(vec![season(1, Have::Nothing)], PARTIAL), show(Vec::new(), PARTIAL),
        with_keywords(movie(Have::Nothing, false), &many), with_keywords(movie(Have::Nothing, false), &[long.as_str()])];
    for language in SHIPPED {
        let _lang = language_on_this_thread_for_test(language);
        for page in &pages {
            let actions = facts::actions(page, &[1], false, download::Flight::None);
            for (a, r) in paint::pills(&actions, 0.0, &FixtureMeasure) {
                assert!(r.x + r.w <= SCR_W - MARGIN_X, "{}: {} outside the safe area", language.tag(), a.word());
            }
            let chips = themes::chips(&page.detail.keywords, &FixtureMeasure);
            assert_eq!(chips.is_empty(), page.detail.keywords.is_empty());
            for r in themes::rects(&chips, 0.0) {
                assert!(r.x >= MARGIN_X && r.x + r.w <= SCR_W - MARGIN_X, "{}: a theme chip outside the safe area", language.tag());
            }
        }
        for word in [msg::requests_trailer_failed(), msg::requests_sending(), msg::requests_sent()] {
            let w = FixtureMeasure.width_str(word, size::CAPTION, false);
            assert!(w <= theme::hero::TEXT_W, "{}: {word} too wide ({w})", language.tag());
        }
        let heading = FixtureMeasure.width_str(msg::requests_filter_themes(), size::HEADLINE, true);
        assert!(heading <= SCR_W - 2.0 * MARGIN_X, "{}: the Themes heading is too wide ({heading})", language.tag());
    }
}

#[test]
fn a_cast_bubble_opens_that_persons_page_and_one_without_an_id_opens_nothing() {
    use plx_plex::plex::seerr::{Person, Role};
    let mut page = movie(Have::All, false);
    page.art = Some(ServerId::from_raw(0));
    page.detail.info.people = vec![
        Person { id: 6384, name: "Keanu Reeves".into(), role: Role::Character("Neo".into()), photo: "p".into() },
        Person { id: 0, name: "Unlisted".into(), role: Role::Director, photo: "q".into() },
    ];
    let mut screen = opened(page);
    assert_eq!(pushes(&press(&mut screen, CAST)), [&ContentArg::RequestPerson { tmdb: 6384 }]);
    assert!(pushes(&press(&mut screen, CAST + 1)).is_empty());
}

fn in_flight(stage: plx_plex::plex::progress::Stage) -> TitleScreen {
    let mut screen = opened(movie(Have::Pending, false));
    let snapshot = download::tests::snap(stage, Some(40), Some((400, 1000)));
    assert!(screen.apply(snapshot));
    screen
}

#[test]
fn the_download_button_reads_one_word_and_the_info_segment_opens_the_sheet() {
    use plx_plex::plex::progress::Stage;
    let _en = language_on_this_thread_for_test(Preference::En);
    let idle = opened(movie(Have::Nothing, false));
    assert_eq!(label(&idle), "Download");
    let mut screen = in_flight(Stage::Downloading);
    assert_eq!(label(&screen), "Downloading");
    assert!(screen.actions().iter().any(|a| a.act == facts::Act::Details && a.focusable()));
    assert!(!screen.actions()[0].focusable(), "the pill is the bar, not a control");
    assert!(!screen.sheet.is_open());
    press(&mut screen, DETAILS);
    assert!(screen.sheet.is_open() && !screen.sheet_lines.is_empty());
    // A problem reads Problem with the warning tint, and the fill is gone.
    let failed = in_flight(Stage::Failed);
    assert_eq!(label(&failed), "Problem");
    assert_eq!(failed.actions()[0].tone, facts::Tone::Warn);
    assert_eq!(failed.fill.shown(), 0.0);
    // Back in the library the title is Play, which opens it, and the sheet's segment is gone.
    let mut library = movie(Have::All, false);
    library.plex = Some((ServerId::from_raw(0), "1".into()));
    let mut played = opened(library);
    assert!(played.apply(download::tests::snap(Stage::Available, None, None)));
    assert_eq!(label(&played), "Play");
    assert!(!played.actions().iter().any(|a| a.act == facts::Act::Details));
}

#[test]
fn the_sheet_polls_only_while_open_and_visible() {
    use plx_plex::plex::progress::Stage;
    let mut screen = in_flight(Stage::Downloading);
    press(&mut screen, DETAILS);
    assert!(screen.sheet.is_open());
    // The page is covered: the sheet closes and nothing more is asked.
    step(&mut screen, ScreenEvent::Cover);
    assert!(!screen.sheet.is_open());
    assert!(screen.tracker.advance(60_000).is_none());
    // A closed sheet builds no rows when the numbers move.
    step(&mut screen, ScreenEvent::Uncover);
    assert!(screen.apply(download::tests::snap(Stage::Downloading, Some(60), Some((600, 1000)))));
    assert!(screen.sheet_lines.is_empty());
    // Open, the rows follow each new reading.
    press(&mut screen, DETAILS);
    let before = screen.sheet_lines.clone();
    assert!(screen.apply(download::tests::snap(Stage::Importing, None, None)));
    assert_ne!(screen.sheet_lines, before);
}

#[test]
fn back_closes_the_sheet_before_it_leaves_the_page() {
    use plx_plex::plex::progress::Stage;
    let mut screen = in_flight(Stage::Downloading);
    press(&mut screen, DETAILS);
    assert!(leaves(&step(&mut screen, key_press(Key::Back))) == 0 && !screen.sheet.is_open());
    assert_eq!(leaves(&step(&mut screen, key_press(Key::Back))), 1);
}
