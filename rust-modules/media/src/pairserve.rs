//! A loopback address that serves two YouTube files as the one file the demuxer opens.
//!
//! The demuxer reads one address. A trailer above 360p is two (video and audio, both relayed by the
//! viewer's Yattee Server), so [`PairServer::register`] gives the pair an address on this machine's
//! loopback and answers requests for it with [`crate::pairmux`]'s weaving: the demuxer, its
//! transports, its seeking and its teardown see an ordinary progressive MP4 and need no second input.
//!
//! The listener binds 127.0.0.1 only, and an address is a random 64-bit id the app registered a pair
//! under, so nothing else on the machine can ask it to fetch an address. It keeps no files: every
//! request fetches the two heads, plans the weave and relays fragments as they arrive, one whole
//! fragment in memory at a time. Nothing is written to disk.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use crate::pairmux::{self, Head, Layout, Piece, Track};

/// Pairs held at once. A trailer clip is cached for hours by the app, so more than one screen's worth
/// stays addressable; the oldest goes first.
pub const ENTRIES_MAX: usize = 64;
/// Requests served at once: the player's own, a seek's reopen while the old one winds down, and a spare.
const CONNECTIONS_MAX: usize = 4;
const REQUEST_MAX: usize = 8 * 1024;
/// A client that sends no request this long is dropped.
const CLIENT_IDLE: Duration = Duration::from_secs(15);
/// A client that takes no bytes this long is dropped. The player parks when its queues are full, which
/// can be long; a closed connection is how it hears of a teardown, so this only bounds a vanished one.
const CLIENT_STALL: Duration = Duration::from_secs(120);
/// An upstream read that sees no byte this long fails.
const UPSTREAM_STALL: Duration = Duration::from_secs(20);

/// Where the two files' bytes come from.
pub trait Upstream {
    /// Fill `dst` with the bytes of `url` from offset `at`, or fail. Reads that continue where the
    /// last one ended must not cost a new connection.
    fn read_exact(&mut self, url: &str, at: u64, dst: &mut [u8]) -> io::Result<()>;
}

fn other(why: impl Into<String>) -> io::Error {
    io::Error::other(why.into())
}

/// The files over libcurl, one ranged transfer each, kept open between reads.
#[derive(Default)]
pub struct CurlUpstream {
    held: Vec<Held>,
}

struct Held {
    url: String,
    src: Box<crate::curlio::CurlSource>,
    at: u64,
}

impl Upstream for CurlUpstream {
    fn read_exact(&mut self, url: &str, at: u64, dst: &mut [u8]) -> io::Result<()> {
        let to = i64::try_from(at).map_err(|_| other("offset"))?;
        let i = match self.held.iter().position(|h| h.url == url) {
            Some(i) => i,
            None => {
                let (src, _abort) = crate::curlio::CurlSource::open_private(url, to)
                    .map_err(|e| other(format!("open: {e:?}")))?;
                self.held.push(Held { url: url.to_owned(), src, at });
                self.held.len() - 1
            }
        };
        let held = &mut self.held[i];
        if held.at != at {
            if !held.src.seek(to) {
                return Err(other("seek refused"));
            }
            held.at = at;
        }
        let mut filled = 0;
        while filled < dst.len() {
            let r = held.src.read_until(
                &mut dst[filled..],
                Some(Instant::now() + UPSTREAM_STALL),
                &mut plx_base::checkpoint::NoCheckpoint,
            );
            match r {
                n if n > 0 => {
                    filled += n as usize;
                    held.at += n as u64;
                }
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => return Err(other(format!("read rc={n}"))),
            }
        }
        Ok(())
    }
}

/// Read one file's head: ask for what the parse says is missing, in order, so the reader ends on the
/// first fragment's first byte.
fn read_head(up: &mut dyn Upstream, url: &str) -> io::Result<Head> {
    let mut buf: Vec<u8> = Vec::new();
    let mut want = 8;
    loop {
        let have = buf.len();
        buf.resize(want, 0);
        up.read_exact(url, have as u64, &mut buf[have..])?;
        match pairmux::parse_head(&buf) {
            Ok(head) => return Ok(head),
            Err(pairmux::Error::More(n)) if n > buf.len() => want = n,
            Err(e) => return Err(other(format!("{e:?}"))),
        }
    }
}

/// A request for a range of the woven file.
#[derive(Debug, PartialEq, Eq)]
struct Request {
    head_only: bool,
    id: u64,
    range: Option<Wanted>,
}

#[derive(Debug, PartialEq, Eq)]
enum Wanted {
    From(u64),
    Span(u64, u64),
    Last(u64),
}

