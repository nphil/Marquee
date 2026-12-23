//! A stream whose read failed for good mid-film: play out what is queued, then reload where the
//! queued media ends instead of showing the error screen. A conversion is a server session that
//! cannot be reopened at a byte, so a new session is opened there first; a direct play is reloaded
//! on the same file.
//!
//! Pure: `pump` observes, steps this once a tick and carries the step out. One *episode* runs from
//! a loss until the restarted stream has played [`HEALTHY_NS`]; its attempts (and the waits between
//! them) and its stopped-picture budget are shared by every loss inside it, so a server that keeps
//! dropping can never loop without a pause.
//!
//! **Invariant:** from a loss on, unless the viewer is paused or an action is pending, a playhead
//! that does not move leads to a reload or to [`Act::GiveUp`] within [`STUCK_MS`] plus the budget,
//! whatever the lanes still hold and whatever stopped the clock. The pump's stall watch is off
//! while a restart is owed, so nothing else would.

use crate::ff::reconnect::{TICK, WAITS, WALL};
use crate::route::RouteStartTransaction;

/// A conversion's new session is asked for once less than this is left queued. Not earlier: a session nobody
/// reads can be reaped by the server.
const OPEN_BELOW_NS: i64 = 8_000_000_000;
/// The picture has stopped once the playhead is this close to the tail (a lane that ran out stops
/// the clock with the other still queued),
const DRY_NS: i64 = 300_000_000;
/// or has stood still this long with the video lane empty (the pipeline keeps a little to itself),
const STILL_MS: u32 = 1_000;
/// or this long whatever the lanes hold: nothing that stops a lost stream's clock will start it.
const STUCK_MS: u32 = 3_000;
/// Played this far past the restart point, the episode is over.
const HEALTHY_NS: i64 = 10_000_000_000;
/// A queued tail this close to the duration is the film's end (`pump`'s end-of-film tolerance).
const END_NS: i64 = 1_000_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Flight {
    #[default]
    Pending,
    /// The server answered with a session; not installed yet.
    Prepared,
    Refused,
    /// The reducer dropped the flight (a teardown, a newer request).
    Gone,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Observation {
    pub playback: u32,
    /// This Engine has presented a frame.
    pub picture: bool,
    /// The full player, not a preview or a route trial.
    pub eligible: bool,
    /// The file itself, with no server session to open first.
    pub direct: bool,
    /// The demuxer's read failed ([`super::shared::Shared::stream_read_lost`]).
    pub lost: bool,
    /// This Engine never opened its source (only meaningful inside an episode).
    pub open_failed: bool,
    pub paused: bool,
    /// A viewer action (or another rebuild) that will replace this Engine.
    pub action: Option<&'static str>,
    /// A viewer's seek no running Engine will serve: the restart goes there instead.
    pub seek_ns: Option<i64>,
    pub position_ns: i64,
    pub video_empty: bool,
    /// Content time of the last AU queued per lane.
    pub video_tail_ns: Option<i64>,
    pub audio_tail_ns: Option<i64>,
    pub duration_ns: i64,
    /// Of the flight named by [`StreamRestart::ticket`].
    pub flight: Flight,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Act {
    #[default]
    Nothing,
    /// Dispatch the rebuild at `at_ns`, then report it with [`StreamRestart::asked`].
    Ask { at_ns: i64 },
    /// Release the flight and stop whatever it opened.
    Drop(RouteStartTransaction),
    /// Reload at `at_ns`: a conversion onto the landed session named by `ticket`, which is
    /// installed first ([`StreamRestart::failed`] if it cannot be), a direct play onto its file.
    Reload { ticket: Option<RouteStartTransaction>, at_ns: i64 },
    /// The queued tail is the film's end: let it end normally.
    EndOfFilm,
    /// The budget is spent: the failure still standing is the player's ordinary one.
    GiveUp(Option<RouteStartTransaction>),
}

/// What the event log says about a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Note {
    Lost { queued_s: i64, at_s: i64 },
    /// A seek moved the restart.
    Moved { at_s: i64 },
    Restarted { opened_ms: u32, stopped_ms: u32 },
    Cancelled(&'static str),
    GaveUp { after_s: u32 },
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Waiting,
    Asking { ticket: RouteStartTransaction, since_ms: u32 },
    Opening { server_ms: u32, since_ms: u32 },
    /// The restarted stream is playing.
    Healthy,
}

#[derive(Clone, Copy, Debug)]
struct Episode {
    phase: Phase,
    restart_ns: i64,
    tail_ns: i64,
    attempts: usize,
    failed_at_ms: u32,
    /// The budget spent: time the picture has stood.
    spent_ms: u32,
    /// The current stop, for the log.
    stopped_ms: u32,
    tick_ms: u32,
    dry: bool,
    still: Option<(u32, i64)>,
    yielded: bool,
}

#[derive(Debug, Default)]
pub(super) struct StreamRestart {
    playback: u32,
    had_picture: bool,
    /// Gave up on the loss still standing.
    gave_up: bool,
    episode: Option<Episode>,
}

impl StreamRestart {
    /// A restart is owed: the Engine's failure belongs to this machine, not to the pump's.
    pub(super) fn pending(&self) -> bool {
        self.episode.is_some_and(|e| !matches!(e.phase, Phase::Healthy))
    }

    /// Whether [`Self::step`] has anything to do without a fresh loss.
    pub(super) fn engaged(&self) -> bool {
        self.episode.is_some() || self.gave_up
    }

    /// The tick of a playback with nothing lost: remember that its film has been on screen.
    pub(super) fn watch(&mut self, playback: u32, picture: bool) {
        if playback != self.playback {
            *self = StreamRestart { playback, ..Default::default() };
        }
        self.had_picture |= picture;
    }

    /// The restarted stream is loading: a seek waits for it.
    pub(super) fn opening(&self) -> bool {
        self.episode.is_some_and(|e| matches!(e.phase, Phase::Opening { .. }))
    }

    /// The picture has stopped for the restart (the ordinary Buffering look).
    pub(super) fn picture_stopped(&self) -> bool {
        self.episode.is_some_and(|e| matches!(e.phase, Phase::Opening { .. }) || (e.dry && self.pending()))
    }

    pub(super) fn ticket(&self) -> Option<RouteStartTransaction> {
        match self.episode?.phase {
            Phase::Asking { ticket, .. } => Some(ticket),
            _ => None,
        }
    }

    /// An [`Act::Ask`] was dispatched (`Some`) or refused outright (`None`). A busy reducer is
    /// reported by not calling this at all.
    pub(super) fn asked(&mut self, now: u32, ticket: Option<RouteStartTransaction>) {
        let Some(ep) = &mut self.episode else { return };
        ep.attempts += 1;
        match ticket {
            Some(ticket) => ep.phase = Phase::Asking { ticket, since_ms: now },
            None => ep.failed_at_ms = now,
        }
    }

    /// The attempt in progress came to nothing: wait, then ask again.
    pub(super) fn failed(&mut self, now: u32) {
        if let Some(ep) = &mut self.episode {
            ep.phase = Phase::Waiting;
            ep.failed_at_ms = now;
        }
    }

    /// The Engine is being taken down by someone else (stop, app switch): forget the episode.
    /// Returns the flight to release and whether a restart was still owed.
    pub(super) fn cancel(&mut self) -> (Option<RouteStartTransaction>, bool) {
        let out = (self.ticket(), self.pending());
        self.episode = None;
        self.gave_up = false;
        out
    }

    pub(super) fn step(&mut self, now: u32, obs: Observation) -> (Act, Option<Note>) {
        if obs.playback != self.playback {
            let (ticket, pending) = self.cancel();
            *self = StreamRestart { playback: obs.playback, ..Default::default() };
            if pending {
                return (ticket.map_or(Act::Nothing, Act::Drop), Some(Note::Cancelled("new playback")));
            }
        }
        self.had_picture |= obs.picture;
        let dead = obs.lost || obs.open_failed;
        if self.gave_up {
            if dead {
                return (Act::Nothing, None);
            }
            self.gave_up = false;
        }
        let Some(mut ep) = self.episode else {
            if obs.lost && obs.eligible && self.had_picture {
                return self.lose(now, obs, None);
            }
            return (Act::Nothing, None);
        };
        let dt = now.wrapping_sub(ep.tick_ms);
        ep.tick_ms = now;

        if let Phase::Healthy = ep.phase {
            if dead && obs.eligible {
                return self.lose(now, obs, Some(ep));
            }
            let done = obs.action.is_some() || obs.position_ns >= ep.restart_ns + HEALTHY_NS;
            self.episode = (!done).then_some(ep);
            return (Act::Nothing, None);
        }

        let ticket = self.ticket();
        // Whatever was lost is gone: someone else reloaded.
        if !dead && !matches!(ep.phase, Phase::Opening { .. }) {
            self.episode = None;
            let note = (!ep.yielded).then_some(Note::Cancelled("stream replaced"));
            return (ticket.map_or(Act::Nothing, Act::Drop), note);
        }
        if let Some(seek) = obs.seek_ns {
            (ep.restart_ns, ep.tail_ns, ep.dry, ep.phase) = (seek, seek, true, Phase::Waiting);
            self.episode = Some(ep);
            return (ticket.map_or(Act::Nothing, Act::Drop), Some(Note::Moved { at_s: seek / 1_000_000_000 }));
        }
        if let Some(why) = obs.action {
            let note = (!ep.yielded).then_some(Note::Cancelled(why));
            ep.yielded = true;
            ep.phase = Phase::Waiting;
            self.episode = Some(ep);
            return (ticket.map_or(Act::Nothing, Act::Drop), note);
        }
        ep.yielded = false;

        if !obs.paused && (ep.dry || matches!(ep.phase, Phase::Opening { .. })) {
            ep.spent_ms = ep.spent_ms.saturating_add(dt);
            ep.stopped_ms = ep.stopped_ms.saturating_add(dt);
            if u128::from(ep.spent_ms) >= WALL.as_millis() {
                self.episode = None;
                self.gave_up = true;
                return (Act::GiveUp(ticket), Some(Note::GaveUp { after_s: ep.spent_ms / 1000 }));
            }
        }

        if let Phase::Opening { server_ms, since_ms } = ep.phase {
            if dead {
                return self.lose(now, obs, Some(ep));
            }
            let mut note = None;
            if obs.picture {
                note = Some(Note::Restarted {
                    opened_ms: server_ms.saturating_add(now.wrapping_sub(since_ms)),
                    stopped_ms: ep.stopped_ms,
                });
                ep.phase = Phase::Healthy;
                ep.stopped_ms = 0;
                ep.dry = false;
            }
            self.episode = Some(ep);
            return (Act::Nothing, note);
        }

        if !ep.dry && !obs.paused {
            let since = match ep.still {
                Some((since, at)) if at == obs.position_ns => since,
                _ => {
                    ep.still = Some((now, obs.position_ns));
                    now
                }
            };
            let still_ms = now.wrapping_sub(since);
            ep.dry = ep.tail_ns - obs.position_ns <= DRY_NS
                || (obs.video_empty && still_ms >= STILL_MS)
                || still_ms >= STUCK_MS;
            // Stuck with film still queued: reload at the playhead, so none of it is skipped. A
            // session already asked for stays where it was asked.
            if ep.dry
                && !obs.video_empty
                && obs.picture
                && ep.tail_ns - obs.position_ns > DRY_NS
                && matches!(ep.phase, Phase::Waiting)
            {
                ep.tail_ns = obs.position_ns;
                ep.restart_ns = (obs.position_ns / 1_000_000_000).max(0) * 1_000_000_000;
            }
        } else {
            ep.still = None;
        }

        let mut act = Act::Nothing;
        let mut note = None;
        match ep.phase {
            Phase::Waiting => {
                let wait = WAITS[ep.attempts.min(WAITS.len() - 1)];
                let waited = u128::from(now.wrapping_sub(ep.failed_at_ms)) >= (TICK * wait).as_millis();
                let due = ep.dry || (!obs.direct && ep.tail_ns - obs.position_ns < OPEN_BELOW_NS);
                if !obs.paused && due && waited {
                    act = if obs.direct {
                        ep.attempts += 1;
                        ep.phase = Phase::Opening { server_ms: 0, since_ms: now };
                        Act::Reload { ticket: None, at_ns: ep.restart_ns }
                    } else {
                        Act::Ask { at_ns: ep.restart_ns }
                    };
                }
            }
            Phase::Asking { ticket, since_ms } => {
                if obs.paused {
                    // Not an attempt: the viewer's pause is no failure of the server's.
                    ep.attempts = ep.attempts.saturating_sub(1);
                    ep.phase = Phase::Waiting;
                    act = Act::Drop(ticket);
                    note = Some(Note::Cancelled("paused"));
                } else {
                    match obs.flight {
                        Flight::Pending => {}
                        Flight::Gone => ep.phase = Phase::Waiting,
                        Flight::Refused => {
                            ep.phase = Phase::Waiting;
                            ep.failed_at_ms = now;
                            act = Act::Drop(ticket);
                        }
                        Flight::Prepared if ep.dry => {
                            ep.phase = Phase::Opening { server_ms: now.wrapping_sub(since_ms), since_ms: now };
                            act = Act::Reload { ticket: Some(ticket), at_ns: ep.restart_ns };
                        }
                        Flight::Prepared => {}
                    }
                }
            }
            Phase::Opening { .. } | Phase::Healthy => {}
        }
        self.episode = Some(ep);
        (act, note)
    }

    /// The stream died. `earlier` is the episode this loss belongs to, whose attempts and budget
    /// carry on.
    fn lose(&mut self, now: u32, obs: Observation, earlier: Option<Episode>) -> (Act, Option<Note>) {
        let tails = [obs.video_tail_ns, obs.audio_tail_ns];
        let fallback = earlier.map_or(obs.position_ns, |e| e.restart_ns);
        // Both lanes are complete up to the shorter one; the longer one says whether this was the
        // end of the film.
        let tail = tails.iter().flatten().copied().min().unwrap_or(fallback);
        let last = tails.iter().flatten().copied().max().unwrap_or(fallback);
        if obs.seek_ns.is_none() && obs.duration_ns > 0 && last >= obs.duration_ns - END_NS {
            self.episode = None;
            return (Act::EndOfFilm, None);
        }
        let tail = obs.seek_ns.unwrap_or(tail);
        let restart_ns = obs.seek_ns.unwrap_or_else(|| (tail / 1_000_000_000).max(0) * 1_000_000_000);
        // The wait before the first attempt is zero, so the start time only matters after a failure.
        let ep = Episode {
            phase: Phase::Waiting,
            restart_ns,
            tail_ns: tail,
            attempts: earlier.map_or(0, |e| e.attempts),
            failed_at_ms: now,
            spent_ms: earlier.map_or(0, |e| e.spent_ms),
            stopped_ms: earlier.map_or(0, |e| e.stopped_ms),
            tick_ms: now,
            dry: obs.seek_ns.is_some(),
            still: None,
            yielded: false,
        };
        self.episode = Some(ep);
        let queued_s = if obs.seek_ns.is_some() { 0 } else { (tail - obs.position_ns).max(0) / 1_000_000_000 };
        (Act::Nothing, Some(Note::Lost { queued_s, at_s: restart_ns / 1_000_000_000 }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = 1_000_000_000;

    struct Run {
        machine: StreamRestart,
        now: u32,
        obs: Observation,
    }

    impl Run {
        /// Playing at 100 s with `queued_s` seconds behind the playhead, the read just failed.
        fn lost(queued_s: i64) -> Self {
            let obs = Observation {
                playback: 1,
                picture: true,
                eligible: true,
                position_ns: 100 * S,
                video_tail_ns: Some((100 + queued_s) * S),
                audio_tail_ns: Some((100 + queued_s) * S),
                duration_ns: 3600 * S,
                ..Default::default()
            };
            let mut run = Run { machine: StreamRestart::default(), now: 0, obs };
            run.tick(0);
            run.obs.lost = true;
            run
        }

        fn tick(&mut self, ms: u32) -> (Act, Option<Note>) {
            self.now += ms;
            self.machine.step(self.now, self.obs)
        }

        fn dry(&mut self) {
            self.obs.video_empty = true;
            self.obs.position_ns = self.obs.video_tail_ns.unwrap();
        }
    }

    #[test]
    fn a_clock_stuck_with_film_still_queued_reloads_at_the_playhead() {
        let mut run = Run::lost(30);
        run.obs.direct = true;
        run.tick(16);
        run.tick(16);
        assert_eq!(run.tick(STUCK_MS - 100).0, Act::Nothing);
        assert_eq!(run.tick(100).0, Act::Reload { ticket: None, at_ns: 100 * S });
    }

    /// The module's invariant over random observations of a playhead that never moves: whatever
    /// the lanes, the server and the replaced Engines do, a reload or the give-up comes within the
    /// stuck time plus the budget of the loss (or of the viewer's last pause or action).
    #[test]
    fn a_still_playhead_is_reloaded_or_given_up_in_bounded_time() {
        let limit_ms = STUCK_MS + WALL.as_millis() as u32 + 1_000;
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut random = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for walk in 0..300 {
            let mut run = Run::lost(random(40) as i64);
            run.obs.direct = random(2) == 0;
            let mut since = run.now;
            for _ in 0..600 {
                run.obs.paused = random(500) == 0;
                run.obs.action = (random(500) == 0).then_some("track change");
                run.obs.seek_ns = (random(500) == 0).then_some(run.obs.position_ns);
                run.obs.video_empty = random(4) == 0;
                run.obs.video_tail_ns = Some(run.obs.position_ns + random(40) as i64 * S);
                run.obs.audio_tail_ns = Some(run.obs.position_ns + random(40) as i64 * S);
                run.obs.flight =
                    [Flight::Pending, Flight::Prepared, Flight::Refused, Flight::Gone][random(4) as usize];
                // A replaced Engine fails to open, loses its stream, shows a picture, or does nothing.
                if !run.obs.lost && !run.obs.open_failed {
                    match random(40) {
                        0 => run.obs.lost = true,
                        1 => run.obs.open_failed = true,
                        2 => run.obs.picture = true,
                        _ => {}
                    }
                }
                let act = run.tick(16 + random(485) as u32).0;
                match act {
                    Act::Ask { .. } => match random(3) {
                        0 => run.machine.asked(run.now, Some(RouteStartTransaction::fixture(1))),
                        1 => run.machine.asked(run.now, None),
                        _ => {} // the reducer is busy
                    },
                    Act::Reload { .. } => {
                        (run.obs.lost, run.obs.open_failed, run.obs.picture) = (false, false, false);
                        since = run.now;
                    }
                    Act::GiveUp(_) | Act::EndOfFilm => break,
                    Act::Nothing | Act::Drop(_) => {}
                }
                if run.obs.paused || run.obs.action.is_some() || run.obs.seek_ns.is_some() || !run.machine.pending() {
                    since = run.now;
                }
                assert!(
                    run.now - since <= limit_ms,
                    "walk {walk}: nothing for {} ms: {:?}",
                    run.now - since,
                    run.machine
                );
            }
        }
    }

    #[test]
    fn a_full_queue_plays_out_and_asks_under_eight_seconds() {
        let mut run = Run::lost(40);
        assert_eq!(run.tick(16).1, Some(Note::Lost { queued_s: 40, at_s: 140 }));
        assert_eq!(run.tick(16).0, Act::Nothing);
        run.obs.position_ns = 133 * S;
        assert_eq!(run.tick(16).0, Act::Ask { at_ns: 140 * S });
    }

    #[test]
    fn a_pause_opens_nothing_and_spends_nothing() {
        let mut run = Run::lost(2);
        run.obs.paused = true;
        run.tick(16);
        for _ in 0..100 {
            assert_eq!(run.tick(1_000).0, Act::Nothing);
        }
        run.obs.paused = false;
        assert_eq!(run.tick(16).0, Act::Ask { at_ns: 102 * S });
    }

    #[test]
    fn refusals_wait_longer_each_time_and_give_up_once_after_thirty_stopped_seconds() {
        let mut run = Run::lost(2);
        run.tick(16);
        run.dry();
        let mut asks = Vec::new();
        let mut gave_up = 0;
        for _ in 0..800 {
            match run.tick(100).0 {
                Act::Ask { .. } => {
                    asks.push(run.now);
                    run.machine.asked(run.now, None);
                }
                Act::GiveUp(_) => gave_up += 1,
                _ => {}
            }
        }
        assert_eq!(gave_up, 1);
        let gaps: Vec<u32> = asks.windows(2).map(|w| w[1] - w[0]).collect();
        assert_eq!(&gaps[..4], &[500, 1_000, 2_000, 3_000]);
        assert!(asks.last().unwrap() - asks[0] <= 30_000);
    }

    #[test]
    fn a_direct_play_reloads_only_once_the_queue_is_out_and_waits_between_reloads() {
        let mut run = Run::lost(3);
        run.obs.direct = true;
        run.tick(16);
        assert_eq!(run.tick(16).0, Act::Nothing, "three seconds are still queued");
        run.dry();
        assert_eq!(run.tick(16).0, Act::Reload { ticket: None, at_ns: 103 * S });
        // The reload could not open the file.
        run.obs.lost = false;
        run.obs.picture = false;
        run.obs.open_failed = true;
        run.obs.video_tail_ns = None;
        run.obs.audio_tail_ns = None;
        run.tick(16);
        assert_eq!(run.tick(16).0, Act::Nothing, "not before the wait");
        assert_eq!(run.tick(1_000).0, Act::Reload { ticket: None, at_ns: 103 * S });
    }

    #[test]
    fn a_seek_no_engine_will_serve_moves_the_restart() {
        let mut run = Run::lost(40);
        run.obs.direct = true;
        run.tick(16);
        run.obs.seek_ns = Some(900 * S);
        assert_eq!(run.tick(16), (Act::Nothing, Some(Note::Moved { at_s: 900 })));
        run.obs.seek_ns = None;
        assert_eq!(run.tick(16).0, Act::Reload { ticket: None, at_ns: 900 * S });
    }

    #[test]
    fn a_loss_at_the_end_of_the_film_ends_normally() {
        let mut run = Run::lost(2);
        run.obs.duration_ns = 102 * S + S / 2;
        assert_eq!(run.tick(16), (Act::EndOfFilm, None));
        assert!(!run.machine.pending());
    }

    #[test]
    fn a_loss_before_any_picture_is_left_to_the_ladder() {
        let mut run = Run::lost(2);
        run.machine = StreamRestart::default();
        run.obs.picture = false;
        assert_eq!(run.tick(16), (Act::Nothing, None));
        assert!(!run.machine.pending());
    }
}
