//! The levels of **Settings > Subtitles** that manage saved presets: the presets list, one saved
//! preset's options, and the name box. They are modes of the one page, so they share its live
//! preview: the focused preset is drawn at once, before it is chosen.
//!
//! Saved presets are the profile's own ([`UserPreset`], at most [`USER_PRESETS_MAX`]); the page
//! keeps a mirror it edits at once and sends each change through the preferences door.
//! The table rows have no hold, so a saved preset's options open with RIGHT (its chevron) and
//! OK uses it. One change of a saved preset can be taken back from an Undo row.

use super::*;
use plx_machine::machine::{InputEvent, InputKind, TextEdit};
use plx_plex::plex::session::{
    clean_preset_name, default_preset_name, PresetChange, PRESET_NAME_MAX,
};
use plx_ui::text_buffer::TextBuffer;

/// Every row any level of the page can list. The key is the focus identity: the look's own rows
/// keep theirs, the rest sit in their own bands (all far below the engine's `BAND`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum RowId {
    Field(Field),
    /// A built-in preset, by place in [`LookPreset::PICKER`].
    Builtin(usize),
    /// A saved preset, by id.
    User(u32),
    SaveNew,
    Undo,
    Rename,
    Update,
    Delete,
    Name,
}

impl FormId for RowId {
    fn key(&self) -> RowKey {
        RowKey(match self {
            RowId::Field(field) => field.key().0,
            RowId::Builtin(i) => 100 + *i as u32,
            RowId::SaveNew => 900,
            RowId::Undo => 901,
            RowId::Rename => 910,
            RowId::Update => 911,
            RowId::Delete => 912,
            RowId::Name => 920,
            RowId::User(id) => 1000 + (*id).min(1_000_000),
        })
    }
}

/// What the Undo row takes back.
pub(super) struct Undo {
    kind: UndoKind,
    /// The preset's name before the change, for the line under the row.
    name: String,
    restore: PresetChange,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UndoKind {
    Deleted,
    Updated,
    Renamed,
}

impl Undo {
    #[cfg(test)]
    pub(super) fn deleted_for_test(name: &str) -> Self {
        Self { kind: UndoKind::Deleted, name: name.to_string(), restore: PresetChange::Delete { id: 0 } }
    }

