//! **Settings > Integrations > M-Ray**: the viewer's own M-Ray service, which names who is on screen
//! when a film is paused.
//!
//! Off until switched on. The address is typed on the television's own keyboard and settles through
//! [`MrayLink::normalize_url`]; the access token comes only with the import file
//! `marquee-mray-import.json` (which also switches the feature on) and is never read here: the page
//! knows only whether one is set. Switching the feature on or off is written as one
//! `PreferenceCmd::MrayLink`, and the app also tells the service. The page asks the service for its
//! status when it opens: the connection and the Amazon recognition indicator with this month's use.

use super::*;
use plx_machine::machine::{InputEvent, InputKind, TextEdit};
use plx_plex::plex::mray::{MrayError, Status};
use plx_plex::plex::session::{MrayChange, MrayLink, UrlProblem};
use plx_platform::i18n::msg;
use plx_ui::text_buffer::TextBuffer;
use std::sync::mpsc::{Receiver, TryRecvError};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MrId {
    Enabled,
    Address,
    Amazon,
    Usage,
    Watching,
}

impl FormId for MrId {
    fn key(&self) -> RowKey {
        RowKey(match self {
            MrId::Address => 1,
            MrId::Amazon => 2,
            MrId::Usage => 3,
            MrId::Enabled => 4,
            MrId::Watching => 5,
        })
    }
}

/// What the last status ask learned.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Probe {
    Idle,
    Checking,
    Connected(Status),
    Failed(MrayError),
}

/// The address being typed.
struct Edit {
    buf: TextBuffer,
    keyboard_up: bool,
}

/// What the page knows of the stored link.
#[derive(Clone, Copy)]
struct Stored<'a> {
    url: &'a str,
    token_set: bool,
    enabled: bool,
    watching: bool,
}

impl Stored<'_> {
    fn complete(&self) -> bool {
        !self.url.is_empty() && self.token_set
    }
}

/// `1234` as `1,234`: the usage row's numbers, grouped as the English source reads them.
fn grouped(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn host_of(url: &str) -> &str {
    url.trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/')
}

fn status_text(stored: Stored<'_>, problem: Option<UrlProblem>, probe: Probe) -> String {
    match problem {
        Some(UrlProblem::Scheme) => return msg::mray_problem_scheme().to_string(),
        Some(UrlProblem::Plaintext) => return msg::mray_problem_plaintext().to_string(),
        Some(_) => return msg::mray_problem_host().to_string(),
        None => {}
    }
    match probe {
        Probe::Checking => msg::mray_status_checking().to_string(),
        Probe::Connected(_) => format!("\u{25CF} {}", msg::mray_status_connected()),
        Probe::Failed(MrayError::Refused) => msg::mray_status_refused().to_string(),
        Probe::Failed(MrayError::NotMray) => msg::mray_status_not_mray().to_string(),
        Probe::Failed(MrayError::Unreachable | MrayError::Failed) => msg::mray_status_unreachable().to_string(),
        Probe::Idle if !stored.complete() => msg::mray_status_unset().to_string(),
        Probe::Idle if !stored.enabled => msg::mray_status_off().to_string(),
        Probe::Idle => msg::mray_status_checking().to_string(),
    }
}

fn mray_form(stored: Stored<'_>, typing: Option<&str>, probe: Probe, problem: bool, status: &str) -> Form<MrId, MrId, SettingsPage> {
    let address = match typing {
        Some(draft) => format!("{draft}|"),
        None if stored.url.is_empty() => msg::mray_not_set().to_string(),
        None => host_of(stored.url).to_string(),
    };
    let status_known = matches!(probe, Probe::Connected(_) | Probe::Failed(_));
    let (amazon, usage) = match probe {
        Probe::Connected(s) if !s.amazon.configured => (msg::mray_amazon_unset().to_string(), None),
        Probe::Connected(s) if s.amazon.stopped => (msg::mray_amazon_stopped().to_string(), Some(s)),
        Probe::Connected(s) if s.amazon.enabled => (msg::mray_amazon_on().to_string(), Some(s)),
        Probe::Connected(s) => (msg::mray_amazon_off().to_string(), Some(s)),
        _ => (String::new(), None),
    };
    let mut form = Form::new()
        .section(
            FormSection::new("")
                .item(
                    MrId::Enabled, RowKind::Toggle, MrId::Enabled,
                    Row::new(msg::mray_enabled()).detail(msg::mray_enabled_detail()).toggle(stored.enabled),
                )
                .item(
                    MrId::Watching, RowKind::Toggle, MrId::Watching,
                    Row::new(msg::mray_watching()).detail(msg::mray_watching_detail()).toggle(stored.watching),
                ),
        )
        .section(FormSection::new(msg::mray_section_connection()).item(
            MrId::Address, RowKind::Button, MrId::Address,
            Row::new(msg::mray_address())
                .detail(if status_known && !problem { status } else { msg::mray_address_detail() })
                .value(address)
                .chevron(true),
        ));
    if let Some(s) = usage {
        let mut recognition = FormSection::new(msg::mray_section_recognition()).item(
            MrId::Amazon, RowKind::Button, MrId::Amazon,
            Row::new(msg::mray_amazon()).detail(msg::mray_amazon_detail()).value(amazon),
        );
        if s.amazon.configured {
            recognition = recognition.item(
                MrId::Usage, RowKind::Button, MrId::Usage,
                Row::new(msg::mray_usage()).value(msg::mray_usage_value(&grouped(s.amazon.limit), &grouped(s.amazon.used))),
            );
        }
        form = form.section(recognition);
    }
    let footer = if status_known && !problem { msg::mray_note() } else { status };
    form.section(FormSection::new("").note(footer))
}

/// The Settings root's value for the M-Ray row: the host it asks while on, that it is off, or not set up.
pub(super) fn summary(link: &MrayLink) -> String {
    match link.host() {
        Some(host) if link.is_ready() => host.to_string(),
        Some(_) if link.is_complete() => msg::mray_summary_off().to_string(),
        _ => msg::mray_summary_unset().to_string(),
    }
}

pub(super) struct MrayPage {
    entry: EntryId,
    form: FormTable<MrId, MrId, SettingsPage>,
    state: MrState,
    write: Option<Receiver<bool>>,
    read: Option<Receiver<(String, bool, bool, bool)>>,
    probe: Option<Receiver<Result<Status, MrayError>>>,
}

struct MrState {
    sel: RowKey,
    url: String,
    token_set: bool,
    enabled: bool,
    watching: bool,
    edit: Option<Edit>,
    probe: Probe,
    problem: Option<UrlProblem>,
}

impl MrState {
    fn stored(&self) -> Stored<'_> {
        Stored { url: &self.url, token_set: self.token_set, enabled: self.enabled, watching: self.watching }
    }
}

