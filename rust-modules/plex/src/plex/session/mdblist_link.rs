//! **The viewer's MDBList API key, whether MDBList is on, and the lists they added as extra rows**
//! (Settings > Integrations > MDBList).
//!
//! The key is a credential: it lives under the session's `mdblist` extension key, which is in the
//! PROTECTED half of the record beside the Plex tokens, and goes with the session when the viewer
//! signs out. [`MdbListLink`]'s `Debug` prints only whether a key is held, so a `{:?}` anywhere
//! cannot leak it.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A list the viewer added: the address it is read at (`ListRef::key`), the name it is shown under, and
/// whether it belongs to the viewer's own MDBList account (the plan limits those and other users' lists apart).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListEntry {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub own: bool,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdbListLink {
    /// The API key of the viewer's MDBList account; empty when none was typed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
    /// The viewer turned MDBList on.
    #[serde(default)]
    pub enabled: bool,
    /// The lists added as extra rows, in the order added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lists: Vec<ListEntry>,
}

impl std::fmt::Debug for MdbListLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MdbListLink {{ key: {}, enabled: {}, lists: {} }}", if self.key.is_empty() { "none" } else { "held" }, self.enabled, self.lists.len())
    }
}

impl MdbListLink {
    /// A key as it may be stored: trimmed, letters and digits only (MDBList's are about 25 of them), so it
    /// can sit in a request address as it is. The settings page and the import file both use this.
    pub fn normalize_key(text: &str) -> Option<String> {
        let key = text.trim();
        (!key.is_empty() && key.len() <= 64 && key.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| key.to_string())
    }

    /// Nothing set: the session omits the key.
    pub fn is_empty(&self) -> bool {
        self.key.is_empty() && !self.enabled && self.lists.is_empty()
    }

    /// Turned on with a key: Discover offers MDBList's filters, sorts, scores and lists.
    pub fn is_ready(&self) -> bool {
        self.enabled && !self.key.is_empty()
    }

    pub fn from_value(value: &Value) -> Self {
        serde_json::from_value(value.clone()).unwrap_or_default()
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// One edit of the stored link. `Debug` never prints a key.
#[derive(Clone, PartialEq, Eq)]
pub enum MdbListChange {
    /// A new key, trimmed by the screen that took it.
    Key(String),
    Enabled(bool),
    /// A list added, or renamed when its address is already there.
    AddList(ListEntry),
    /// The list at this address removed.
    RemoveList(String),
    Forget,
}

impl std::fmt::Debug for MdbListChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MdbListChange::Key(_) => f.write_str("MdbListChange::Key(..)"),
            MdbListChange::Enabled(on) => write!(f, "MdbListChange::Enabled({on})"),
            MdbListChange::AddList(list) => write!(f, "MdbListChange::AddList({:?})", list.key),
            MdbListChange::RemoveList(key) => write!(f, "MdbListChange::RemoveList({key:?})"),
            MdbListChange::Forget => f.write_str("MdbListChange::Forget"),
        }
    }
}

impl MdbListChange {
    /// `link` with this edit made.
    pub fn applied(&self, link: &MdbListLink) -> MdbListLink {
        let mut next = link.clone();
        match self {
            MdbListChange::Key(key) => next.key = key.clone(),
            MdbListChange::Enabled(on) => next.enabled = *on,
            MdbListChange::AddList(list) => match next.lists.iter_mut().find(|have| have.key == list.key) {
                Some(have) => have.name = list.name.clone(),
                None => next.lists.push(list.clone()),
            },
            MdbListChange::RemoveList(key) => next.lists.retain(|have| have.key != *key),
            MdbListChange::Forget => next = MdbListLink::default(),
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linked() -> MdbListLink {
        MdbListLink { key: "secret-key".into(), enabled: true, lists: vec![ListEntry { key: "14".into(), name: "Top".into(), own: false }] }
    }

    #[test]
    fn debug_says_a_key_is_held_and_never_shows_it() {
        let shown = format!("{:?} {:?}", linked(), MdbListChange::Key("secret-key".into()));
        assert!(shown.contains("held"), "{shown}");
        assert!(!shown.contains("secret"), "{shown}");
    }

    #[test]
    fn lists_are_added_once_renamed_in_place_and_removed_by_address() {
        let added = MdbListChange::AddList(ListEntry { key: "me/picks".into(), name: "Picks".into(), own: true }).applied(&linked());
        assert_eq!(added.lists.iter().map(|l| l.key.as_str()).collect::<Vec<_>>(), ["14", "me/picks"]);
        let renamed = MdbListChange::AddList(ListEntry { key: "14".into(), name: "Top 10".into(), own: false }).applied(&added);
        assert_eq!((renamed.lists.len(), renamed.lists[0].name.as_str()), (2, "Top 10"));
        assert_eq!(MdbListChange::RemoveList("14".into()).applied(&renamed).lists.len(), 1);
    }

    #[test]
    fn the_link_round_trips_through_the_extension_value_and_forget_empties_it() {
        assert_eq!(MdbListLink::from_value(&linked().to_value()), linked());
        assert_eq!(MdbListLink::from_value(&Value::String("junk".into())), MdbListLink::default());
        assert!(MdbListChange::Forget.applied(&linked()).is_empty());
        assert!(!MdbListChange::Enabled(false).applied(&linked()).is_ready());
        assert!(!MdbListChange::Key(String::new()).applied(&linked()).is_ready(), "on without a key is not ready");
    }
}
