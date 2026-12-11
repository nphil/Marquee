//! **The safety-net panel dim**: a player left paused (or stopped on a still frame or an error
//! read-out) with nobody at the remote dims the whole panel, video plane and UI together.
//!
//! webOS never blanks a foreground native app (`app/boot.rs`, the `SDL_VIDEO_ALLOW_SCREENSAVER`
//! dead end), so without this a paused frame sits on the OLED at full brightness until the TV is
//! turned off. LumaTV's own idle saver is a second line; this one needs nothing from it.
//!
//! The machine is time-in, level-out: the loop hands it the frame's clock and whether the player
//! is in a dimmable state ([`PanelDim::tick`]), and every input event ([`PanelDim::input`]); it
//! answers with the black overlay's alpha, whether the transport HUD should be hidden, and whether
//! the picture changed (the present gate repaints on that and on nothing else, so a fully dimmed
//! panel costs no frames). No clock of its own, no IO.
//!
//! The numbers, for the panel-care record: dim after [`DWELL_MS`] (2 min) with no input, over
//! [`FADE_IN_MS`] (1 s), to a black overlay of alpha [`DIM_ALPHA`] (the panel at 20 % of its
//! picture, under the 25 % bar and below LumaTV's own deepest idle dim, which is 70 % for an app and
//! 80 % for Home). Nothing moves while dimmed. Any input wakes it over [`FADE_OUT_MS`] and is
//! consumed, so the press that wakes the screen never pauses, resumes or navigates.

/// Quiet time, with the player paused or stopped, before the dim begins. CLAUDE.md's panel-care
/// rule says static UI dims "after a short dwell"; two minutes is long enough to read the pause
/// read-out or step away for a moment and short enough that a forgotten pause never sits bright.
pub const DWELL_MS: u32 = 120_000;
/// The fade to the dim. One second, eased at both ends so it neither jumps nor overshoots.
pub const FADE_IN_MS: u32 = 1_000;
/// The fade back on a wake: quick enough to feel instant, slow enough not to flash.
pub const FADE_OUT_MS: u32 = 150;
/// The overlay's alpha at full dim: black at 0.80 leaves 20 % of the picture's code value.
pub const DIM_ALPHA: f32 = 0.80;

/// One input event, reduced to what the dim needs. `sym` is the key's identity, so the release
/// and the hardware repeats of a key that woke the screen can be swallowed with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    KeyDown(u32),
    KeyUp(u32),
    /// A pointer move, click or wheel turn, or text: wakes the screen like a key, no identity.
    Other,
}

/// What the frame draws and does this tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    /// The black overlay's alpha, `0.0` (no dim) to [`DIM_ALPHA`].
    pub alpha: f32,
    /// The dim is on or fading in: the transport HUD stays hidden for as long as this holds.
    pub hud_hidden: bool,
    /// The alpha differs from the previous tick's, so a frame must be presented.
    pub changed: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct PanelDim {
    /// The last input, or the last tick on which the player was not dimmable.
    quiet_since: u32,
    /// The dim has begun and no input has ended it.
    want: bool,
    /// The fade in flight: from `from` to `to` (fractions of [`DIM_ALPHA`]) since `start`.
    from: f32,
    to: f32,
    start: u32,
    /// The level the last tick reported.
    level: f32,
    /// The key that woke the screen, until its release: its repeats and release are consumed too.
    swallow: Option<u32>,
}

impl PanelDim {
    pub const fn new(now: u32) -> Self {
        Self { quiet_since: now, want: false, from: 0.0, to: 0.0, start: now, level: 0.0, swallow: None }
    }

    /// The fade's level at `now`, `0.0..=1.0`: a smoothstep from `from` to `to`, whose length is
    /// the full fade scaled by the distance left to cover.
    fn level_at(&self, now: u32) -> f32 {
        if self.from == self.to {
            return self.to;
        }
        let full = if self.to > self.from { FADE_IN_MS } else { FADE_OUT_MS };
        let len = ((full as f32) * (self.to - self.from).abs()).max(1.0);
        let t = (now.wrapping_sub(self.start) as f32 / len).clamp(0.0, 1.0);
        self.from + (self.to - self.from) * (t * t * (3.0 - 2.0 * t))
    }

