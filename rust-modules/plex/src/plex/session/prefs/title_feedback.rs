//! **What a profile did with a title on the Requests page**, kept per profile in `profile_prefs`
//! (`ProfilePrefs::title_feedback`).
//!
//! A [`TitleSignal`] is one fact about one TMDB title: the viewer marked it watched or not
//! interested, or opened its page. (`Requested` is part of the record's vocabulary, but the page
//! does not record it.) `TitleFeedback` keeps the newest of each (title, kind, signal) triple,
//! oldest first, at most [`TITLE_SIGNALS_MAX`] of them.
//!
//! **The interface for a future recommendation engine is read-only:**
//! [`own_title_feedback`] returns the seated profile's record and [`TitleFeedback::signals`] lists
//! its signals oldest first. [`Signal::Watched`] is something the viewer saw,
//! [`Signal::NotInterested`] is a rejection, and [`Signal::Opened`] is weak interest, kept only one
//! per title per six hours; the document guard sheds `Opened` signals before anything else
//! (`prefs::shed_memory`). An engine reads them, never writes them; only the Requests page records
//! and undoes signals.
//!
//! The record lives in `profile_prefs`, which sign-out and "Delete all local data" drop with the
//! credentials (`ACCOUNT_BOUND_PREFERENCES`).
use crate::plex::seerr::Kind;
use serde::{Deserialize, Deserializer, Serialize};

/// Most signals one profile keeps. A signal is about 70 logical bytes, so 200 of them are about
/// 14 KB of the document's 256 KiB.
pub const TITLE_SIGNALS_MAX: usize = 200;

/// An `Opened` signal for a title is not recorded again inside this many seconds.
const OPENED_WINDOW: u64 = 6 * 60 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    Watched,
    NotInterested,
    Requested,
    Opened,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TitleSignal {
    pub tmdb: u32,
    pub kind: Kind,
    pub signal: Signal,
    /// Unix seconds.
    pub at: u64,
}

impl TitleSignal {
    fn is(&self, tmdb: u32, kind: Kind) -> bool {
        self.tmdb == tmdb && self.kind == kind
    }
}

/// Signals this build cannot read (a later build's new kind) are dropped, so one of them never
/// costs the profile the rest.
fn soft_signals<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<TitleSignal>, D::Error> {
    let items = Vec::<serde_json::Value>::deserialize(d)?;
    Ok(items.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect())
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TitleFeedback {
    /// Oldest first.
    #[serde(default, deserialize_with = "soft_signals")]
    pub signals: Vec<TitleSignal>,
    /// Whether the Requests page lists titles the viewer has watched.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub show_watched: bool,
}

/// One change to a profile's record, which is what the Requests page sends instead of its whole copy:
/// a page's copy can be stale (another page marked a title, or its own copy is not loaded yet), and
/// a change is applied to the record the profile holds when the write runs, so none is lost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackChange {
    Record { kind: Kind, tmdb: u32, signal: Signal },
    Forget { kind: Kind, tmdb: u32, signal: Signal },
    ShowWatched(bool),
}

impl TitleFeedback {
    /// Record `signal` for the title at `at`; `true` when the record changed and should be saved.
    /// A repeat replaces its earlier time and moves last. An `Opened` inside the window of the
    /// title's last `Opened` changes nothing.
    pub fn record(&mut self, tmdb: u32, kind: Kind, signal: Signal, at: u64) -> bool {
        if signal == Signal::Opened
            && self.signals.iter().any(|s| s.is(tmdb, kind) && s.signal == signal && at.saturating_sub(s.at) < OPENED_WINDOW)
        {
            return false;
        }
        self.signals.retain(|s| !(s.is(tmdb, kind) && s.signal == signal));
        self.signals.push(TitleSignal { tmdb, kind, signal, at });
        if self.signals.len() > TITLE_SIGNALS_MAX {
            let oldest = |of: Signal| self.signals.iter().position(|s| s.signal == of);
            let drop = oldest(Signal::Opened).or_else(|| oldest(Signal::Requested)).unwrap_or(0);
            self.signals.remove(drop);
        }
        true
    }

    /// Take the signal back; `true` when it was there.
    pub fn undo(&mut self, tmdb: u32, kind: Kind, signal: Signal) -> bool {
        let before = self.signals.len();
        self.signals.retain(|s| !(s.is(tmdb, kind) && s.signal == signal));
        self.signals.len() != before
    }

    /// Apply `change` at unix second `now`, under the same rules as [`Self::record`] and
    /// [`Self::undo`]; `true` when the record changed and should be saved.
    pub fn apply(&mut self, change: &FeedbackChange, now: u64) -> bool {
        match *change {
            FeedbackChange::Record { kind, tmdb, signal } => self.record(tmdb, kind, signal, now),
            FeedbackChange::Forget { kind, tmdb, signal } => self.undo(tmdb, kind, signal),
            FeedbackChange::ShowWatched(show) => std::mem::replace(&mut self.show_watched, show) != show,
        }
    }

    pub fn has(&self, tmdb: u32, kind: Kind, signal: Signal) -> bool {
        self.signals.iter().any(|s| s.is(tmdb, kind) && s.signal == signal)
    }

    /// Watched or not interested: the Requests page does not list it.
    pub fn excluded(&self, tmdb: u32, kind: Kind) -> bool {
        self.has(tmdb, kind, Signal::Watched) || self.has(tmdb, kind, Signal::NotInterested)
    }

    pub fn signals(&self) -> &[TitleSignal] {
        &self.signals
    }

    pub fn is_default(&self) -> bool {
        *self == TitleFeedback::default()
    }
}
