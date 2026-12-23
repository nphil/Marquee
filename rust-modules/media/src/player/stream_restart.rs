//! A stream whose read failed for good mid-film: play out what is queued, then reload where the
//! queued media ends instead of showing the error screen. A conversion is a server session that
//! cannot be reopened at a byte, so a new session is opened there first; a direct play is reloaded
//! on the same file.
//!
//! Pure: `pump` observes, steps this once a tick and carries the step out. One *episode* runs from
//! a loss until the restarted stream has played [`HEALTHY_NS`]; its attempts (and the waits between
//! them) and its stopped-picture budget are shared by every loss inside it, so a server that keeps
//! dropping can never loop without a pause.

use crate::ff::reconnect::{TICK, WAITS, WALL};
use crate::route::RouteStartTransaction;

/// A conversion's new session is asked for once less than this is left queued. Not earlier: a session nobody
/// reads can be reaped by the server.
const OPEN_BELOW_NS: i64 = 8_000_000_000;
/// The picture has stopped once the video lane is empty and the playhead is this close to its tail,
const DRY_NS: i64 = 300_000_000;
/// or has stood still this long with the lane empty (the pipeline keeps a little to itself).
const STILL_MS: u32 = 1_000;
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

        if !ep.dry && obs.video_empty && !obs.paused {
            match ep.still {
                Some((since, at)) if at == obs.position_ns => ep.dry = now.wrapping_sub(since) >= STILL_MS,
                _ => ep.still = Some((now, obs.position_ns)),
            }
            ep.dry |= ep.tail_ns - obs.position_ns <= DRY_NS;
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
