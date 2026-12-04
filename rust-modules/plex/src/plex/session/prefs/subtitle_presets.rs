//! **The subtitle looks a profile saved under a name**, kept per profile in `profile_prefs`
//! (`ProfilePrefs::subtitle_presets`).
//!
//! The look in use stays ONE global preference ([`super::super::SubtitleLook`]); a saved preset is
//! only a named copy of its styling that can be applied over it. A preset stores the styling, never
//! the viewer's brightness or their choice about a file's own styling: those belong to the viewer,
//! as they do when a built-in preset is picked. A preset counts as "in use" when the look in use has
//! the same styling ([`SubtitleLook::same_style`]), whatever the look is labelled.
//!
//! Every edit is one [`PresetChange`] applied by pure code to the list the profile holds, so the
//! Settings page and the stored record agree and an undo is the inverse change.
//!
//! The record lives in `profile_prefs`, which sign-out and "Delete all local data" drop with the
//! credentials (`ACCOUNT_BOUND_PREFERENCES`).
use super::super::subtitle_look::{LookPreset, SubtitleLook, BRIGHTNESS_STEPS};
use serde::{Deserialize, Serialize};

/// Most presets one profile keeps.
pub const USER_PRESETS_MAX: usize = 10;
/// The longest name, in characters: the rows that show it have a fixed width.
pub const PRESET_NAME_MAX: usize = 24;

/// One saved look: a stable id (the list's order is the order saved), the viewer's name for it and
/// its styling.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserPreset {
    pub id: u32,
    pub name: String,
    pub look: SubtitleLook,
}

/// A look as a saved preset keeps it: labelled `Custom`, at full brightness, with a file's own
/// styling left to the viewer.
fn stored(look: &SubtitleLook) -> SubtitleLook {
    SubtitleLook { preset: LookPreset::Custom, brightness: BRIGHTNESS_STEPS[0], keep_file_style: false, ..*look }.clamped()
}

impl UserPreset {
    /// This preset picked over `current`: its styling, labelled `Custom`, with the brightness and the
    /// file-styling choice left as the viewer had them.
    pub fn applied(&self, current: &SubtitleLook) -> SubtitleLook {
        SubtitleLook { brightness: current.brightness, keep_file_style: current.keep_file_style, ..self.look }.clamped()
    }

    /// Whether `current` is this preset in use: labelled Custom (what applying a preset leaves) and
    /// with its styling. A built-in preset's label wins over a saved look that happens to match it.
    pub fn is_in_use(&self, current: &SubtitleLook) -> bool {
        current.preset == LookPreset::Custom && self.look.same_style(current)
    }
}

/// A typed name as it is kept: whitespace collapsed, at most [`PRESET_NAME_MAX`] characters.
/// `None` when nothing is left.
pub fn clean_name(raw: &str) -> Option<String> {
    let words = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = words.chars().take(PRESET_NAME_MAX).collect();
    let name = name.trim_end().to_string();
    (!name.is_empty()).then_some(name)
}

/// The name a new preset is offered: `make(n)` for the smallest `n` from 1 that no preset in `list`
/// already carries.
pub fn default_name(list: &[UserPreset], make: impl Fn(u32) -> String) -> String {
    (1u32..).map(&make).find(|name| !list.iter().any(|p| p.name.eq_ignore_ascii_case(name))).unwrap_or_default()
}

/// `name` made different from every other preset's by a " 2", " 3" … suffix; the base is shortened
/// to keep the whole inside [`PRESET_NAME_MAX`].
fn unique_name(list: &[UserPreset], skip: Option<u32>, name: String) -> String {
    let taken = |n: &str| list.iter().any(|p| Some(p.id) != skip && p.name.eq_ignore_ascii_case(n));
    if !taken(&name) {
        return name;
    }
    (2u32..)
        .map(|n| {
            let suffix = format!(" {n}");
            let room = PRESET_NAME_MAX - suffix.chars().count();
            let base: String = name.chars().take(room).collect();
            format!("{}{suffix}", base.trim_end())
        })
        .find(|candidate| !taken(candidate))
        .unwrap_or(name)
}

