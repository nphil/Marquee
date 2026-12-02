//! Discover with MDBList: the rows of the viewer's lists, the score floors and what happens to both when
//! MDBList stops working.
use super::cards_harness::{app, browses, title, watched, with_fx, Harness};
use super::layer::Value;
use super::refine::Source;
use super::*;
use plx_plex::plex::mdblist::{Fault, Floors, MdbError, Setup};
use plx_plex::plex::mdblist_lists::{ListError, ListPage};
use plx_plex::plex::seerr::{Rules, SeerrError};
use plx_plex::plex::session::{ListEntry, Signal, TitleFeedback};
use plx_machine::machine::Stamped;
use cards_harness::ReqHost;

fn list(key: &str, name: &str) -> ListEntry {
    ListEntry { key: key.into(), name: name.into(), own: false }
}

fn setup(lists: &[ListEntry]) -> Setup {
    Setup { ready: true, fault: None, lists: lists.to_vec() }
}

/// The pages of lists the page asked for in `out`: address and first entry.
fn list_reads(out: &[Stamped<ReqHost>]) -> Vec<(String, u32)> {
    app(out)
        .into_iter()
        .filter_map(|a| match a {
            AppFx::Requests(RequestsCmd::List { key, skip, .. }) => Some((key.clone(), *skip)),
            _ => None,
        })
        .collect()
}

/// The driver's answer to MDBList's state, and a frame to act on it.
fn hear(h: &mut Harness, setup: Setup) -> Vec<Stamped<ReqHost>> {
    h.screen.receive(RequestsReply::Mdblist(setup));
    h.tick_at(1000)
}

fn page(ids: &[u32], more: bool) -> RequestsReply {
    RequestsReply::List {
        key: "a/b".into(),
        skip: 0,
        result: Ok(ListPage { titles: ids.iter().map(|id| title(*id)).collect(), read: ids.len() as u32, more }),
    }
}

fn tmdbs(h: &Harness, row: usize) -> Vec<u32> {
    h.screen.rows[row].cards.iter().map(|c| c.tmdb).collect()
}

#[test]
fn a_row_for_each_list_appears_only_while_mdblist_is_usable() {
    let mut h = Harness::new(vec![1]);
    let lists = [list("a/b", "Staff picks"), list("7", "Mine")];
    assert_eq!(h.screen.rows.len(), Lane::BROWSE.len(), "no list rows before MDBList says so");

    let out = hear(&mut h, Setup { ready: false, fault: None, lists: lists.to_vec() });
    assert!(list_reads(&out).is_empty() && h.screen.rows.len() == Lane::BROWSE.len(), "switched off: no rows");
    let out = hear(&mut h, Setup { ready: true, fault: Some(Fault::Down), lists: lists.to_vec() });
    assert!(list_reads(&out).is_empty() && h.screen.rows.len() == Lane::BROWSE.len(), "failing: no rows");

    let out = hear(&mut h, setup(&lists));
    assert_eq!(list_reads(&out), [("a/b".to_string(), 0), ("7".to_string(), 0)], "each row asks for its first page");
    assert_eq!(h.screen.rows.len(), Lane::BROWSE.len() + 2);
    assert_eq!(h.screen.rows[Lane::BROWSE.len()].heading().to_str(), Ok("Staff picks"));

    let out = hear(&mut h, setup(&lists));
    assert!(list_reads(&out).is_empty(), "the same lists again change nothing");

    let out = hear(&mut h, setup(&lists[1..]));
    assert_eq!(list_reads(&out), [("7".to_string(), 0)]);
    assert_eq!(h.screen.rows.len(), Lane::BROWSE.len() + 1, "a list taken off its row is gone");
    hear(&mut h, Setup::default());
    assert_eq!(h.screen.rows.len(), Lane::BROWSE.len(), "MDBList switched off takes every list row away");
}

