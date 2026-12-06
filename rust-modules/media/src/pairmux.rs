//! Two single-track fragmented MP4 files, woven into one.
//!
//! YouTube serves anything above 360p as separate files: H.264 video in one fragmented MP4 and AAC
//! audio in another (a Yattee Server relays both). The demuxer opens one file, so this lays the two
//! out as ONE fragmented MP4 without touching a sample: the video's `ftyp`, a `moov` carrying both
//! tracks, then every `moof`+`mdat` fragment of both files in the order they play. A fragment is
//! copied byte for byte; only the audio's `tfhd` track id changes (both files number their one
//! track 1), which is a four-byte overwrite that leaves every size and `trun` data offset alone.
//!
//! The layout is computed from each file's head (`ftyp`, `moov`, `sidx`), so every byte's origin is
//! known before one fragment is fetched and a ranged request can be answered from anywhere. Sans-IO:
//! bytes in, a plan out. [`crate::pairserve`] does the fetching.

/// The most of a file's head read to find its `sidx`. The two measured heads are under 1 KB.
pub const HEAD_MAX: usize = 256 * 1024;
/// Fragments one file may index; a 2-hour film at 5 s a fragment is under 1500.
pub const FRAGMENTS_MAX: usize = 8192;
/// The largest fragment taken. One fragment is held whole to be patched and sent; a 1080p H.264
/// fragment of five seconds measures about 1.1 MB.
pub const FRAGMENT_MAX: u32 = 16 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The bytes given end inside a box: the head is not complete until this many bytes.
    More(usize),
    /// A file this cannot weave, and why.
    Unsupported(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Track {
    Video,
    Audio,
}

/// One file's head, parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    ftyp: Vec<u8>,
    mvhd: Vec<u8>,
    trex: Vec<u8>,
    trak: Vec<u8>,
    track_id: u32,
    movie_timescale: u32,
    fragments: Vec<Fragment>,
    end_ns: u64,
}

impl Head {
    /// Where the first fragment begins: the byte the head ends at, so a reader that has read exactly
    /// the head is already positioned on it.
    pub fn first_fragment(&self) -> Option<u64> {
        self.fragments.first().map(|f| f.at)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fragment {
    start_ns: u64,
    at: u64,
    len: u32,
}

/// One run of the woven file and where its bytes come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Piece {
    /// Offset of the piece in the woven file.
    pub at: u64,
    pub len: u32,
    pub track: Track,
    /// Offset of the piece's bytes in its own file.
    pub src: u64,
}

/// The woven file: a synthesized head, then the pieces in playing order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    header: Vec<u8>,
    pieces: Vec<Piece>,
    len: u64,
    audio_track: u32,
}

impl Layout {
    pub fn len(&self) -> u64 {
        self.len
    }

    /// The bytes the weaving writes itself: `ftyp` and the two-track `moov`.
    pub fn header(&self) -> &[u8] {
        &self.header
    }

    pub fn pieces(&self) -> &[Piece] {
        &self.pieces
    }

    /// The track id the audio fragments are renumbered to ([`retrack`]).
    pub fn audio_track(&self) -> u32 {
        self.audio_track
    }

    /// Index of the first piece that has a byte at or after `offset`.
    pub fn first_piece_from(&self, offset: u64) -> usize {
        self.pieces.partition_point(|p| p.at + u64::from(p.len) <= offset)
    }
}

const MILLION: u128 = 1_000_000;

fn be32(b: &[u8], at: usize) -> Result<u32, Error> {
    b.get(at..at + 4).map(|x| u32::from_be_bytes([x[0], x[1], x[2], x[3]])).ok_or(Error::Unsupported("short box"))
}

fn be64(b: &[u8], at: usize) -> Result<u64, Error> {
    b.get(at..at + 8)
        .map(|x| u64::from_be_bytes([x[0], x[1], x[2], x[3], x[4], x[5], x[6], x[7]]))
        .ok_or(Error::Unsupported("short box"))
}

