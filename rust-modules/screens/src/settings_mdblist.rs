//! **Settings > Integrations > MDBList**: whether MDBList's scores are used, and the viewer's own API key.
//!
//! Off until turned on, and then only with a key. The key is typed on the television's own keyboard and
//! is never shown again: the row says only whether one is saved. Every edit is one
//! `PreferenceCmd::MdblistLink`, which the app writes into the protected half of the session record (the
//! key goes with the session at sign-out). Test connection asks the app, which answers whose key it is and
//! how many of the day's calls are used, or why MDBList could not be reached.

use super::*;
use plx_machine::machine::{InputEvent, InputKind, TextEdit};
use plx_plex::plex::mdblist::{Account, Fault};
use plx_plex::plex::session::MdbListChange;
use plx_platform::i18n::msg;
use plx_ui::text_buffer::TextBuffer;
use std::sync::mpsc::{Receiver, TryRecvError};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MdId {
    Enabled,
    Key,
    Test,
    Forget,
}

impl FormId for MdId {
    fn key(&self) -> RowKey {
        RowKey(match self {
            MdId::Enabled => 1,
            MdId::Key => 2,
            MdId::Test => 3,
            MdId::Forget => 4,
        })
    }
}

/// What the last Test connection learned.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Probe {
    Idle,
    Testing,
    Connected(Account),
    Failed(Fault),
}

/// The key being typed.
struct Edit {
    buf: TextBuffer,
    keyboard_up: bool,
}

/// The key as it may be sent: trimmed, letters and digits only (MDBList's are about 25 of them), so it
/// can sit in a request address as it is.
fn key_shape(text: &str) -> Option<String> {
    let key = text.trim();
    (!key.is_empty() && key.len() <= 64 && key.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| key.to_string())
}

/// The page's rows from plain inputs (the text-fit tests call this directly). `typing` is the key draft
/// as the row shows it; `armed` the Forget row waiting for its second OK.
fn mdblist_form(has_key: bool, enabled: bool, typing: Option<&str>, armed: bool, status: &str) -> Form<MdId, MdId, SettingsPage> {
    let shown = match typing {
        Some(draft) => format!("{draft}|"),
        None if has_key => msg::mdblist_key_saved().to_string(),
        None => msg::mdblist_key_not_set().to_string(),
    };
    let mut key_row = Row::new(msg::mdblist_key()).detail(msg::mdblist_key_detail()).value(shown).chevron(true);
    if typing.is_some() {
        key_row = key_row.server_value();
    }
    let mut rows = FormSection::new("")
        .item(
            MdId::Enabled, RowKind::Toggle, MdId::Enabled,
            Row::new(msg::mdblist_enabled()).detail(msg::mdblist_enabled_detail()).toggle(enabled),
        )
        .item(MdId::Key, RowKind::Button, MdId::Key, key_row)
        .item(MdId::Test, RowKind::Button, MdId::Test, Row::new(msg::mdblist_test()).dim(!has_key));
    if has_key || enabled {
        let mut forget = Row::new(msg::mdblist_forget()).detail(msg::mdblist_forget_detail()).destructive(true);
        if armed {
            forget = forget.value(msg::mdblist_forget_sure());
        }
        rows = rows.item(MdId::Forget, RowKind::Button, MdId::Forget, forget);
    }
    Form::new().section(rows).section(FormSection::new("").note(status))
}

fn fault_text(fault: Fault) -> &'static str {
    match fault {
        Fault::Key => msg::mdblist_status_bad_key(),
        Fault::Limit => msg::mdblist_status_limit(),
        Fault::Down => msg::mdblist_status_down(),
    }
}

/// The status line: what the page knows of the link, in one sentence.
fn status_text(has_key: bool, enabled: bool, problem: bool, probe: &Probe) -> String {
    if problem {
        return msg::mdblist_problem_key().to_string();
    }
    match probe {
        Probe::Testing => msg::mdblist_status_testing().to_string(),
        Probe::Connected(account) => msg::mdblist_status_connected(&account.daily.to_string(), &account.name, &account.used.to_string()),
        Probe::Failed(fault) => fault_text(*fault).to_string(),
        Probe::Idle if !enabled => msg::mdblist_status_off().to_string(),
        Probe::Idle if has_key => msg::mdblist_status_untested().to_string(),
        Probe::Idle => msg::mdblist_status_unset().to_string(),
    }
}

