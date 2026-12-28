//! A real splice (`player::splice`): two sessions of one small film through [`demux`] and the real
//! queues, with the engine's own steps between them. Session A loses its connection inside a
//! packet, or is left while healthy (the way back); session B, opened at the keyframe before, joins
//! onto what A queued. Asserted on what a consumer pops, against a demux of the whole session A.
//!
//! **The fixture** is generated: 12 s of H.264 with B-frames and keyframes at 0 and 6 s, copied into
//! each session, with AC-3 encoded per session so B's frames sit between A's. `tests/mkv_audio_lead.py`
//! moves B's audio ahead of or behind the video in file order.
//!
//! Like `ff_late_audio_tests`, it needs the host FFmpeg libraries and the `ffmpeg` / `ffprobe` tools,
//! so it is `#[ignore]`d in the plain suite and `make check-ffmpeg` runs it.

use super::image_subtitle_tests::bind_host_ffmpeg;
use super::late_audio_tests::{tool_present, Scratch};
use super::*;
use crate::player::{engine, splice};
use std::io::{Read, Write};
use std::os::raw::c_long;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

const SECONDS: u32 = 12;
/// Where the second session is opened: the last keyframe before the cut.
const REOPEN_S: f64 = 6.0;
/// How far the second session's audio frames are off the first's grid.
const AUDIO_SHIFT_S: f64 = 0.010;

