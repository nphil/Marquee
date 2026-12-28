//! **The trivia card shown while a title plays**: when it comes, how long it stays and how it moves.
//! Pure: the player page says what is playing and whether the screen is clear, and draws what is up.
//!
//! A title has two or three moments, spread over its running time. A moment the viewer's screen was
//! busy for is taken at the next clear look; one passed by a later moment is gone. Besides that, no
//! card comes within [`NOT_BEFORE_MS`] of the start, in the last tenth, [`BETWEEN_MS`] after the
//! last card or [`AFTER_PAUSE_MS`] after a pause that showed a line.

use plx_plex::plex::mray::{MrayError, TitleTrivia, Trivia};

/// A title has played this long before its lines are asked for.
pub const ASK_AFTER_MS: u32 = 60_000;
/// While the service is still collecting, another ask is this long after the last, up to [`ASKS_MAX`].
pub const ASK_AGAIN_MS: u32 = 5 * 60_000;
pub const ASKS_MAX: u8 = 3;
/// The playhead a card never comes before.
pub const NOT_BEFORE_MS: u64 = 4 * 60_000;
pub const BETWEEN_MS: u32 = 12 * 60_000;
pub const AFTER_PAUSE_MS: u32 = 8 * 60_000;
/// The screen has been clear this long first: a card never follows a HUD or a seek at once.
pub const SETTLE_MS: u32 = 8_000;
/// A playhead this far off the wall clock between two looks was moved.
const SEEK_MS: u64 = 3_000;
/// An episode shorter than this has two moments; anything longer, and every film, three.
const LONG_MS: u64 = 70 * 60_000;
pub const ENTER_MS: u32 = 550;
pub const EXIT_MS: u32 = 400;
/// The whole visit, entrance and exit included, by the line's length.
pub const STAY_MIN_MS: u32 = 9_000;
pub const STAY_MAX_MS: u32 = 12_000;
/// On screen this long, a line counts as read.
pub const SHOWN_AFTER_MS: u32 = 3_000;

/// One look at playback.
pub struct Watch<'a> {
    pub now: u32,
    /// The film or episode playing; empty while none is.
    pub rk: &'a str,
    pub episode: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    /// Nothing else is on the picture and nothing is happening to it.
    pub clear: bool,
}

/// What the page has to do after a look.
#[derive(Debug, PartialEq, Eq)]
pub enum Act {
    None,
    /// Ask for the title's lines and [`Card::deliver`] the answer.
    Ask,
    /// Report this line as shown.
    Shown(u64),
}

struct Up {
    line: Trivia,
    start: u32,
    leave: u32,
    reported: bool,
}

#[derive(Default)]
pub struct Card {
    rk: String,
    since: u32,
    lines: Vec<Trivia>,
    asks: u8,
    asked_at: u32,
    inflight: bool,
    /// Asking again would bring nothing.
    settled: bool,
    /// The first moment not used yet.
    moment: usize,
    clear_since: Option<u32>,
    /// The last look's wall clock and playhead, to tell a seek from playing.
    looked: (u32, u64),
    up: Option<Up>,
    // the three below outlive the title: a binge is one evening
    last_card: Option<u32>,
    last_pause: Option<u32>,
    /// Lines already on screen, here or on the pause screen.
    seen: Vec<u64>,
}

/// How long a line of `chars` characters stays.
pub fn stay_ms(chars: usize) -> u32 {
    let extra = chars.saturating_sub(60).min(80) as u32;
    STAY_MIN_MS + extra * (STAY_MAX_MS - STAY_MIN_MS) / 80
}

/// The moments of a title, as playheads: fixed shares of the running time, each moved by up to a
/// twentieth of it either way by the title's own key, so two episodes never share the second.
fn moments(rk: &str, episode: bool, duration_ms: u64) -> ([u64; 3], usize) {
    let shares: &[u64] = if episode && duration_ms < LONG_MS { &[300, 650] } else { &[220, 450, 680] };
    let mut out = [0; 3];
    for (i, share) in shares.iter().enumerate() {
        // FNV-1a
        let hash = rk.bytes().chain([i as u8]).fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        });
        let permille = share - 50 + (hash >> 16) % 101;
        out[i] = (duration_ms * permille / 1000).max(NOT_BEFORE_MS);
    }
    (out, shares.len())
}

fn elapsed(now: u32, then: Option<u32>, gap: u32) -> bool {
    then.map_or(true, |t| now.saturating_sub(t) >= gap)
}