pub(super) struct MdblistPage {
    entry: EntryId,
    form: FormTable<MdId, MdId, SettingsPage>,
    state: MdState,
    /// Writes sent and not yet answered: the rows show what was typed meanwhile.
    writes: Vec<Receiver<bool>>,
    /// A read of the stored link asked for and not yet answered (`PreferenceCmd::MdblistRead`): sent when
    /// the page opens and again once the writes are durable, so the rows only say what is stored.
    read: Option<Receiver<(bool, bool)>>,
    test: Option<Receiver<Result<Account, Fault>>>,
}

struct MdState {
    sel: RowKey,
    has_key: bool,
    enabled: bool,
    edit: Option<Edit>,
    probe: Probe,
    armed: bool,
    /// The typed key had characters a key never has.
    problem: bool,
}

impl LogicalState for MdState {
    fn write(&self, w: &mut Canon) {
        w.u32(self.sel.0).bool(self.has_key).bool(self.enabled).bool(self.armed).bool(self.problem);
        w.u32(self.edit.as_ref().map_or(0, |e| 1 + e.buf.text().len() as u32));
        w.u32(match &self.probe {
            Probe::Idle => 0,
            Probe::Testing => 1,
            Probe::Connected(_) => 2,
            Probe::Failed(_) => 3,
        });
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!(
            "mdblist sel={} key_set={} enabled={} editing={} probe={:?}",
            self.sel.0, self.has_key, self.enabled, self.edit.is_some(), std::mem::discriminant(&self.probe)
        ));
    }
}

impl MdblistPage {
    pub(super) fn new(entry: EntryId) -> Self {
        let mut page = Self {
            entry,
            form: FormTable::new(super::super::registry::BAND),
            state: MdState {
                sel: MdId::Enabled.key(),
                has_key: false,
                enabled: false,
                edit: None,
                probe: Probe::Idle,
                armed: false,
                problem: false,
            },
            writes: Vec::new(),
            read: None,
            test: None,
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied().unwrap_or(MdId::Enabled);
        let draft = self.state.edit.as_ref().map(|e| e.buf.text().to_string());
        let status = status_text(self.state.has_key, self.state.enabled, self.state.problem, &self.state.probe);
        self.form.table.compact = false;
        let form = mdblist_form(self.state.has_key, self.state.enabled, draft.as_deref(), self.state.armed, &status);
        self.form.set(form, Some(&keep));
        self.form.table.list_focused = true;
    }

    fn view(&self) -> TableScreen<'_> {
        TableScreen::new(
            Header::new(RouteLayout::screen(), Some(msg::settings_title()), msg::mdblist_title(), msg::mdblist_copy()),
            &self.form.table, GroupId(0), self.entry,
        ).keyed(&self.form)
    }

    /// Ask the app for the stored link; the answer lands in [`MdblistPage::poll`].
    fn ask_read(&mut self, fx: &mut Effects<'_, InnerHost>) {
        let (reply, receipt) = std::sync::mpsc::channel();
        fx.push(Fx::App(AppFx::Preferences(super::super::registry::PreferenceCmd::MdblistRead { reply })));
        self.read = Some(receipt);
    }

    fn keyboard(up: bool, fx: &mut Effects<'_, InnerHost>) {
        fx.push(Fx::Deliver(MachineId::Instance(InstanceId(0)), Delivery::Keyboard { up }));
    }

    /// Send one edit of the stored link and show it meanwhile.
    fn send(&mut self, change: MdbListChange, fx: &mut Effects<'_, InnerHost>) {
        match &change {
            MdbListChange::Key(_) => self.state.has_key = true,
            MdbListChange::Enabled(on) => self.state.enabled = *on,
            MdbListChange::Forget => {
                self.state.has_key = false;
                self.state.enabled = false;
            }
            MdbListChange::AddList(_) | MdbListChange::RemoveList(_) => {}
        }
        let (reply, receipt) = std::sync::mpsc::channel();
        fx.push(Fx::App(AppFx::Preferences(super::super::registry::PreferenceCmd::MdblistLink { change, reply })));
        self.writes.push(receipt);
        self.state.probe = Probe::Idle;
        self.test = None;
    }