    fn detail(&self) -> String {
        match self.kind {
            UndoKind::Deleted => msg::subtitles_undo_deleted(&self.name),
            UndoKind::Updated => msg::subtitles_undo_updated(&self.name),
            UndoKind::Renamed => msg::subtitles_undo_renamed(&self.name),
        }
    }
}

/// A name being typed: for a new preset (`target` `None`) or a rename. `from` is the level to
/// return to when it ends.
pub(super) struct Naming {
    target: Option<u32>,
    from: Mode,
    pub(super) buf: TextBuffer,
    keyboard_up: bool,
}

/// The Preset row's LEFT and RIGHT: through the built-in presets, then the saved ones, wrapping.
/// The look in use is placed in that order by its label, or by being a saved preset's styling.
pub(super) fn step_preset(look: &SubtitleLook, users: &[UserPreset], delta: i32) -> SubtitleLook {
    let builtin = LookPreset::PICKER.len();
    let total = builtin + users.len();
    let here = users
        .iter()
        .position(|u| u.is_in_use(look))
        .map(|i| builtin + i)
        .or_else(|| LookPreset::PICKER.iter().position(|p| *p == look.preset));
    // a hand-edited look is on no preset: either arrow enters the list at its near end
    let next = match here {
        Some(here) => (here as i32 + delta).rem_euclid(total as i32) as usize,
        None if delta > 0 => 0,
        None => total - 1,
    };
    if next < builtin { LookPreset::PICKER[next].applied(look) } else { users[next - builtin].applied(look) }
}

pub(super) fn presets_form(look: &SubtitleLook, users: &[UserPreset], undo: Option<&Undo>) -> Form<RowId, RowId, SettingsPage> {
    let builtin = LookPreset::PICKER.iter().enumerate().fold(FormSection::new(msg::subtitles_presets_builtin()), |section, (i, preset)| {
        let id = RowId::Builtin(i);
        // a saved preset in use is the one ticked, not the built-in it was made from
        let current = look.preset == *preset && !users.iter().any(|u| u.is_in_use(look));
        section.choice(id, id, Row::new(preset_label(*preset)), |_| current)
    });
    let full = users.len() >= USER_PRESETS_MAX;
    let mut yours = FormSection::new(msg::subtitles_presets_yours());
    if let Some(undo) = undo {
        yours = yours.item(RowId::Undo, RowKind::Button, RowId::Undo, Row::new(msg::subtitles_undo()).detail(undo.detail()));
    }
    for user in users {
        let id = RowId::User(user.id);
        yours = yours.choice(id, id, Row::new(user.name.as_str()).chevron(true), |_| user.is_in_use(look));
    }
    let save = Row::new(msg::subtitles_row_save_preset());
    let save = if full { save.detail(msg::subtitles_presets_full(USER_PRESETS_MAX as i64)) } else { save };
    yours = yours.item(RowId::SaveNew, RowKind::Button, RowId::SaveNew, save).disabled(full);
    Form::new().section(builtin).section(yours)
}

pub(super) fn actions_form(look: &SubtitleLook, preset: &UserPreset) -> Form<RowId, RowId, SettingsPage> {
    let same = preset.look.same_style(look);
    let update = Row::new(msg::subtitles_action_update());
    let update = if same { update.detail(msg::subtitles_action_update_same()) } else { update };
    Form::new().section(
        FormSection::new("")
            .item(RowId::Rename, RowKind::Button, RowId::Rename, Row::new(msg::subtitles_action_rename()))
            .item(RowId::Update, RowKind::Button, RowId::Update, update)
            .disabled(same)
            .item(RowId::Delete, RowKind::Button, RowId::Delete, Row::new(msg::subtitles_action_delete()).destructive(true)),
    )
}

pub(super) fn naming_form(draft: &str) -> Form<RowId, RowId, SettingsPage> {
    Form::new().section(
        FormSection::new("").item(
            RowId::Name,
            RowKind::Button,
            RowId::Name,
            Row::new(msg::subtitles_name_row()).value(draft),
        ),
    )
}

impl SubtitlesPage {
    pub(super) fn user(&self, id: u32) -> Option<&UserPreset> {
        self.state.users.iter().find(|u| u.id == id)
    }

    /// The rows, title and sentence for the level the page is on.
    pub(super) fn form_for_mode(&self) -> (Form<RowId, RowId, SettingsPage>, String, &'static str) {
        let (look, users) = (&self.state.look, self.state.users.as_slice());
        match self.state.mode {
            Mode::Main => (subtitles_form(look, users, self.state.choices), msg::subtitles_title().to_string(), about_look(look, users)),
            Mode::Presets => (presets_form(look, users, self.undo.as_ref()), msg::subtitles_presets_title().to_string(), msg::subtitles_presets_copy()),
            Mode::Actions(id) => match self.user(id) {
                Some(preset) => (actions_form(look, preset), preset.name.clone(), msg::subtitles_actions_copy()),
                None => (presets_form(look, users, self.undo.as_ref()), msg::subtitles_presets_title().to_string(), msg::subtitles_presets_copy()),
            },
            Mode::Naming => {
                let draft = self.naming.as_ref().map_or("", |n| n.buf.text());
                (naming_form(draft), msg::subtitles_name_title().to_string(), msg::subtitles_name_copy())
            }
        }
    }

    /// The look the preview draws: the focused preset while the list is open, else the look in use.
    pub(super) fn shown_look(&self) -> SubtitleLook {
        let look = self.state.look;
        let focused = match self.state.mode {
            Mode::Presets => self.form.selected_id().copied(),
            Mode::Actions(id) => Some(RowId::User(id)),
            _ => None,
        };
        match focused {
            Some(RowId::Builtin(i)) => LookPreset::PICKER[i].applied(&look),
            Some(RowId::User(id)) => self.user(id).map_or(look, |u| u.applied(&look)),
            _ => look,
        }
    }

    /// The Presets row to land on: the preset in use.
    pub(super) fn current_preset_row(&self) -> RowId {
        let look = &self.state.look;
        match self.state.users.iter().find(|u| u.is_in_use(look)) {
            Some(user) => RowId::User(user.id),
            None => RowId::Builtin(LookPreset::PICKER.iter().position(|p| *p == look.preset).unwrap_or(0)),
        }
    }

