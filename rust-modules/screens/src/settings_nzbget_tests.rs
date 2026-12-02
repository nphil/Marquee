//! Settings > Integrations > NZBGet: typing, settling and sending the address and login, the test,
//! forgetting, the secrecy of the password and the fit of every string in every shipped language.
use super::*;
use plx_machine::present::Present;
use plx_platform::i18n::{language_on_this_thread_for_test, SHIPPED};

type Commands = Vec<crate::registry::PreferenceCmd>;

fn run(page: &mut NzbGetPage, f: impl FnOnce(&mut NzbGetPage, &mut Effects<'_, InnerHost>)) -> (Commands, Vec<bool>) {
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

fn poll(page: &mut NzbGetPage) -> (bool, Commands) {
    let mut moved = false;
    let (commands, _) = run(page, |p, fx| moved = p.poll(fx));
    (moved, commands)
}

fn type_in(page: &mut NzbGetPage, text: &str) {
    page.state.edit.as_mut().expect("a field is being typed").buf.edit_literal(&TextEdit::Commit(text.into()));
}

fn page_with(url: &str, username: &str, password_set: bool) -> NzbGetPage {
    let mut page = NzbGetPage::new(EntryId(0));
    page.state.url = url.into();
    page.state.username = username.into();
    page.state.password_set = password_set;
    page.rebuild();
    page
}

fn value(page: &NzbGetPage, id: NzId) -> Option<String> {
    let i = page.form.index_of_key(id.key())?;
    page.form.table.sections.iter().flat_map(|s| s.rows.iter()).nth(i).and_then(|r| r.value.clone())
}

fn status(page: &NzbGetPage) -> String {
    page.form.table.sections.iter().flat_map(|s| s.rows.iter()).find(|r| r.is_note()).map(|r| r.label.clone()).unwrap_or_default()
}

const HOME: &str = "http://192.168.1.50:6789";

#[test]
fn a_typed_address_settles_and_is_sent_as_one_edit() {
    let _guard = plx_base::testlock::serial();
    let mut page = page_with("", "", false);
    let (_, keyboard) = run(&mut page, |p, fx| p.begin_edit(NzId::Address, fx));
    assert_eq!(keyboard, [true], "the television's keyboard goes up");
    type_in(&mut page, "  http://192.168.1.50:6789/ ");
    let (commands, keyboard) = run(&mut page, |p, fx| p.finish_edit(true, fx));
    assert_eq!(keyboard, [false]);
    match commands.as_slice() {
        [crate::registry::PreferenceCmd::NzbGetLink { change, .. }] => assert_eq!(*change, NzbGetChange::Url(HOME.into())),
        _ => panic!("one link edit"),
    }
    assert_eq!(page.state.url, HOME, "the row shows it before the write answers");
}

#[test]
fn an_address_that_cannot_work_says_why_and_sends_nothing() {
    let _guard = plx_base::testlock::serial();
    let _en = language_on_this_thread_for_test(plx_platform::i18n::Preference::En);
    for (typed, problem, words) in [
        ("ftp://x.example.net", UrlProblem::Scheme, "must start with https://"),
        ("http://nzbget.example.net", UrlProblem::Plaintext, "only for addresses on your home network"),
        ("https://bad host", UrlProblem::Host, "not a valid address"),
    ] {
        let mut page = page_with("", "", false);
        run(&mut page, |p, fx| p.begin_edit(NzId::Address, fx));
        type_in(&mut page, typed);
        let (commands, _) = run(&mut page, |p, fx| p.finish_edit(true, fx));
        assert!(commands.is_empty(), "{typed}");
        assert_eq!(page.state.problem, Some(Problem::Url(problem)), "{typed}");
        assert!(status(&page).contains(words), "{typed}: {}", status(&page));
        assert!(page.state.url.is_empty());
        assert_eq!(page.state.edit.as_ref().unwrap().buf.text(), typed);
    }
}

#[test]
fn the_password_is_typed_as_dots_sent_once_and_never_shown_or_hashed() {
    let _guard = plx_base::testlock::serial();
    let secret = "hunter2-hunter2-hunter2";
    let mut page = page_with(HOME, "", false);
    let before = page.state.hash();
    run(&mut page, |p, fx| p.begin_edit(NzId::Password, fx));
    type_in(&mut page, secret);
    page.rebuild();
    let shown = value(&page, NzId::Password).unwrap();
    assert_eq!(shown.chars().filter(|c| *c == '\u{2022}').count(), MAX_DOTS.min(secret.len()), "{shown}");
    assert!(!shown.contains("hunter"), "the draft is dots");
    let mut probe = String::new();
    page.state.probe(&mut probe);
    assert!(!probe.contains("hunter"));
    let during = page.state.hash();
    assert_ne!(during, before, "typing is replay state, by length");
    let twin = {
        let mut twin = page_with(HOME, "", false);
        run(&mut twin, |p, fx| p.begin_edit(NzId::Password, fx));
        type_in(&mut twin, &"z".repeat(secret.len()));
        twin.state.hash()
    };
    assert_eq!(during, twin, "two passwords of one length hash alike: the password is not in the state");
    let (commands, _) = run(&mut page, |p, fx| p.finish_edit(true, fx));
    let [crate::registry::PreferenceCmd::NzbGetLink { change, .. }] = commands.as_slice() else { panic!("one password edit") };
    assert_eq!(*change, NzbGetChange::Password(secret.into()));
    assert!(!format!("{change:?}").contains("hunter"));
    assert!(page.state.password_set);
    assert_eq!(value(&page, NzId::Password).unwrap(), "\u{2022}".repeat(8), "after the edit the row only says one is set");
}

#[test]
fn a_user_name_is_shown_and_an_empty_login_field_clears_it() {
    let _guard = plx_base::testlock::serial();
    let mut page = page_with(HOME, "nzbget", true);
    assert_eq!(value(&page, NzId::Username).as_deref(), Some("nzbget"));
    run(&mut page, |p, fx| p.begin_edit(NzId::Username, fx));
    assert_eq!(page.state.edit.as_ref().unwrap().buf.text(), "nzbget", "the user name starts from what is stored");
    page.state.edit.as_mut().unwrap().buf.edit(&TextEdit::Clear);
    let (commands, _) = run(&mut page, |p, fx| p.finish_edit(true, fx));
    assert!(matches!(commands.as_slice(), [crate::registry::PreferenceCmd::NzbGetLink { change: NzbGetChange::Username(n), .. }] if n.is_empty()));
    assert!(page.state.username.is_empty());
    run(&mut page, |p, fx| p.begin_edit(NzId::Password, fx));
    let (commands, _) = run(&mut page, |p, fx| p.finish_edit(true, fx));
    assert!(matches!(commands.as_slice(), [crate::registry::PreferenceCmd::NzbGetLink { change: NzbGetChange::Password(p), .. }] if p.is_empty()));
    assert!(!page.state.password_set, "an empty password is no password");
}

#[test]
fn a_login_that_cannot_ride_in_a_header_is_refused() {
    let _guard = plx_base::testlock::serial();
    for (field, typed, problem) in [(NzId::Username, "na:me", Problem::Username), (NzId::Password, "bad\npass", Problem::Password)] {
        let mut page = page_with(HOME, "", false);
        run(&mut page, |p, fx| p.begin_edit(field, fx));
        type_in(&mut page, typed);
        let (commands, _) = run(&mut page, |p, fx| p.finish_edit(true, fx));
        assert!(commands.is_empty(), "{typed:?}");
        assert_eq!(page.state.problem, Some(problem));
        assert_eq!(page.state.edit.as_ref().unwrap().buf.text(), typed);
        assert!(!page.state.password_set && page.state.username.is_empty());
    }
}

#[test]
fn backing_out_sends_nothing_and_an_empty_address_changes_nothing() {
    let _guard = plx_base::testlock::serial();
    let mut page = page_with(HOME, "", true);
    run(&mut page, |p, fx| p.begin_edit(NzId::Address, fx));
    page.state.edit.as_mut().unwrap().buf.edit(&TextEdit::Clear);
    type_in(&mut page, "https://other.example.net");
    let (commands, keyboard) = run(&mut page, |p, fx| p.finish_edit(false, fx));
    assert!(commands.is_empty() && keyboard == [false]);
    assert_eq!(page.state.url, HOME);
    run(&mut page, |p, fx| p.begin_edit(NzId::Address, fx));
    page.state.edit.as_mut().unwrap().buf.edit(&TextEdit::Clear);
    let (commands, _) = run(&mut page, |p, fx| p.finish_edit(true, fx));
    assert!(commands.is_empty(), "nothing typed is nothing sent");
    assert_eq!(page.state.url, HOME);
}

#[test]
fn test_connection_needs_an_address_only_then_asks_and_reads_the_answer() {
    let _guard = plx_base::testlock::serial();
    let _en = language_on_this_thread_for_test(plx_platform::i18n::Preference::En);
    let mut none = page_with("", "name", true);
    let (commands, _) = run(&mut none, |p, fx| p.activate(NzId::Test.key().0, fx));
    assert!(commands.is_empty(), "no address, nothing to test");
    assert!(status(&none).starts_with("Not set up"));

    let mut page = page_with(HOME, "", false);
    assert!(status(&page).starts_with("Not tested yet"), "a server without a login is complete");
    let (commands, _) = run(&mut page, |p, fx| p.activate(NzId::Test.key().0, fx));
    let [crate::registry::PreferenceCmd::NzbGetTest { reply }] = commands.as_slice() else { panic!("one test") };
    assert!(status(&page).starts_with("Checking"));
    let (again, _) = run(&mut page, |p, fx| p.activate(NzId::Test.key().0, fx));
    assert!(again.is_empty(), "one test at a time");
    assert!(!poll(&mut page).0, "an unanswered test leaves the page alone");
    reply.send(Ok("24.4".into())).unwrap();
    assert!(poll(&mut page).0);
    assert_eq!(status(&page), "Connected \u{b7} NZBGet 24.4. Download progress and time left now update live.");
}

#[test]
fn each_way_a_test_can_fail_has_its_own_words() {
    let _guard = plx_base::testlock::serial();
    let _en = language_on_this_thread_for_test(plx_platform::i18n::Preference::En);
    let words = |answer: Result<String, NzbError>| {
        let mut page = page_with(HOME, "", false);
        let (commands, _) = run(&mut page, |p, fx| p.activate(NzId::Test.key().0, fx));
        let [crate::registry::PreferenceCmd::NzbGetTest { reply }] = commands.as_slice() else { panic!("one test") };
        reply.send(answer).unwrap();
        assert!(poll(&mut page).0);
        status(&page)
    };
    assert!(words(Err(NzbError::Unreachable)).starts_with("Can't reach NZBGet"));
    assert!(words(Err(NzbError::Failed)).starts_with("Can't reach NZBGet"));
    assert!(words(Err(NzbError::Refused)).starts_with("NZBGet refused the login"));
    assert!(words(Err(NzbError::NotNzbGet)).starts_with("That is not NZBGet"));
    // a refused start (the sender dropped) reads as not reachable
    let mut page = page_with(HOME, "", false);
    let (commands, _) = run(&mut page, |p, fx| p.activate(NzId::Test.key().0, fx));
    drop(commands);
    assert!(poll(&mut page).0);
    assert!(status(&page).starts_with("Can't reach NZBGet"));
}

#[test]
fn forgetting_takes_two_presses_and_empties_the_whole_link() {
    let _guard = plx_base::testlock::serial();
    let mut page = page_with(HOME, "name", true);
    let (commands, _) = run(&mut page, |p, fx| p.activate(NzId::Forget.key().0, fx));
    assert!(commands.is_empty() && page.state.armed, "the first OK arms the row");
    let (commands, _) = run(&mut page, |p, fx| p.activate(NzId::Forget.key().0, fx));
    assert!(matches!(commands.as_slice(), [crate::registry::PreferenceCmd::NzbGetLink { change: NzbGetChange::Forget, .. }]));
    assert!(page.state.url.is_empty() && page.state.username.is_empty() && !page.state.password_set && !page.state.armed);
    assert!(page.form.index_of_key(NzId::Forget.key()).is_none(), "nothing left to forget");
    let mut page = page_with(HOME, "name", true);
    run(&mut page, |p, fx| p.activate(NzId::Forget.key().0, fx));
    run(&mut page, |p, fx| p.activate(NzId::Test.key().0, fx));
    assert!(!page.state.armed, "another row disarms it");
}

#[test]
fn the_page_asks_for_the_stored_link_adopts_the_answer_and_reads_again_after_a_write() {
    let _guard = plx_base::testlock::serial();
    let mut page = NzbGetPage::new(EntryId(0));
    assert!(page.state.url.is_empty() && !page.state.password_set, "nothing is shown before the answer");
    let (commands, _) = run(&mut page, |p, fx| p.ask_read(fx));
    let [crate::registry::PreferenceCmd::NzbGetRead { reply }] = commands.as_slice() else { panic!("one read") };
    page.state.probe = Probe::Connected("24".into());
    reply.send((HOME.into(), "name".into(), true)).unwrap();
    assert!(poll(&mut page).0);
    assert_eq!((page.state.url.as_str(), page.state.username.as_str(), page.state.password_set), (HOME, "name", true));
    assert_eq!(page.state.probe, Probe::Idle, "a different link has not been tested");

    run(&mut page, |p, fx| p.begin_edit(NzId::Username, fx));
    type_in(&mut page, "x");
    let (commands, _) = run(&mut page, |p, fx| p.finish_edit(true, fx));
    let [crate::registry::PreferenceCmd::NzbGetLink { reply, .. }] = commands.as_slice() else { panic!("one edit") };
    let (moved, out) = poll(&mut page);
    assert!(!moved && out.is_empty(), "an unanswered write asks nothing more");
    reply.send(true).unwrap();
    let (_, out) = poll(&mut page);
    assert!(out.iter().any(|c| matches!(c, crate::registry::PreferenceCmd::NzbGetRead { .. })), "the read follows");
}

#[test]
fn the_summary_names_the_host_once_an_address_is_set() {
    let _guard = plx_base::testlock::serial();
    let _en = language_on_this_thread_for_test(plx_platform::i18n::Preference::En);
    let link = NzbGetLink { url: "http://nas.local:6789".into(), ..NzbGetLink::default() };
    assert_eq!(summary(&link), "nas.local:6789", "a server without a login is complete");
    assert_eq!(summary(&NzbGetLink::default()), "Not set up");
}

/// **Every string fits, in every shipped language**: the rows in each state the page can be in, and
/// the status line under them.
#[test]
fn every_nzbget_string_fits_in_every_language() {
    let _guard = plx_base::testlock::serial();
    let layout = RouteLayout::screen();
    let probes = [
        Probe::Idle, Probe::Testing, Probe::Connected("24.4".into()), Probe::Failed(NzbError::Unreachable),
        Probe::Failed(NzbError::Refused), Probe::Failed(NzbError::NotNzbGet),
    ];
    let problems = [
        None, Some(Problem::Username), Some(Problem::Password), Some(Problem::Url(UrlProblem::Scheme)),
        Some(Problem::Url(UrlProblem::Host)), Some(Problem::Url(UrlProblem::Plaintext)),
    ];
    let mut out = Vec::new();
    for language in SHIPPED {
        let _lang = language_on_this_thread_for_test(language);
        let tag = language.tag();
        for (url, username, password_set) in [("", "", false), (HOME, "", false), ("https://nzbget.example.net", "a-long-user-name", true)] {
            let stored = Stored { url, username, password_set };
            for probe in &probes {
                for problem in problems {
                    for armed in [false, true] {
                        let status = status_text(!url.is_empty(), problem, probe);
                        let mut page = FormTable::<NzId, NzId, SettingsPage>::new(crate::registry::BAND);
                        page.table.compact = false;
                        page.set(nzbget_form(stored, None, armed, &status), None);
                        out.extend(page.table.app_fit_failures(layout.sectioned_table().w, &format!("{tag} nzbget {url:?} {probe:?} {problem:?} {armed}")));
                    }
                }
            }
        }
        // typing: the longest draft the row shows
        let mut page = FormTable::<NzId, NzId, SettingsPage>::new(crate::registry::BAND);
        page.table.compact = false;
        let none = Stored { url: "", username: "", password_set: false };
        page.set(nzbget_form(none, Some((NzId::Password, &"\u{2022}".repeat(MAX_DOTS))), false, ""), None);
        out.extend(page.table.app_fit_failures(layout.sectioned_table().w, &format!("{tag} nzbget typing a password")));
    }
    plx_ui::table::assert_no_fit_failures(&out);
}
