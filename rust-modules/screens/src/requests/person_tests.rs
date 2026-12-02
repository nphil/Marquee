//! The person page: what it asks for, which titles come first and where each opens, and what an
//! unknown person shows. No command reaches a server.
use super::super::cards_harness::{key, title, ReqHost};
use super::*;
use plx_machine::machine::{By, FocusKey, FocusRead, InputEvent, InputOwner, InstanceId, MachineId, Measure, Source, Stamped};
use plx_plex::plex::seerr::{Bio, Credit, Job, Kind, Title};
use plx_plex::plex::ServerId;
use plx_platform::i18n::{language_on_this_thread_for_test, Preference, SHIPPED};
use plx_ui::fixture::FixtureMeasure;
use plx_ui::screen::Screen;
use plx_ui::theme::size;

use crate::registry::{PersonCredit, PersonPage};

const ENTRY: EntryId = EntryId(1);
const NOW: Tick = Tick { ms: 0, dt_us: 16_667 };

fn cx(elem: Option<u32>) -> Cx<'static, ReqHost> {
    Cx {
        views: (), tick: NOW, measure: &FixtureMeasure, press: Default::default(), owner: InputOwner::Entry(ENTRY),
        focus: FocusRead { current: elem.map(|elem| FocusKey { entry: ENTRY, elem }), ..Default::default() },
    }
}

