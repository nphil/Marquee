//! **Where the viewer's M-Ray service runs, its token, and whether it is on** (Settings >
//! Integrations > M-Ray). M-Ray names who is on screen when a film is paused.
//!
//! One link under the session's `mray` extension key, in the PROTECTED half of the record: sealed,
//! never in the public preferences, dropped with the account-bound record on sign-out. The address
//! follows Bazarr's rules ([`BazarrLink::normalize_url`]). `Debug` prints the host and whether a
//! token is set, nothing else.

use super::bazarr_link::{host_of, BazarrLink, UrlProblem};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The longest token.
const MAX_TOKEN: usize = 256;

const KEY: &str = "mray";

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MrayLink {
    /// `https://mray.example.net`, no path.
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub token: String,
    /// The viewer turned M-Ray on; off until they do (or an import file does).
    #[serde(default)]
    pub enabled: bool,
    /// The viewer turned the trivia card shown while a title plays off. Stored this way round, so a
    /// link saved before the switch existed has it on.
    #[serde(default)]
    pub watching_off: bool,
}

impl std::fmt::Debug for MrayLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "MrayLink {{ host: {:?}, token: {}, enabled: {} }}",
            self.host().unwrap_or(""),
            if self.token.is_empty() { "unset" } else { "set" },
            self.enabled
        )
    }
}

impl MrayLink {
    pub fn is_empty(&self) -> bool {
        self.url.is_empty() && self.token.is_empty() && !self.enabled && !self.watching_off
    }

    pub fn is_complete(&self) -> bool {
        !self.url.is_empty() && !self.token.is_empty()
    }

    /// On and complete: the only state in which anything asks the service.
    pub fn is_ready(&self) -> bool {
        self.enabled && self.is_complete()
    }

    /// Whether the card shown while a title plays may ask the service.
    pub fn shows_while_watching(&self) -> bool {
        self.is_ready() && !self.watching_off
    }

    pub fn host(&self) -> Option<&str> {
        host_of(&self.url)
    }

    pub fn normalize_url(typed: &str) -> Result<String, UrlProblem> {
        BazarrLink::normalize_url(typed)
    }

    /// The token: trimmed, printable, one line. `None` when it cannot be one.
    pub fn normalize_token(typed: &str) -> Option<String> {
        let t = typed.trim();
        (!t.is_empty() && t.len() <= MAX_TOKEN && !t.chars().any(|c| c.is_control() || c.is_whitespace())).then(|| t.to_string())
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

/// One edit of the stored link. Already normalised; `Debug` never prints a token.
#[derive(Clone, PartialEq, Eq)]
pub enum MrayChange {
    Url(String),
    Enabled(bool),
    /// "Trivia while watching".
    Watching(bool),
    Forget,
}

impl std::fmt::Debug for MrayChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MrayChange::Url(url) => write!(f, "MrayChange::Url({url:?})"),
            MrayChange::Enabled(on) => write!(f, "MrayChange::Enabled({on})"),
            MrayChange::Watching(on) => write!(f, "MrayChange::Watching({on})"),
            MrayChange::Forget => f.write_str("MrayChange::Forget"),
        }
    }
}

impl MrayChange {
    pub fn applied(&self, link: &MrayLink) -> MrayLink {
        match self {
            MrayChange::Url(url) => MrayLink { url: url.clone(), ..link.clone() },
            MrayChange::Enabled(enabled) => MrayLink { enabled: *enabled, ..link.clone() },
            MrayChange::Watching(on) => MrayLink { watching_off: !on, ..link.clone() },
            MrayChange::Forget => MrayLink::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link() -> MrayLink {
        MrayLink { url: "https://mray.example.net".into(), token: "s3cret-token".into(), enabled: true, ..Default::default() }
    }

    #[test]
    fn debug_never_prints_the_token() {
        let shown = format!("{:?}", link());
        assert!(!shown.contains("s3cret") && shown.contains("mray.example.net"), "{shown}");
    }

    #[test]
    fn only_a_switched_on_complete_link_is_ready() {
        assert!(link().is_ready());
        assert!(!MrayLink { enabled: false, ..link() }.is_ready());
        assert!(!MrayLink { token: String::new(), ..link() }.is_ready());
        assert!(MrayChange::Forget.applied(&link()).is_empty());
    }

    #[test]
    fn a_token_is_one_printable_word() {
        assert_eq!(MrayLink::normalize_token(" abc.DEF-123 ").as_deref(), Some("abc.DEF-123"));
        assert_eq!(MrayLink::normalize_token("a b"), None);
        assert_eq!(MrayLink::normalize_token(""), None);
        assert_eq!(MrayLink::normalize_token(&"x".repeat(MAX_TOKEN + 1)), None);
    }

    #[test]
    fn the_link_round_trips_through_the_extension_value() {
        assert_eq!(MrayLink::from_value(&link().to_value()), link());
    }
}
