//! A stream whose read failed for good mid-film, restarted instead of showing the error screen.
//!
//! A conversion is a server session that cannot be reopened at a byte, so a new session is opened.
//! One that copies the video is asked for at once, a little before the queued media ends, and
//! *spliced* into the running Engine's queues ([`super::splice`]): no reload. Anything else, and a
//! splice that fails, plays out what is queued and reloads where it ends; a direct play is reloaded
//! on the same file.
//!
//! A playback restarted while its server was not reachable over Wi-Fi goes back once Wi-Fi has been
//! the route again for [`BACK_AFTER_MS`], by the same splice, if the film needs it
//! ([`BACK_ABOVE_KBPS`]). A refused session leaves it where it is; a join that keeps failing after
//! the old read has stopped ends in the reload above.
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
/// A way back to Wi-Fi waits for the route to have been there this long,
const BACK_AFTER_MS: u32 = 30_000;
/// and for this much film queued,
const BACK_QUEUED_NS: i64 = 20_000_000_000;
/// and only for a film whose mean bitrate leaves the TV's 100 Mbit/s wired port too little reserve.
/// A lighter one takes the new route at its next seek or episode: a way back has stopped the old
/// stream before the new one has joined, so a failed join costs a healthy film a reload.
const BACK_ABOVE_KBPS: i64 = 60_000;
/// The route is looked at this often.
const LINK_EVERY_MS: u32 = 1_000;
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
    /// This Engine's stream can be spliced: how far before the queued end the new session must be
    /// opened.
    pub splice: Option<i64>,
    pub continuation: Continuation,
    /// The route to the server is on Wi-Fi again and the running connection is not, on the ticks
    /// [`StreamRestart::link_due`] asked for it.
    pub wifi: Option<bool>,
}

/// The producer a splice gave this Engine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Continuation {
    /// None: the Engine has its first producer.
    #[default]
    None,
    /// It has not found the queued end yet.
    Reading,
    /// Its media follows the queued media.
    Joined,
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
    /// Stop the producer if it still runs, then install the session named by the ticket and open it
    /// into the same queues; report with [`StreamRestart::spliced`]. Repeated until then.
    Splice(RouteStartTransaction),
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
    Spliced { opened_ms: u32, stopped_ms: u32 },
    /// The new session could not be joined to the queued media.
    SpliceFailed,
    /// Wi-Fi is the route again: splicing onto it.
    GoingBack,
    Cancelled(&'static str),
    GaveUp { after_s: u32 },
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Waiting,
    Asking { ticket: RouteStartTransaction, since_ms: u32 },
    /// The session is there; the producer it replaces is being stopped.
    Stopping { ticket: RouteStartTransaction, since_ms: u32 },
    /// Its producer is looking for the queued end.
    Splicing { server_ms: u32, since_ms: u32 },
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
    /// Splices still to be tried before the reload.
    splices: u8,
    /// Where the flight was asked for, and whether to splice it.
    ask_ns: i64,
    splicing: bool,
    /// A way back to Wi-Fi whose old producer still reads: nothing is lost, so nothing reloads.
    back: bool,
}

#[derive(Debug, Default)]
pub(super) struct StreamRestart {
    playback: u32,
    had_picture: bool,
    /// Gave up on the loss still standing.
    gave_up: bool,
    episode: Option<Episode>,
    /// A restart happened that a way back to Wi-Fi may follow, once.
    away: bool,
    wifi_since: Option<u32>,
    link_looked_ms: u32,
}

impl StreamRestart {
    /// A restart is owed: the Engine's failure belongs to this machine, not to the pump's.
    pub(super) fn pending(&self) -> bool {
        self.episode.is_some_and(|e| !matches!(e.phase, Phase::Healthy))
    }

    /// Whether [`Self::step`] has anything to do without a fresh loss.
    pub(super) fn engaged(&self) -> bool {
        self.episode.is_some() || self.gave_up || self.away
    }

    /// Whether [`Observation::wifi`] is wanted this tick, for a film of this mean bitrate. Without it
    /// there is no way back.
    pub(super) fn link_due(&mut self, now: u32, film_kbps: i64) -> bool {
        let due = self.away
            && film_kbps > BACK_ABOVE_KBPS
            && self.episode.is_none()
            && now.wrapping_sub(self.link_looked_ms) >= LINK_EVERY_MS;
        if due {
            self.link_looked_ms = now;
        }
        due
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
        self.episode
            .is_some_and(|e| matches!(e.phase, Phase::Opening { .. } | Phase::Stopping { .. } | Phase::Splicing { .. }))
    }

