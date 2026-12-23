//! Carrying a lost conversion on without a reload: a second server session, opened a little before
//! the queued media ends, is read past what is already queued and its AUs go into the same queues.
//!
//! Two copy sessions of one file carry byte-identical video AUs, so the join is found by content:
//! the demuxer remembers the video AUs it pushed ([`Trail`]), and the continuation reads until its
//! own run of AUs equals that one ([`Join`]). Their timestamps differ by the sessions' zero points,
//! which the same run gives. The Engine, the queues and the film's clock never notice.

use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Video AUs remembered, about two seconds of film.
const TRAIL: usize = 48;
/// A run with fewer different AUs than this (a still or black picture) could match anywhere.
const DISTINCT: usize = 8;
/// AUs a continuation reads before it gives up on finding the queued end.
const SEARCH: usize = 2400;
/// Bytes hashed at each end of an AU, beside its length.
const HASHED: usize = 512;
/// How far before the queued end a continuation is opened, beyond the keyframe interval below.
const MARGIN_NS: i64 = 3_000_000_000;
/// How far back [`Backlog`] reaches, and its hard bound.
const BACKLOG_NS: i64 = 3_000_000_000;
const BACKLOG_PACKETS: usize = 4096;

/// What a demuxer does about continuations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Not a stream that can be continued.
    Off,
    /// Remember what is pushed.
    Keep,
    /// Join the queued media first, then behave as [`Mode::Keep`].
    Continue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sig {
    len: u32,
    hash: u64,
}

impl Sig {
    fn of(au: &[u8]) -> Self {
        let head = &au[..au.len().min(HASHED)];
        let tail = &au[au.len().saturating_sub(HASHED).max(head.len())..];
        let hash = head.iter().chain(tail).fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3));
        Sig { len: au.len() as u32, hash }
    }
}

#[derive(Clone, Copy, Debug)]
struct Mark {
    sig: Sig,
    pts: i64,
}

/// What the queued stream looks like from its producer's side.
#[derive(Debug)]
pub struct Trail {
    /// Codecs and codec configuration; a continuation must have the same.
    setup: Vec<u8>,
    ass_generation: u64,
    marks: VecDeque<Mark>,
    last_key_ns: Option<i64>,
    /// The longest keyframe interval pushed: a session starts on the keyframe before its offset.
    max_gop_ns: i64,
}

impl Trail {
    const fn new() -> Self {
        Trail { setup: Vec::new(), ass_generation: 0, marks: VecDeque::new(), last_key_ns: None, max_gop_ns: 0 }
    }

    fn mark(&mut self, au: &[u8], pts: i64, key: bool) {
        if self.marks.len() == TRAIL {
            self.marks.pop_front();
        }
        self.marks.push_back(Mark { sig: Sig::of(au), pts });
        if key {
            if let Some(last) = self.last_key_ns.replace(pts) {
                self.max_gop_ns = self.max_gop_ns.max(pts - last);
            }
        }
    }

    fn distinct(&self) -> usize {
        let marks = &self.marks;
        (0..marks.len()).filter(|&i| !marks.iter().take(i).any(|m| m.sig == marks[i].sig)).count()
    }

    /// How far before the queued end a continuation must be opened, once one can be joined at all.
    /// `base_ns` is the content time of this session's zero: from 0 the reported times are exact,
    /// from an offset they may be late by a keyframe interval.
    fn margin(&self, base_ns: i64) -> Option<i64> {
        (self.distinct() >= DISTINCT).then(|| MARGIN_NS + if base_ns > 0 { self.max_gop_ns } else { 0 })
    }

    fn join(&self) -> Join {
        Join {
            want: self.marks.iter().copied().collect(),
            seen: VecDeque::with_capacity(TRAIL),
            read: 0,
            ass_generation: self.ass_generation,
        }
    }
}

/// What a continuation does with one video AU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Already queued, or before anything that is.
    Skip,
    /// This AU is the last queued one: everything after it is new, `shift_ns` later on the queued
    /// timeline than on this session's.
    Joined { shift_ns: i64 },
    /// The queued media is not in this stream.
    Abandon,
}

/// The search for the queued end in a continuation's AUs.
#[derive(Debug)]
pub struct Join {
    want: Vec<Mark>,
    seen: VecDeque<Mark>,
    read: usize,
    /// The subtitle store the queued stream's cues went to.
    pub ass_generation: u64,
}