    /// Move to `mode` with the cursor on `row`, and tell the focus engine.
    pub(super) fn go(&mut self, mode: Mode, row: RowId, fx: &mut Effects<'_, InnerHost>) {
        self.state.mode = mode;
        if mode == Mode::Main {
            self.undo = None;
        }
        let land = self.rebuild_to(Some(row));
        fx.push(Fx::Deliver(
            MachineId::Instance(InstanceId(0)),
            Delivery::Screen(ScreenEvent::Enter(Enter::Fresh {
                focus: FocusTarget::Elem(FocusKey { entry: self.entry, elem: land.key().0 }),
            })),
        ));
        fx.invalidate(Provenance::Input);
    }

    /// One level back. `false` on the page's first level, where Back leaves the page.
    pub(super) fn leave(&mut self, fx: &mut Effects<'_, InnerHost>) -> bool {
        match self.state.mode {
            Mode::Main => return false,
            Mode::Presets => self.go(Mode::Main, RowId::Field(Field::Preset), fx),
            Mode::Actions(id) => self.go(Mode::Presets, RowId::User(id), fx),
            Mode::Naming => self.finish_naming(false, fx),
        }
        true
    }

    pub(super) fn open_actions(&mut self, fx: &mut Effects<'_, InnerHost>) {
        if let Some(RowId::User(id)) = self.form.selected_id().copied() {
            self.go(Mode::Actions(id), RowId::Rename, fx);
        }
    }

    pub(super) fn activate_row(&mut self, row: RowId, fx: &mut Effects<'_, InnerHost>) {
        match row {
            RowId::Field(field) => self.adjust_row(field.key().0, 1, true, fx),
            RowId::Builtin(i) => {
                let next = LookPreset::PICKER[i].applied(&self.state.look);
                self.send(next, fx);
                self.go(Mode::Main, RowId::Field(Field::Preset), fx);
            }
            RowId::User(id) => {
                if let Some(next) = self.user(id).map(|u| u.applied(&self.state.look)) {
                    self.send(next, fx);
                    self.go(Mode::Main, RowId::Field(Field::Preset), fx);
                }
            }
            RowId::SaveNew => self.begin_naming(None, Mode::Presets, fx),
            RowId::Undo => self.take_back(fx),
            RowId::Rename => {
                if let Mode::Actions(id) = self.state.mode {
                    self.begin_naming(Some(id), self.state.mode, fx);
                }
            }
            RowId::Update => {
                if let Mode::Actions(id) = self.state.mode {
                    self.update_preset(id, fx);
                }
            }
            RowId::Delete => {
                if let Mode::Actions(id) = self.state.mode {
                    self.delete_preset(id, fx);
                }
            }
            RowId::Name => self.raise_keyboard(fx),
        }
    }

    fn update_preset(&mut self, id: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(index) = self.state.users.iter().position(|u| u.id == id) else { return };
        let held = self.state.users[index].clone();
        let look = self.state.look;
        if self.change(PresetChange::Update { id, look }, fx) {
            self.undo = Some(Undo { kind: UndoKind::Updated, name: held.name.clone(), restore: PresetChange::Restore { index, preset: held } });
        }
        self.go(Mode::Presets, RowId::User(id), fx);
    }

    fn delete_preset(&mut self, id: u32, fx: &mut Effects<'_, InnerHost>) {
        let Some(index) = self.state.users.iter().position(|u| u.id == id) else { return };
        let held = self.state.users[index].clone();
        if self.change(PresetChange::Delete { id }, fx) {
            self.undo = Some(Undo { kind: UndoKind::Deleted, name: held.name.clone(), restore: PresetChange::Restore { index, preset: held } });
        }
        self.go(Mode::Presets, RowId::Undo, fx);
    }

    fn take_back(&mut self, fx: &mut Effects<'_, InnerHost>) {
        let Some(undo) = self.undo.take() else { return };
        let land = match &undo.restore {
            PresetChange::Restore { preset, .. } => RowId::User(preset.id),
            _ => RowId::SaveNew,
        };
        self.change(undo.restore, fx);
        self.go(Mode::Presets, land, fx);
    }