/// A box found in `buf[at..end]`: its kind, where its payload starts and where it ends.
struct Found {
    kind: [u8; 4],
    start: usize,
    payload: usize,
    end: usize,
}

/// The box at `at`, `Ok(None)` at a clean end. `More` when the box runs past the bytes in hand and
/// `partial` says that is the caller's to fix (a head still arriving); `Unsupported` otherwise.
fn next_box(buf: &[u8], at: usize, end: usize, partial: bool) -> Result<Option<Found>, Error> {
    if at == end {
        return Ok(None);
    }
    let short = |need: usize| if partial { Error::More(need) } else { Error::Unsupported("truncated box") };
    if at + 8 > end {
        return Err(short(at + 8));
    }
    let size = be32(buf, at)? as usize;
    let kind = [buf[at + 4], buf[at + 5], buf[at + 6], buf[at + 7]];
    let (hdr, size) = match size {
        1 => {
            if at + 16 > end {
                return Err(short(at + 16));
            }
            (16, usize::try_from(be64(buf, at + 8)?).map_err(|_| Error::Unsupported("box size"))?)
        }
        0 => (8, end - at),
        n => (8, n),
    };
    if size < hdr {
        return Err(Error::Unsupported("box size"));
    }
    let stop = at.checked_add(size).ok_or(Error::Unsupported("box size"))?;
    if stop > end {
        return Err(short(stop));
    }
    Ok(Some(Found { kind, start: at, payload: at + hdr, end: stop }))
}

fn make_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

/// Parse the head of one file from its first bytes: `ftyp`, `moov` and the `sidx` after it.
/// `Err(More(n))` asks for the first `n` bytes of the file, which only ever lands on a box boundary,
/// so a reader that supplies exactly what is asked ends the head on the first fragment's first byte.
pub fn parse_head(bytes: &[u8]) -> Result<Head, Error> {
    parse(bytes).map_err(head_limit)
}

fn parse(bytes: &[u8]) -> Result<Head, Error> {
    let mut ftyp = None;
    let mut moov = None;
    let mut at = 0;
    let (sidx_at, sidx_end) = loop {
        let Some(b) = next_box(bytes, at, bytes.len(), true)? else {
            return Err(Error::More(at + 8));
        };
        match &b.kind {
            b"ftyp" => ftyp = Some(bytes[b.start..b.end].to_vec()),
            b"moov" => moov = Some((b.payload, b.end)),
            b"sidx" => break (b.payload, b.end),
            b"moof" | b"mdat" => return Err(Error::Unsupported("no sidx before the first fragment")),
            _ => {}
        }
        at = b.end;
    };
    let ftyp = ftyp.ok_or(Error::Unsupported("no ftyp"))?;
    let (moov_start, moov_end) = moov.ok_or(Error::Unsupported("no moov"))?;
    let mut mvhd = None;
    let mut trex = None;
    let mut trak = None;
    let mut at = moov_start;
    while let Some(b) = next_box(bytes, at, moov_end, false)? {
        match &b.kind {
            b"mvhd" => mvhd = Some(bytes[b.start..b.end].to_vec()),
            b"trak" if trak.is_none() => trak = Some(bytes[b.start..b.end].to_vec()),
            b"trak" => return Err(Error::Unsupported("more than one track")),
            b"mvex" => {
                let mut inner = b.payload;
                while let Some(t) = next_box(bytes, inner, b.end, false)? {
                    if &t.kind == b"trex" {
                        if trex.is_some() {
                            return Err(Error::Unsupported("more than one track"));
                        }
                        trex = Some(bytes[t.start..t.end].to_vec());
                    }
                    inner = t.end;
                }
            }
            _ => {}
        }
        at = b.end;
    }
    let (mvhd, trex, trak) = match (mvhd, trex, trak) {
        (Some(m), Some(x), Some(t)) => (m, x, t),
        _ => return Err(Error::Unsupported("not a fragmented single-track file")),
    };
    let track_id = be32(&trex, 12)?;
    let movie_timescale = mvhd_timescale(&mvhd)?;
    let (fragments, end_ns) = parse_sidx(bytes, sidx_at, sidx_end)?;
    Ok(Head { ftyp, mvhd, trex, trak, track_id, movie_timescale, fragments, end_ns })
}