impl Join {
    pub fn video(&mut self, au: &[u8], pts: i64) -> Step {
        self.read += 1;
        if self.seen.len() == self.want.len() {
            self.seen.pop_front();
        }
        let mark = Mark { sig: Sig::of(au), pts };
        self.seen.push_back(mark);
        let found = self.seen.len() == self.want.len()
            && self.want.last().is_some_and(|w| w.sig == mark.sig)
            && self.seen.iter().zip(&self.want).all(|(a, b)| a.sig == b.sig);
        if found {
            // The median: a session can stamp a stray AU a frame away from its neighbours.
            let mut shifts: Vec<i64> = self.want.iter().zip(&self.seen).map(|(w, s)| w.pts - s.pts).collect();
            let mid = shifts.len() / 2;
            return Step::Joined { shift_ns: *shifts.select_nth_unstable(mid).1 };
        }
        if self.read >= SEARCH { Step::Abandon } else { Step::Skip }
    }
}

static TRAILED: Mutex<Trail> = Mutex::new(Trail::new());
static JOINED: AtomicBool = AtomicBool::new(false);
/// The server the demuxer reads and the local address it connected from.
static LINK: Mutex<Option<(SocketAddr, IpAddr)>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A new stream: nothing of the previous one can be joined.
pub fn reset() {
    *lock(&TRAILED) = Trail::new();
    JOINED.store(false, Ordering::Release);
}

/// The stream is open: what a continuation of it must look like.
pub fn begin(setup: Vec<u8>, ass_generation: u64) {
    let mut trail = lock(&TRAILED);
    (trail.setup, trail.ass_generation) = (setup, ass_generation);
}

/// A video AU reached the queue.
pub fn mark(au: &[u8], pts: i64, key: bool) {
    lock(&TRAILED).mark(au, pts, key);
}

/// [`Trail::margin`] of the queued stream.
pub fn margin(base_ns: i64) -> Option<i64> {
    lock(&TRAILED).margin(base_ns)
}

/// The search a continuation runs, when its setup is the queued stream's.
pub fn join(setup: &[u8]) -> Option<Join> {
    let trail = lock(&TRAILED);
    (trail.setup == setup).then(|| trail.join())
}

/// Before a continuation starts.
pub fn clear_joined() {
    JOINED.store(false, Ordering::Release);
}

/// The continuation found the queued end and is pushing new media.
pub fn set_joined() {
    JOINED.store(true, Ordering::Release);
}

pub fn joined() -> bool {
    JOINED.load(Ordering::Acquire)
}

/// The audio a continuation reads while it searches. A file may hold audio ahead of the video it
/// plays with, so some of what precedes the join in the new session still follows the queued audio.
pub struct Backlog<T> {
    held: VecDeque<(i64, T)>,
}

impl<T> Backlog<T> {
    pub const fn new() -> Self {
        Backlog { held: VecDeque::new() }
    }

    pub fn hold(&mut self, pts: i64, packet: T) {
        while self.held.len() >= BACKLOG_PACKETS
            || self.held.front().is_some_and(|(first, _)| pts - first > BACKLOG_NS)
        {
            self.held.pop_front();
        }
        self.held.push_back((pts, packet));
    }

    /// The oldest held packet.
    pub fn take(&mut self) -> Option<T> {
        self.held.pop_front().map(|(_, packet)| packet)
    }
}