fn run(tool: &str, args: &[&str]) -> Vec<u8> {
    let out = Command::new(tool).args(args).output().unwrap_or_else(|e| panic!("run {tool}: {e}"));
    assert!(out.status.success(), "{tool} {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    out.stdout
}

fn utf8(path: &Path) -> &str {
    path.to_str().expect("a UTF-8 scratch path")
}

/// The film's video; `filter` makes a different film with the same encoding.
fn film(path: &Path, filter: &str) {
    let source = format!("testsrc2=size=320x180:rate=25:duration={SECONDS}{filter}");
    run("ffmpeg", &[
        "-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i", &source, "-c:v", "libx264",
        "-preset", "ultrafast", "-bf", "3", "-x264-params", "keyint=150:min-keyint=150:scenecut=0:b-adapt=0",
        "-pix_fmt", "yuv420p", "-threads", "1", utf8(path),
    ]);
}

/// What a server answers for a session opened `from_s` into `film`: the video copied, the audio
/// encoded from there, and nothing to seek by (no cues, no length).
fn session(film: &Path, from_s: f64, audio_late_s: f64) -> Vec<u8> {
    let (from, late) = (from_s.to_string(), audio_late_s.to_string());
    let tone = format!(
        "sine=frequency=440:sample_rate=48000:duration={}",
        f64::from(SECONDS) - from_s - audio_late_s
    );
    run("ffmpeg", &[
        "-nostdin", "-v", "error", "-ss", &from, "-i", utf8(film), "-itsoffset", &late, "-f", "lavfi",
        "-i", &tone, "-map", "0:v", "-map", "1:a", "-c:v", "copy", "-c:a", "ac3", "-b:a", "192k",
        "-f", "matroska", "pipe:1",
    ])
}

/// `body` with its audio stored `lead_s` ahead of the video it plays with (negative: behind).
fn audio_moved(dir: &Path, body: &[u8], lead_s: &str) -> Vec<u8> {
    let (from, to) = (dir.join("interleaved.mkv"), dir.join("moved.mkv"));
    std::fs::write(&from, body).expect("write the session");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/mkv_audio_lead.py");
    run("python3", &["-I", utf8(&script), utf8(&from), utf8(&to), lead_s, "skew"]);
    std::fs::read(&to).expect("read the rewritten session")
}

/// An offset inside a video packet, about 70 % into `body` (8.4 s).
fn inside_a_packet(dir: &Path, body: &[u8]) -> usize {
    let file = dir.join("cut.mkv");
    std::fs::write(&file, body).expect("write the session");
    let packets = run("ffprobe", &[
        "-v", "error", "-select_streams", "v", "-show_entries", "packet=size,pos", "-of", "compact=p=0",
        utf8(&file),
    ]);
    String::from_utf8(packets)
        .expect("ffprobe writes text")
        .lines()
        .filter_map(|line| {
            let field = |key: &str| line.split('|').find_map(|f| f.strip_prefix(key)?.parse::<usize>().ok());
            Some((field("pos=")?, field("size=")?))
        })
        .find(|&(pos, size)| pos > body.len() * 7 / 10 && size > 1)
        .map(|(pos, size)| pos + size / 2)
        .expect("a video packet past the cut")
}

#[derive(Clone, Copy)]
enum Answer {
    Whole,
    /// The connection closes after this many bytes of the body.
    CutAt(usize),
    /// The server goes quiet after this many bytes and keeps the connection.
    StallAt(usize),
}

/// Serves one session on loopback, chunked like a session the server is still writing. A second
/// request is refused.
struct Session {
    port: u16,
    stop: Arc<AtomicBool>,
}

impl Session {
    fn serve(body: Vec<u8>, answer: Answer) -> Session {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("a bound address").port();
        listener.set_nonblocking(true).expect("set_nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        std::thread::spawn(move || {
            let mut body = Some(body);
            while !stopped.load(Ordering::Acquire) {
                match plx_base::testnet::accept(&listener) {
                    Ok((mut conn, _)) => {
                        if let Some(body) = body.take() {
                            let stop = stopped.clone();
                            std::thread::spawn(move || answer_one(&mut conn, &body, answer, &stop));
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(_) => break,
                }
            }
        });
        Session { port, stop }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn answer_one(conn: &mut std::net::TcpStream, body: &[u8], answer: Answer, stop: &AtomicBool) {
    let _ = conn.set_nonblocking(false);
    let mut head = Vec::new();
    let mut tmp = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match conn.read(&mut tmp) {
            Ok(0) | Err(_) => return,
            Ok(n) => head.extend_from_slice(&tmp[..n]),
        }
    }
    // One chunk holding the whole body: every cut is inside it.
    let sent = match answer {
        Answer::Whole => body.len(),
        Answer::CutAt(at) | Answer::StallAt(at) => at,
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n",
        body.len()
    );
    if conn.write_all(head.as_bytes()).and_then(|()| conn.write_all(&body[..sent])).is_err() {
        return;
    }
    match answer {
        Answer::Whole => {
            let _ = conn.write_all(b"\r\n0\r\n\r\n");
        }
        Answer::CutAt(_) => {}
        Answer::StallAt(_) => {
            let _ = conn.set_read_timeout(Some(Duration::from_millis(20)));
            while !stop.load(Ordering::Acquire) {
                match conn.read(&mut tmp) {
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                    Ok(n) if n > 0 => {}
                    _ => return,
                }
            }
        }
    }
}

/// Everything a consumer popped, in order: video as (pts, bytes), audio as pts.
#[derive(Default)]
struct Popped {
    video: Vec<(i64, Vec<u8>)>,
    audio: Vec<i64>,
}

/// The queues, the connection slot and the demux thread an engine owns, and their consumer.
struct Player {
    video: Box<AuQueue>,
    audio: Box<AuQueue>,
    hs: Box<HttpStream>,
    thread: Option<std::thread::JoinHandle<()>>,
    popped: Popped,
}

impl Player {
    /// The first session, as `start_bufferfeed` opens one a splice can continue.
    fn open(port: u16) -> Player {
        SHARED.seek_to_ns.store(-1, Ordering::Relaxed);
        SHARED.desired_audio_idx.store(-1, Ordering::Relaxed);
        SHARED.side_subs_owner.store(false, Ordering::Relaxed);
        SHARED.demux_failed.store(false, Ordering::Relaxed);
        SHARED.demux_io_failed.store(false, Ordering::Relaxed);
        SHARED.stream_read_lost.store(false, Ordering::Relaxed);
        FEED_AUDIO.store(true, Ordering::Relaxed);
        let (video_cap, audio_cap) = engine::aq_caps();
        let mut video = crate::aq::aq_new(video_cap as c_long);
        let mut audio = crate::aq::aq_new(audio_cap as c_long);
        let mut hs = plx_net::stream::http_stream_boxed();
        SHARED.hs_ptr.store(&mut *hs, Ordering::Release);
        let vp = SendPtr(&mut *video as *mut AuQueue);
        let ap = SendPtr(&mut *audio as *mut AuQueue);
        let hp = SendPtr(&mut *hs as *mut HttpStream);
        let origin = plx_plex::plex::Origin::http("127.0.0.1", i32::from(port));
        let thread = std::thread::spawn(move || {
            let off = plx_base::task::OffFrame::for_test();
            demux(&off, origin, "/session.mkv".into(), "ac3".into(), None, None, vp, ap, hp, None, splice::Mode::Keep, None)
        });
        Player { video, audio, hs, thread: Some(thread), popped: Popped::default() }
    }

    /// The next session onto the same queues.
    fn continue_with(&mut self, port: u16) {
        assert!(self.thread.is_none(), "the old reader is joined first");
        let origin = plx_plex::plex::Origin::http("127.0.0.1", i32::from(port));
        self.thread = engine::spawn_continuation(
            origin,
            "/session.mkv".into(),
            "ac3".into(),
            &mut self.video,
            &mut self.audio,
            &mut self.hs,
        );
        assert!(self.thread.is_some(), "no demux thread");
    }

    fn pop(&mut self) {
        for (queue, is_video) in [(&mut *self.video, true), (&mut *self.audio, false)] {
            loop {
                let node = crate::aq::aq_pop(queue, std::ptr::null_mut());
                if node.is_null() {
                    break;
                }
                // SAFETY: a popped node is this consumer's until freed, and `data` holds `len` bytes.
                unsafe {
                    let (_es, _key, pts, len, data) = crate::aq::au_fields(node);
                    if is_video {
                        self.popped.video.push((pts, std::slice::from_raw_parts(data, len as usize).to_vec()));
                    } else {
                        self.popped.audio.push(pts);
                    }
                    libc::free(node as *mut c_void);
                }
            }
        }
    }

    /// Consume until `done` holds or the demux thread returns.
    fn consume_until(&mut self, done: impl Fn(&Popped) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(&self.popped) && !self.thread.as_ref().is_none_or(|t| t.is_finished()) {
            assert!(Instant::now() < deadline, "the demuxer stopped delivering");
            self.pop();
            std::thread::sleep(Duration::from_millis(1));
        }
        self.pop();
    }

    /// Consume all the reader has and join it.
    fn finish(&mut self) {
        self.consume_until(|_| false);
        if let Some(thread) = self.thread.take() {
            thread.join().expect("the demux thread");
        }
        self.pop();
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            engine::detach_reader([&mut *self.video, &mut *self.audio]);
            let _ = thread.join();
        }
        SHARED.hs_ptr.store(std::ptr::null_mut(), Ordering::Release);
    }
}

/// The film, and the two sessions of it.
struct Fixture {
    first: Vec<u8>,
    second: Vec<u8>,
    cut: usize,
    /// What a demux of the whole first session delivers.
    whole: Popped,
    scratch: Scratch,
    _ffmpeg: super::image_subtitle_tests::HostFfmpeg,
}

/// `None` when the tools are missing (a skip).
fn fixture(tag: &str) -> Option<Fixture> {
    if !tool_present("ffmpeg") || !tool_present("ffprobe") {
        assert!(std::env::var_os("CI").is_none(), "{tag}: ffmpeg / ffprobe are missing under CI");
        eprintln!("SKIP {tag}: the ffmpeg / ffprobe command line tools are not installed");
        return None;
    }
    let ffmpeg = bind_host_ffmpeg();
    let scratch = Scratch::new(tag);
    let video = scratch.0.join("film.mkv");
    film(&video, "");
    let first = session(&video, 0.0, 0.0);
    let second = session(&video, REOPEN_S, AUDIO_SHIFT_S);
    let cut = inside_a_packet(&scratch.0, &first);
    let server = Session::serve(first.clone(), Answer::Whole);
    let mut player = Player::open(server.port);
    player.finish();
    assert_eq!(
        splice::link(),
        Some((([127, 0, 0, 1], server.port).into(), [127, 0, 0, 1].into())),
        "both ends of the session's own connection"
    );
    let whole = std::mem::take(&mut player.popped);
    assert_eq!(whole.video.len(), SECONDS as usize * 25, "the whole session demuxes");
    Some(Fixture { first, second, cut, whole, scratch, _ffmpeg: ffmpeg })
}

/// Every video AU of the film exactly once and in order on one timeline, and audio that runs to the
/// end with no gap or overlap of a frame (32 ms; timestamps are whole milliseconds).
fn assert_the_whole_film(film: &Popped, got: &Popped, case: &str) {
    assert_eq!(got.video.len(), film.video.len(), "{case}: video AUs");
    for (i, ((pts, au), (want_pts, want))) in got.video.iter().zip(&film.video).enumerate() {
        assert!(au == want, "{case}: video AU {i} is not the film's");
        assert!((pts - want_pts).abs() <= 2_000_000, "{case}: video AU {i} at {pts}, not {want_pts}");
    }
    for pair in got.audio.windows(2) {
        let step = pair[1] - pair[0];
        assert!(step > 0 && step <= 40_000_000, "{case}: audio steps {step} ns at {pair:?}");
    }
    assert_eq!(got.audio.first(), film.audio.first(), "{case}: audio starts");
    let end = i64::from(SECONDS) * 1_000_000_000;
    assert!(got.audio.last().is_some_and(|&pts| pts > end - 100_000_000), "{case}: audio ends early");
}

#[test]
#[ignore = "needs the host FFmpeg; run by `make check-ffmpeg`"]
fn a_lost_connection_is_joined_without_a_gap_or_a_repeat() {
    let _guard = plx_base::testlock::serial();
    let Some(f) = fixture("splice-lost") else { return };
    // The second session's audio beside its video, a second ahead of it in the file, and a second
    // behind: what precedes the joined picture may still follow the queued audio.
    for lead in [None, Some("1.0"), Some("-1.0")] {
        let case = format!("lead {lead:?}");
        let second = lead.map_or_else(|| f.second.clone(), |lead| audio_moved(&f.scratch.0, &f.second, lead));
        let (a, b) = (
            Session::serve(f.first.clone(), Answer::CutAt(f.cut)),
            Session::serve(second, Answer::Whole),
        );
        let mut player = Player::open(a.port);
        player.finish();
        assert!(SHARED.stream_read_lost.load(Ordering::Acquire), "{case}: the cut is a loss");
        assert!(player.popped.video.len() < f.whole.video.len(), "{case}: the cut lost nothing");
        player.continue_with(b.port);
        player.finish();
        assert!(splice::joined(), "{case}: no join");
        assert!(!SHARED.stream_read_lost.load(Ordering::Acquire), "{case}: lost again");
        assert_the_whole_film(&f.whole, &player.popped, &case);
    }
}

#[test]
#[ignore = "needs the host FFmpeg; run by `make check-ffmpeg`"]
fn a_healthy_connection_is_left_without_a_gap_or_a_repeat() {
    let _guard = plx_base::testlock::serial();
    let Some(f) = fixture("splice-back") else { return };
    let (a, b) = (
        Session::serve(f.first.clone(), Answer::StallAt(f.cut)),
        Session::serve(f.second.clone(), Answer::Whole),
    );
    let mut player = Player::open(a.port);
    player.consume_until(|got| got.video.len() >= 7 * 25);
    // As `park_reader` does, once a frame until the thread has returned.
    while !player.thread.as_ref().is_none_or(|t| t.is_finished()) {
        engine::detach_reader([&mut *player.video, &mut *player.audio]);
        std::thread::sleep(Duration::from_millis(1));
    }
    player.finish();
    assert!(!SHARED.stream_read_lost.load(Ordering::Acquire), "leaving is not a loss");
    player.continue_with(b.port);
    player.finish();
    assert!(splice::joined(), "no join");
    assert_the_whole_film(&f.whole, &player.popped, "the way back");
}

#[test]
#[ignore = "needs the host FFmpeg; run by `make check-ffmpeg`"]
fn a_session_with_other_pictures_pushes_nothing() {
    let _guard = plx_base::testlock::serial();
    let Some(f) = fixture("splice-other") else { return };
    let other = f.scratch.0.join("other.mkv");
    film(&other, ",hflip");
    let (a, b) = (
        Session::serve(f.first.clone(), Answer::CutAt(f.cut)),
        Session::serve(session(&other, REOPEN_S, AUDIO_SHIFT_S), Answer::Whole),
    );
    let mut player = Player::open(a.port);
    player.finish();
    let had = (player.popped.video.len(), player.popped.audio.len());
    SHARED.stream_read_lost.store(false, Ordering::Release);
    player.continue_with(b.port);
    player.finish();
    assert!(!splice::joined(), "other pictures joined");
    assert_eq!((player.popped.video.len(), player.popped.audio.len()), had, "something was pushed");
    assert!(SHARED.stream_read_lost.load(Ordering::Acquire), "the end stays lost");
}
