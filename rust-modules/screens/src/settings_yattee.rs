//! **Settings > Integrations > YouTube trailers**: the viewer's Yattee Server, which plays a
//! YouTube trailer behind a title's hero when Plex has none.
//!
//! Off until switched on. The address, the user name and the password are typed on the television's
//! own keyboard (the one Search raises; `docs/search.md` §3), the password as dots. A typed value
//! settles through [`YatteeLink::normalize_url`] / [`YatteeLink::normalize_username`] /
//! [`YatteeLink::normalize_password`] (the address says why it was refused, and plain `http://` is
//! accepted only for the home network) and is written as one `PreferenceCmd::YatteeLink`, which the
//! app stores in the protected half of the session record. The same link can be filed by the
//! import file `marquee-yattee-import.json`, which also switches the feature on.
//!
//! **The password never rests in this page.** The stored password is not read here (the page knows
//! whether one is set); the draft lives only while it is being typed, is shown as dots, enters no
//! log line, and of the page's logical state only its length is written. Test connection asks the
//! app, which reads the stored link itself, and the answer is whether the server took the login and
//! searched: Connected, Can't reach, Refused the login, or Not Yattee.

use super::*;
use plx_machine::machine::{InputEvent, InputKind, TextEdit};
use plx_plex::plex::yattee::YatteeError;
use plx_plex::plex::session::{YatteeChange, YatteeLink, UrlProblem};
use plx_platform::i18n::msg;
use plx_ui::text_buffer::TextBuffer;
use std::sync::mpsc::{Receiver, TryRecvError};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum YtId {
    Enabled,
    Address,
    Username,
    Password,
    Test,
    Forget,
}

impl FormId for YtId {
    fn key(&self) -> RowKey {
        RowKey(match self {
            YtId::Address => 1,
            YtId::Username => 2,
            YtId::Password => 3,
            YtId::Test => 4,
            YtId::Forget => 5,
            YtId::Enabled => 6,
        })
    }
}

/// What a typed value was refused for; the status line says it until the next edit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Problem {
    Url(UrlProblem),
    Username,
    Password,
}

/// What the last Test connection learned.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Probe {
    Idle,
    Testing,
    Connected,
    Failed(YatteeError),
}

/// The field being typed into, and what has been typed.
struct Edit {
    field: YtId,
    buf: TextBuffer,
    keyboard_up: bool,
}

/// The longest run of dots a masked draft shows: the row has a fixed width.
const MAX_DOTS: usize = 24;

/// What the page knows of the stored link: the address, the user name, whether a password is set,
/// and whether the feature is on.
#[derive(Clone, Copy)]
struct Stored<'a> {
    url: &'a str,
    username: &'a str,
    password_set: bool,
    enabled: bool,
}

impl Stored<'_> {
    fn any(&self) -> bool {
        !self.url.is_empty() || !self.username.is_empty() || self.password_set || self.enabled
    }

    /// All three fields filled: what a Yattee Server needs to be asked anything.
    fn complete(&self) -> bool {
        !self.url.is_empty() && !self.username.is_empty() && self.password_set
    }
}

/// The page's rows from plain inputs (the text-fit tests call this directly). `typing` is the
/// field being typed and its draft as the row shows it; `armed` the Forget row waiting for its
/// second OK.
fn yattee_form(stored: Stored<'_>, typing: Option<(YtId, &str)>, armed: bool, status: &str) -> Form<YtId, YtId, SettingsPage> {
    let shown = |field, set: String| match typing {
        Some((f, draft)) if f == field => format!("{draft}|"),
        _ if set.is_empty() => msg::yattee_not_set().to_string(),
        _ => set,
    };
    let address = shown(YtId::Address, stored.url.to_string());
    let username = shown(YtId::Username, stored.username.to_string());
    let password = shown(YtId::Password, if stored.password_set { "\u{2022}".repeat(8) } else { String::new() });
    let complete = stored.complete();
    let mut rows = FormSection::new("")
        .item(
            YtId::Enabled, RowKind::Toggle, YtId::Enabled,
            Row::new(msg::yattee_enabled()).detail(msg::yattee_enabled_detail()).toggle(stored.enabled),
        )
        .item(
            YtId::Address, RowKind::Button, YtId::Address,
            Row::new(msg::yattee_address()).detail(msg::yattee_address_detail()).value(address).chevron(true),
        )
        .item(
            YtId::Username, RowKind::Button, YtId::Username,
            Row::new(msg::yattee_username()).detail(msg::yattee_username_detail()).value(username).chevron(true),
        )
        .item(
            YtId::Password, RowKind::Button, YtId::Password,
            Row::new(msg::yattee_password()).detail(msg::yattee_password_detail()).value(password).chevron(true),
        )
        .item(YtId::Test, RowKind::Button, YtId::Test, Row::new(msg::yattee_test()).dim(!complete));
    if stored.any() {
        let mut forget = Row::new(msg::yattee_forget()).detail(msg::yattee_forget_detail()).destructive(true);
        if armed {
            forget = forget.value(msg::yattee_forget_sure());
        }
        rows = rows.item(YtId::Forget, RowKind::Button, YtId::Forget, forget);
    }
    Form::new().section(rows).section(FormSection::new("").note(status))
}