    /// Apply `change` to the mirror and send it. `false` when it changed nothing.
    fn change(&mut self, change: PresetChange, fx: &mut Effects<'_, InnerHost>) -> bool {
        if !change.apply(&mut self.state.users) {
            return false;
        }
        let (reply, receipt) = std::sync::mpsc::channel();
        fx.push(Fx::App(AppFx::Preferences(crate::registry::PreferenceCmd::SubtitlePresets { change, reply })));
        self.preset_writes.push(receipt);
        true
    }

    /// Ask the app for the stored list; the answer lands in [`Self::poll_presets`].
    pub(super) fn ask_read(&mut self, fx: &mut Effects<'_, InnerHost>) {
        let (reply, receipt) = std::sync::mpsc::channel();
        fx.push(Fx::App(AppFx::Preferences(crate::registry::PreferenceCmd::SubtitlePresetsRead { reply })));
        self.preset_read = Some(receipt);
    }

    /// Settle answered writes, then read the stored list once none is out, so the mirror is what
    /// was kept and not what was hoped for.
    pub(super) fn poll_presets(&mut self) -> bool {
        use std::sync::mpsc::TryRecvError::Empty;
        let before = self.preset_writes.len();
        self.preset_writes.retain(|receipt| matches!(receipt.try_recv(), Err(Empty)));
        // the last answer in: read what was kept (the Tick asks, it has the effects)
        self.reread |= before > 0 && self.preset_writes.is_empty();
        let Some(receipt) = &self.preset_read else { return false };
        match receipt.try_recv() {
            Err(Empty) => false,
            Err(_) => {
                self.preset_read = None;
                false
            }
            Ok(list) => {
                self.preset_read = None;
                if !self.preset_writes.is_empty() || list == self.state.users {
                    return false;
                }
                self.state.users = list;
                self.rebuild();
                true
            }
        }
    }

    // ----- the name box -----

    fn keyboard(up: bool, fx: &mut Effects<'_, InnerHost>) {
        fx.push(Fx::Deliver(MachineId::Instance(InstanceId(0)), Delivery::Keyboard { up }));
    }

    fn raise_keyboard(&mut self, fx: &mut Effects<'_, InnerHost>) {
        if let Some(naming) = self.naming.as_mut().filter(|n| !n.keyboard_up) {
            naming.keyboard_up = true;
            Self::keyboard(true, fx);
        }
    }

    pub(super) fn begin_naming(&mut self, target: Option<u32>, from: Mode, fx: &mut Effects<'_, InnerHost>) {
        let text = match target.and_then(|id| self.user(id)) {
            Some(user) => user.name.clone(),
            None => default_preset_name(&self.state.users, |n| msg::subtitles_preset_default_name(n as i64)),
        };
        let len = text.len();
        self.naming = Some(Naming { target, from, buf: TextBuffer::new(text, len), keyboard_up: true });
        Self::keyboard(true, fx);
        self.go(Mode::Naming, RowId::Name, fx);
    }

    /// Finish typing: keep the name, or drop the draft. An empty name keeps the box open.
    pub(super) fn finish_naming(&mut self, commit: bool, fx: &mut Effects<'_, InnerHost>) {
        let Some(naming) = self.naming.take() else { return };
        let name = clean_preset_name(naming.buf.text());
        if commit && name.is_none() {
            self.naming = Some(naming);
            return;
        }
        if naming.keyboard_up {
            Self::keyboard(false, fx);
        }
        match (commit.then_some(name).flatten(), naming.target) {
            (Some(name), None) => {
                let look = self.state.look;
                if self.change(PresetChange::Save { name, look }, fx) {
                    // the saved preset becomes the look in use, so the Preset row names it
                    self.send(SubtitleLook { preset: LookPreset::Custom, ..look }, fx);
                    self.go(Mode::Main, RowId::Field(Field::Preset), fx);
                } else {
                    self.go(naming.from, RowId::SaveNew, fx);
                }
            }
            (Some(name), Some(id)) => {
                let held = self.state.users.iter().position(|u| u.id == id).map(|i| (i, self.state.users[i].clone()));
                if let Some((index, held)) = held {
                    if self.change(PresetChange::Rename { id, name }, fx) {
                        self.undo = Some(Undo { kind: UndoKind::Renamed, name: held.name.clone(), restore: PresetChange::Restore { index, preset: held } });
                    }
                }
                self.go(Mode::Presets, RowId::User(id), fx);
            }
            (None, target) => {
                let back = match (naming.from, target) {
                    (Mode::Main, _) => RowId::Field(Field::SavePreset),
                    (Mode::Actions(_), _) => RowId::Rename,
                    _ => RowId::SaveNew,
                };
                self.go(naming.from, back, fx);
            }
        }
    }