    fn fade_to(&mut self, now: u32, to: f32) {
        self.from = self.level_at(now);
        self.to = to;
        self.start = now;
    }

    /// Advance to `now`. `dimmable`: the player is paused, or stopped on a still frame or an error
    /// read-out. A player that is playing, buffering or seeking is not, and ends a dim at once.
    pub fn tick(&mut self, now: u32, dimmable: bool) -> Step {
        if !dimmable {
            self.quiet_since = now;
            if self.want {
                self.want = false;
                self.fade_to(now, 0.0);
            }
        } else if !self.want && now.wrapping_sub(self.quiet_since) >= DWELL_MS {
            self.want = true;
            self.fade_to(now, 1.0);
        }
        let level = self.level_at(now);
        let changed = level != self.level;
        self.level = level;
        Step { alpha: level * DIM_ALPHA, hud_hidden: self.want, changed }
    }

    /// One input event at `now`. `true`: consumed, the app must not see it. It restarts the dwell
    /// either way, and ends the dim when one is on or fading in.
    pub fn input(&mut self, now: u32, input: Input) -> bool {
        match input {
            Input::KeyUp(sym) if self.swallow == Some(sym) => {
                self.swallow = None;
                return true;
            }
            Input::KeyDown(sym) if self.swallow == Some(sym) => return true,
            Input::KeyDown(_) => self.swallow = None,
            _ => {}
        }
        self.quiet_since = now;
        if !self.want {
            return false;
        }
        self.want = false;
        self.fade_to(now, 0.0);
        if let Input::KeyDown(sym) = input {
            self.swallow = Some(sym);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: u32 = 13;
    const LEFT: u32 = 1073741904;

    /// Tick every 16 ms from `from` to `to` inclusive, returning the last step.
    fn run(d: &mut PanelDim, from: u32, to: u32, dimmable: bool) -> Step {
        let mut last = d.tick(from, dimmable);
        let mut t = from;
        while t < to {
            t = (t + 16).min(to);
            last = d.tick(t, dimmable);
        }
        last
    }

    fn dimmed(d: &mut PanelDim, at: u32) -> u32 {
        let t = at + DWELL_MS;
        let s = run(d, at, t + FADE_IN_MS, true);
        assert_eq!(s.alpha, DIM_ALPHA);
        t + FADE_IN_MS
    }

    #[test]
    fn a_paused_player_dims_after_the_dwell_and_not_before() {
        let mut d = PanelDim::new(0);
        let s = run(&mut d, 0, DWELL_MS - 1, true);
        assert_eq!((s.alpha, s.hud_hidden), (0.0, false), "still bright one tick before the dwell");
        let s = d.tick(DWELL_MS, true);
        assert!(s.hud_hidden, "the HUD hides as the dim starts");
        let s = run(&mut d, DWELL_MS, DWELL_MS + FADE_IN_MS, true);
        assert_eq!((s.alpha, s.hud_hidden), (DIM_ALPHA, true));
    }

    #[test]
    fn the_fade_in_rises_steadily_and_never_overshoots() {
        let mut d = PanelDim::new(0);
        run(&mut d, 0, DWELL_MS - 16, true);
        let mut prev = 0.0;
        let mut t = DWELL_MS;
        while t <= DWELL_MS + FADE_IN_MS + 200 {
            let a = d.tick(t, true).alpha;
            assert!(a >= prev && a <= DIM_ALPHA, "{a} after {prev} at +{}ms", t - DWELL_MS);
            prev = a;
            t += 16;
        }
        let mut mid = PanelDim::new(0);
        run(&mut mid, 0, DWELL_MS + FADE_IN_MS / 2, true);
        let half = mid.tick(DWELL_MS + FADE_IN_MS / 2, true).alpha;
        assert!((half - DIM_ALPHA / 2.0).abs() < 0.01, "halfway is half: {half}");
    }

    #[test]
    fn a_playing_player_never_dims() {
        let mut d = PanelDim::new(0);
        let mut t = 0;
        while t < 3 * 60 * 60 * 1000 {
            let s = d.tick(t, false);
            assert_eq!((s.alpha, s.hud_hidden), (0.0, false), "at {t} ms");
            t += 1_000;
        }
    }

    #[test]
    fn the_dwell_counts_from_when_the_player_became_dimmable() {
        let mut d = PanelDim::new(0);
        run(&mut d, 0, 500_000, false);
        let s = run(&mut d, 500_000, 500_000 + DWELL_MS - 1, true);
        assert_eq!(s.alpha, 0.0, "a long play does not pre-pay the dwell of the pause that follows");
        assert!(d.tick(500_000 + DWELL_MS, true).hud_hidden);
    }

    #[test]
    fn input_restarts_the_dwell() {
        let mut d = PanelDim::new(0);
        run(&mut d, 0, 100_000, true);
        assert!(!d.input(100_000, Input::KeyDown(LEFT)), "an awake screen passes the key");
        let s = run(&mut d, 100_000, 100_000 + DWELL_MS - 1, true);
        assert_eq!(s.alpha, 0.0);
        assert!(d.tick(100_000 + DWELL_MS, true).hud_hidden);
    }

    #[test]
    fn the_first_key_wakes_the_screen_and_is_consumed() {
        let mut d = PanelDim::new(0);
        let t = dimmed(&mut d, 0);
        assert!(d.input(t + 5_000, Input::KeyDown(OK)), "the waking press never reaches the app, so it cannot toggle play");
        let s = d.tick(t + 5_000, true);
        assert!(!s.hud_hidden, "the HUD is free to come back at once");
        let s = run(&mut d, t + 5_000, t + 5_000 + FADE_OUT_MS, true);
        assert_eq!(s.alpha, 0.0, "fully back in {FADE_OUT_MS} ms");
        assert!(d.input(t + 5_100, Input::KeyDown(OK)), "a held key's repeats are consumed with it");
        assert!(d.input(t + 5_200, Input::KeyUp(OK)), "and so is its release");
        assert!(!d.input(t + 5_300, Input::KeyDown(OK)), "the next press is the app's");
    }

    #[test]
    fn a_key_during_the_fade_in_also_wakes_without_acting() {
        let mut d = PanelDim::new(0);
        run(&mut d, 0, DWELL_MS + 300, true);
        assert!(d.input(DWELL_MS + 300, Input::KeyDown(LEFT)));
        let s = run(&mut d, DWELL_MS + 300, DWELL_MS + 300 + FADE_OUT_MS, true);
        assert_eq!(s.alpha, 0.0, "a partial dim comes back inside the fade-out time");
    }

    #[test]
    fn a_pointer_event_wakes_and_is_consumed() {
        let mut d = PanelDim::new(0);
        let t = dimmed(&mut d, 0);
        assert!(d.input(t, Input::Other));
        assert!(!d.input(t + 10, Input::Other), "then it passes");
    }

    #[test]
    fn leaving_the_dimmable_state_ends_the_dim() {
        let mut d = PanelDim::new(0);
        let t = dimmed(&mut d, 0);
        let s = run(&mut d, t, t + FADE_OUT_MS, false);
        assert_eq!((s.alpha, s.hud_hidden), (0.0, false), "resumed from elsewhere: the picture comes back by itself");
    }

    #[test]
    fn a_fully_dimmed_panel_asks_for_no_frames() {
        let mut d = PanelDim::new(0);
        let t = dimmed(&mut d, 0);
        for i in 1..=600 {
            assert!(!d.tick(t + i * 16, true).changed, "frame {i} of a settled dim");
        }
        let mut d = PanelDim::new(0);
        run(&mut d, 0, DWELL_MS - 1, true);
        assert!(!d.tick(DWELL_MS - 1, true).changed, "and a bright paused one asks for none either");
    }
}