/// The status line: what the page knows of the link, in one sentence or two.
fn status_text(stored: Stored<'_>, problem: Option<Problem>, probe: &Probe) -> String {
    match problem {
        Some(Problem::Url(UrlProblem::Scheme)) => return msg::yattee_problem_scheme().to_string(),
        Some(Problem::Url(UrlProblem::Plaintext)) => return msg::yattee_problem_plaintext().to_string(),
        Some(Problem::Url(_)) => return msg::yattee_problem_host().to_string(),
        Some(Problem::Username) => return msg::yattee_problem_username().to_string(),
        Some(Problem::Password) => return msg::yattee_problem_password().to_string(),
        None => {}
    }
    match probe {
        Probe::Testing => msg::yattee_status_testing().to_string(),
        Probe::Connected => msg::yattee_status_connected().to_string(),
        Probe::Failed(YatteeError::Refused) => msg::yattee_status_bad_login().to_string(),
        Probe::Failed(YatteeError::NotYattee) => msg::yattee_status_not_yattee().to_string(),
        Probe::Failed(YatteeError::Unreachable | YatteeError::Failed) => msg::yattee_status_unreachable().to_string(),
        Probe::Idle if !stored.complete() => msg::yattee_status_unset().to_string(),
        Probe::Idle if !stored.enabled => msg::yattee_status_off().to_string(),
        Probe::Idle => msg::yattee_status_untested().to_string(),
    }
}

/// The Settings root's value for the YouTube trailers row: the host it plays from, that it is off, or
/// that it is not set up.
pub(super) fn summary(link: &YatteeLink) -> String {
    match link.host() {
        Some(host) if link.is_ready() => host.to_string(),
        Some(_) if link.is_complete() => msg::yattee_summary_off().to_string(),
        _ => msg::yattee_summary_unset().to_string(),
    }
}

pub(super) struct YatteePage {
    entry: EntryId,
    form: FormTable<YtId, YtId, SettingsPage>,
    state: YtState,
    /// A write sent and not yet answered: the rows show what was typed meanwhile.
    write: Option<Receiver<bool>>,
    /// A read of the stored link asked for and not yet answered (`PreferenceCmd::YatteeRead`): sent
    /// when the page opens and again once a write is durable, so the rows only ever say what is stored.
    read: Option<Receiver<(String, String, bool, bool)>>,
    test: Option<Receiver<Result<(), YatteeError>>>,
}

struct YtState {
    sel: RowKey,
    url: String,
    username: String,
    password_set: bool,
    enabled: bool,
    edit: Option<Edit>,
    probe: Probe,
    armed: bool,
    problem: Option<Problem>,
}

impl YtState {
    fn stored(&self) -> Stored<'_> {
        Stored { url: &self.url, username: &self.username, password_set: self.password_set, enabled: self.enabled }
    }
}

impl LogicalState for YtState {
    fn write(&self, w: &mut Canon) {
        // the password is never written, nor is the user name, and of a draft only its length
        w.u32(self.sel.0).str(&self.url).u32(self.username.len() as u32).bool(self.password_set).bool(self.enabled).bool(self.armed);
        w.u32(self.edit.as_ref().map_or(0, |e| 1 + e.buf.text().len() as u32));
        w.u32(match &self.probe {
            Probe::Idle => 0,
            Probe::Testing => 1,
            Probe::Connected => 2,
            Probe::Failed(_) => 3,
        });
        w.u32(match self.problem {
            None => 0,
            Some(Problem::Username) => 1,
            Some(Problem::Password) => 2,
            Some(Problem::Url(_)) => 3,
        });
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!(
            "yattee sel={} url_set={} login_set={} on={} editing={} probe={:?}",
            self.sel.0, !self.url.is_empty(), !self.username.is_empty() || self.password_set, self.enabled, self.edit.is_some(),
            std::mem::discriminant(&self.probe)
        ));
    }
}