    /// While a name is being typed every key is the keyboard's. `None` when none is.
    pub(super) fn step_naming(&mut self, ev: &ScreenEvent<InnerHost>, fx: &mut Effects<'_, InnerHost>) -> Option<Handled> {
        self.naming.as_ref()?;
        match ev {
            ScreenEvent::WillLeave(_) | ScreenEvent::Unmount | ScreenEvent::Cover | ScreenEvent::Suspend => {
                // a name half typed is not kept
                if let Some(naming) = self.naming.take() {
                    if naming.keyboard_up {
                        Self::keyboard(false, fx);
                    }
                    self.state.mode = naming.from;
                    self.rebuild();
                }
                if matches!(ev, ScreenEvent::Unmount) {
                    self.preview.ass.release();
                }
                Some(Handled::Yes)
            }
            ScreenEvent::Activate(_) => {
                self.raise_keyboard(fx);
                Some(Handled::Yes)
            }
            ScreenEvent::Input(InputEvent { kind: InputKind::SystemKeyboard(up), .. }) => {
                // A system dismissal is also used on app background: it is not acceptance.
                if !*up {
                    self.finish_naming(false, fx);
                }
                Some(Handled::Yes)
            }
            ScreenEvent::Input(InputEvent { kind: InputKind::Text(edit), .. }) => {
                if let Some(naming) = self.naming.as_mut() {
                    naming.buf.edit_literal(edit);
                    self.limit_draft();
                }
                self.rebuild();
                fx.invalidate(Provenance::Input);
                Some(Handled::Yes)
            }
            ScreenEvent::Input(InputEvent { kind: InputKind::Key { key, sym, edge, .. }, .. })
                if *edge != plx_machine::machine::Edge::Up =>
            {
                if !self.naming.as_ref().is_some_and(|n| n.keyboard_up) {
                    match *key {
                        Key::Back => self.finish_naming(false, fx),
                        Key::Ok => self.raise_keyboard(fx),
                        _ => {}
                    }
                    return Some(Handled::Yes);
                }
                if char::from_u32(*sym).is_some_and(|c| !c.is_control()) {
                    return Some(Handled::Yes);
                }
                let caret = match (*key, *sym) {
                    (Key::Left, _) => Some(TextEdit::Left),
                    (Key::Right, _) => Some(TextEdit::Right),
                    (_, plx_ui::consts::SDLK_BACKSPACE) => Some(TextEdit::Backspace),
                    (_, plx_ui::consts::SDLK_CLEAR) => Some(TextEdit::Clear),
                    _ => None,
                };
                if let Some(edit) = caret {
                    if let Some(naming) = self.naming.as_mut() {
                        naming.buf.edit(&edit);
                    }
                    self.rebuild();
                    fx.invalidate(Provenance::Input);
                } else if *key == Key::Back {
                    self.finish_naming(false, fx);
                } else if *key == Key::Ok {
                    self.finish_naming(true, fx);
                }
                Some(Handled::Yes)
            }
            _ => None,
        }
    }

    /// A name stops at [`PRESET_NAME_MAX`] characters: the buffer is rebuilt shorter, caret last.
    fn limit_draft(&mut self) {
        let Some(naming) = self.naming.as_mut() else { return };
        if naming.buf.text().chars().count() > PRESET_NAME_MAX {
            let kept: String = naming.buf.text().chars().take(PRESET_NAME_MAX).collect();
            let len = kept.len();
            naming.buf = TextBuffer::new(kept, len);
        }
    }
}