/// The request line and the one header that matters. `Err` is the status to answer with.
fn parse_request(head: &str) -> Result<Request, u16> {
    let mut lines = head.split("\r\n");
    let mut line = lines.next().unwrap_or("").split(' ');
    let head_only = match line.next() {
        Some("GET") => false,
        Some("HEAD") => true,
        _ => return Err(405),
    };
    let path = line.next().ok_or(400u16)?;
    let id = path
        .strip_prefix('/')
        .and_then(|p| p.strip_suffix(".mp4"))
        .filter(|h| h.len() == 16)
        .and_then(|h| u64::from_str_radix(h, 16).ok())
        .ok_or(404u16)?;
    let mut range = None;
    for header in lines {
        let Some((name, value)) = header.split_once(':') else { continue };
        if name.eq_ignore_ascii_case("range") {
            range = parse_range(value.trim());
        }
    }
    Ok(Request { head_only, id, range })
}

/// One `bytes=` range; several, or anything else, is served as no range at all.
fn parse_range(value: &str) -> Option<Wanted> {
    let spec = value.strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (from, to) = spec.split_once('-')?;
    match (from.trim(), to.trim()) {
        ("", n) => n.parse().ok().map(Wanted::Last),
        (a, "") => a.parse().ok().map(Wanted::From),
        (a, b) => Some(Wanted::Span(a.parse().ok()?, b.parse().ok()?)),
    }
}

/// The inclusive byte span a request gets of `total` bytes, `None` when it is unsatisfiable.
fn resolve(wanted: &Wanted, total: u64) -> Option<(u64, u64)> {
    let last = total.checked_sub(1)?;
    let (a, b) = match *wanted {
        Wanted::From(a) => (a, last),
        Wanted::Span(a, b) => (a, b.min(last)),
        Wanted::Last(n) if n > 0 => (total.saturating_sub(n), last),
        Wanted::Last(_) => return None,
    };
    (a <= b).then_some((a, b))
}

fn status_head(status: u16, length: u64, content_range: Option<String>) -> String {
    let reason = match status {
        200 => "OK",
        206 => "Partial Content",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        416 => "Range Not Satisfiable",
        503 => "Service Unavailable",
        _ => "Bad Gateway",
    };
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: video/mp4\r\nAccept-Ranges: bytes\r\nContent-Length: {length}\r\nConnection: close\r\n"
    );
    if let Some(range) = content_range {
        head.push_str(&format!("Content-Range: {range}\r\n"));
    }
    head.push_str("\r\n");
    head
}

/// Answer `request` for the pair `urls` (video, audio) onto `out`.
fn respond(request: &Request, urls: (&str, &str), up: &mut dyn Upstream, out: &mut dyn Write) -> io::Result<()> {
    let plan = read_head(up, urls.0).and_then(|v| Ok((v, read_head(up, urls.1)?))).and_then(|(v, a)| {
        pairmux::weave(&v, &a).map_err(|e| other(format!("{e:?}")))
    });
    let layout = match plan {
        Ok(layout) => layout,
        Err(e) => {
            crate::player::log(&format!("pairserve: the pair cannot be woven: {e}"));
            return out.write_all(status_head(502, 0, None).as_bytes());
        }
    };
    let total = layout.len();
    let (a, b, status) = match &request.range {
        None => (0, total.saturating_sub(1), 200),
        Some(wanted) => match resolve(wanted, total) {
            Some((a, b)) => (a, b, 206),
            None => return out.write_all(status_head(416, 0, Some(format!("bytes */{total}"))).as_bytes()),
        },
    };
    let range = (status == 206).then(|| format!("bytes {a}-{b}/{total}"));
    out.write_all(status_head(status, b - a + 1, range).as_bytes())?;
    if request.head_only {
        return Ok(());
    }
    stream(&layout, urls, up, (a, b), out)
}

/// Write the woven file's bytes `a..=b`: the synthesized head, then each fragment fetched whole,
/// renumbered when it is audio, and cut to the span.
fn stream(layout: &Layout, urls: (&str, &str), up: &mut dyn Upstream, (a, b): (u64, u64), out: &mut dyn Write) -> io::Result<()> {
    let end = b + 1;
    let header = layout.header();
    if a < header.len() as u64 {
        out.write_all(&header[a as usize..(header.len() as u64).min(end) as usize])?;
    }
    let mut buf: Vec<u8> = Vec::new();
    for piece in &layout.pieces()[layout.first_piece_from(a)..] {
        if piece.at >= end {
            break;
        }
        fetch(piece, layout, urls, up, &mut buf)?;
        let from = a.max(piece.at) - piece.at;
        let to = end.min(piece.at + u64::from(piece.len)) - piece.at;
        out.write_all(&buf[from as usize..to as usize])?;
    }
    Ok(())
}

fn fetch(piece: &Piece, layout: &Layout, urls: (&str, &str), up: &mut dyn Upstream, buf: &mut Vec<u8>) -> io::Result<()> {
    buf.resize(piece.len as usize, 0);
    let url = if piece.track == Track::Video { urls.0 } else { urls.1 };
    up.read_exact(url, piece.src, buf)?;
    if piece.track == Track::Audio {
        pairmux::retrack(buf, layout.audio_track()).map_err(|e| other(format!("{e:?}")))?;
    }
    Ok(())
}

