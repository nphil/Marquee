//! **Where the viewer's Yattee Server runs, who it lets in, and whether it is on** (Settings >
//! Integrations > YouTube trailers). Used only to find a trailer on YouTube for a title Plex has none
//! for, and to play it behind the title page's hero.
//!
//! One link, stored under the session's `yattee` extension key, which is in the PROTECTED half of the
//! record beside the Plex tokens: sealed, never in the public preferences, and dropped with the rest of
//! the account-bound record on sign-out. The address follows Bazarr's rules
//! ([`BazarrLink::normalize_url`]: plain `http://` only for the home network). [`YatteeLink`]'s
//! `Debug` prints the host and whether a name and a password are set, nothing else.

use super::bazarr_link::{host_of, BazarrLink, UrlProblem};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The longest user name or password.
const MAX_CREDENTIAL: usize = 128;

/// The session extension key the link is stored under.
const KEY: &str = "yattee";

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct YatteeLink {
    /// `https://yattee.example.net`, no path.
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    /// The viewer turned the feature on; off until they do (or an import file does).
    #[serde(default)]
    pub enabled: bool,
}

impl std::fmt::Debug for YatteeLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let set = |s: &str| if s.is_empty() { "unset" } else { "set" };
        write!(
            f,
            "YatteeLink {{ host: {:?}, user: {}, password: {}, enabled: {} }}",
            self.host().unwrap_or(""),
            set(&self.username),
            set(&self.password),
            self.enabled
        )
    }
}

impl YatteeLink {
    /// Nothing set: the session omits the key.
    pub fn is_empty(&self) -> bool {
        self.url.is_empty() && self.username.is_empty() && self.password.is_empty() && !self.enabled
    }

    /// An address and a login are present.
    pub fn is_complete(&self) -> bool {
        !self.url.is_empty() && !self.username.is_empty() && !self.password.is_empty()
    }

    /// On and complete: the only state in which anything asks the server.
    pub fn is_ready(&self) -> bool {
        self.enabled && self.is_complete()
    }

    pub fn host(&self) -> Option<&str> {
        host_of(&self.url)
    }

    pub fn normalize_url(typed: &str) -> Result<String, UrlProblem> {
        BazarrLink::normalize_url(typed)
    }

    /// The user name as stored: trimmed, no control characters, and no colon (HTTP Basic joins the
    /// name and password with one). Empty clears it.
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
pub enum YatteeChange {
    Url(String),
    Username(String),
    Password(String),
    Enabled(bool),
    Forget,
}

impl std::fmt::Debug for YatteeChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            YatteeChange::Url(url) => write!(f, "YatteeChange::Url({url:?})"),
            YatteeChange::Username(_) => f.write_str("YatteeChange::Username(..)"),
            YatteeChange::Password(_) => f.write_str("YatteeChange::Password(..)"),
            YatteeChange::Enabled(on) => write!(f, "YatteeChange::Enabled({on})"),
            YatteeChange::Forget => f.write_str("YatteeChange::Forget"),
        }
    }
}

impl YatteeChange {
    /// `link` with this edit made.
    pub fn applied(&self, link: &YatteeLink) -> YatteeLink {
        match self {
            YatteeChange::Url(url) => YatteeLink { url: url.clone(), ..link.clone() },
            YatteeChange::Username(username) => YatteeLink { username: username.clone(), ..link.clone() },
            YatteeChange::Password(password) => YatteeLink { password: password.clone(), ..link.clone() },
            YatteeChange::Enabled(enabled) => YatteeLink { enabled: *enabled, ..link.clone() },
            YatteeChange::Forget => YatteeLink::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link() -> YatteeLink {
        YatteeLink { url: "https://yattee.example.net".into(), username: "viewer".into(), password: "hunter2-secret".into(), enabled: true }
    }

    #[test]
    fn debug_never_prints_the_name_or_password() {
        let shown = format!("{:?} {:?} {:?}", link(), YatteeChange::Password("hunter2-secret".into()), YatteeChange::Username("viewer".into()));
        assert!(!shown.contains("hunter2") && !shown.contains("viewer"), "{shown}");
        assert!(shown.contains("yattee.example.net"));
    }

    #[test]
    fn an_edit_changes_one_field_and_forget_clears_all() {
        let l = link();
        assert_eq!(YatteeChange::Url("https://b.example.net".into()).applied(&l).username, "viewer");
        assert!(!YatteeChange::Enabled(false).applied(&l).enabled);
        assert_eq!(YatteeChange::Password("q".into()).applied(&l).url, l.url);
        assert!(YatteeChange::Forget.applied(&l).is_empty());
    }

    #[test]
    fn only_a_switched_on_complete_link_is_ready() {
        assert!(link().is_ready());
        assert!(!YatteeLink { enabled: false, ..link() }.is_ready());
        assert!(!YatteeLink { password: String::new(), ..link() }.is_ready());
        assert!(!YatteeLink { url: String::new(), ..link() }.is_ready());
    }

    #[test]
    fn credentials_are_held_to_what_basic_auth_can_carry() {
        assert_eq!(YatteeLink::normalize_username("  marquee ").as_deref(), Some("marquee"));
        assert_eq!(YatteeLink::normalize_username("a:b"), None);
        assert_eq!(YatteeLink::normalize_password(" a b:c ").as_deref(), Some(" a b:c "));
        assert_eq!(YatteeLink::normalize_password("line\nbreak"), None);
        assert_eq!(YatteeLink::normalize_password(&"x".repeat(MAX_CREDENTIAL + 1)), None);
    }

    #[test]
    fn the_link_round_trips_through_the_extension_value() {
        assert_eq!(YatteeLink::from_value(&link().to_value()), link());
        assert_eq!(YatteeLink::from_value(&Value::String("junk".into())), YatteeLink::default());
    }
}