fn head_limit(e: Error) -> Error {
    match e {
        Error::More(n) if n > HEAD_MAX => Error::Unsupported("head too long"),
        e => e,
    }
}

fn parse_sidx(bytes: &[u8], payload: usize, end: usize) -> Result<(Vec<Fragment>, u64), Error> {
    let version = *bytes.get(payload).ok_or(Error::Unsupported("short sidx"))?;
    let timescale = be32(bytes, payload + 8)?;
    if timescale == 0 {
        return Err(Error::Unsupported("sidx timescale"));
    }
    let (earliest, first_offset, mut at) = match version {
        0 => (u64::from(be32(bytes, payload + 12)?), u64::from(be32(bytes, payload + 16)?), payload + 20),
        _ => (be64(bytes, payload + 12)?, be64(bytes, payload + 20)?, payload + 28),
    };
    let count = usize::from(u16::from_be_bytes([
        *bytes.get(at + 2).ok_or(Error::Unsupported("short sidx"))?,
        *bytes.get(at + 3).ok_or(Error::Unsupported("short sidx"))?,
    ]));
    at += 4;
    if count == 0 || count > FRAGMENTS_MAX || at + count * 12 > end {
        return Err(Error::Unsupported("sidx references"));
    }
    let mut offset = (end as u64).checked_add(first_offset).ok_or(Error::Unsupported("sidx offset"))?;
    let mut time = earliest;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let word = be32(bytes, at)?;
        let duration = u64::from(be32(bytes, at + 4)?);
        if word >> 31 != 0 {
            return Err(Error::Unsupported("nested sidx"));
        }
        let len = word & 0x7fff_ffff;
        if len < 16 || len > FRAGMENT_MAX {
            return Err(Error::Unsupported("fragment size"));
        }
        out.push(Fragment { start_ns: ns(time, timescale), at: offset, len });
        offset += u64::from(len);
        time += duration;
        at += 12;
    }
    Ok((out, ns(time, timescale)))
}

fn ns(ticks: u64, timescale: u32) -> u64 {
    (u128::from(ticks) * 1_000 * MILLION / u128::from(timescale)).min(u128::from(u64::MAX)) as u64
}

/// `mvhd`: where the timescale, the duration and the next-track id sit, by version.
struct Mvhd {
    timescale: usize,
    duration: (usize, usize),
    next_track: usize,
}

fn mvhd_layout(mvhd: &[u8]) -> Result<Mvhd, Error> {
    match mvhd.get(8) {
        Some(0) => Ok(Mvhd { timescale: 20, duration: (24, 4), next_track: 8 + 96 }),
        Some(1) => Ok(Mvhd { timescale: 28, duration: (32, 8), next_track: 8 + 108 }),
        _ => Err(Error::Unsupported("mvhd version")),
    }
}

fn mvhd_timescale(mvhd: &[u8]) -> Result<u32, Error> {
    let layout = mvhd_layout(mvhd)?;
    let scale = be32(mvhd, layout.timescale)?;
    if scale == 0 || mvhd.len() < layout.next_track + 4 {
        return Err(Error::Unsupported("mvhd"));
    }
    Ok(scale)
}

/// The `tkhd` of a `trak` box: the position of its track id.
fn tkhd_id_at(trak: &[u8]) -> Result<usize, Error> {
    let mut at = 8;
    while let Some(b) = next_box(trak, at, trak.len(), false)? {
        if &b.kind == b"tkhd" {
            return match trak.get(b.payload) {
                Some(0) => Ok(b.payload + 12),
                Some(1) => Ok(b.payload + 20),
                _ => Err(Error::Unsupported("tkhd version")),
            };
        }
        at = b.end;
    }
    Err(Error::Unsupported("no tkhd"))
}

