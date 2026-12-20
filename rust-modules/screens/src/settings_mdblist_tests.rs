//! Settings > Integrations > MDBList: the switch, the key, the test, forgetting and the fit of every
//! string in every shipped language.
use super::*;
use plx_machine::present::Present;
use plx_platform::i18n::{language_on_this_thread_for_test, SHIPPED};

type Commands = Vec<crate::registry::PreferenceCmd>;

fn run(page: &mut MdblistPage, f: impl FnOnce(&mut MdblistPage, &mut Effects<'_, InnerHost>)) -> (Commands, Vec<bool>) {
    let mut out = Vec::new();
    let mut present = Present::new();
    let mut fx = Effects::new(&mut out, MachineId::Instance(InstanceId(0)), &mut present);
    f(page, &mut fx);
    let mut commands = Vec::new();
    let mut keyboard = Vec::new();
    for event in out {
        match event.fx {
            Fx::App(AppFx::Preferences(command)) => commands.push(command),
            Fx::Deliver(_, Delivery::Keyboard { up }) => keyboard.push(up),
            _ => {}
        }
    }
    (commands, keyboard)
}

fn poll(page: &mut MdblistPage) -> (bool, Commands) {
    let mut moved = false;
    let (commands, _) = run(page, |p, fx| moved = p.poll(fx));
    (moved, commands)
}

fn type_in(page: &mut MdblistPage, text: &str) {
    page.state.edit.as_mut().expect("the key is being typed").buf.edit(&TextEdit::Commit(text.into()));
}

fn page_with(has_key: bool, enabled: bool) -> MdblistPage {
    let mut page = MdblistPage::new(EntryId(0));
    page.state.has_key = has_key;
    page.state.enabled = enabled;
    page.rebuild();
    page
}

fn status(page: &MdblistPage) -> String {
    page.form.table.sections.iter().flat_map(|s| s.rows.iter()).filter(|r| r.is_note()).last().map(|r| r.label.clone()).unwrap_or_default()
}

fn account() -> Account {
    Account { name: "Sam Taylor".into(), daily: 1000, used: 42, own_lists: 4, external_lists: 1 }
}

#[test]
fn turning_it_on_without_a_key_does_not_supply_one() {
    let _guard = plx_base::testlock::serial();
    let _en = language_on_this_thread_for_test(plx_platform::i18n::Preference::En);
    let mut page = page_with(false, false);
    let (commands, _) = run(&mut page, |p, fx| p.activate(MdId::Enabled.key().0, fx));
    assert!(matches!(commands.as_slice(), [crate::registry::PreferenceCmd::MdblistLink { change: MdbListChange::Enabled(true), .. }]));
    assert!(page.state.enabled && !page.state.has_key);
    assert!(status(&page).contains("key"));
}

#[test]
fn a_typed_key_is_trimmed_and_sent_as_one_edit() {
    let _guard = plx_base::testlock::serial();
    let mut page = page_with(false, true);
    let (_, keyboard) = run(&mut page, |p, fx| p.begin_edit(Target::Key, fx));
    assert_eq!(keyboard, [true], "the television's keyboard goes up");
    type_in(&mut page, "  AbC123xyz9  ");
    let (commands, keyboard) = run(&mut page, |p, fx| p.finish_edit(true, fx));
    assert_eq!(keyboard, [false]);
    assert!(matches!(commands.as_slice(), [crate::registry::PreferenceCmd::MdblistLink { change: MdbListChange::Key(k), .. }] if k == "AbC123xyz9"));
    assert!(page.state.has_key && page.state.edit.is_none() && !page.state.problem);
}

#[test]
fn a_key_with_other_characters_says_so_and_sends_nothing() {
    let _guard = plx_base::testlock::serial();
    let _en = language_on_this_thread_for_test(plx_platform::i18n::Preference::En);
    for typed in ["two words", "key=1&x=2", "ключ"] {
        let mut page = page_with(false, true);
        run(&mut page, |p, fx| p.begin_edit(Target::Key, fx));
        type_in(&mut page, typed);
        let (commands, _) = run(&mut page, |p, fx| p.finish_edit(true, fx));
        assert!(commands.is_empty(), "{typed}");
        assert!(page.state.problem && page.state.edit.is_some() && !page.state.has_key, "{typed}");
        assert!(status(&page).contains("letters and digits"));
    }
}

#[test]
fn backing_out_sends_nothing() {
    let _guard = plx_base::testlock::serial();
    let mut page = page_with(true, true);
    run(&mut page, |p, fx| p.begin_edit(Target::Key, fx));
    type_in(&mut page, "abc");
    let (commands, keyboard) = run(&mut page, |p, fx| p.finish_edit(false, fx));
    assert!(commands.is_empty() && keyboard == [false]);
    assert!(page.state.edit.is_none() && page.state.has_key);
}

#[test]
fn the_test_needs_a_key_and_a_settled_write() {
    let _guard = plx_base::testlock::serial();
    let mut page = page_with(false, true);
    let (commands, _) = run(&mut page, |p, fx| p.activate(MdId::Test.key().0, fx));
    assert!(commands.is_empty(), "no key, nothing to ask");
    let mut page = page_with(true, true);
    run(&mut page, |p, fx| p.activate(MdId::Enabled.key().0, fx));
    let (commands, _) = run(&mut page, |p, fx| p.activate(MdId::Test.key().0, fx));
    assert!(commands.is_empty(), "the write is not durable yet");
}

#[test]
fn a_test_answer_is_shown_and_a_failure_says_why() {
    let _guard = plx_base::testlock::serial();
    let _en = language_on_this_thread_for_test(plx_platform::i18n::Preference::En);
    let mut page = page_with(true, true);
    let (commands, _) = run(&mut page, |p, fx| p.activate(MdId::Test.key().0, fx));
    let [crate::registry::PreferenceCmd::MdblistTest { reply }] = commands.as_slice() else { panic!("one test") };
    assert_eq!(page.state.probe, Probe::Testing);
    reply.send(Ok(account())).unwrap();
    poll(&mut page);
    assert!(status(&page).contains("Sam Taylor") && status(&page).contains("42 of 1000"), "{}", status(&page));
    for (fault, words) in [(Fault::Key, "refused"), (Fault::Limit, "used up"), (Fault::Down, "could not be reached")] {
        let mut page = page_with(true, true);
        let (commands, _) = run(&mut page, |p, fx| p.activate(MdId::Test.key().0, fx));
        let [crate::registry::PreferenceCmd::MdblistTest { reply }] = commands.as_slice() else { panic!("one test") };
        reply.send(Err(fault)).unwrap();
        poll(&mut page);
        assert_eq!(page.state.probe, Probe::Failed(fault));
        assert!(status(&page).contains(words), "{fault:?}: {}", status(&page));
    }
}

#[test]
fn a_test_the_app_could_not_start_reads_as_unreachable() {
    let _guard = plx_base::testlock::serial();
    let mut page = page_with(true, true);
    let (commands, _) = run(&mut page, |p, fx| p.activate(MdId::Test.key().0, fx));
    drop(commands);
    poll(&mut page);
    assert_eq!(page.state.probe, Probe::Failed(Fault::Down));
}

#[test]
fn forgetting_takes_two_presses_and_clears_the_page() {
    let _guard = plx_base::testlock::serial();
    let mut page = page_with(true, true);
    let (commands, _) = run(&mut page, |p, fx| p.activate(MdId::Forget.key().0, fx));
    assert!(commands.is_empty() && page.state.armed == Some(MdId::Forget), "the first press only arms it");
    let (commands, _) = run(&mut page, |p, fx| p.activate(MdId::Forget.key().0, fx));
    assert!(matches!(commands.as_slice(), [crate::registry::PreferenceCmd::MdblistLink { change: MdbListChange::Forget, .. }]));
    assert!(!page.state.has_key && !page.state.enabled && page.state.armed.is_none());
}

#[test]
fn a_durable_write_is_followed_by_a_read_of_what_is_stored() {
    let _guard = plx_base::testlock::serial();
    let mut page = page_with(true, false);
    let (commands, _) = run(&mut page, |p, fx| p.activate(MdId::Enabled.key().0, fx));
    let [crate::registry::PreferenceCmd::MdblistLink { reply, .. }] = commands.as_slice() else { panic!("one edit") };
    let (moved, out) = poll(&mut page);
    assert!(!moved && out.is_empty(), "an unanswered write asks nothing more");
    reply.send(true).unwrap();
    let (_, out) = poll(&mut page);
    let Some(crate::registry::PreferenceCmd::MdblistRead { reply }) = out.into_iter().next() else { panic!("the read follows") };
    reply.send(crate::registry::MdblistRead { has_key: false, enabled: true, lists: Vec::new() }).unwrap();
    let (moved, _) = poll(&mut page);
    assert!(moved && !page.state.has_key && page.state.enabled, "the page shows what is stored");
}

#[test]
fn the_root_row_opens_the_page() {
    let _guard = plx_base::testlock::serial();
    let mut form = FormTable::<RootId, Action, SettingsPage>::new(crate::registry::BAND);
    form.table.compact = false;
    form.set(root_form(&RootInputs {
        signed_in: true, multi_user: false, library_count: 0, auto_sign_in: false, trailer_autoplay: true, spoiler_protection: false,
        resolution: plx_plex::plex::session::UiResolution::Auto, resolution_offered: false,
        language: plx_platform::i18n::Preference::System,
        under_posters: plx_plex::plex::session::UnderPosters::DEFAULT, plaintext: Vec::new(),
        subtitle_preset: plx_plex::plex::session::LookPreset::Marquee,
        bazarr: plx_plex::plex::session::BazarrLink::default(),
        seerr: plx_plex::plex::session::SeerrLink::default(),
        nzbget: Default::default(),
        yattee: Default::default(),
        mray: Default::default(),
        arr: Default::default(),
        trace: plx_platform::playback_trace::Status::Off,
    }), None);
    let i = form.index_of_key(RootId::Mdblist.key()).expect("the row is on a signed-in root");
    assert_eq!(form.activate(i), Some(plx_ui::form::Activation::Push(SettingsPage::Mdblist)));
}

/// **Every string fits, in every shipped language**: the rows in each state the page can be in, and
/// the status line under them.
#[test]
fn every_mdblist_string_fits_in_every_language() {
    let _guard = plx_base::testlock::serial();
    let layout = RouteLayout::screen();
    let probes = [
        Probe::Idle, Probe::Testing, Probe::Connected(account()),
        Probe::Failed(Fault::Key), Probe::Failed(Fault::Limit), Probe::Failed(Fault::Down),
    ];
    let notes = [
        ListNote::None, ListNote::Adding, ListNote::Added("A list with a rather long name that goes on and on".into()),
        ListNote::Failed(AddError::NotAList), ListNote::Failed(AddError::Already), ListNote::Failed(AddError::Missing),
        ListNote::Failed(AddError::Full { own: true, allowed: 4 }), ListNote::Failed(AddError::Full { own: false, allowed: 1 }),
        ListNote::Failed(AddError::Mdblist(Fault::Key)), ListNote::Failed(AddError::Mdblist(Fault::Limit)), ListNote::Failed(AddError::Mdblist(Fault::Down)),
    ];
    let lists = [
        ListEntry { key: "a-user-name-of-some-length/a-list-slug-that-is-long".into(), name: "Top Watched Movies of The Week / Over 60 on IMDb and more".into(), own: false },
        ListEntry { key: "7".into(), name: "Mine".into(), own: true },
    ];
    let mut out = Vec::new();
    for language in SHIPPED {
        let _lang = language_on_this_thread_for_test(language);
        let tag = language.tag();
        for (has_key, enabled) in [(false, false), (false, true), (true, false), (true, true)] {
            for probe in &probes {
                for problem in [false, true] {
                    for armed in [None, Some(MdId::Forget), Some(MdId::List(0))] {
                        let words = status_text(has_key, enabled, problem, probe, &ListNote::None);
                        let mut page = FormTable::<MdId, MdId, SettingsPage>::new(crate::registry::BAND);
                        page.table.compact = false;
                        page.set(mdblist_form(has_key, enabled, None, armed, &lists, &words), None);
                        out.extend(page.table.app_fit_failures(layout.sectioned_table().w, &format!("{tag} mdblist {has_key} {enabled} {probe:?} {problem} {armed:?}")));
                    }
                }
            }
        }
        for note in &notes {
            let words = status_text(true, true, false, &Probe::Idle, note);
            let mut page = FormTable::<MdId, MdId, SettingsPage>::new(crate::registry::BAND);
            page.table.compact = false;
            page.set(mdblist_form(true, true, None, None, &lists, &words), None);
            out.extend(page.table.app_fit_failures(layout.sectioned_table().w, &format!("{tag} mdblist list note {note:?}")));
        }
        for typing in [(Target::Key, "abcdEFGH1234abcdEFGH1234x"), (Target::List, "https://mdblist.com/lists/some-user/some-list-name")] {
            let mut page = FormTable::<MdId, MdId, SettingsPage>::new(crate::registry::BAND);
            page.table.compact = false;
            page.set(mdblist_form(true, true, Some(typing), None, &lists, ""), None);
            out.extend(page.table.app_fit_failures(layout.sectioned_table().w, &format!("{tag} mdblist typing {:?}", typing.0)));
        }
    }
    plx_ui::table::assert_no_fit_failures(&out);
}

fn with_lists(lists: &[(&str, &str, bool)]) -> MdblistPage {
    let mut page = page_with(true, true);
    page.state.lists = lists.iter().map(|(key, name, own)| ListEntry { key: (*key).into(), name: (*name).into(), own: *own }).collect();
    page.rebuild();
    page
}

#[test]
fn the_lists_show_only_while_mdblist_is_on_with_a_key_and_the_limit_is_stated() {
    let _guard = plx_base::testlock::serial();
    let _en = language_on_this_thread_for_test(plx_platform::i18n::Preference::En);
    let labels = |page: &MdblistPage| page.form.table.sections.iter().flat_map(|s| s.rows.iter()).map(|r| r.label.clone()).collect::<Vec<_>>();
    let mut page = with_lists(&[("a/b", "Staff picks", false)]);
    let shown = labels(&page);
    assert!(shown.contains(&"Staff picks".to_string()) && shown.contains(&"Add a list".to_string()), "{shown:?}");
    assert!(shown.iter().any(|l| l.contains("1 list by another user") && l.contains("4 of its own")), "the free plan's limit is on the page: {shown:?}");
    page.state.enabled = false;
    page.rebuild();
    assert!(!labels(&page).contains(&"Add a list".to_string()), "no lists section while MDBList is off");
}

#[test]
fn a_typed_list_is_checked_for_shape_then_sent_and_its_answer_is_shown() {
    let _guard = plx_base::testlock::serial();
    let _en = language_on_this_thread_for_test(plx_platform::i18n::Preference::En);
    let mut page = with_lists(&[]);
    run(&mut page, |p, fx| p.begin_edit(Target::List, fx));
    type_in(&mut page, "two words");
    let (commands, _) = run(&mut page, |p, fx| p.finish_edit(true, fx));
    assert!(commands.is_empty(), "what is no list's address costs no call");
    assert!(page.state.edit.is_some() && status(&page).contains("not a list"), "{}", status(&page));
    page.state.edit.as_mut().unwrap().buf.edit(&TextEdit::Clear);
    type_in(&mut page, " https://mdblist.com/lists/a/b/ ");
    let (commands, _) = run(&mut page, |p, fx| p.finish_edit(true, fx));
    let [crate::registry::PreferenceCmd::MdblistAddList { typed, reply }] = commands.as_slice() else { panic!("one add") };
    assert_eq!(typed, "https://mdblist.com/lists/a/b/");
    assert!(status(&page).contains("Adding"));
    reply.send(Ok(ListEntry { key: "a/b".into(), name: "Staff picks".into(), own: false })).unwrap();
    let (_, out) = poll(&mut page);
    assert!(status(&page).contains("Added Staff picks"), "{}", status(&page));
    let Some(crate::registry::PreferenceCmd::MdblistRead { reply }) = out.into_iter().next() else { panic!("the stored lists are read again") };
    reply.send(crate::registry::MdblistRead { has_key: true, enabled: true, lists: vec![ListEntry { key: "a/b".into(), name: "Staff picks".into(), own: false }] }).unwrap();
    poll(&mut page);
    assert_eq!(page.state.lists.len(), 1);
}

#[test]
fn a_full_plan_says_which_kind_of_list_it_is_full_of() {
    let _guard = plx_base::testlock::serial();
    let _en = language_on_this_thread_for_test(plx_platform::i18n::Preference::En);
    for (error, words) in [
        (AddError::Full { own: false, allowed: 1 }, "of other users' lists"),
        (AddError::Full { own: true, allowed: 4 }, "of your own lists"),
        (AddError::Missing, "no public list"),
        (AddError::Already, "already"),
    ] {
        let mut page = with_lists(&[]);
        run(&mut page, |p, fx| p.begin_edit(Target::List, fx));
        type_in(&mut page, "a/b");
        let (commands, _) = run(&mut page, |p, fx| p.finish_edit(true, fx));
        let [crate::registry::PreferenceCmd::MdblistAddList { reply, .. }] = commands.as_slice() else { panic!("one add") };
        reply.send(Err(error)).unwrap();
        poll(&mut page);
        assert!(status(&page).contains(words), "{error:?}: {}", status(&page));
    }
}

#[test]
fn removing_a_list_takes_two_presses_and_sends_its_address() {
    let _guard = plx_base::testlock::serial();
    let mut page = with_lists(&[("a/b", "One", false), ("7", "Two", true)]);
    let (commands, _) = run(&mut page, |p, fx| p.activate(MdId::List(1).key().0, fx));
    assert!(commands.is_empty() && page.state.armed == Some(MdId::List(1)), "the first press only arms it");
    let (commands, _) = run(&mut page, |p, fx| p.activate(MdId::List(1).key().0, fx));
    assert!(matches!(commands.as_slice(), [crate::registry::PreferenceCmd::MdblistLink { change: MdbListChange::RemoveList(key), .. }] if key == "7"));
    assert_eq!(page.state.lists.iter().map(|l| l.key.as_str()).collect::<Vec<_>>(), ["a/b"]);
    // a press on another row disarms
    let mut page = with_lists(&[("a/b", "One", false), ("7", "Two", true)]);
    run(&mut page, |p, fx| p.activate(MdId::List(0).key().0, fx));
    let (commands, _) = run(&mut page, |p, fx| p.activate(MdId::List(1).key().0, fx));
    assert!(commands.is_empty() && page.state.armed == Some(MdId::List(1)));
}