impl LogicalState for MrState {
    fn write(&self, w: &mut Canon) {
        // the token is never written, and of a draft only its length
        w.u32(self.sel.0).str(&self.url).bool(self.token_set).bool(self.enabled).bool(self.watching);
        w.u32(self.edit.as_ref().map_or(0, |e| 1 + e.buf.text().len() as u32));
        w.u32(match self.probe {
            Probe::Idle => 0,
            Probe::Checking => 1,
            Probe::Connected(_) => 2,
            Probe::Failed(_) => 3,
        });
        w.bool(self.problem.is_some());
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!(
            "mray sel={} url_set={} token_set={} on={} watching={} editing={} probe={:?}",
            self.sel.0, !self.url.is_empty(), self.token_set, self.enabled, self.watching, self.edit.is_some(), self.probe
        ));
    }
}

impl MrayPage {
    pub(super) fn new(entry: EntryId) -> Self {
        let mut page = Self {
            entry,
            form: FormTable::new(super::super::registry::BAND),
            state: MrState {
                sel: MrId::Enabled.key(),
                url: String::new(),
                token_set: false,
                enabled: false,
                watching: true,
                edit: None,
                probe: Probe::Idle,
                problem: None,
            },
            write: None,
            read: None,
            probe: None,
        };
        page.rebuild();
        page
    }

    fn rebuild(&mut self) {
        let keep = self.form.selected_id().copied().unwrap_or(MrId::Enabled);
        let draft = self.state.edit.as_ref().map(|e| e.buf.text().to_string());
        let status = status_text(self.state.stored(), self.state.problem, self.state.probe);
        self.form.table.compact = false;
        let form = mray_form(self.state.stored(), draft.as_deref(), self.state.probe, self.state.problem.is_some(), &status);
        self.form.set(form, Some(&keep));
        self.form.table.list_focused = true;
    }

