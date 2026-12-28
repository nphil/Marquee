//! A conversion the server refused to start, asked for again.
//!
//! PMS reserves room for a conversion before it starts one. When its folder for temporary files has too
//! little left ("Low disk space ... inadequate disk space for transcode" in its log) it answers `start.mkv`
//! with a 404 and no reason. Measured on PMS 1.43.6 (2026-12-28) with an 8 GB folder: a 92 Mbit/s film asks
//! for 5.8 GB, and a paused conversion of another one holds 2.7 GB of it, for minutes after the app that
//! played it was killed.
//!
//! So on a refusal this app's own leftovers are ended first, which frees their files within 2 seconds, and
//! the start is repeated. Every repeat registers the conversion again: a refused start has used its
//! `/decision` up, and the same URL answers 400 from then on, however much room there is.

use crate::ff::MediaOpenFail;
use crate::player::SHARED;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// The pauses before each repeat: 15 seconds in all, for another stream's files to go.
const WAITS: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(3),
    Duration::from_secs(4),
    Duration::from_secs(6),
];

/// Whether an open of `path` that got `status` is the server refusing to start a conversion.
pub(crate) fn refused(path: &str, status: i32) -> bool {
    status == 404 && path.contains("/video/:/transcode/universal/start.")
}

/// What a repeat needs done between two opens.
pub(crate) trait Server {
    /// End what this app left running there.
    fn end_leftovers(&mut self);
    /// Wait `pause`; `false` once the playback was given up.
    fn wait(&mut self, pause: Duration) -> bool;
    /// Register the conversion again.
    fn register(&mut self);
}

/// Run `open`, and repeat it while `server` refuses to start the conversion. Without a `server` the first
/// answer stands. `SHARED.start_refused` says so meanwhile, and still does after a last refusal.
pub(crate) fn open<T>(
    server: Option<&mut dyn Server>,
    mut open: impl FnMut() -> Result<T, MediaOpenFail>,
) -> Result<T, MediaOpenFail> {
    let mut last = open();
    let Some(server) = server else { return last };
    for (n, pause) in WAITS.into_iter().enumerate() {
        if !matches!(last, Err(MediaOpenFail::Refused)) {
            break;
        }
        if n == 0 {
            SHARED.start_refused.store(true, Ordering::Release);
            server.end_leftovers();
        }
        if !server.wait(pause) {
            return Err(MediaOpenFail::Aborted);
        }
        server.register();
        last = open();
    }
    SHARED.start_refused.store(matches!(last, Err(MediaOpenFail::Refused)), Ordering::Release);
    last
}

/// The server a demuxer opens its conversion on.
pub(crate) struct Plex<'a, A: Fn() -> bool> {
    pub off: &'a plx_base::task::OffFrame,
    pub client: &'static plx_plex::plex::Client,
    /// The start URL's path and query.
    pub path: &'a str,
    /// The playback was given up.
    pub aborted: A,
}

impl<A: Fn() -> bool> Server for Plex<'_, A> {
    fn end_leftovers(&mut self) {
        let ended = self.client.transcode_stop_leftovers(self.off, self.path);
        crate::player::log(&format!("start: the server refused the conversion; ended {ended} left over from this app"));
    }

    fn wait(&mut self, pause: Duration) -> bool {
        let until = Instant::now() + pause;
        while !(self.aborted)() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            std::thread::sleep(left.min(Duration::from_millis(50)));
        }
        false
    }

    fn register(&mut self) {
        let ok = self.client.transcode_register_again(self.off, self.path);
        crate::player::log(&format!("start: asking again registered={}", i32::from(ok)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records what was asked, in order, and gives up at the `quit`th wait.
    #[derive(Default)]
    struct Script {
        log: std::cell::RefCell<Vec<String>>,
        quit: Option<usize>,
        waits: usize,
    }

    impl Server for &mut Script {
        fn end_leftovers(&mut self) {
            assert!(SHARED.start_refused.load(Ordering::Acquire), "the screen says why before anything is waited for");
            self.log.borrow_mut().push("end".into());
        }
        fn wait(&mut self, pause: Duration) -> bool {
            self.waits += 1;
            self.log.borrow_mut().push(format!("wait {}", pause.as_secs()));
            self.quit != Some(self.waits)
        }
        fn register(&mut self) {
            self.log.borrow_mut().push("register".into());
        }
    }

    fn run(answers: &[Result<u8, MediaOpenFail>], quit: Option<usize>) -> (Result<u8, MediaOpenFail>, usize, Vec<String>) {
        let mut script = Script { quit, ..Script::default() };
        let mut opens = 0;
        let got = open(Some(&mut &mut script), || {
            opens += 1;
            answers[(opens - 1).min(answers.len() - 1)]
        });
        (got, opens, script.log.into_inner())
    }

    #[test]
    fn a_refused_start_is_registered_again_before_every_repeat() {
        let _serial = plx_base::testlock::serial();
        let (got, opens, log) = run(&[Err(MediaOpenFail::Refused), Err(MediaOpenFail::Refused), Ok(7)], None);
        assert_eq!((got, opens), (Ok(7), 3));
        assert_eq!(log, ["end", "wait 2", "register", "wait 3", "register"]);
        assert!(!SHARED.start_refused.load(Ordering::Acquire), "a start that worked leaves no reason behind");
    }

    #[test]
    fn a_server_that_keeps_refusing_ends_as_a_refusal() {
        let _serial = plx_base::testlock::serial();
        let (got, opens, log) = run(&[Err(MediaOpenFail::Refused)], None);
        assert_eq!((got, opens), (Err(MediaOpenFail::Refused), 5));
        assert_eq!(log.iter().filter(|l| *l == "end").count(), 1);
        assert!(SHARED.start_refused.load(Ordering::Acquire));
        SHARED.start_refused.store(false, Ordering::Release);
    }

    #[test]
    fn back_ends_the_wait_and_any_other_failure_is_not_repeated() {
        let _serial = plx_base::testlock::serial();
        assert_eq!(run(&[Err(MediaOpenFail::Refused)], Some(1)), (Err(MediaOpenFail::Aborted), 1, vec!["end".into(), "wait 2".into()]));
        SHARED.start_refused.store(false, Ordering::Release);
        assert_eq!(run(&[Err(MediaOpenFail::Failed)], None), (Err(MediaOpenFail::Failed), 1, vec![]));
        assert_eq!(open(None, || Err::<u8, _>(MediaOpenFail::Refused)), Err(MediaOpenFail::Refused));
        assert!(!SHARED.start_refused.load(Ordering::Acquire), "a splice has its own way back and says nothing");
    }

    #[test]
    fn only_a_404_of_a_conversion_is_a_refusal() {
        let start = "/video/:/transcode/universal/start.mkv?session=a";
        assert!(refused(start, 404));
        assert!(!refused(start, 400) && !refused(start, 200));
        assert!(!refused("/library/parts/9/file.mkv", 404), "a missing file is not a full server");
    }
}
