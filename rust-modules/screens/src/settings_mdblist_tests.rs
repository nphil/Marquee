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
    page.form.table.sections.iter().flat_map(|s| s.rows.iter()).find(|r| r.is_note()).map(|r| r.label.clone()).unwrap_or_default()
}

fn account() -> Account {
    Account { name: "Sam Taylor".into(), daily: 1000, used: 42 }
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
    let (_, keyboard) = run(&mut page, |p, fx| p.begin_edit(fx));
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
        run(&mut page, |p, fx| p.begin_edit(fx));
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
    run(&mut page, |p, fx| p.begin_edit(fx));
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
    assert!(commands.is_empty() && page.state.armed, "the first press only arms it");
    let (commands, _) = run(&mut page, |p, fx| p.activate(MdId::Forget.key().0, fx));
    assert!(matches!(commands.as_slice(), [crate::registry::PreferenceCmd::MdblistLink { change: MdbListChange::Forget, .. }]));
    assert!(!page.state.has_key && !page.state.enabled && !page.state.armed);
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
    reply.send((false, true)).unwrap();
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
    let mut out = Vec::new();
    for language in SHIPPED {
        let _lang = language_on_this_thread_for_test(language);
        let tag = language.tag();
        for (has_key, enabled) in [(false, false), (false, true), (true, false), (true, true)] {
            for probe in &probes {
                for problem in [false, true] {
                    for armed in [false, true] {
                        let words = status_text(has_key, enabled, problem, probe);
                        let mut page = FormTable::<MdId, MdId, SettingsPage>::new(crate::registry::BAND);
                        page.table.compact = false;
                        page.set(mdblist_form(has_key, enabled, None, armed, &words), None);
                        out.extend(page.table.app_fit_failures(layout.sectioned_table().w, &format!("{tag} mdblist {has_key} {enabled} {probe:?} {problem} {armed}")));
                    }
                }
            }
        }
        let mut page = FormTable::<MdId, MdId, SettingsPage>::new(crate::registry::BAND);
        page.table.compact = false;
        page.set(mdblist_form(false, false, Some("abcdEFGH1234abcdEFGH1234x"), false, ""), None);
        out.extend(page.table.app_fit_failures(layout.sectioned_table().w, &format!("{tag} mdblist typing")));
    }
    plx_ui::table::assert_no_fit_failures(&out);
}
