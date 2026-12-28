//! Settings > Integrations > M-Ray: the switch, the address, the status and indicator rows, the
//! secrecy of the token and the fit of every string in every shipped language.
use super::*;
use plx_machine::present::Present;
use plx_platform::i18n::{language_on_this_thread_for_test, SHIPPED};
use plx_plex::plex::mray::Amazon;

type Commands = Vec<crate::registry::PreferenceCmd>;

fn run(page: &mut MrayPage, f: impl FnOnce(&mut MrayPage, &mut Effects<'_, InnerHost>)) -> (Commands, Vec<bool>) {
    let mut out = Vec::new();
    let mut present = Present::new();
    let mut fx = Effects::new(&mut out, MachineId::Instance(InstanceId(0)), &mut present);
    f(page, &mut fx);
    let (mut commands, mut keyboard) = (Vec::new(), Vec::new());
    for event in out {
        match event.fx {
            Fx::App(AppFx::Preferences(command)) => commands.push(command),
            Fx::Deliver(_, Delivery::Keyboard { up }) => keyboard.push(up),
            _ => {}
        }
    }
    (commands, keyboard)
}

fn poll(page: &mut MrayPage) -> (bool, Commands) {
    let mut moved = false;
    let (commands, _) = run(page, |p, fx| moved = p.poll(fx));
    (moved, commands)
}

fn page_with(url: &str, token_set: bool, enabled: bool) -> MrayPage {
    let mut page = MrayPage::new(EntryId(0));
    page.state.url = url.into();
    page.state.token_set = token_set;
    page.state.enabled = enabled;
    page.rebuild();
    page
}

fn rows(page: &MrayPage) -> Vec<String> {
    page.form.table.sections.iter().flat_map(|s| s.rows.iter()).map(|r| r.label.clone()).collect()
}

const HOME: &str = "https://mray.example.net";

#[test]
fn the_switch_is_one_edit_and_the_page_then_reads_and_asks_the_service() {
    let _guard = plx_base::testlock::serial();
    let mut page = page_with(HOME, true, false);
    let (commands, _) = run(&mut page, |p, fx| p.activate(MrId::Enabled.key().0, fx));
    let [crate::registry::PreferenceCmd::MrayLink { change, reply }] = commands.as_slice() else { panic!("one edit") };
    assert_eq!(*change, MrayChange::Enabled(true));
    assert!(page.state.enabled);
    reply.send(true).unwrap();
    let (_, out) = poll(&mut page);
    let [crate::registry::PreferenceCmd::MrayRead { reply }] = out.as_slice() else { panic!("the read follows") };
    reply.send((HOME.into(), true, true, true)).unwrap();
    let (_, out) = poll(&mut page);
    let [crate::registry::PreferenceCmd::MrayStatus { reply }] = out.as_slice() else { panic!("then the status") };
    assert_eq!(page.state.probe, Probe::Checking);
    let status = Status { enabled: true, amazon: Amazon { configured: true, enabled: true, used: 412, limit: 1000, stopped: false } };
    reply.send(Ok(status)).unwrap();
    assert!(poll(&mut page).0);
    assert_eq!(page.state.probe, Probe::Connected(status));
    assert!(rows(&page).iter().any(|r| r == "Used this month"), "the usage row shows once the service answered");
}

#[test]
fn nothing_is_asked_of_an_unfinished_link() {
    let _guard = plx_base::testlock::serial();
    let mut page = page_with(HOME, false, true);
    let (commands, _) = run(&mut page, |p, fx| p.ask_status(fx));
    assert!(commands.is_empty() && page.state.probe == Probe::Idle);
}

#[test]
fn a_typed_address_settles_and_a_bad_one_says_why() {
    let _guard = plx_base::testlock::serial();
    let mut page = page_with("", false, false);
    let (_, keyboard) = run(&mut page, |p, fx| p.begin_edit(fx));
    assert_eq!(keyboard, [true]);
    page.state.edit.as_mut().unwrap().buf.edit_literal(&TextEdit::Commit(" https://mray.example.net/ ".into()));
    let (commands, keyboard) = run(&mut page, |p, fx| p.finish_edit(true, fx));
    assert_eq!(keyboard, [false]);
    assert!(matches!(commands.as_slice(), [crate::registry::PreferenceCmd::MrayLink { change: MrayChange::Url(u), .. }] if u == HOME));

    let mut page = page_with("", false, false);
    run(&mut page, |p, fx| p.begin_edit(fx));
    page.state.edit.as_mut().unwrap().buf.edit_literal(&TextEdit::Commit("http://example.com".into()));
    let (commands, _) = run(&mut page, |p, fx| p.finish_edit(true, fx));
    assert!(commands.is_empty() && page.state.problem == Some(UrlProblem::Plaintext) && page.state.edit.is_some());
}

#[test]
fn the_summary_names_the_host_when_on_and_says_off_or_not_set_up_otherwise() {
    let _guard = plx_base::testlock::serial();
    let _en = language_on_this_thread_for_test(plx_platform::i18n::Preference::En);
    let link = MrayLink { url: HOME.into(), token: "t".into(), enabled: true, ..Default::default() };
    assert_eq!(summary(&link), "mray.example.net");
    assert_eq!(summary(&MrayLink { enabled: false, ..link.clone() }), "Off");
    assert_eq!(summary(&MrayLink { token: String::new(), ..link }), "Not set up");
}

#[test]
fn the_page_never_holds_or_writes_a_token() {
    let _guard = plx_base::testlock::serial();
    let page = page_with(HOME, true, true);
    let mut probe = String::new();
    page.state.probe(&mut probe);
    assert!(probe.contains("token_set=true") && !probe.contains("example"));
}

#[test]
fn every_mray_string_fits_in_every_language() {
    let _guard = plx_base::testlock::serial();
    let layout = RouteLayout::screen();
    let ok = Status { enabled: true, amazon: Amazon { configured: true, enabled: true, used: 98_765, limit: 100_000, stopped: true } };
    let probes = [
        Probe::Idle, Probe::Checking, Probe::Connected(ok), Probe::Connected(Status::default()),
        Probe::Failed(MrayError::Unreachable), Probe::Failed(MrayError::Refused), Probe::Failed(MrayError::NotMray),
    ];
    let problems = [None, Some(UrlProblem::Scheme), Some(UrlProblem::Host), Some(UrlProblem::Plaintext)];
    let mut out = Vec::new();
    for language in SHIPPED {
        let _lang = language_on_this_thread_for_test(language);
        let tag = language.tag();
        for (url, token_set) in [("", false), (HOME, true), ("https://mray.example.net:8443", true)] {
            for enabled in [false, true] {
                let stored = Stored { url, token_set, enabled, watching: enabled };
                for probe in probes {
                    for problem in problems {
                        let status = status_text(stored, problem, probe);
                        let mut page = FormTable::<MrId, MrId, SettingsPage>::new(crate::registry::BAND);
                        page.table.compact = false;
                        page.set(mray_form(stored, None, probe, problem.is_some(), &status), None);
                        out.extend(page.table.app_fit_failures(layout.sectioned_table().w, &format!("{tag} mray {url:?} {enabled} {probe:?} {problem:?}")));
                    }
                }
            }
        }
    }
    plx_ui::table::assert_no_fit_failures(&out);
}
