//! Multi Link losing every link mid-film, read through `read_cb` and `seek_cb`: the bytes in hand
//! are read out and the default reader is really opened again where they end.
//!
//! The ranges and the default reader are the real ones over loopback (each link's source address
//! is another loopback address); only the helper's answer is stood in for.

use super::test_support::curl_gate;
use super::*;
use crate::multilink::status::{Candidate, Kind, Status, Unusable};
use std::io::{Read, Write};
use std::net::Ipv4Addr;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SIZE: usize = 12 << 20;
/// Room for ranges: far less than the file, so most of it is still to come at the hand-back.
const ROOM: u64 = 5 << 19;
const CHUNK: usize = 32 << 10;

#[derive(Default)]
struct Served {
    /// The next this many requests of the default reader are closed without an answer.
    refuse: AtomicUsize,
    /// Where each request of the default reader started.
    default_from: Mutex<Vec<u64>>,
}

/// A keep-alive range server for one file of `SIZE` bytes.
fn serve(file: Arc<Vec<u8>>) -> (u16, Arc<Served>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    let served = Arc::new(Served::default());
    let theirs = served.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let (file, served) = (file.clone(), theirs.clone());
            std::thread::spawn(move || answer(stream, &file, &served));
        }
    });
    (port, served)
}

fn answer(mut stream: std::net::TcpStream, file: &[u8], served: &Served) {
    let default = stream.peer_addr().is_ok_and(|peer| peer.ip() == Ipv4Addr::LOCALHOST);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut got = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") else {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(n) => got.extend_from_slice(&chunk[..n]),
            }
            continue;
        };
        let head = String::from_utf8_lossy(&got[..end]).to_ascii_lowercase();
        got.drain(..end + 4);
        let range = head.lines().find_map(|line| line.strip_prefix("range: bytes=")).and_then(|r| r.trim().split_once('-'));
        let first = range.and_then(|(a, _)| a.parse::<usize>().ok()).unwrap_or(0);
        let last = range.and_then(|(_, b)| b.parse::<usize>().ok()).unwrap_or(file.len() - 1);
        if default {
            if served.refuse.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
                return;
            }
            served.default_from.lock().unwrap().push(first as u64);
        }
        let reply = format!(
            "HTTP/1.1 206 Partial Content\r\nETag: \"v\"\r\nContent-Range: bytes {first}-{last}/{}\r\nContent-Length: {}\r\n\r\n",
            file.len(),
            last - first + 1
        );
        if stream.write_all(reply.as_bytes()).is_err() || stream.write_all(&file[first..=last]).is_err() {
            return;
        }
    }
}

fn links() -> Status {
    let link = |interface: &str, kind, last, control| Candidate {
        interface: interface.to_owned(),
        kind,
        address: Ipv4Addr::new(127, 0, 0, last),
        prefix: 8,
        carrier_changes: 1,
        control,
    };
    Status {
        boot: 1,
        sampled_ms: crate::multilink::watch::uptime_ms().expect("a clock"),
        valid_for_ms: 2_000,
        link_socket: None,
        candidates: vec![link("eth0", Kind::Ethernet, 2, true), link("wlan0", Kind::Wifi, 3, false)],
    }
}

struct Film {
    state: Box<AvioState>,
    file: Arc<Vec<u8>>,
    served: Arc<Served>,
    _aq: Box<AuQueue>,
    _serial: plx_base::testlock::Serial,
}

