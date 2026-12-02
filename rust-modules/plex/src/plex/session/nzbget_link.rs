//! **Where the viewer's NZBGet runs, and who it lets in** (Settings > Integrations > NZBGet). Used
//! only to read the live progress of a download that Radarr or Sonarr handed to it.
//!
//! One link, stored under the session's `nzbget` extension key, which is in the PROTECTED half of the
//! record beside the Plex tokens: sealed, never in the public preferences, and dropped with the rest of
//! the account-bound record on sign-out. The address follows Bazarr's rules
//! ([`BazarrLink::normalize_url`]: plain `http://` only for the home network). NZBGet can run with no
//! login at all, so the user name and password may be empty; the link counts as set once it has an
//! address. [`NzbGetLink`]'s `Debug` prints the host and whether a name and a password are set,
//! nothing else.

use super::bazarr_link::{host_of, BazarrLink, UrlProblem};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The longest user name or password: NZBGet's own settings take far less.
const MAX_CREDENTIAL: usize = 128;

/// The session extension key the link is stored under.
const KEY: &str = "nzbget";

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NzbGetLink {
    /// `http://192.168.1.5:6789` or `https://nzbget.example.net`, no path.
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
}

impl std::fmt::Debug for NzbGetLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let set = |s: &str| if s.is_empty() { "unset" } else { "set" };
        write!(f, "NzbGetLink {{ host: {:?}, user: {}, password: {} }}", self.host().unwrap_or(""), set(&self.username), set(&self.password))
    }
}

impl NzbGetLink {
    /// Nothing set: the session omits the key.
    pub fn is_empty(&self) -> bool {
        self.url.is_empty() && self.username.is_empty() && self.password.is_empty()
    }

    /// An address is present: progress asks this NZBGet too.
    pub fn is_complete(&self) -> bool {
        !self.url.is_empty()
    }

    pub fn host(&self) -> Option<&str> {
        host_of(&self.url)
    }

    pub fn normalize_url(typed: &str) -> Result<String, UrlProblem> {
        BazarrLink::normalize_url(typed)
    }

    /// The user name as stored: trimmed, no control characters, and no colon (HTTP Basic joins the
    /// name and password with one). Empty is allowed: it clears the name.
    pub fn normalize_username(typed: &str) -> Option<String> {
        let t = typed.trim();
        (t.len() <= MAX_CREDENTIAL && !t.chars().any(|c| c.is_control() || c == ':')).then(|| t.to_string())
    }

    /// The password as typed: spaces are part of it, control characters are not. Empty clears it.
    pub fn normalize_password(typed: &str) -> Option<String> {
        (typed.len() <= MAX_CREDENTIAL && !typed.chars().any(char::is_control)).then(|| typed.to_string())
    }

    pub(super) fn from_value(value: &Value) -> Self {
        serde_json::from_value(value.clone()).unwrap_or_default()
    }

    pub(super) fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    pub(super) fn key() -> &'static str {
        KEY
    }
}

/// One edit of the stored link. Already normalised; `Debug` never prints a password.
#[derive(Clone, PartialEq, Eq)]
pub enum NzbGetChange {
    Url(String),
    Username(String),
    Password(String),
    Forget,
}

impl std::fmt::Debug for NzbGetChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NzbGetChange::Url(url) => write!(f, "NzbGetChange::Url({url:?})"),
            NzbGetChange::Username(_) => f.write_str("NzbGetChange::Username(..)"),
            NzbGetChange::Password(_) => f.write_str("NzbGetChange::Password(..)"),
            NzbGetChange::Forget => f.write_str("NzbGetChange::Forget"),
        }
    }
}

impl NzbGetChange {
    /// `link` with this edit made.
    pub fn applied(&self, link: &NzbGetLink) -> NzbGetLink {
        match self {
            NzbGetChange::Url(url) => NzbGetLink { url: url.clone(), ..link.clone() },
            NzbGetChange::Username(username) => NzbGetLink { username: username.clone(), ..link.clone() },
            NzbGetChange::Password(password) => NzbGetLink { password: password.clone(), ..link.clone() },
            NzbGetChange::Forget => NzbGetLink::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_prints_the_name_or_password() {
        let link = NzbGetLink { url: "http://192.168.1.5:6789".into(), username: "viewer".into(), password: "hunter2-secret".into() };
        let shown = format!("{link:?} {:?} {:?}", NzbGetChange::Password("hunter2-secret".into()), NzbGetChange::Username("viewer".into()));
        assert!(!shown.contains("hunter2") && !shown.contains("viewer"), "{shown}");
        assert!(shown.contains("192.168.1.5"));
    }

    #[test]
    fn an_edit_changes_one_field_and_forget_clears_all() {
        let link = NzbGetLink { url: "http://a.local".into(), username: "u".into(), password: "p".into() };
        assert_eq!(NzbGetChange::Url("http://b.local".into()).applied(&link), NzbGetLink { url: "http://b.local".into(), ..link.clone() });
        assert_eq!(NzbGetChange::Username("v".into()).applied(&link).password, "p");
        assert_eq!(NzbGetChange::Password("q".into()).applied(&link).username, "u");
        assert!(NzbGetChange::Forget.applied(&link).is_empty());
    }

    #[test]
    fn an_address_alone_is_a_complete_link() {
        assert!(NzbGetLink { url: "http://a.local".into(), ..Default::default() }.is_complete());
        assert!(!NzbGetLink { username: "u".into(), password: "p".into(), ..Default::default() }.is_complete());
    }

    #[test]
    fn credentials_are_held_to_what_basic_auth_can_carry() {
        assert_eq!(NzbGetLink::normalize_username("  nzbget ").as_deref(), Some("nzbget"));
        assert_eq!(NzbGetLink::normalize_username("").as_deref(), Some(""));
        assert_eq!(NzbGetLink::normalize_username("a:b"), None);
        assert_eq!(NzbGetLink::normalize_username("tab\tname"), None);
        assert_eq!(NzbGetLink::normalize_password(" a b:c ").as_deref(), Some(" a b:c "));
        assert_eq!(NzbGetLink::normalize_password("line\nbreak"), None);
        assert_eq!(NzbGetLink::normalize_password(&"x".repeat(MAX_CREDENTIAL + 1)), None);
    }

    #[test]
    fn the_link_round_trips_through_the_extension_value() {
        let link = NzbGetLink { url: "http://192.168.1.5:6789".into(), username: "u".into(), password: "p".into() };
        assert_eq!(NzbGetLink::from_value(&link.to_value()), link);
        assert_eq!(NzbGetLink::from_value(&Value::String("junk".into())), NzbGetLink::default());
    }
}