/// Weave `video` and `audio` into one file. The audio track takes the id after the video's.
pub fn weave(video: &Head, audio: &Head) -> Result<Layout, Error> {
    let audio_track = video.track_id.checked_add(1).ok_or(Error::Unsupported("track id"))?;
    let duration_ns = video.end_ns.max(audio.end_ns);
    let movie_ticks = (u128::from(duration_ns) * u128::from(video.movie_timescale) / (1_000 * MILLION)) as u64;

    let mut mvhd = video.mvhd.clone();
    let m = mvhd_layout(&mvhd)?;
    mvhd[m.next_track..m.next_track + 4].copy_from_slice(&(audio_track + 1).to_be_bytes());
    let (at, width) = m.duration;
    if width == 4 {
        mvhd[at..at + 4].copy_from_slice(&(movie_ticks.min(u64::from(u32::MAX)) as u32).to_be_bytes());
    } else {
        mvhd[at..at + 8].copy_from_slice(&movie_ticks.to_be_bytes());
    }
    // The movie's length, so a player that reads it before the first fragment knows it.
    let mut mehd = vec![1, 0, 0, 0];
    mehd.extend_from_slice(&movie_ticks.to_be_bytes());
    let mut audio_trex = audio.trex.clone();
    audio_trex[12..16].copy_from_slice(&audio_track.to_be_bytes());
    let mut mvex = make_box(b"mehd", &mehd);
    mvex.extend_from_slice(&video.trex);
    mvex.extend_from_slice(&audio_trex);
    let mut audio_trak = audio.trak.clone();
    let id_at = tkhd_id_at(&audio_trak)?;
    audio_trak[id_at..id_at + 4].copy_from_slice(&audio_track.to_be_bytes());

    let mut moov = mvhd;
    moov.extend_from_slice(&make_box(b"mvex", &mvex));
    moov.extend_from_slice(&video.trak);
    moov.extend_from_slice(&audio_trak);
    let mut header = video.ftyp.clone();
    header.extend_from_slice(&make_box(b"moov", &moov));

    // Playing order; at a tie the audio goes first, so a fragment never waits on the other file's.
    let mut order: Vec<(u64, Track, Fragment)> = audio
        .fragments
        .iter()
        .map(|f| (f.start_ns, Track::Audio, *f))
        .chain(video.fragments.iter().map(|f| (f.start_ns, Track::Video, *f)))
        .collect();
    order.sort_by_key(|(start, track, _)| (*start, *track == Track::Video));
    let mut at = header.len() as u64;
    let pieces = order
        .into_iter()
        .map(|(_, track, f)| {
            let piece = Piece { at, len: f.len, track, src: f.at };
            at += u64::from(f.len);
            piece
        })
        .collect();
    Ok(Layout { header, pieces, len: at, audio_track })
}

/// Renumber the one track of a fragment (`moof` ▸ `traf` ▸ `tfhd`) in place. Refused when the
/// fragment addresses its samples from a base the move would break.
pub fn retrack(fragment: &mut [u8], track: u32) -> Result<(), Error> {
    let moof = find(fragment, 0, fragment.len(), b"moof")?;
    let traf = find(fragment, moof.payload, moof.end, b"traf")?;
    let tfhd = find(fragment, traf.payload, traf.end, b"tfhd")?;
    let flags = be32(fragment, tfhd.payload)? & 0x00ff_ffff;
    // 0x1: an absolute base data offset into the original file.
    if flags & 1 != 0 {
        return Err(Error::Unsupported("absolute base data offset"));
    }
    let id = tfhd.payload + 4;
    if id + 4 > tfhd.end {
        return Err(Error::Unsupported("short tfhd"));
    }
    fragment[id..id + 4].copy_from_slice(&track.to_be_bytes());
    Ok(())
}

fn find(buf: &[u8], from: usize, end: usize, kind: &[u8; 4]) -> Result<Found, Error> {
    let mut at = from;
    while let Some(b) = next_box(buf, at, end, false)? {
        if &b.kind == kind {
            return Ok(b);
        }
        at = b.end;
    }
    Err(Error::Unsupported("fragment without a moof/traf/tfhd"))
}

#[cfg(test)]
#[path = "pairmux_tests.rs"]
pub(crate) mod tests;