impl Film {
    /// A direct play whose ranges have the stream, with bytes in hand ahead of the demuxer.
    fn carried() -> Option<Film> {
        let serial = curl_gate()?;
        SHARED.demux_io_failed.store(false, Ordering::Release);
        crate::player::reserve::grant_ranges(ROOM);
        let file: Arc<Vec<u8>> = Arc::new((0..SIZE).map(|i| (i * 7 + i / 251) as u8).collect());
        let (port, served) = serve(file.clone());
        let path = "/library/parts/1/file.mkv";
        let url = format!("http://127.0.0.1:{port}{path}");
        let src = Src::Curl(crate::curlio::CurlSource::open(&url, 0).expect("the default reader opens"));
        let origin = plx_plex::plex::Origin::http("127.0.0.1", port as c_int);
        let multi = multi_reader(&src, &origin, path, &url, SIZE as i64).expect("eligible for Multi Link");
        let mut aq = crate::aq::aq_new(1 << 20);
        let state = Box::new(AvioState {
            src,
            aq: &mut *aq,
            off: 0,
            size: SIZE as i64,
            io_failed: false,
            body_active_us: 0,
            body_bytes: 0,
            first_byte_at: None,
            reserve_deadline: ReserveDeadlineState::new(None, false),
            transport_watchdog: None,
            acquisition: None,
            bounce: Vec::new(),
            bounce_pos: 0,
            parked_at_end: false,
            heal: HealBudget::ticking(Duration::from_millis(5)),
            lan_silence: None,
            multi: Some(multi),
        });
        let mut film = Film { state, file, served, _aq: aq, _serial: serial };
        film.offer(Ok(links()));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !film.multi().carries() {
            assert!(Instant::now() < deadline, "the links never took the stream");
            film.read_checked();
            std::thread::sleep(Duration::from_millis(1));
        }
        film.read_checked();
        // Let what was asked for arrive: it is what is in hand at the withdrawal.
        for _ in 0..50 {
            film.state.multi.as_mut().expect("multi").idle();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(film.multi().held() > 4 * CHUNK as u64, "nothing in hand");
        Some(film)
    }

    fn multi(&self) -> &MultiReader {
        self.state.multi.as_ref().expect("multi")
    }

    fn offer(&self, answer: Result<Status, Unusable>) {
        self.multi().watch().publish(answer);
    }

    fn op(&mut self) -> *mut c_void {
        &mut *self.state as *mut AvioState as *mut c_void
    }

    /// One `read_cb`, held to the file at the position it read from. `false` at the end.
    fn read_checked(&mut self) -> bool {
        let at = self.state.off as usize;
        let mut buf = [0u8; CHUNK];
        let n = read_cb(self.op(), buf.as_mut_ptr(), CHUNK as c_int);
        if n == AVERROR_EOF {
            assert_eq!(at, SIZE, "the end of the file came early");
            return false;
        }
        assert!(n > 0, "read_cb failed with {n} at byte {at}");
        assert!(buf[..n as usize] == self.file[at..at + n as usize], "other bytes at {at}");
        assert_eq!(self.state.off as usize, at + n as usize);
        true
    }

    /// Every link withdrawn with bytes in hand; one read later ranges are retired and draining.
    fn withdraw(&mut self) {
        self.offer(Err(Unusable::Inactive));
        std::thread::sleep(Duration::from_millis(3));
        self.read_checked();
        assert!(self.multi().carries(), "bytes are still in hand");
    }

    fn finish(&mut self) {
        while self.read_checked() {}
        assert!(!self.state.io_failed);
        assert!(!SHARED.demux_io_failed.load(Ordering::Acquire), "the playback heard of no failure");
    }

    fn default_from(&self) -> Vec<u64> {
        self.served.default_from.lock().unwrap().clone()
    }
}

#[test]
fn every_link_withdrawn_with_bytes_in_hand_hands_back_to_a_default_reader_that_is_reopened() {
    // The default connection alive, then dead for the first reopens.
    for refused in [0, 3] {
        let Some(mut film) = Film::carried() else { return };
        film.withdraw();
        film.served.refuse.store(refused, Ordering::SeqCst);
        film.finish();
        let from = film.default_from();
        assert_eq!(from.len(), 2, "the open and one reopen: {from:?}");
        assert!(from[1] > 0 && from[1] < SIZE as u64, "reopened where the bytes in hand end: {from:?}");
    }
}

#[test]
fn a_seek_while_ranges_drain_is_read_from_hand_or_reopens_the_default_reader() {
    let Some(mut film) = Film::carried() else { return };
    film.withdraw();
    // Inside what is in hand: read past it, nothing opened.
    let near = film.state.off + 1_000;
    assert_eq!(seek_cb(film.op(), near, SEEK_SET), near);
    film.read_checked();
    assert_eq!(film.default_from().len(), 1);
    // Past it: the default reader is opened at the target.
    let far = SIZE as i64 - (1 << 20);
    assert_eq!(seek_cb(film.op(), far, SEEK_SET), far);
    assert_eq!(film.default_from().last(), Some(&(far as u64)));
    film.finish();
}