/// One edit of the saved list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresetChange {
    /// Keep `look` under `name` (an empty name is refused). The new preset goes last.
    Save { name: String, look: SubtitleLook },
    Rename { id: u32, name: String },
    /// Replace the preset's styling with `look`.
    Update { id: u32, look: SubtitleLook },
    Delete { id: u32 },
    /// Put a preset back where it was: the inverse of a delete, and of an update or a rename (its
    /// old name and look replace the new ones).
    Restore { index: usize, preset: UserPreset },
}

impl PresetChange {
    /// Apply to `list`; false when nothing changed (a full list, an unknown id, an empty name, a
    /// change that would leave the list as it is).
    pub fn apply(&self, list: &mut Vec<UserPreset>) -> bool {
        match self {
            PresetChange::Save { name, look } => {
                let Some(name) = clean_name(name) else { return false };
                if list.len() >= USER_PRESETS_MAX {
                    return false;
                }
                let id = list.iter().map(|p| p.id).max().map_or(1, |m| m + 1);
                let name = unique_name(list, None, name);
                list.push(UserPreset { id, name, look: stored(look) });
                true
            }
            PresetChange::Rename { id, name } => {
                let Some(name) = clean_name(name) else { return false };
                let name = unique_name(list, Some(*id), name);
                match list.iter_mut().find(|p| p.id == *id) {
                    Some(p) if p.name != name => {
                        p.name = name;
                        true
                    }
                    _ => false,
                }
            }
            PresetChange::Update { id, look } => match list.iter_mut().find(|p| p.id == *id) {
                Some(p) if p.look != stored(look) => {
                    p.look = stored(look);
                    true
                }
                _ => false,
            },
            PresetChange::Delete { id } => {
                let before = list.len();
                list.retain(|p| p.id != *id);
                list.len() != before
            }
            PresetChange::Restore { index, preset } => {
                if let Some(held) = list.iter_mut().find(|p| p.id == preset.id) {
                    // an undone rename or update
                    let was = std::mem::replace(held, preset.clone());
                    return was != *preset;
                }
                if list.len() >= USER_PRESETS_MAX {
                    return false;
                }
                list.insert((*index).min(list.len()), preset.clone());
                true
            }
        }
    }
}