impl Card {
    /// One look. `fits` says whether a line can be drawn whole.
    pub fn tick(&mut self, w: Watch<'_>, fits: impl Fn(&Trivia) -> bool) -> Act {
        if !w.rk.is_empty() && w.rk != self.rk {
            self.rk.clear();
            self.rk.push_str(w.rk);
            self.since = w.now;
            self.lines.clear();
            (self.asks, self.inflight, self.settled, self.moment) = (0, false, false, 0);
            (self.clear_since, self.up) = (None, None);
        }
        // the playhead moved further than the time that passed: a seek, however it was asked for
        let jumped = w.position_ms.abs_diff(self.looked.1) > u64::from(w.now.saturating_sub(self.looked.0)) + SEEK_MS;
        self.looked = (w.now, w.position_ms);
        if !w.clear || w.rk.is_empty() || jumped {
            self.clear_since = None;
        } else {
            self.clear_since.get_or_insert(w.now);
        }
        if let Some(up) = &mut self.up {
            if self.clear_since.is_none() {
                up.leave = up.leave.min(w.now);
            }
            if w.now >= up.leave.saturating_add(EXIT_MS) {
                self.up = None;
            } else if !up.reported && w.now < up.leave && w.now.saturating_sub(up.start) >= SHOWN_AFTER_MS {
                up.reported = true;
                if let Some(id) = up.line.id {
                    return Act::Shown(id);
                }
            }
            return Act::None;
        }
        if w.rk.is_empty() || w.duration_ms == 0 {
            return Act::None;
        }
        let (at, count) = moments(w.rk, w.episode, w.duration_ms);
        let unseen = |t: &Trivia| t.id.is_some_and(|id| !self.seen.contains(&id));
        if !self.settled && !self.inflight && self.asks < ASKS_MAX {
            let first = self.asks == 0 && w.now.saturating_sub(self.since) >= ASK_AFTER_MS;
            let again = self.asks > 0
                && w.now.saturating_sub(self.asked_at) >= ASK_AGAIN_MS
                && self.moment < count
                && w.position_ms + 60_000 >= at[self.moment]
                && !self.lines.iter().any(|t| unseen(t) && fits(t));
            if first || again {
                (self.asks, self.asked_at, self.inflight) = (self.asks + 1, w.now, true);
                return Act::Ask;
            }
        }
        let settled = self.clear_since.is_some_and(|t| w.now.saturating_sub(t) >= SETTLE_MS);
        let in_range = w.position_ms >= NOT_BEFORE_MS && (w.position_ms + u64::from(STAY_MAX_MS)) * 10 < w.duration_ms * 9;
        if !settled
            || !in_range
            || !elapsed(w.now, self.last_card, BETWEEN_MS)
            || !elapsed(w.now, self.last_pause, AFTER_PAUSE_MS)
        {
            return Act::None;
        }
        let Some(due) = at[..count].iter().rposition(|&t| w.position_ms >= t).filter(|&due| due >= self.moment) else {
            return Act::None;
        };
        let Some(next) = self.lines.iter().position(|t| unseen(t) && fits(t)) else { return Act::None };
        let line = self.lines.remove(next);
        self.seen.extend(line.id);
        self.moment = due + 1;
        self.last_card = Some(w.now);
        let leave = w.now.saturating_add(stay_ms(line.text.chars().count()) - EXIT_MS);
        self.up = Some(Up { line, start: w.now, leave, reported: false });
        Act::None
    }

    /// The answer to [`Act::Ask`] for title `rk`; a late one for another title is dropped. A service
    /// that cannot answer is not asked again for this title.
    pub fn deliver(&mut self, rk: &str, answer: Result<TitleTrivia, MrayError>) {
        if rk != self.rk || !self.inflight {
            return;
        }
        self.inflight = false;
        match answer {
            Ok(t) => (self.lines, self.settled) = (t.lines, !t.checking),
            Err(_) => self.settled = true,
        }
    }

    /// The pause screen has line `id` on it: the card never repeats it.
    pub fn seen(&mut self, id: u64) {
        if !self.seen.contains(&id) {
            self.seen.push(id);
        }
    }

    /// A pause showed a line long enough to read.
    pub fn pause_showed(&mut self, id: u64, now: u32) {
        self.seen(id);
        self.last_pause = Some(now);
    }

    /// For staged captures: takes `rk` as the title playing. True once for it, when the caller has
    /// to ask for its lines without the wait [`Card::tick`] keeps.
    pub fn stage(&mut self, rk: &str) -> bool {
        if rk == self.rk {
            return false;
        }
        self.rk = rk.to_string();
        self.inflight = true;
        true
    }

    /// The first delivered line `fits` accepts, shown or not: for staged captures.
    pub fn first_line(&self, fits: impl Fn(&Trivia) -> bool) -> Option<&Trivia> {
        self.lines.iter().find(|t| fits(t))
    }

    /// The line on screen, entering, resting or leaving.
    pub fn line(&self) -> Option<&Trivia> {
        self.up.as_ref().map(|u| &u.line)
    }

    /// How present the card is, 0..1: eased out on the way in, eased both ends on the way out. A
    /// card sent away mid-entrance leaves from where it was.
    pub fn presence(&self, now: u32) -> f32 {
        let Some(up) = &self.up else { return 0.0 };
        let held = now.min(up.leave).saturating_sub(up.start);
        let short = 1.0 - (held as f32 / ENTER_MS as f32).min(1.0);
        let entered = 1.0 - short * short * short;
        let t = (now.saturating_sub(up.leave) as f32 / EXIT_MS as f32).min(1.0);
        entered * (1.0 - t * t * (3.0 - 2.0 * t))
    }

    /// Is the card moving: frames are needed only then, never while it rests.
    pub fn moving(&self, now: u32) -> bool {
        self.up.as_ref().is_some_and(|u| now.saturating_sub(u.start) < ENTER_MS || now >= u.leave)
    }

    /// What the idle gate folds in: a card coming, resting or gone.
    pub fn fingerprint(&self, now: u32) -> u64 {
        self.up.as_ref().map_or(0, |u| 1 | (u64::from(u.start) << 2) | (u64::from(self.moving(now)) << 1))
    }
}

#[cfg(test)]
#[path = "mray_card_tests.rs"]
mod tests;