#[test]
fn a_list_row_hides_what_was_watched_and_what_is_not_interesting() {
    let mut h = Harness::new(vec![1]);
    hear(&mut h, setup(&[list("a/b", "Staff picks")]));
    let row = Lane::BROWSE.len();
    h.screen.receive(watched([2]));
    assert!(h.screen.receive(page(&[1, 2, 3, 4], false)));
    assert_eq!(tmdbs(&h, row), [1, 3, 4], "a title already watched is not listed");

    let mut record = TitleFeedback::default();
    record.record(3, Kind::Movie, Signal::NotInterested, 10);
    h.screen.receive(RequestsReply::Ready { rules: Rules::default(), art: None, feedback: record });
    assert_eq!(tmdbs(&h, row), [1, 4], "nor one the viewer is not interested in");
}

#[test]
fn a_later_page_follows_the_first_and_a_failed_one_fails_only_its_row() {
    let mut h = Harness::new(vec![1]);
    hear(&mut h, setup(&[list("a/b", "One"), list("c/d", "Two")]));
    let row = Lane::BROWSE.len();
    h.screen.receive(page(&[1, 2], true));
    assert_eq!(tmdbs(&h, row), [1, 2]);
    assert_eq!(h.screen.rows[row].skip, 2, "the next page starts after what this one read");
    let out = with_fx(&mut h, |s, fx| s.want(Lane::List(0), fx));
    assert_eq!(list_reads(&out), [("a/b".to_string(), 2)]);

    let gone = RequestsReply::List { key: "c/d".into(), skip: 0, result: Err(ListError::Mdblist(MdbError::NotFound)) };
    h.screen.receive(gone);
    h.tick_at(2000);
    assert_eq!(h.screen.rows.len(), Lane::BROWSE.len() + 2, "a list that is gone does not stop MDBList");
    assert!(h.screen.rows[row + 1].failed && h.screen.rows[row + 1].cards.is_empty());
    assert!(!h.screen.rows[row].failed);

    let seerr = RequestsReply::List { key: "a/b".into(), skip: 2, result: Err(ListError::Seerr(SeerrError::Unreachable)) };
    h.screen.receive(seerr);
    assert_eq!(h.screen.rows.len(), Lane::BROWSE.len() + 2, "nor does a trouble of Seerr's");
}

#[test]
fn a_refusal_of_mdblist_as_a_whole_takes_its_rows_and_floors_away() {
    let mut h = Harness::new(vec![1]);
    hear(&mut h, setup(&[list("a/b", "One")]));
    h.step_fx(ScreenEvent::Activate(REFINE));
    h.choose(Value::Open(super::refine::Pane::Floor(Source::Imdb)));
    let out = h.choose(Value::Floor(Source::Imdb, Some(75)));
    let reads = browses(&out);
    let [(filter, _, 1, _)] = reads.as_slice() else { panic!("a floor restarts the listing: {reads:?}") };
    assert_eq!(filter.floors, Floors { imdb: Some(75), ..Floors::default() });

    let key = RequestsReply::List { key: "a/b".into(), skip: 0, result: Err(ListError::Mdblist(MdbError::Forbidden)) };
    h.screen.receive(key);
    h.tick_at(3000);
    assert_eq!(h.screen.rows.len(), Lane::BROWSE.len() + 1, "a private list is its own row's trouble");
    assert!(h.screen.mdblist.usable() && !h.screen.browse.floors.is_empty());

    let down = RequestsReply::List { key: "a/b".into(), skip: 0, result: Err(ListError::Mdblist(MdbError::BadKey)) };
    h.screen.receive(down);
    let out = h.tick_at(4000);
    assert_eq!(h.screen.rows.len(), Lane::BROWSE.len(), "the key refused: no list rows");
    assert!(h.screen.browse.floors.is_empty(), "nor floors");
    assert!(browses(&out).iter().all(|(filter, ..)| filter.floors.is_empty()), "the listing is read again without them");
}

#[test]
fn the_score_rows_of_the_refine_sheet_show_only_while_mdblist_is_usable() {
    let mut h = Harness::new(vec![1]);
    let rows = |h: &Harness| h.screen.pane_rows(super::refine::Pane::Main, (None, None)).acts.iter().filter(|a| matches!(a, Value::Open(super::refine::Pane::Floor(_)))).count();
    assert_eq!(rows(&h), 0);
    h.screen.mdblist = setup(&[]);
    assert_eq!(rows(&h), Source::ALL.len());
    h.screen.mdblist.fault = Some(Fault::Limit);
    assert_eq!(rows(&h), 0);
}