/// The local address a new connection to `server` would use now. Sends nothing.
fn source_to(server: SocketAddr) -> Option<IpAddr> {
    let socket = UdpSocket::bind(if server.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).ok()?;
    socket.connect(server).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// The demuxer, once its connection is up: both of the connection's ends. `None`: there is no way
/// back.
pub fn note_link(link: Option<(SocketAddr, IpAddr)>) {
    *lock(&LINK) = link;
}

#[cfg(test)]
pub(crate) fn link() -> Option<(SocketAddr, IpAddr)> {
    *lock(&LINK)
}

/// The route to the server is on Wi-Fi now and the running connection is not.
pub fn wifi_is_back() -> bool {
    let Some((server, connected_from)) = *lock(&LINK) else { return false };
    !is_wifi(connected_from) && source_to(server).is_some_and(is_wifi)
}

/// Whether `ip` belongs to a `wlan` interface.
fn is_wifi(ip: IpAddr) -> bool {
    let IpAddr::V4(ip) = ip else { return false };
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `list` is walked only after `getifaddrs` succeeded and freed once, and each address is
    // read as `sockaddr_in` only when its family says so.
    unsafe {
        if libc::getifaddrs(&mut list) != 0 {
            return false;
        }
        let mut found = false;
        let mut at = list;
        while let Some(entry) = at.as_ref() {
            if !entry.ifa_addr.is_null()
                && i32::from((*entry.ifa_addr).sa_family) == libc::AF_INET
                && (*entry.ifa_addr.cast::<libc::sockaddr_in>()).sin_addr.s_addr == u32::from_ne_bytes(ip.octets())
                && std::ffi::CStr::from_ptr(entry.ifa_name).to_bytes().starts_with(b"wlan")
            {
                found = true;
            }
            at = entry.ifa_next;
        }
        libc::freeifaddrs(list);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: i64 = 40_000_000;

    /// AU `n` of one film: sizes and bytes differ from AU to AU.
    fn au(n: usize) -> Vec<u8> {
        let mut au: Vec<u8> = (0..1500 + n % 7).map(|i| (i * 31) as u8).collect();
        au[..8].copy_from_slice(&(n as u64).to_le_bytes());
        au
    }

    /// A first session that pushed AUs `0..end`, stamped from 100 s, keyframes every 24.
    fn pushed(end: usize) -> Trail {
        let mut trail = Trail::new();
        for n in 0..end {
            trail.mark(&au(n), 100_000_000_000 + n as i64 * FRAME, n % 24 == 0);
        }
        trail
    }

    /// A second session from AU `start`, its clock zeroed there.
    fn continuation(join: &mut Join, aus: impl Iterator<Item = Vec<u8>>) -> Vec<Step> {
        let mut steps = Vec::new();
        for (i, au) in aus.enumerate() {
            steps.push(join.video(&au, i as i64 * FRAME));
            if steps.last() != Some(&Step::Skip) {
                break;
            }
        }
        steps
    }

    #[test]
    fn a_continuation_joins_in_the_middle_of_a_gop_at_the_last_queued_au() {
        let trail = pushed(300);
        let steps = continuation(&mut trail.join(), (240..400).map(au));
        assert_eq!(steps.len(), 60, "AU 299 is the last queued");
        assert_eq!(steps.last(), Some(&Step::Joined { shift_ns: 100_000_000_000 + 240 * FRAME }));
    }

    #[test]
    fn a_stray_timestamp_does_not_move_the_shift() {
        let trail = pushed(100);
        let mut join = trail.join();
        let mut last = Step::Skip;
        for (i, n) in (48..100).enumerate() {
            let stray = if n == 99 { 42_000_000 } else { 0 };
            last = join.video(&au(n), i as i64 * FRAME + stray);
        }
        assert_eq!(last, Step::Joined { shift_ns: 100_000_000_000 + 48 * FRAME });
    }

    #[test]
    fn a_re_encoded_or_other_stream_is_abandoned_after_a_bounded_search() {
        let steps = continuation(&mut pushed(100).join(), (0..10_000).map(|n| au(n + 5_000)));
        assert_eq!((steps.len(), steps.last()), (SEARCH, Some(&Step::Abandon)));
    }

    #[test]
    fn a_film_that_ends_inside_the_overlap_joins_on_its_last_au_or_not_at_all() {
        let trail = pushed(100);
        assert!(matches!(continuation(&mut trail.join(), (40..100).map(au)).last(), Some(Step::Joined { .. })));
        assert_eq!(continuation(&mut trail.join(), (40..99).map(au)).last(), Some(&Step::Skip));
    }

    #[test]
    fn a_still_picture_offers_no_join_and_the_margin_covers_a_keyframe_interval() {
        let mut still = Trail::new();
        for n in 0..100 {
            still.mark(&au(n % 4), n as i64 * FRAME, false);
        }
        assert_eq!(still.margin(0), None);
        let trail = pushed(100);
        assert_eq!(trail.margin(0), Some(MARGIN_NS));
        assert_eq!(trail.margin(1), Some(MARGIN_NS + 24 * FRAME));
    }
}
