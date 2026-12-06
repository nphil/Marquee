use super::*;

fn mk(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let payload: Vec<u8> = parts.concat();
    make_box(kind, &payload)
}

/// What a fixture file looks like, down to the shapes the weave must refuse.
pub(crate) struct Spec {
    pub track: u32,
    pub timescale: u32,
    /// (duration in timescale ticks, mdat bytes) per fragment.
    pub fragments: Vec<(u32, usize)>,
    pub marker: u8,
    pub nested_sidx: bool,
    pub absolute_base: bool,
    pub no_sidx: bool,
    pub second_track: bool,
}

impl Spec {
    pub(crate) fn new(track: u32, timescale: u32, marker: u8, fragments: &[(u32, usize)]) -> Spec {
        Spec {
            track,
            timescale,
            fragments: fragments.to_vec(),
            marker,
            nested_sidx: false,
            absolute_base: false,
            no_sidx: false,
            second_track: false,
        }
    }
}

fn fragment(spec: &Spec, payload: usize) -> Vec<u8> {
    let flags: u32 = 0x0002_0000 | if spec.absolute_base { 1 } else { 0 };
    let mut tfhd = flags.to_be_bytes().to_vec();
    tfhd.extend_from_slice(&spec.track.to_be_bytes());
    if spec.absolute_base {
        tfhd.extend_from_slice(&[0; 8]);
    }
    let traf = mk(b"traf", &[&mk(b"tfhd", &[&tfhd]), &mk(b"tfdt", &[&[0; 12]])]);
    let moof = mk(b"moof", &[&mk(b"mfhd", &[&[0; 8]]), &traf]);
    let mdat = mk(b"mdat", &[&vec![spec.marker; payload]]);
    [moof, mdat].concat()
}