/// A list as read from a file: at most [`USER_PRESETS_MAX`] presets, names cleaned, and an id used
/// twice kept once.
pub fn sanitized(list: Vec<UserPreset>) -> Vec<UserPreset> {
    let mut out: Vec<UserPreset> = Vec::with_capacity(list.len().min(USER_PRESETS_MAX));
    for mut p in list {
        if out.len() == USER_PRESETS_MAX || out.iter().any(|o| o.id == p.id) {
            continue;
        }
        let Some(name) = clean_name(&p.name) else { continue };
        p.name = name;
        p.look = stored(&p.look);
        out.push(p);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(preset: LookPreset) -> SubtitleLook {
        preset.look()
    }

    fn save(list: &mut Vec<UserPreset>, name: &str, preset: LookPreset) -> bool {
        PresetChange::Save { name: name.into(), look: look(preset) }.apply(list)
    }

    #[test]
    fn a_saved_preset_keeps_the_styling_and_not_the_viewers_own_choices() {
        let mut list = Vec::new();
        let current = SubtitleLook { brightness: 55, keep_file_style: true, ..look(LookPreset::Netflix) };
        assert!(PresetChange::Save { name: "  Night   film ".into(), look: current }.apply(&mut list));
        let p = &list[0];
        assert_eq!((p.id, p.name.as_str()), (1, "Night film"));
        assert_eq!((p.look.preset, p.look.brightness, p.look.keep_file_style), (LookPreset::Custom, 100, false));
        assert!(p.look.same_style(&current), "matched by styling, not by label or brightness");
        assert!(!p.is_in_use(&current), "a built-in label in force is not the saved preset");
        assert!(p.is_in_use(&SubtitleLook { preset: LookPreset::Custom, brightness: 40, ..current }));

        let over = SubtitleLook { brightness: 70, keep_file_style: true, ..look(LookPreset::Classic) };
        let applied = p.applied(&over);
        assert_eq!((applied.brightness, applied.keep_file_style), (70, true));
        assert!(applied.same_style(&current) && applied.preset == LookPreset::Custom);
    }

    #[test]
    fn names_are_cleaned_made_unique_and_defaulted() {
        let mut list = Vec::new();
        assert!(!save(&mut list, "   ", LookPreset::Netflix), "an empty name is refused");
        assert!(save(&mut list, "Movies", LookPreset::Netflix));
        assert!(save(&mut list, "movies", LookPreset::Classic));
        assert_eq!(list[1].name, "movies 2", "a name never repeats, whatever its case");
        let long = "x".repeat(40);
        assert!(save(&mut list, &long, LookPreset::Outline));
        assert_eq!(list[2].name.chars().count(), PRESET_NAME_MAX);
        assert!(save(&mut list, &long, LookPreset::LargePrint));
        assert!(list[3].name.ends_with(" 2") && list[3].name.chars().count() <= PRESET_NAME_MAX);

        let mut list = Vec::new();
        assert_eq!(default_name(&list, |n| format!("My style {n}")), "My style 1");
        assert!(save(&mut list, "My style 1", LookPreset::Netflix));
        assert!(save(&mut list, "My style 3", LookPreset::Classic));
        assert_eq!(default_name(&list, |n| format!("My style {n}")), "My style 2");
    }

    #[test]
    fn the_list_stops_at_the_cap() {
        let mut list = Vec::new();
        for n in 0..USER_PRESETS_MAX {
            assert!(save(&mut list, &format!("P{n}"), LookPreset::Netflix));
        }
        assert!(!save(&mut list, "One too many", LookPreset::Classic));
        assert_eq!(list.len(), USER_PRESETS_MAX);
        let gone = list.remove(3);
        assert!(save(&mut list, "Room again", LookPreset::Classic));
        assert!(list.iter().all(|p| p.id != gone.id), "an id is not reused while a later one stands");
    }

    #[test]
    fn rename_update_and_delete_each_undo_with_one_restore() {
        let mut list = Vec::new();
        save(&mut list, "A", LookPreset::Netflix);
        save(&mut list, "B", LookPreset::Classic);
        save(&mut list, "C", LookPreset::Outline);
        let before = list.clone();

        let held = list[1].clone();
        assert!(PresetChange::Rename { id: held.id, name: "Bee".into() }.apply(&mut list));
        assert_eq!(list[1].name, "Bee");
        assert!(!PresetChange::Rename { id: held.id, name: "Bee".into() }.apply(&mut list), "no change, no write");
        assert!(PresetChange::Restore { index: 1, preset: held.clone() }.apply(&mut list));
        assert_eq!(list, before);

        assert!(PresetChange::Update { id: held.id, look: look(LookPreset::HighContrast) }.apply(&mut list));
        assert!(list[1].look.same_style(&look(LookPreset::HighContrast)));
        assert!(PresetChange::Restore { index: 1, preset: held.clone() }.apply(&mut list));
        assert_eq!(list, before);

        assert!(PresetChange::Delete { id: held.id }.apply(&mut list));
        assert_eq!(list.len(), 2);
        assert!(!PresetChange::Delete { id: held.id }.apply(&mut list), "already gone");
        assert!(PresetChange::Restore { index: 1, preset: held }.apply(&mut list));
        assert_eq!(list, before, "back in the same place");
    }

    #[test]
    fn a_stored_list_is_trimmed_to_what_the_page_can_hold() {
        let p = |id: u32, name: &str| UserPreset { id, name: name.into(), look: SubtitleLook::default() };
        let mut raw: Vec<UserPreset> = (1..=14).map(|n| p(n, &format!(" N{n} "))).collect();
        raw.insert(1, p(1, "same id"));
        raw.insert(0, p(99, "   "));
        let list = sanitized(raw);
        assert_eq!(list.len(), USER_PRESETS_MAX);
        assert_eq!((list[0].id, list[0].name.as_str()), (1, "N1"));
    }

    #[test]
    fn a_damaged_entry_reads_as_defaults_not_as_an_error() {
        let json = r#"[{"id":4,"name":"Mine","look":{"size_pct":"huge","bold":false}}]"#;
        let list: Vec<UserPreset> = serde_json::from_str(json).unwrap();
        assert_eq!((list[0].id, list[0].name.as_str()), (4, "Mine"));
        assert!(!list[0].look.bold && list[0].look.size_pct == SubtitleLook::DEFAULT.size_pct);
    }
}