fn step(screen: &mut PersonScreen, ev: ScreenEvent<ReqHost>) -> Vec<Stamped<ReqHost>> {
    let mut out = Vec::new();
    let mut present = plx_machine::present::Present::new();
    let mut fx = Effects::new(&mut out, MachineId::Instance(InstanceId(1)), &mut present);
    Machine::<ReqHost>::step(screen, &ev, &cx(None), &mut fx);
    out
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

fn sections(screen: &PersonScreen) -> Vec<Sec> {
    let mut out = Vec::new();
    StackPage::<ReqHost>::sections(screen, &cx(None), &mut out);
    out.iter().map(|s| s.key).collect()
}

fn credit(tmdb: u32, kind: Kind, held: Option<&str>) -> PersonCredit {
    let t = Title { kind, name: format!("Title {tmdb}"), poster: format!("/{tmdb}.jpg"), ..title(tmdb) };
    PersonCredit {
        credit: Credit { title: t, jobs: vec![Job::Played("Neo".into())], plex: None },
        plex: held.map(|rk| (ServerId::from_raw(0), rk.to_string())),
    }
}

fn bio() -> Bio {
    Bio {
        id: 6384, name: "Keanu Reeves".into(), photo: "/k.jpg".into(), born: "1964-09-02".into(), birthplace: "Beirut, Lebanon".into(),
        known_for: "Acting".into(), biography: "A Canadian actor.".into(), ..Default::default()
    }
}

fn opened(credits: Vec<PersonCredit>) -> PersonScreen {
    let mut screen = PersonScreen::new(ENTRY, 6384);
    let out = step(&mut screen, ScreenEvent::Mount);
    assert!(out.iter().any(|e| matches!(&e.fx, Fx::App(AppFx::Requests(RequestsCmd::Person { tmdb: 6384, .. })))));
    let page = PersonPage { bio: bio(), credits, art: Some(ServerId::from_raw(0)) };
    screen.tx.send(RequestsReply::Person { tmdb: 6384, result: Ok(page) }).unwrap();
    step(&mut screen, ScreenEvent::Tick(NOW));
    screen
}

#[test]
fn the_library_shelf_comes_first_and_each_title_opens_where_it_belongs() {
    let _en = language_on_this_thread_for_test(Preference::En);
    // Seerr's order is best-known first; the library's title is the least known.
    let mut screen = opened(vec![
        credit(1, Kind::Movie, None), credit(2, Kind::Tv, None), credit(3, Kind::Movie, Some("rk-3")), credit(4, Kind::Movie, None),
    ]);
    assert_eq!(sections(&screen), [Sec::Hero, Sec::About, Sec::Shelf(Shelf::Library), Sec::Shelf(Shelf::Films), Sec::Shelf(Shelf::Shows)]);
    let ready = screen.ready().unwrap();
    let names = |shelf| ready.cards(shelf).iter().map(|c| c.label.title.as_ref().unwrap().to_str().unwrap().to_owned()).collect::<Vec<_>>();
    assert_eq!(names(Shelf::Library), ["Title 3"]);
    assert_eq!(names(Shelf::Films), ["Title 1", "Title 4"]);
    assert_eq!(names(Shelf::Shows), ["Title 2"]);

    let open = |screen: &mut PersonScreen, shelf: Shelf, n: u32| pushes(&step(screen, ScreenEvent::Activate(shelf.base() + n))).into_iter().cloned().collect::<Vec<_>>();
    assert_eq!(open(&mut screen, Shelf::Library, 0), [ContentArg::Detail { sid: ServerId::from_raw(0), rk: "rk-3".into() }]);
    assert_eq!(open(&mut screen, Shelf::Films, 1), [ContentArg::RequestTitle { kind: Kind::Movie, tmdb: 4 }]);
    assert_eq!(open(&mut screen, Shelf::Shows, 0), [ContentArg::RequestTitle { kind: Kind::Tv, tmdb: 2 }]);
}

#[test]
fn nothing_in_the_library_leaves_no_library_shelf() {
    let screen = opened(vec![credit(1, Kind::Movie, None)]);
    assert_eq!(sections(&screen), [Sec::Hero, Sec::About, Sec::Shelf(Shelf::Films)]);
}

#[test]
fn an_unknown_person_says_so_and_back_still_leaves() {
    let mut screen = PersonScreen::new(ENTRY, 99);
    step(&mut screen, ScreenEvent::Mount);
    screen.tx.send(RequestsReply::Person { tmdb: 99, result: Err(SeerrError::NotFound) }).unwrap();
    // An answer for another person is not this page's.
    screen.tx.send(RequestsReply::Person { tmdb: 5, result: Ok(PersonPage { bio: bio(), credits: Vec::new(), art: None }) }).unwrap();
    step(&mut screen, ScreenEvent::Tick(NOW));
    assert!(matches!(screen.load, Load::Failed(SeerrError::NotFound)));
    assert!(sections(&screen).is_empty());
    let back = ScreenEvent::Input(InputEvent {
        at: NOW, source: Source::Sdl, kind: InputKind::Key { key: Key::Back, sym: 0, wcode: 0, edge: Edge::Down, at_edge: false },
    });
    assert_eq!(leaves(&step(&mut screen, back)), 1);
}

#[test]
fn a_person_with_a_name_and_nothing_else_still_opens() {
    let page = PersonPage { bio: Bio { id: 6384, name: "Someone".into(), ..Default::default() }, credits: Vec::new(), art: None };
    let mut screen = PersonScreen::new(ENTRY, 6384);
    screen.tx.send(RequestsReply::Person { tmdb: 6384, result: Ok(page) }).unwrap();
    step(&mut screen, ScreenEvent::Tick(NOW));
    assert_eq!(sections(&screen), [Sec::Hero]);
}

/// A page whose biography runs to several pages, with a Films shelf below it.
fn long_bio() -> PersonScreen {
    let mut screen = PersonScreen::new(ENTRY, 6384);
    step(&mut screen, ScreenEvent::Mount);
    let bio = Bio { biography: "A long biography whose lines must run past the six the block shows. ".repeat(80), ..bio() };
    let page = PersonPage { bio, credits: vec![credit(1, Kind::Movie, None)], art: Some(ServerId::from_raw(0)) };
    screen.tx.send(RequestsReply::Person { tmdb: 6384, result: Ok(page) }).unwrap();
    step(&mut screen, ScreenEvent::Tick(NOW));
    assert!(screen.ready().unwrap().about_flow.pages > 2, "fixture sanity: the biography pages");
    screen
}

/// A key press with focus on `elem`; whether the page took it.
fn press(screen: &mut PersonScreen, elem: u32, k: Key) -> bool {
    let mut out = Vec::new();
    let mut present = plx_machine::present::Present::new();
    let mut fx = Effects::new(&mut out, MachineId::Instance(InstanceId(1)), &mut present);
    Machine::<ReqHost>::step(screen, &key(k), &cx(Some(elem)), &mut fx) == Handled::Yes
}

fn ok(screen: &mut PersonScreen) {
    step(screen, ScreenEvent::Activate(ABOUT));
}

/// Focus lands on `to`, as the engine reports it after a move from `from`.
fn land(screen: &mut PersonScreen, from: u32, to: u32) {
    let key = |elem| FocusKey { entry: ENTRY, elem };
    let mut out = Vec::new();
    let mut present = plx_machine::present::Present::new();
    let mut fx = Effects::new(&mut out, MachineId::Instance(InstanceId(1)), &mut present);
    let ev = ScreenEvent::FocusMoved { from: Some(key(from)), to: key(to), by: By::Dir };
    Machine::<ReqHost>::step(screen, &ev, &cx(Some(to)), &mut fx);
}

#[test]
fn the_biography_is_one_stop_and_down_then_up_returns_to_the_top_of_the_page() {
    let mut screen = long_bio();
    assert!(!press(&mut screen, ABOUT, Key::Down), "Down passes the block rather than reading it");
    assert!(!press(&mut screen, ABOUT, Key::Up));
    assert_eq!(screen.about_scroll.page, 1);

    let mut links = Vec::new();
    Screen::<ReqHost>::links(&screen, &mut links);
    let (about, films) = (Sec::About.group(), Sec::Shelf(Shelf::Films).group());
    assert!(links.iter().any(|l| l.from == about && l.dir == Dir::Down && l.to == films), "Down leaves the biography for the shelf");
    assert!(links.iter().any(|l| l.from == films && l.dir == Dir::Up && l.to == about), "and Up comes back to it");

    let card = Shelf::Films.base();
    land(&mut screen, ABOUT, card);
    assert!(screen.stack.target() > 0.0, "the shelf scrolls the header away");
    land(&mut screen, card, ABOUT);
    assert_eq!(screen.stack.target(), 0.0, "the portrait, name and facts are back in view");
}

#[test]
fn ok_enters_the_biography_then_up_and_down_page_it_and_back_or_ok_leaves_it() {
    let mut screen = long_bio();
    let pages = screen.ready().unwrap().about_flow.pages;
    ok(&mut screen);
    assert!(screen.reading);
    for _ in 0..pages + 3 {
        assert!(press(&mut screen, ABOUT, Key::Down), "reading holds Down at the last page");
    }
    assert_eq!(screen.about_scroll.page, pages);
    for _ in 0..pages + 3 {
        assert!(press(&mut screen, ABOUT, Key::Up));
    }
    assert_eq!(screen.about_scroll.page, 1, "and Up at the first");

    let back = |screen: &mut PersonScreen| {
        step(screen, ScreenEvent::Input(InputEvent {
            at: NOW, source: Source::Sdl, kind: InputKind::Key { key: Key::Back, sym: 0, wcode: 0, edge: Edge::Down, at_edge: false },
        }))
    };
    assert_eq!(leaves(&back(&mut screen)), 0, "Back leaves the block, not the page");
    assert!(!screen.reading);
    assert!(!press(&mut screen, ABOUT, Key::Down), "and Down moves on again");
    ok(&mut screen);
    ok(&mut screen);
    assert!(!screen.reading, "OK again leaves it too");
    assert_eq!(leaves(&back(&mut screen)), 1, "Back from the box leaves the page");
}

/// Every label and heading fits the room it is drawn in, in every shipped language.
#[test]
fn the_pages_words_fit_in_every_language() {
    use plx_platform::i18n::msg;
    use plx_ui::consts::{MARGIN_X, SCR_W};
    let mut bad = Vec::new();
    for language in SHIPPED {
        let _lang = language_on_this_thread_for_test(language);
        let width = |word: &str, sz| FixtureMeasure.width_str(word, sz, false);
        let tag = language.tag();
        for word in [msg::requests_person_born(), msg::requests_person_died(), msg::requests_person_known_for()] {
            if width(word, size::CAPTION) > paint::LABEL_W { bad.push(format!("{tag}: {word} is too wide for the key facts")); }
        }
        for word in [msg::requests_person_also_known(), msg::requests_person_best_known(), msg::requests_person_credits(), msg::requests_person_library()] {
            if width(word, size::CAPTION) > about::LABEL_W { bad.push(format!("{tag}: {word} is too wide for the facts column")); }
        }
        for word in [msg::requests_person_library(), msg::requests_person_biography(), msg::requests_person_not_found()] {
            if FixtureMeasure.width_str(word, size::HEADLINE, true) > SCR_W - 2.0 * MARGIN_X { bad.push(format!("{tag}: {word} is too wide")); }
        }
        let bio = Bio { born: "2020-12-28".into(), died: "2021-12-28".into(), birthplace: "Pietermaritzburg, KwaZulu-Natal, South Africa".into(), known_for: "Production".into(), ..bio() };
        for fact in model::Ready::new(PersonPage { bio, credits: Vec::new(), art: None }, &FixtureMeasure).key_facts {
            let room = SCR_W - MARGIN_X - 452.0 - paint::LABEL_W;
            if width(&fact.value, size::LABEL) > room { bad.push(format!("{tag}: {} is too wide", fact.value)); }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}