    /// The picture has stopped for the restart (the ordinary Buffering look).
    pub(super) fn picture_stopped(&self) -> bool {
        self.episode.is_some_and(|e| matches!(e.phase, Phase::Opening { .. }) || (e.dry && self.pending()))
    }

    pub(super) fn ticket(&self) -> Option<RouteStartTransaction> {
        match self.episode?.phase {
            Phase::Asking { ticket, .. } | Phase::Stopping { ticket, .. } => Some(ticket),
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
            // A way back the server refuses stays where it is.
            None if ep.back => self.episode = None,
            None => ep.failed_at_ms = now,
        }
    }

    /// An [`Act::Splice`] was carried out: the new producer is reading (`true`), or could not be
    /// started and the stream is lost.
    pub(super) fn spliced(&mut self, now: u32, started: bool) {
        let Some(ep) = &mut self.episode else { return };
        let Phase::Stopping { since_ms, .. } = ep.phase else { return };
        ep.back = false;
        if started {
            ep.phase = Phase::Splicing { server_ms: now.wrapping_sub(since_ms), since_ms: now };
        } else {
            ep.splices = 0;
            self.failed(now);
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
        self.wifi_since = None;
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
            return self.go_back(now, obs);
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
        if ep.back && matches!(ep.phase, Phase::Waiting | Phase::Asking { .. }) {
            // The old stream still reads. Lost now, it is a loss like any other; anything else in
            // the way puts the move off.
            if dead {
                let (_, note) = self.lose(now, obs, None);
                return (ticket.map_or(Act::Nothing, Act::Drop), note);
            }
            if obs.paused || obs.action.is_some() || obs.splice.is_none() {
                (self.episode, self.away, self.wifi_since) = (None, true, None);
                return (ticket.map_or(Act::Nothing, Act::Drop), None);
            }
            if let Some(tail) = [obs.video_tail_ns, obs.audio_tail_ns].into_iter().flatten().min() {
                ep.tail_ns = tail;
            }
        }
        match ep.phase {
            Phase::Splicing { server_ms, since_ms } => match obs.continuation {
                // Its Engine was replaced.
                Continuation::None => {
                    self.episode = None;
                    return (Act::Nothing, Some(Note::Cancelled("stream replaced")));
                }
                Continuation::Joined => {
                    let note = Note::Spliced {
                        opened_ms: server_ms.saturating_add(now.wrapping_sub(since_ms)),
                        stopped_ms: ep.stopped_ms,
                    };
                    (ep.phase, ep.stopped_ms, ep.dry) = (Phase::Healthy, 0, false);
                    self.away |= ep.splices < 2;
                    self.wifi_since = None;
                    self.episode = Some(ep);
                    return (Act::Nothing, Some(note));
                }
                // No join, or another loss: the reload, unless a way back has its second splice.
                Continuation::Reading if dead => {
                    let splices = ep.splices.saturating_sub(1);
                    let (act, _) = self.lose(now, obs, Some(ep));
                    if let Some(next) = &mut self.episode {
                        next.splices = splices;
                    }
                    return (act, Some(Note::SpliceFailed));
                }
                Continuation::Reading => {}
            },
            // A way back's producer is stopped with nothing lost.
            Phase::Stopping { .. } | Phase::Opening { .. } => {}
            _ if !dead && !ep.back => {
                // Whatever was lost is gone: someone else reloaded.
                self.episode = None;
                let note = (!ep.yielded).then_some(Note::Cancelled("stream replaced"));
                return (ticket.map_or(Act::Nothing, Act::Drop), note);
            }
            _ => {}
        }
        // Committed to a splice, an action is not this machine's to answer. It waits only for the old
        // reader to stop (a frame or two, never for the join); then the pump carries it out, and its
        // reload takes the Engine down, splice and all.
        if !matches!(ep.phase, Phase::Stopping { .. } | Phase::Splicing { .. }) {
            if let Some(seek) = obs.seek_ns {
                (ep.restart_ns, ep.tail_ns, ep.dry, ep.phase, ep.splices) = (seek, seek, true, Phase::Waiting, 0);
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
        }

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
                self.away |= !obs.direct;
                self.wifi_since = None;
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
        } else if obs.paused {
            ep.still = None;
        }

        let mut act = Act::Nothing;
        let mut note = None;
        match ep.phase {
            Phase::Waiting => {
                let wait = WAITS[ep.attempts.min(WAITS.len() - 1)];
                let waited = u128::from(now.wrapping_sub(ep.failed_at_ms)) >= (TICK * wait).as_millis();
                // A splice reads the new session at once; a reload's would sit unread until the
                // queue is nearly out, long enough for the server to reap it.
                let margin = obs.splice.filter(|_| !obs.direct && ep.splices > 0);
                let due = ep.dry || margin.is_some() || (!obs.direct && ep.tail_ns - obs.position_ns < OPEN_BELOW_NS);
                if !obs.paused && due && waited {
                    act = if obs.direct {
                        ep.attempts += 1;
                        ep.phase = Phase::Opening { server_ms: 0, since_ms: now };
                        Act::Reload { ticket: None, at_ns: ep.restart_ns }
                    } else {
                        ep.splicing = margin.is_some();
                        // A session's offset is whole seconds.
                        ep.ask_ns = margin
                            .map_or(ep.restart_ns, |m| ((ep.tail_ns - m) / 1_000_000_000).max(0) * 1_000_000_000);
                        Act::Ask { at_ns: ep.ask_ns }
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
                        Flight::Refused if ep.back => {
                            self.episode = None;
                            return (Act::Drop(ticket), None);
                        }
                        Flight::Refused => {
                            ep.phase = Phase::Waiting;
                            ep.failed_at_ms = now;
                            act = Act::Drop(ticket);
                        }
                        Flight::Prepared if ep.splicing && obs.splice.is_some() => {
                            ep.phase = Phase::Stopping { ticket, since_ms };
                            act = Act::Splice(ticket);
                        }
                        Flight::Prepared if ep.dry => {
                            ep.phase = Phase::Opening { server_ms: now.wrapping_sub(since_ms), since_ms: now };
                            act = Act::Reload { ticket: Some(ticket), at_ns: ep.ask_ns };
                        }
                        Flight::Prepared => {}
                    }
                }
            }
            Phase::Stopping { ticket, .. } => act = Act::Splice(ticket),
            Phase::Splicing { .. } | Phase::Opening { .. } | Phase::Healthy => {}
        }
        self.episode = Some(ep);
        (act, note)
    }

    /// Nothing is lost. A playback that was restarted while Wi-Fi was not the route splices back
    /// once it has been again for [`BACK_AFTER_MS`] with [`BACK_QUEUED_NS`] queued.
    fn go_back(&mut self, now: u32, obs: Observation) -> (Act, Option<Note>) {
        match obs.wifi {
            Some(true) => {
                self.wifi_since.get_or_insert(now);
            }
            Some(false) => self.wifi_since = None,
            None => {}
        }
        let settled = self.wifi_since.is_some_and(|since| now.wrapping_sub(since) >= BACK_AFTER_MS);
        let Some(tail) = [obs.video_tail_ns, obs.audio_tail_ns].into_iter().flatten().min() else {
            return (Act::Nothing, None);
        };
        if !(self.away && obs.wifi == Some(true) && settled && obs.eligible && obs.splice.is_some())
            || obs.paused
            || obs.action.is_some()
            || tail - obs.position_ns < BACK_QUEUED_NS
        {
            return (Act::Nothing, None);
        }
        (self.away, self.wifi_since) = (false, None);
        self.episode = Some(Episode {
            phase: Phase::Waiting,
            restart_ns: (tail / 1_000_000_000) * 1_000_000_000,
            tail_ns: tail,
            attempts: 0,
            failed_at_ms: now,
            spent_ms: 0,
            stopped_ms: 0,
            tick_ms: now,
            dry: false,
            still: None,
            yielded: false,
            // Its old producer is gone by the time a splice can fail: once more, then the reload.
            splices: 2,
            ask_ns: 0,
            splicing: false,
            back: true,
        });
        (Act::Nothing, Some(Note::GoingBack))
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
            // A playhead already standing stays timed: a failed attempt is not a new wait.
            still: earlier.and_then(|e| e.still),
            yielded: false,
            splices: u8::from(obs.seek_ns.is_none()),
            ask_ns: restart_ns,
            splicing: false,
            back: false,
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
                run.obs.splice = (random(2) == 0).then_some(3 * S);
                if run.obs.continuation == Continuation::Reading && random(20) == 0 {
                    run.obs.continuation = [Continuation::Joined, Continuation::None][random(2) as usize];
                }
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
                        run.obs.continuation = Continuation::None;
                        since = run.now;
                    }
                    Act::Splice(_) => {
                        let started = random(4) != 0;
                        run.machine.spliced(run.now, started);
                        run.obs.lost = !started;
                        run.obs.continuation = if started { Continuation::Reading } else { Continuation::None };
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

    /// A lost conversion that can be spliced, with `queued_s` behind the playhead, up to the point
    /// where its new producer is reading. `server_ms` is what the server took.
    fn splicing(queued_s: i64, server_ms: u32) -> (Run, RouteStartTransaction) {
        let ticket = RouteStartTransaction::fixture(7);
        let mut run = Run::lost(queued_s);
        run.obs.splice = Some(3 * S);
        run.tick(16);
        assert_eq!(run.tick(16).0, Act::Ask { at_ns: (100 + queued_s - 3).max(0) * S }, "at once, not at eight seconds");
        run.machine.asked(run.now, Some(ticket));
        run.tick(server_ms);
        run.obs.flight = Flight::Prepared;
        assert_eq!(run.tick(16).0, Act::Splice(ticket));
        run.machine.spliced(run.now, true);
        (run.obs.lost, run.obs.continuation) = (false, Continuation::Reading);
        (run, ticket)
    }

    #[test]
    fn a_splice_joins_behind_a_full_queue_without_the_picture_stopping_however_slow_the_open() {
        let (mut run, _) = splicing(40, 500);
        for _ in 0..60 {
            run.obs.position_ns += S / 10;
            assert_eq!(run.tick(100), (Act::Nothing, None));
            assert!(run.machine.pending() && !run.machine.picture_stopped());
        }
        run.obs.continuation = Continuation::Joined;
        assert!(matches!(run.tick(16).1, Some(Note::Spliced { stopped_ms: 0, .. })));
        assert!(!run.machine.pending());
    }

    #[test]
    fn a_splice_slower_than_what_is_queued_holds_and_does_not_reload() {
        let (mut run, _) = splicing(2, 500);
        run.dry();
        for _ in 0..80 {
            assert_eq!(run.tick(100).0, Act::Nothing);
        }
        assert!(run.machine.picture_stopped());
        run.obs.continuation = Continuation::Joined;
        assert!(matches!(run.tick(16).1, Some(Note::Spliced { stopped_ms: 7_000..=9_000, .. })));
    }

    #[test]
    fn a_splice_that_fails_or_loses_again_plays_out_and_reloads_on_the_same_budget() {
        let (mut run, _) = splicing(40, 500);
        run.obs.lost = true;
        assert_eq!(run.tick(16), (Act::Nothing, Some(Note::SpliceFailed)));
        assert_eq!(run.tick(1_000).0, Act::Nothing, "nothing until the queue is nearly out");
        run.obs.position_ns = 135 * S;
        assert_eq!(run.tick(1_000).0, Act::Ask { at_ns: 140 * S });
        assert_eq!(run.machine.episode.unwrap().attempts, 1);
    }

    #[test]
    fn a_splice_ends_with_the_engine_that_has_it() {
        // While the session is asked for.
        let mut run = Run::lost(40);
        run.obs.splice = Some(3 * S);
        run.tick(16);
        run.tick(16);
        let ticket = RouteStartTransaction::fixture(7);
        run.machine.asked(run.now, Some(ticket));
        assert_eq!(run.machine.cancel(), (Some(ticket), true));
        // While the old producer stops: the flight is released, and neither a seek nor a pause
        // drops it under the splice.
        let mut run = Run::lost(40);
        run.obs.splice = Some(3 * S);
        run.tick(16);
        run.tick(16);
        run.machine.asked(run.now, Some(ticket));
        run.obs.flight = Flight::Prepared;
        assert_eq!(run.tick(16).0, Act::Splice(ticket));
        (run.obs.paused, run.obs.action) = (true, Some("seek"));
        assert_eq!(run.tick(16).0, Act::Splice(ticket));
        assert_eq!(run.machine.cancel(), (Some(ticket), true));
        // While it reads: a seek or a track change reloads, and the new Engine has no continuation.
        let (mut run, _) = splicing(40, 500);
        run.obs.action = Some("track or quality change");
        assert_eq!(run.tick(16), (Act::Nothing, None));
        run.obs.continuation = Continuation::None;
        assert_eq!(run.tick(16), (Act::Nothing, Some(Note::Cancelled("stream replaced"))));
        assert!(!run.machine.pending());
        // Stop and app switch.
        let (mut run, _) = splicing(40, 500);
        assert_eq!(run.machine.cancel(), (None, true));
    }

    /// Spliced onto another link, then Wi-Fi returns.
    fn away_and_playing() -> Run {
        let (mut run, _) = splicing(40, 500);
        run.obs.continuation = Continuation::Joined;
        run.tick(16);
        run.obs.position_ns = 151 * S;
        run.tick(16);
        (run.obs.video_tail_ns, run.obs.audio_tail_ns) = (Some(200 * S), Some(200 * S));
        run.obs.flight = Flight::Pending;
        run
    }

    fn wifi_for(run: &mut Run, seconds: u32) -> Vec<Act> {
        (0..seconds)
            .filter_map(|_| {
                run.obs.wifi = run.machine.link_due(run.now + 1_000, 80_000).then_some(true);
                Some(run.tick(1_000).0).filter(|a| *a != Act::Nothing)
            })
            .collect()
    }

    #[test]
    fn a_playback_that_moved_goes_back_once_wifi_has_held_for_thirty_seconds() {
        let ticket = RouteStartTransaction::fixture(9);
        let mut run = away_and_playing();
        assert_eq!(wifi_for(&mut run, 29), []);
        run.obs.wifi = Some(false);
        run.tick(16);
        assert_eq!(wifi_for(&mut run, 29), [], "the flap started the wait again");
        assert_eq!(wifi_for(&mut run, 3), [Act::Ask { at_ns: 197 * S }]);
        run.machine.asked(run.now, Some(ticket));
        run.obs.flight = Flight::Prepared;
        assert_eq!(run.tick(16).0, Act::Splice(ticket));
        run.machine.spliced(run.now, true);
        run.obs.continuation = Continuation::Joined;
        run.tick(16);
        run.obs.position_ns = 211 * S;
        run.tick(16);
        assert_eq!(wifi_for(&mut run, 60), [], "once per loss");
    }

    #[test]
    fn a_way_back_that_cannot_splice_stays_and_never_reloads() {
        let ticket = RouteStartTransaction::fixture(9);
        let mut run = away_and_playing();
        run.obs.splice = None;
        assert_eq!(wifi_for(&mut run, 40), [], "nothing to splice onto");
        run.obs.splice = Some(3 * S);
        assert_eq!(wifi_for(&mut run, 2), [Act::Ask { at_ns: 197 * S }]);
        run.machine.asked(run.now, Some(ticket));
        run.obs.flight = Flight::Refused;
        assert_eq!(run.tick(16).0, Act::Drop(ticket));
        assert_eq!(wifi_for(&mut run, 60), []);
        assert!(!run.machine.pending());

        let mut short = away_and_playing();
        (short.obs.video_tail_ns, short.obs.audio_tail_ns) = (Some(165 * S), Some(165 * S));
        assert_eq!(wifi_for(&mut short, 60), [], "under twenty seconds queued");
    }

    #[test]
    fn only_a_film_near_the_wired_ports_limit_is_moved_back() {
        let mut run = away_and_playing();
        assert!(!run.machine.link_due(run.now + 1_000, 60_000));
        assert!(!run.machine.link_due(run.now + 1_000, 0), "unknown bitrate");
        assert!(run.machine.link_due(run.now + 1_000, 60_001));
    }

    #[test]
    fn a_film_that_never_lost_its_stream_is_never_moved() {
        let mut run = Run::lost(60);
        run.obs.lost = false;
        run.obs.splice = Some(3 * S);
        assert_eq!(wifi_for(&mut run, 90), []);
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