    fn view(&self) -> TableScreen<'_> {
        TableScreen::new(
            Header::new(RouteLayout::screen(), Some(msg::settings_title()), msg::mray_title(), msg::mray_copy()),
            &self.form.table, GroupId(0), self.entry,
        ).keyed(&self.form)
    }

    fn ask_read(&mut self, fx: &mut Effects<'_, InnerHost>) {
        let (reply, receipt) = std::sync::mpsc::channel();
        fx.push(Fx::App(AppFx::Preferences(super::super::registry::PreferenceCmd::MrayRead { reply })));
        self.read = Some(receipt);
    }

    /// Ask the service for its status; only a complete link has one to ask.
    fn ask_status(&mut self, fx: &mut Effects<'_, InnerHost>) {
        if !self.state.stored().complete() {
            self.state.probe = Probe::Idle;
            self.probe = None;
            return;
        }
        let (reply, receipt) = std::sync::mpsc::channel();
        fx.push(Fx::App(AppFx::Preferences(super::super::registry::PreferenceCmd::MrayStatus { reply })));
        self.probe = Some(receipt);
        self.state.probe = Probe::Checking;
    }

    fn keyboard(up: bool, fx: &mut Effects<'_, InnerHost>) {
        fx.push(Fx::Deliver(MachineId::Instance(InstanceId(0)), Delivery::Keyboard { up }));
    }

    fn send(&mut self, change: MrayChange, fx: &mut Effects<'_, InnerHost>) {
        match &change {
            MrayChange::Url(url) => self.state.url.clone_from(url),
            MrayChange::Enabled(on) => self.state.enabled = *on,
            MrayChange::Watching(on) => self.state.watching = *on,
            MrayChange::Forget => {
                self.state.url.clear();
                self.state.token_set = false;
                self.state.enabled = false;
                self.state.watching = true;
            }
        }
        let (reply, receipt) = std::sync::mpsc::channel();
        fx.push(Fx::App(AppFx::Preferences(super::super::registry::PreferenceCmd::MrayLink { change, reply })));
        self.write = Some(receipt);
        self.state.probe = Probe::Idle;
        self.probe = None;
    }

    fn begin_edit(&mut self, fx: &mut Effects<'_, InnerHost>) {
        let text = self.state.url.clone();
        let len = text.len();
        self.state.edit = Some(Edit { buf: TextBuffer::new(text, len), keyboard_up: true });
        self.state.problem = None;
        Self::keyboard(true, fx);
        self.rebuild();
        fx.invalidate(Provenance::Input);
    }

    /// Finish typing: settle the draft and send it, or say why it cannot be.
    fn finish_edit(&mut self, commit: bool, fx: &mut Effects<'_, InnerHost>) {
        let Some(mut edit) = self.state.edit.take() else { return };
        if edit.keyboard_up { Self::keyboard(false, fx); }
        edit.keyboard_up = false;
        let typed = edit.buf.text();
        if commit && !typed.trim().is_empty() {
            match MrayLink::normalize_url(typed) {
                Ok(url) => {
                    self.state.problem = None;
                    self.send(MrayChange::Url(url), fx);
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
        match row {
            MrId::Enabled => {
                let on = !self.state.enabled;
                self.send(MrayChange::Enabled(on), fx);
            }
            MrId::Watching => {
                let on = !self.state.watching;
                self.send(MrayChange::Watching(on), fx);
            }
            MrId::Address => {
                self.begin_edit(fx);
                return;
            }
            // the indicator rows ask the service again
            MrId::Amazon | MrId::Usage => {
                if self.write.is_none() && self.probe.is_none() {
                    self.ask_status(fx);
                }
            }
        }
        self.rebuild();
        fx.invalidate(Provenance::Input);
    }

    /// Settle an answered write (followed by a read of what is now stored, then a status ask), a read and a status.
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
                    if let Ok((url, token_set, enabled, watching)) = answer {
                        (self.state.url, self.state.token_set) = (url, token_set);
                        (self.state.enabled, self.state.watching) = (enabled, watching);
                        self.ask_status(fx);
                    }
                    moved = true;
                }
            }
        }
        if let Some(receipt) = &self.probe {
            match receipt.try_recv() {
                Err(TryRecvError::Empty) => {}
                answer => {
                    self.probe = None;
                    self.state.probe = match answer {
                        Ok(Ok(status)) => Probe::Connected(status),
                        Ok(Err(error)) => Probe::Failed(error),
                        _ => Probe::Failed(MrayError::Unreachable),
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

impl Machine<InnerHost> for MrayPage {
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

plx_ui::focusable_via_view!(MrayPage, InnerHost, view);

impl Screen<InnerHost> for MrayPage {
    fn name(&self) -> &'static str { "mray" }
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
#[path = "settings_mray_tests.rs"]
mod tests;