impl YatteePage {
    pub(super) fn new(entry: EntryId) -> Self {
        let mut page = Self {
            entry,
            form: FormTable::new(super::super::registry::BAND),
            state: YtState {
                sel: YtId::Address.key(),
                url: String::new(),
                username: String::new(),
                password_set: false,
                enabled: false,
                edit: None,
                probe: Probe::Idle,
                armed: false,
                problem: None,
            },
            write: None,
            read: None,
            test: None,
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied().unwrap_or(YtId::Address);
        let draft = self.state.edit.as_ref().map(|e| {
            let text = if e.field == YtId::Password {
                "\u{2022}".repeat(e.buf.text().chars().count().min(MAX_DOTS))
            } else {
                e.buf.text().to_string()
            };
            (e.field, text)
        });
        let status = status_text(self.state.stored(), self.state.problem, &self.state.probe);
        self.form.table.compact = false;
        let form = yattee_form(self.state.stored(), draft.as_ref().map(|(f, t)| (*f, t.as_str())), self.state.armed, &status);
        self.form.set(form, Some(&keep));
        self.form.table.list_focused = true;
    }

    fn view(&self) -> TableScreen<'_> {
        TableScreen::new(
            Header::new(RouteLayout::screen(), Some(msg::settings_title()), msg::yattee_title(), msg::yattee_copy()),
            &self.form.table, GroupId(0), self.entry,
        ).keyed(&self.form)
    }

    /// Ask the app for the stored link; the answer lands in [`YatteePage::poll`].
    fn ask_read(&mut self, fx: &mut Effects<'_, InnerHost>) {
        let (reply, receipt) = std::sync::mpsc::channel();
        fx.push(Fx::App(AppFx::Preferences(super::super::registry::PreferenceCmd::YatteeRead { reply })));
        self.read = Some(receipt);
    }

    fn keyboard(up: bool, fx: &mut Effects<'_, InnerHost>) {
        fx.push(Fx::Deliver(MachineId::Instance(InstanceId(0)), Delivery::Keyboard { up }));
    }

    /// Send one edit of the stored link and show it meanwhile.
    fn send(&mut self, change: YatteeChange, fx: &mut Effects<'_, InnerHost>) {
        match &change {
            YatteeChange::Url(url) => self.state.url.clone_from(url),
            YatteeChange::Username(name) => self.state.username.clone_from(name),
            YatteeChange::Password(password) => self.state.password_set = !password.is_empty(),
            YatteeChange::Enabled(on) => self.state.enabled = *on,
            YatteeChange::Forget => {
                self.state.url.clear();
                self.state.username.clear();
                self.state.password_set = false;
                self.state.enabled = false;
            }
        }
        let (reply, receipt) = std::sync::mpsc::channel();
        fx.push(Fx::App(AppFx::Preferences(super::super::registry::PreferenceCmd::YatteeLink { change, reply })));
        self.write = Some(receipt);
        self.state.probe = Probe::Idle;
        self.test = None;
    }

    fn begin_edit(&mut self, field: YtId, fx: &mut Effects<'_, InnerHost>) {
        // a password is typed afresh: the stored one is not shown, and is not read here
        let text = match field {
            YtId::Address => self.state.url.clone(),
            YtId::Username => self.state.username.clone(),
            _ => String::new(),
        };
        let len = text.len();
        self.state.edit = Some(Edit { field, buf: TextBuffer::new(text, len), keyboard_up: true });
        self.state.problem = None;
        self.state.armed = false;
        Self::keyboard(true, fx);
        self.rebuild();
        fx.invalidate(Provenance::Input);
    }