    /// Start typing a new key. The saved one is not known to the page, so the draft starts empty.
    fn begin_edit(&mut self, fx: &mut Effects<'_, InnerHost>) {
        self.state.edit = Some(Edit { buf: TextBuffer::new(String::new(), 0), keyboard_up: true });
        self.state.problem = false;
        self.state.armed = false;
        Self::keyboard(true, fx);
        self.rebuild();
        fx.invalidate(Provenance::Input);
    }

    /// Finish typing: settle the draft and send it, or say why it cannot be.
    fn finish_edit(&mut self, commit: bool, fx: &mut Effects<'_, InnerHost>) {
        let Some(mut edit) = self.state.edit.take() else { return };
        if edit.keyboard_up { Self::keyboard(false, fx); }
        edit.keyboard_up = false;
        if commit && !edit.buf.text().trim().is_empty() {
            match key_shape(edit.buf.text()) {
                Some(key) => {
                    self.state.problem = false;
                    self.send(MdbListChange::Key(key), fx);
                }
                None => {
                    self.state.problem = true;
                    self.state.edit = Some(edit);
                }
            }
        }
        self.rebuild();
        fx.invalidate(Provenance::Input);
    }

    fn activate(&mut self, key: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(row) = form_activate(&self.form, key, fx) else { return };
        if row != MdId::Forget {
            self.state.armed = false;
        }
        match row {
            MdId::Enabled => {
                let on = !self.state.enabled;
                self.send(MdbListChange::Enabled(on), fx);
                self.rebuild();
                fx.invalidate(Provenance::Input);
            }
            MdId::Key => self.begin_edit(fx),
            MdId::Test => {
                if !self.state.has_key || self.state.probe == Probe::Testing || !self.writes.is_empty() {
                    return;
                }
                let (reply, receipt) = std::sync::mpsc::channel();
                fx.push(Fx::App(AppFx::Preferences(super::super::registry::PreferenceCmd::MdblistTest { reply })));
                self.test = Some(receipt);
                self.state.probe = Probe::Testing;
                self.state.problem = false;
                self.rebuild();
                fx.invalidate(Provenance::Input);
            }
            MdId::Forget => {
                if !self.state.armed {
                    self.state.armed = true;
                } else {
                    self.state.armed = false;
                    self.send(MdbListChange::Forget, fx);
                }
                self.rebuild();
                fx.invalidate(Provenance::Input);
            }
        }
    }

    /// Settle answered writes (followed by a read of what is now stored), a read and a test.
    fn poll(&mut self, fx: &mut Effects<'_, InnerHost>) -> bool {
        let mut moved = false;
        if !self.writes.is_empty() {
            self.writes.retain(|receipt| matches!(receipt.try_recv(), Err(TryRecvError::Empty)));
            if self.writes.is_empty() {
                self.ask_read(fx);
            }
        }
        if let Some(receipt) = &self.read {
            match receipt.try_recv() {
                Err(TryRecvError::Empty) => {}
                answer => {
                    self.read = None;
                    // a refused start leaves what the page already shows
                    if let Ok((has_key, enabled)) = answer {
                        if (has_key, enabled) != (self.state.has_key, self.state.enabled) {
                            self.state.probe = Probe::Idle;
                        }
                        (self.state.has_key, self.state.enabled) = (has_key, enabled);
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
                        Ok(Ok(account)) => Probe::Connected(account),
                        Ok(Err(fault)) => Probe::Failed(fault),
                        // the app could not start the request at all
                        _ => Probe::Failed(Fault::Down),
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

impl Machine<InnerHost> for MdblistPage {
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
                // a key half typed is not sent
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
                if self.state.armed && self.state.sel != MdId::Forget.key() {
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
                self.state.problem = false;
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
                // while the key is being typed every key is the keyboard's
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

plx_ui::focusable_via_view!(MdblistPage, InnerHost, view);

impl Screen<InnerHost> for MdblistPage {
    fn name(&self) -> &'static str { "mdblist" }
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
#[path = "settings_mdblist_tests.rs"]
mod tests;