/// Pairs by id.
#[derive(Default)]
struct Table {
    entries: Vec<(u64, String, String)>,
    issued: u64,
}

type Maker = Arc<dyn Fn() -> Box<dyn Upstream> + Send + Sync>;

pub struct PairServer {
    addr: SocketAddr,
    table: Arc<Mutex<Table>>,
    stop: Arc<AtomicBool>,
}

impl PairServer {
    /// Listen on a loopback port the system picks, relaying over libcurl.
    pub fn start() -> Option<PairServer> {
        Self::start_with(Arc::new(|| Box::new(CurlUpstream::default()) as Box<dyn Upstream>))
    }

    pub fn start_with(make: Maker) -> Option<PairServer> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
        let addr = listener.local_addr().ok()?;
        let table = Arc::new(Mutex::new(Table::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let shared = (Arc::clone(&table), Arc::clone(&stop));
        plx_base::task::spawn("pairserve", move || accept_loop(listener, shared, make))?;
        Some(PairServer { addr, table, stop })
    }

    /// The loopback address that serves `video` and `audio` as one MP4.
    pub fn register(&self, video: &str, audio: &str) -> String {
        let mut table = self.table.lock().unwrap_or_else(|e| e.into_inner());
        let id = match table.entries.iter().find(|(_, v, a)| v == video && a == audio) {
            Some((id, _, _)) => *id,
            None => {
                use std::hash::BuildHasher;
                table.issued += 1;
                let id = std::collections::hash_map::RandomState::new().hash_one(table.issued);
                if table.entries.len() >= ENTRIES_MAX {
                    table.entries.remove(0);
                }
                table.entries.push((id, video.to_owned(), audio.to_owned()));
                id
            }
        };
        format!("http://127.0.0.1:{}/{id:016x}.mp4", self.addr.port())
    }
}

impl Drop for PairServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // The accept loop is parked in `accept`; a connection wakes it to see the flag.
        let _ = TcpStream::connect(self.addr);
    }
}

fn accept_loop(listener: TcpListener, (table, stop): (Arc<Mutex<Table>>, Arc<AtomicBool>), make: Maker) {
    let live = Arc::new(AtomicUsize::new(0));
    for conn in listener.incoming() {
        if stop.load(Ordering::Acquire) {
            return;
        }
        let Ok(mut conn) = conn else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        if live.fetch_add(1, Ordering::AcqRel) >= CONNECTIONS_MAX {
            live.fetch_sub(1, Ordering::AcqRel);
            let _ = conn.write_all(status_head(503, 0, None).as_bytes());
            continue;
        }
        let (table, make, count) = (Arc::clone(&table), Arc::clone(&make), Arc::clone(&live));
        let started = plx_base::task::spawn_small("pairserve-conn", move || {
            let _ = serve(conn, &table, &*make);
            count.fetch_sub(1, Ordering::AcqRel);
        });
        if !started {
            live.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

fn serve(mut conn: TcpStream, table: &Mutex<Table>, make: &(dyn Fn() -> Box<dyn Upstream> + Send + Sync)) -> io::Result<()> {
    conn.set_read_timeout(Some(CLIENT_IDLE))?;
    conn.set_write_timeout(Some(CLIENT_STALL))?;
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 512];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        if buf.len() > REQUEST_MAX {
            return conn.write_all(status_head(400, 0, None).as_bytes());
        }
        match conn.read(&mut chunk)? {
            0 => return Ok(()),
            n => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let request = match std::str::from_utf8(&buf).map_err(|_| 400).and_then(parse_request) {
        Ok(r) => r,
        Err(status) => return conn.write_all(status_head(status, 0, None).as_bytes()),
    };
    let pair = table
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .iter()
        .find(|(id, _, _)| *id == request.id)
        .map(|(_, v, a)| (v.clone(), a.clone()));
    let Some((video, audio)) = pair else {
        return conn.write_all(status_head(404, 0, None).as_bytes());
    };
    let mut up = make();
    respond(&request, (&video, &audio), &mut *up, &mut conn)
}

static SHARED: LazyLock<Option<PairServer>> = LazyLock::new(PairServer::start);

/// The process's one server, started on first use. `None` when the system gave no socket or thread.
pub fn shared() -> Option<&'static PairServer> {
    SHARED.as_ref()
}

/// Is `url` an address [`PairServer::register`] hands out?
pub fn is_pair_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://127.0.0.1:") else { return false };
    let Some((port, path)) = rest.split_once('/') else { return false };
    let id = path.strip_suffix(".mp4");
    !port.is_empty()
        && port.bytes().all(|c| c.is_ascii_digit())
        && id.is_some_and(|h| h.len() == 16 && h.bytes().all(|c| c.is_ascii_hexdigit()))
}

#[cfg(test)]
#[path = "pairserve_tests.rs"]
mod tests;