    /// Finish typing: settle the draft and send it, or say why it cannot be. An address cannot be
    /// emptied here (Forget does that); the login fields can be, which leaves the link unfinished.
    fn finish_edit(&mut self, commit: bool, fx: &mut Effects<'_, InnerHost>) {
        let Some(mut edit) = self.state.edit.take() else { return };
        if edit.keyboard_up { Self::keyboard(false, fx); }
        edit.keyboard_up = false;
        let typed = edit.buf.text();
        if commit && (edit.field != YtId::Address || !typed.trim().is_empty()) {
            let result = match edit.field {
                YtId::Address => YatteeLink::normalize_url(typed).map(YatteeChange::Url).map_err(Problem::Url),
                YtId::Username => YatteeLink::normalize_username(typed).map(YatteeChange::Username).ok_or(Problem::Username),
                _ => YatteeLink::normalize_password(typed).map(YatteeChange::Password).ok_or(Problem::Password),
            };
            match result {
                Ok(change) => {
                    self.state.problem = None;
                    self.send(change, fx);
                }
                Err(problem) => {
                    self.state.problem = Some(problem);
                    self.state.edit = Some(edit);
                }
            }
        }
        self.rebuild();
        fx.invalidate(Provenance::Input);
    }

    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(row) = form_activate(&self.form, key, fx) else { return };
        if row != YtId::Forget {
            self.state.armed = false;
        }
        match row {
            YtId::Enabled => {
                let on = !self.state.enabled;
                self.send(YatteeChange::Enabled(on), fx);
                self.rebuild();
                fx.invalidate(Provenance::Input);
            }
            YtId::Address | YtId::Username | YtId::Password => self.begin_edit(row, fx),
            YtId::Test => {
                if self.state.probe == Probe::Testing || self.write.is_some() || !self.state.stored().complete() {
                    return;
                }
                let (reply, receipt) = std::sync::mpsc::channel();
                fx.push(Fx::App(AppFx::Preferences(super::super::registry::PreferenceCmd::YatteeTest { reply })));
                self.test = Some(receipt);
                self.state.probe = Probe::Testing;
                self.state.problem = None;
                self.rebuild();
                fx.invalidate(Provenance::Input);
            }
            YtId::Forget => {
                if !self.state.armed {
                    self.state.armed = true;
                } else {
                    self.state.armed = false;
                    self.send(YatteeChange::Forget, fx);
                }
                self.rebuild();
                fx.invalidate(Provenance::Input);
            }
        }
    }

    /// Settle an answered write (which is followed by a read of what is now stored), a read and a test.
    fn poll(&mut self, fx: &mut Effects<'_, InnerHost>) -> bool {
        let mut moved = false;
        if self.write.as_ref().is_some_and(|receipt| !matches!(receipt.try_recv(), Err(TryRecvError::Empty))) {
            self.write = None;
            self.ask_read(fx);
        }
        if let Some(receipt) = &self.read {
            match receipt.try_recv() {
                Err(TryRecvError::Empty) => {}
                answer => {
                    self.read = None;
                    // a refused start leaves what the page already shows
                    if let Ok((url, username, password_set, enabled)) = answer {
                        if (url.as_str(), username.as_str(), password_set) != (self.state.url.as_str(), self.state.username.as_str(), self.state.password_set) {
                            self.state.probe = Probe::Idle;
                        }
                        (self.state.url, self.state.username, self.state.password_set, self.state.enabled) = (url, username, password_set, enabled);
                    }
                    moved = true;
                }
            }
        }
        if let Some(receipt) = &self.test {
            match receipt.try_recv() {
                Err(TryRecvError::Empty) => {}
                answer => {
                    self.test = None;
                    self.state.probe = match answer {
                        Ok(Ok(())) => Probe::Connected,
                        Ok(Err(error)) => Probe::Failed(error),
                        // the app could not start the request at all
                        _ => Probe::Failed(YatteeError::Unreachable),
                    };
                    moved = true;
                }
            }
        }
        if moved {
            self.rebuild();
        }
        moved
    }
}