/// A single-track fragmented MP4 shaped like the ones the relay serves: `ftyp`, `moov`, `sidx`, then
/// a `moof`+`mdat` per fragment.
pub(crate) fn fragmented(spec: &Spec) -> Vec<u8> {
    let ftyp = mk(b"ftyp", &[b"isom", &[0; 4], b"isom"]);
    let mut mvhd = vec![0u8; 100];
    mvhd[12..16].copy_from_slice(&spec.timescale.to_be_bytes());
    mvhd[96..100].copy_from_slice(&(spec.track + 1).to_be_bytes());
    let mut tkhd = vec![0u8; 80];
    tkhd[3] = 3;
    tkhd[12..16].copy_from_slice(&spec.track.to_be_bytes());
    let mut trex = vec![0u8; 24];
    trex[4..8].copy_from_slice(&spec.track.to_be_bytes());
    trex[11] = 1;
    let trak = mk(b"trak", &[&mk(b"tkhd", &[&tkhd]), &mk(b"mdia", &[&[7; 16]])]);
    let mut moov_parts = vec![mk(b"mvhd", &[&mvhd]), mk(b"mvex", &[&mk(b"trex", &[&trex])]), trak.clone()];
    if spec.second_track {
        moov_parts.push(trak);
    }
    moov_parts.push(mk(b"udta", &[&[9; 8]]));
    let moov = mk(b"moov", &moov_parts.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let fragments: Vec<Vec<u8>> = spec.fragments.iter().map(|(_, n)| fragment(spec, *n)).collect();
    let mut sidx = vec![0u8; 4];
    sidx.extend_from_slice(&spec.track.to_be_bytes());
    sidx.extend_from_slice(&spec.timescale.to_be_bytes());
    sidx.extend_from_slice(&[0; 8]);
    sidx.extend_from_slice(&[0, 0]);
    sidx.extend_from_slice(&(fragments.len() as u16).to_be_bytes());
    for ((ticks, _), f) in spec.fragments.iter().zip(&fragments) {
        let mut size = f.len() as u32;
        if spec.nested_sidx {
            size |= 1 << 31;
        }
        sidx.extend_from_slice(&size.to_be_bytes());
        sidx.extend_from_slice(&ticks.to_be_bytes());
        sidx.extend_from_slice(&[0x90, 0, 0, 0]);
    }
    let mut out = [ftyp, moov].concat();
    if !spec.no_sidx {
        out.extend_from_slice(&mk(b"sidx", &[&sidx]));
    }
    for f in fragments {
        out.extend_from_slice(&f);
    }
    out
}

/// Video: three 5 s fragments at 24000 ticks/s. Audio: two 10 s fragments at 44100.
fn video() -> Spec {
    Spec::new(1, 24000, 0xAA, &[(120_000, 900), (120_000, 800), (120_000, 700)])
}

fn audio() -> Spec {
    Spec::new(1, 44100, 0xBB, &[(441_000, 300), (441_000, 200)])
}

fn head_of(spec: &Spec) -> Head {
    parse_head(&fragmented(spec)).expect("a fixture head parses")
}

fn children(buf: &[u8], from: usize, to: usize) -> Vec<([u8; 4], usize, usize)> {
    let mut out = vec![];
    let mut at = from;
    while let Some(b) = next_box(buf, at, to, false).unwrap() {
        out.push((b.kind, b.payload, b.end));
        at = b.end;
    }
    out
}

#[test]
fn a_head_is_asked_for_in_box_sized_steps_and_ends_on_the_first_fragment() {
    let file = fragmented(&video());
    let mut have = 0;
    let mut want = 8;
    let head = loop {
        assert!(want > have, "every request reaches past what was read");
        have = want;
        match parse_head(&file[..have]) {
            Ok(h) => break h,
            Err(Error::More(n)) => want = n,
            Err(e) => panic!("{e:?}"),
        }
    };
    assert_eq!(head.first_fragment(), Some(have as u64), "nothing past the head was read");
    assert_eq!(head.fragments.len(), 3);
    assert_eq!(head.fragments[1].start_ns, 5_000_000_000);
    assert_eq!(head.end_ns, 15_000_000_000);
}

#[test]
fn fragments_are_ordered_by_time_with_the_audio_first_at_a_tie_and_laid_end_to_end() {
    let (v, a) = (head_of(&video()), head_of(&audio()));
    let layout = weave(&v, &a).unwrap();
    // video 0, 5, 10 s; audio 0, 10 s
    let order: Vec<Track> = layout.pieces().iter().map(|p| p.track).collect();
    use Track::{Audio as A, Video as V};
    assert_eq!(order, [A, V, V, A, V]);
    let mut at = layout.header().len() as u64;
    for p in layout.pieces() {
        assert_eq!(p.at, at);
        at += u64::from(p.len);
    }
    assert_eq!(layout.len(), at);
    let video_file = fragmented(&video());
    let first_video = layout.pieces()[1];
    assert_eq!(video_file[first_video.src as usize + 4..][..4], *b"moof", "src points at a fragment");
}

#[test]
fn the_head_carries_both_tracks_the_movie_length_and_the_next_track_id() {
    let layout = weave(&head_of(&video()), &head_of(&audio())).unwrap();
    let h = layout.header();
    let top = children(h, 0, h.len());
    assert_eq!(top.iter().map(|t| t.0).collect::<Vec<_>>(), [*b"ftyp", *b"moov"]);
    let moov = children(h, top[1].1, top[1].2);
    assert_eq!(moov.iter().map(|t| t.0).collect::<Vec<_>>(), [*b"mvhd", *b"mvex", *b"trak", *b"trak"], "the audio file's udta is left behind");
    let mvhd = &h[moov[0].1 - 8..moov[0].2];
    assert_eq!(u32::from_be_bytes(mvhd[104..108].try_into().unwrap()), 3);
    // the longer of the two files (audio, 20 s) in the video's 24000 ticks/s
    assert_eq!(u32::from_be_bytes(mvhd[24..28].try_into().unwrap()), 480_000);
    let mvex = children(h, moov[1].1, moov[1].2);
    assert_eq!(mvex.iter().map(|t| t.0).collect::<Vec<_>>(), [*b"mehd", *b"trex", *b"trex"]);
    assert_eq!(u64::from_be_bytes(h[mvex[0].1 + 4..mvex[0].2].try_into().unwrap()), 480_000);
    let ids: Vec<u32> = mvex[1..].iter().map(|t| u32::from_be_bytes(h[t.1 + 4..t.1 + 8].try_into().unwrap())).collect();
    assert_eq!(ids, [1, 2]);
    for (trak, want) in moov[2..].iter().zip([1u32, 2]) {
        let tkhd = children(h, trak.1, trak.2).into_iter().find(|t| t.0 == *b"tkhd").unwrap();
        assert_eq!(u32::from_be_bytes(h[tkhd.1 + 12..tkhd.1 + 16].try_into().unwrap()), want);
    }
    assert_eq!(layout.audio_track(), 2);
}

#[test]
fn retracking_changes_the_track_id_and_nothing_else() {
    let a = head_of(&audio());
    let file = fragmented(&audio());
    let f = a.fragments[0];
    let mut cut = file[f.at as usize..f.at as usize + f.len as usize].to_vec();
    let before = cut.clone();
    retrack(&mut cut, 2).unwrap();
    let changed: Vec<usize> = (0..cut.len()).filter(|&i| cut[i] != before[i]).collect();
    assert_eq!(changed.len(), 1, "one byte: the id 1 became 2");
    assert_eq!(cut[changed[0]], 2);
    assert_eq!(cut.len(), before.len());
    // and it is the tfhd's id: the four bytes after its flags
    assert_eq!(&before[changed[0] - 3..changed[0] + 1], &[0, 0, 0, 1]);
}

#[test]
fn what_cannot_be_woven_is_refused_by_name() {
    let mut nested = video();
    nested.nested_sidx = true;
    assert_eq!(parse_head(&fragmented(&nested)), Err(Error::Unsupported("nested sidx")));
    let mut bare = video();
    bare.no_sidx = true;
    assert_eq!(parse_head(&fragmented(&bare)), Err(Error::Unsupported("no sidx before the first fragment")));
    let mut two = video();
    two.second_track = true;
    assert_eq!(parse_head(&fragmented(&two)), Err(Error::Unsupported("more than one track")));
    let mut based = audio();
    based.absolute_base = true;
    let file = fragmented(&based);
    let head = parse_head(&file).unwrap();
    let f = head.fragments[0];
    let mut cut = file[f.at as usize..f.at as usize + f.len as usize].to_vec();
    assert_eq!(retrack(&mut cut, 2), Err(Error::Unsupported("absolute base data offset")));
}

#[test]
fn the_piece_holding_a_byte_is_found_from_the_woven_offset() {
    let layout = weave(&head_of(&video()), &head_of(&audio())).unwrap();
    let p = layout.pieces();
    assert_eq!(layout.first_piece_from(0), 0);
    assert_eq!(layout.first_piece_from(p[2].at), 2);
    assert_eq!(layout.first_piece_from(p[2].at - 1), 1, "the last byte of a piece is still in it");
    assert_eq!(layout.first_piece_from(layout.len()), p.len());
}