impl Machine<InnerHost> for YatteePage {
    type Ev = ScreenEvent<InnerHost>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Handled {
        match ev {
            ScreenEvent::Mount => {
                self.ask_read(fx);
                fx.push(Fx::Deliver(
                    MachineId::Instance(InstanceId(0)),
                    Delivery::Screen(ScreenEvent::Enter(Enter::Fresh {
                        focus: FocusTarget::Elem(FocusKey { entry: self.entry, elem: self.state.sel.0 }),
                    })),
                ));
                Handled::Yes
            }
            ScreenEvent::WillLeave(_) | ScreenEvent::Unmount | ScreenEvent::Cover | ScreenEvent::Suspend => {
                // a login half typed is not sent
                if self.state.edit.take().is_some() {
                    Self::keyboard(false, fx);
                    self.rebuild();
                }
                Handled::Yes
            }
            ScreenEvent::Tick(t) => {
                if self.poll(fx) {
                    fx.invalidate(Provenance::Input);
                }
                self.form.table.update(t.dt(), RouteLayout::screen().sectioned_table().h);
                Handled::Yes
            }
            ScreenEvent::FocusMoved { to, .. } => {
                form_focus(&mut self.form, to.elem);
                if let Some(key) = self.form.key_at(self.form.table.sel.max(0) as usize) {
                    self.state.sel = key;
                }
                if self.state.armed && self.state.sel != YtId::Forget.key() {
                    self.state.armed = false;
                    self.rebuild();
                }
                Handled::Yes
            }
            ScreenEvent::Activate(key) => {
                if let Some(edit) = self.state.edit.as_mut() {
                    if !edit.keyboard_up {
                        edit.keyboard_up = true;
                        Self::keyboard(true, fx);
                    }
                } else {
                    self.activate(*key, fx);
                }
                Handled::Yes
            }
            ScreenEvent::Input(InputEvent { kind: InputKind::SystemKeyboard(up), .. }) => {
                // A system dismissal is also used on app background: it is not acceptance.
                if !*up && self.state.edit.is_some() {
                    self.finish_edit(false, fx);
                }
                Handled::Yes
            }
            ScreenEvent::Input(InputEvent { kind: InputKind::Text(edit), .. }) if self.state.edit.is_some() => {
                if let Some(typing) = self.state.edit.as_mut() {
                    typing.buf.edit_literal(edit);
                }
                self.state.problem = None;
                self.rebuild();
                fx.invalidate(Provenance::Input);
                Handled::Yes
            }
            ScreenEvent::Input(InputEvent { kind: InputKind::Key { key, sym, edge, .. }, .. })
                if self.state.edit.is_some() && *edge != plx_machine::machine::Edge::Up =>
            {
                if !self.state.edit.as_ref().unwrap().keyboard_up {
                    if *key == Key::Back {
                        self.finish_edit(false, fx);
                    } else if *key == Key::Ok {
                        self.state.edit.as_mut().unwrap().keyboard_up = true;
                        Self::keyboard(true, fx);
                    }
                    return Handled::Yes;
                }
                if char::from_u32(*sym).is_some_and(|c| !c.is_control()) {
                    return Handled::Yes;
                }
                let caret = match (*key, *sym) {
                    (Key::Left, _) => Some(TextEdit::Left),
                    (Key::Right, _) => Some(TextEdit::Right),
                    (_, plx_ui::consts::SDLK_BACKSPACE) => Some(TextEdit::Backspace),
                    (_, plx_ui::consts::SDLK_CLEAR) => Some(TextEdit::Clear),
                    _ => None,
                };
                if let Some(edit) = caret {
                    if let Some(typing) = self.state.edit.as_mut() {
                        typing.buf.edit(&edit);
                    }
                    self.rebuild();
                    fx.invalidate(Provenance::Input);
                } else if *key == Key::Back {
                    self.finish_edit(false, fx);
                } else if *key == Key::Ok {
                    self.finish_edit(true, fx);
                }
                // while a field is being typed every key is the keyboard's
                Handled::Yes
            }
            ScreenEvent::Input(InputEvent {
                kind: InputKind::Key { key: Key::Right, at_edge: true, .. }, ..
            }) => {
                if let Some(key) = cx.focus.current.and_then(|k| form_right_target(&self.form, k.elem)) {
                    self.activate(key, fx);
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
}

plx_ui::focusable_via_view!(YatteePage, InnerHost, view);

impl Screen<InnerHost> for YatteePage {
    fn name(&self) -> &'static str { "yattee" }
    fn state(&self) -> &dyn LogicalState { &self.state }
    fn crumb(&self, _cx: &Cx<'_, InnerHost>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::settings_title())) }
    fn prepare(&mut self, _b: &mut Budget, _cx: &Cx<'_, InnerHost>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, InnerHost>) {
        plx_ui::screen::Part::<InnerHost>::draw(&mut self.view(), f, Rect::FULL);
    }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
}

#[cfg(test)]
#[path = "settings_yattee_tests.rs"]
mod tests;
