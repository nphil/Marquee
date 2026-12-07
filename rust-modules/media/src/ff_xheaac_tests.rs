//! xHE-AAC detection and decoding on a REAL file, through the demuxer the television uses.
//!
//! **Why this exists.** v0.17.0 shipped the app decode of xHE-AAC with a detection that never fired
//! on the set: `ff_xheaac::is_xhe_aac` compared `AVCodecParameters::profile` with 42, the USAC
//! *audio object type* of the AudioSpecificConfig, while FFmpeg's profile number for it is
//! `AV_PROFILE_AAC_USAC` = 41 (an AAC profile is the object type minus one). The unit test pinned the
//! same wrong number, and the one real-file test only decoded, so nothing opened a real xHE-AAC
//! file and asked whether the demuxer noticed. These do. v0.18.0 then decoded every packet after a
//! start or a seek, where only an independent frame can start a decode (`ff_xheaac::RandomAccess`):
//! the ones before it failed, past the budget that ends the audio, or decoded to noise. The decode
//! tests here land on every part of the clip.
//!
//! The ffmpeg command line has no USAC encoder, so the clip is the caller's:
//! `PLX_XHE_SAMPLE=<a short mkv with an xHE-AAC track>`. With none a developer run skips, loudly, and a run
//! under `CI` fails (a gate that skips is not running; the opt-in macOS job has no clip yet, as for
//! `ff::pcm_decode_tests`' older xHE-AAC decode test). Like its siblings it needs the host FFmpeg libraries and is
//! `#[ignore]`d in the plain suite:
//! `cd rust-modules && PLX_FFMPEG_DIR=<dir holding libav*-plx.so.*> PLX_XHE_SAMPLE=<clip> CARGO_INCREMENTAL=0
//! cargo test --lib -p plx_media ff::xheaac_tests -- --ignored --test-threads=1`.

use super::image_subtitle_tests::bind_host_ffmpeg;
use super::late_audio_tests::{DemuxRun, FileServer};
use super::*;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How long the demuxer gets to open the clip and say what it found. A loopback read of a few MB.
const DEADLINE: Duration = Duration::from_secs(10);

/// The caller's xHE-AAC clip, or `None` (a skip; under `CI` a failure, a gate that skips is not running).
fn sample() -> Option<PathBuf> {
    let Some(clip) = std::env::var_os("PLX_XHE_SAMPLE") else {
        assert!(std::env::var_os("CI").is_none(), "CI must have the xHE-AAC clip");
        eprintln!("SKIPPED: PLX_XHE_SAMPLE is not set");
        return None;
    };
    Some(PathBuf::from(clip))
}

/// The process-wide demuxer inputs an open reads, as a fresh play request leaves them.
fn fresh_request(pcm: Option<(crate::ff_pcm::PcmOut, bool)>) {
    SHARED.seek_to_ns.store(-1, Ordering::Relaxed);
    SHARED.desired_audio_idx.store(-1, Ordering::Relaxed);
    SHARED.dg_load_v.store(0, Ordering::Relaxed);
    SHARED.side_subs_owner.store(false, Ordering::Relaxed);
    SHARED.demux_failed.store(false, Ordering::Relaxed);
    SHARED.demux_io_failed.store(false, Ordering::Relaxed);
    FEED_AUDIO.store(true, Ordering::Relaxed);
    set_pcm_out(pcm.map(|p| p.0), pcm.is_some_and(|p| p.1));
    xheaac::new_request();
}

/// What libavformat reports for the first audio stream of `path`: `(profile before the stream probe,
/// profile after it, the AudioSpecificConfig bytes)`.
fn first_audio_facts(path: &std::path::Path) -> (i32, i32, Vec<u8>) {
    unsafe {
        let c_path = CString::new(path.to_str().unwrap()).unwrap();
        let mut fmt = avformat_alloc_context();
        let r = avformat_open_input(&mut fmt, c_path.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut());
        assert!(r >= 0, "avformat_open_input({}) = {r}", path.display());
        let streams = (*fmt).streams;
        let ai = (0..(*fmt).nb_streams as usize)
            .find(|&i| (*stream_codecpar(*streams.add(i))).codec_type == 1)
            .expect("an audio stream");
        let cp = stream_codecpar(*streams.add(ai));
        assert_eq!((*cp).codec_id, AV_CODEC_ID_AAC, "the clip's first audio is AAC");
        let before = (*cp).profile;
        assert!(avformat_find_stream_info(fmt, std::ptr::null_mut()) >= 0);
        let cp = stream_codecpar(*streams.add(ai));
        let after = (*cp).profile;
        let asc = if (*cp).extradata.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts((*cp).extradata, (*cp).extradata_size as usize).to_vec()
        };
        avformat_close_input(&mut fmt);
        (before, after, asc)
    }
}

/// **The root cause, as the demuxer reports it.** A real xHE-AAC track comes out of
/// `avformat_find_stream_info` with profile 41 (`AV_PROFILE_AAC_USAC`), and its AudioSpecificConfig
/// names audio object type 42 — two numbers that differ by one, and the app had compared the first
/// against the second.
#[test]
#[ignore = "requires the bundled host FFmpeg and PLX_XHE_SAMPLE, a clip with an xHE-AAC track; run make check-ffmpeg"]
fn a_real_xhe_aac_track_reports_profile_41_and_an_asc_of_object_type_42() {
    let _g = plx_base::testlock::serial();
    let Some(clip) = sample() else { return };
    let _ffmpeg = bind_host_ffmpeg();
    let (before, after, asc) = first_audio_facts(&clip);
    let hex: Vec<String> = asc.iter().map(|b| format!("{b:02x}")).collect();
    eprintln!("xHE-AAC clip: profile before the probe {before}, after {after}; AudioSpecificConfig {} bytes: {}", asc.len(), hex.join(" "));
    assert_eq!(after, 41, "libavformat's profile number for USAC is AV_PROFILE_AAC_USAC");
    assert_eq!(xheaac::audio_object_type(&asc), Some(42), "the AudioSpecificConfig names object type 42");
    assert!(xheaac::is_xhe_aac(AV_CODEC_ID_AAC, after, &asc));
    assert!(xheaac::is_xhe_aac(AV_CODEC_ID_AAC, before, &asc), "decided from the config alone when no profile is set yet");
}

/// **The regression itself.** The Load declares the set's own AAC (no PCM): the demuxer must refuse
/// the real xHE-AAC track and publish the finding the pump reloads on. It never did on the set.
#[test]
#[ignore = "requires the bundled host FFmpeg and PLX_XHE_SAMPLE, a clip with an xHE-AAC track; run make check-ffmpeg"]
fn the_demuxer_finds_a_real_xhe_aac_track_under_a_load_that_declared_native_aac() {
    let _g = plx_base::testlock::serial();
    let Some(clip) = sample() else { return };
    let _ffmpeg = bind_host_ffmpeg();
    fresh_request(None);
    let server = FileServer::start(&clip);
    let run = DemuxRun::start(server.port, "aac");
    let until = Instant::now() + DEADLINE;
    while !run.finished() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(xheaac::take_found(), "the demuxer opened a real xHE-AAC track and did not notice (it read on: finished={})", run.finished());
    assert!(run.finished(), "a refused open ends the demuxer");
    assert!(SHARED.demux_failed.load(Ordering::Relaxed), "the open ends as a failure the pump's recovery sees");
}

/// Under the Load the reload declares (the lossy stereo 48 kHz PCM) the same track is not refused:
/// the demuxer decodes it and the audio lane carries PCM for the whole clip.
#[test]
#[ignore = "requires the bundled host FFmpeg and PLX_XHE_SAMPLE, a clip with an xHE-AAC track; run make check-ffmpeg"]
fn the_demuxer_decodes_a_real_xhe_aac_track_under_the_lossy_pcm_load() {
    let _g = plx_base::testlock::serial();
    let Some(clip) = sample() else { return };
    let _ffmpeg = bind_host_ffmpeg();
    fresh_request(Some((crate::ff_pcm::STEREO_48K, true)));
    let server = FileServer::start(&clip);
    let mut run = DemuxRun::start(server.port, "aac");
    let seen = run.observe(DEADLINE, 3_000_000_000);
    assert!(!xheaac::take_found(), "the app decode is not refused");
    let first = seen.first_audio_pts_ns.expect("decoded audio reached the lane");
    let span = seen.last_audio_pts_ns.unwrap_or(first) - first;
    eprintln!("xHE-AAC under the lossy Load: {} audio AUs spanning {:.2} s", seen.audio_aus, span as f64 / 1e9);
    assert!(span >= 3_000_000_000, "three seconds of PCM arrive, got {span} ns");
}

/// The other side of the finding: an ordinary AAC-LC track in the same container is never taken for
/// xHE-AAC, so it keeps the set's own decoder and the ADTS framing it needs.
#[test]
#[ignore = "requires the bundled host FFmpeg and the ffmpeg command line tool; run make check-ffmpeg"]
fn the_demuxer_leaves_an_aac_lc_track_to_the_set() {
    let _g = plx_base::testlock::serial();
    let dir = std::env::temp_dir().join(format!("plx-xhe-lc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(dir.clone());
    let made = std::process::Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i", "color=c=gray:s=320x180:r=25:d=3"])
        .args(["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=3", "-map", "0:v", "-map", "1:a"])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "128k"])
        .arg(dir.join("lc.mkv"))
        .status();
    let Ok(made) = made else {
        assert!(std::env::var_os("CI").is_none(), "ffmpeg is missing under CI");
        eprintln!("SKIPPED: the ffmpeg command line tool is not installed");
        return;
    };
    assert!(made.success(), "ffmpeg could not write the AAC-LC fixture");
    let _g2 = bind_host_ffmpeg();
    let (_, after, asc) = first_audio_facts(&dir.join("lc.mkv"));
    assert_eq!(xheaac::audio_object_type(&asc), Some(2), "AAC-LC is object type 2");
    assert!(!xheaac::is_xhe_aac(AV_CODEC_ID_AAC, after, &asc));

    fresh_request(None);
    let server = FileServer::start(&dir.join("lc.mkv"));
    let mut run = DemuxRun::start(server.port, "aac");
    let seen = run.observe(DEADLINE, 2_000_000_000);
    assert!(!xheaac::take_found(), "an AAC-LC track is the set's own");
    assert!(seen.audio_aus > 0, "its audio is fed on");
}

/// One audio packet of the clip as the demuxer hands it over: its content time and its bytes.
struct Au {
    pts_ns: i64,
    bytes: Vec<u8>,
}

impl Au {
    fn independent(&self) -> bool {
        xheaac::usac_independent(&self.bytes)
    }
}

/// An AVPacket that lends the decoder an [`Au`]'s bytes (not reference counted: FFmpeg copies what it keeps).
struct Lend(*mut AVPacket);

impl Lend {
    fn new() -> Lend {
        Lend(unsafe { av_packet_alloc() })
    }

    /// Decode `au` and return the PCM block and its stamp, or the failure that ends the stream.
    fn decode(&self, dec: &mut crate::ff_pcm::PcmDecoder, au: &Au) -> Result<(i64, Vec<u8>), String> {
        unsafe {
            (*self.0).data = au.bytes.as_ptr() as *mut u8;
            (*self.0).size = au.bytes.len() as c_int;
            let r = dec.decode(self.0, au.pts_ns).map(|(stamp, pcm)| (stamp, pcm.to_vec()));
            (*self.0).data = std::ptr::null_mut();
            (*self.0).size = 0;
            r
        }
    }
}

impl Drop for Lend {
    fn drop(&mut self) {
        unsafe { av_packet_free(&mut self.0) };
    }
}

/// The largest absolute sample of interleaved S16 LE PCM.
fn peak(pcm: &[u8]) -> i32 {
    pcm.chunks_exact(2).map(|b| i32::from(i16::from_le_bytes([b[0], b[1]])).abs()).max().unwrap_or(0)
}

/// The lossy-PCM decoder for the clip's first audio stream, and every packet of that stream.
fn decoder_and_packets(clip: &std::path::Path) -> (crate::ff_pcm::PcmDecoder, Vec<Au>) {
    let (dec, aus) = open_track(clip, |par| unsafe { crate::ff_pcm::PcmDecoder::open(par, crate::ff_pcm::STEREO_48K) });
    (dec.expect("the decoder opens"), aus)
}

/// `open` run on the clip's first audio stream, and every packet of that stream.
fn open_track<T>(clip: &std::path::Path, open: impl FnOnce(*const AVCodecParameters) -> T) -> (T, Vec<Au>) {
    unsafe {
        let c_path = CString::new(clip.to_str().unwrap()).unwrap();
        let mut fmt = avformat_alloc_context();
        assert!(avformat_open_input(&mut fmt, c_path.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut()) >= 0);
        assert!(avformat_find_stream_info(fmt, std::ptr::null_mut()) >= 0);
        let streams = (*fmt).streams;
        let ai = (0..(*fmt).nb_streams as usize)
            .find(|&i| (*stream_codecpar(*streams.add(i))).codec_type == 1)
            .expect("an audio stream");
        let ast = *streams.add(ai);
        let opened = open(stream_codecpar(ast));
        let pkt = av_packet_alloc();
        let mut aus = Vec::new();
        while av_read_frame(fmt, pkt) >= 0 {
            if (*pkt).stream_index as usize == ai {
                let bytes = std::slice::from_raw_parts((*pkt).data, (*pkt).size as usize).to_vec();
                aus.push(Au { pts_ns: pts_ns(pkt, ast), bytes });
            }
            av_packet_unref(pkt);
        }
        let mut pkt = pkt;
        av_packet_free(&mut pkt);
        avformat_close_input(&mut fmt);
        (opened, aus)
    }
}

/// The longest wait for sound the clip allows, in ms: the largest gap between two independent frames of the track
/// is 1,985 ms (the clip's 4,208 ms to 6,193 ms, and the longest of the whole 24 minute episode it was cut from).
const LONGEST_WAIT_MS: i64 = 2_000;

/// **The bug itself.** A USAC decoder cannot start before an independent frame, so after the open or a seek every
/// packet up to the next one failed (`AVERROR_PATCHWELCOME`) or decoded to noise: 0 to 94 packets on a real track,
/// 72 in a row at the worst landing of this clip, past the 50 a stream is allowed (that ends the audio). The
/// clip begins mid-stream, so its very first packet is such a landing, and the demuxer's seek can land
/// anywhere in a track whose clusters do not start on an independent frame.
///
/// Lands the decoder on every third packet of the clip (a flush, as a seek does), then feeds it: not one packet
/// may fail, not one block of sound may come before the first independent frame (that is noise), the sound must
/// start AT that frame (not later: it is the earliest the stream allows) and within the longest gap, and no
/// sound may be louder than the clip's own.
#[test]
#[ignore = "requires the bundled host FFmpeg and PLX_XHE_SAMPLE, a clip with an xHE-AAC track; run make check-ffmpeg"]
fn a_decode_landing_anywhere_in_a_real_xhe_aac_track_resumes_at_the_next_independent_frame_without_a_failure() {
    let _g = plx_base::testlock::serial();
    let Some(clip) = sample() else { return };
    let _ffmpeg = bind_host_ffmpeg();
    let (mut dec, aus) = decoder_and_packets(&clip);
    let lend = Lend::new();
    let independent: Vec<usize> = (0..aus.len()).filter(|&i| aus[i].independent()).collect();
    assert!(independent.len() >= 5, "the clip has independent frames: {independent:?}");
    assert!(!aus[0].independent(), "the clip starts mid-stream, so its first packet is a landing between frames");

    // The clip's own loudest sample: a decode from the start, up to the end.
    let mut clip_peak = 0;
    for au in &aus {
        let (_, pcm) = lend.decode(&mut dec, au).expect("the whole clip decodes");
        clip_peak = clip_peak.max(peak(&pcm));
    }
    assert_eq!(dec.bad_packets(), 0, "a decode from the start of the clip fails on no packet");
    assert!(clip_peak > 1_000, "the clip is audible: peak {clip_peak}");

    let (mut worst_dropped, mut worst_wait_ms, mut landings) = (0, 0, 0);
    for start in (0..aus.len()).step_by(3) {
        dec.reset_stream();
        let next = (start..aus.len()).find(|&i| aus[i].independent());
        let mut first_sound = None;
        let mut loudest = 0;
        for (i, au) in aus.iter().enumerate().skip(start).take_while(|(i, _)| next.is_none_or(|n| *i <= n + 12)) {
            let (_, pcm) = lend.decode(&mut dec, au).expect("a lossy stream is not declared dead");
            if !pcm.is_empty() {
                first_sound.get_or_insert(i);
                loudest = loudest.max(peak(&pcm));
            }
        }
        assert_eq!(dec.bad_packets(), 0, "landing on packet {start}: no packet may fail ({} did)", dec.bad_packets());
        match (next, first_sound) {
            (Some(n), Some(at)) => {
                assert_eq!(at, n, "landing on packet {start}: sound starts at the independent frame {n}, not at {at}");
                let wait_ms = (aus[n].pts_ns - aus[start].pts_ns) / 1_000_000;
                assert!(wait_ms <= LONGEST_WAIT_MS, "landing on packet {start}: sound after {wait_ms} ms");
                worst_wait_ms = worst_wait_ms.max(wait_ms);
                worst_dropped = worst_dropped.max(dec.dropped_packets());
                assert_eq!(dec.dropped_packets() as usize, n - start, "everything before it was dropped unread");
            }
            (None, None) => {} // the tail of the clip, after its last independent frame: nothing can be decoded
            (next, sound) => panic!("landing on packet {start}: next independent {next:?}, first sound {sound:?}"),
        }
        assert!(loudest <= clip_peak, "landing on packet {start}: peak {loudest} is above the clip's {clip_peak}: noise");
        landings += 1;
    }
    eprintln!(
        "xHE-AAC landings: {landings}, no packet failed; sound came {worst_wait_ms} ms after the landing at worst \
         ({worst_dropped} packets dropped unread); the clip's own peak is {clip_peak}"
    );
}

/// The same through the demuxer: `av_seek_frame` as the player does it (to the video's keyframe before the
/// target), then the decoder's [`reset_stream`](crate::ff_pcm::PcmDecoder::reset_stream), then the audio that
/// follows. After the start of the clip and after every seek no packet fails and sound comes within the longest
/// gap.
#[test]
#[ignore = "requires the bundled host FFmpeg and PLX_XHE_SAMPLE, a clip with an xHE-AAC track; run make check-ffmpeg"]
fn a_real_xhe_aac_clip_plays_from_its_start_and_after_every_seek_with_no_failed_packet() {
    let _g = plx_base::testlock::serial();
    let Some(clip) = sample() else { return };
    let _ffmpeg = bind_host_ffmpeg();
    unsafe {
        let c_path = CString::new(clip.to_str().unwrap()).unwrap();
        let mut fmt = avformat_alloc_context();
        assert!(avformat_open_input(&mut fmt, c_path.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut()) >= 0);
        assert!(avformat_find_stream_info(fmt, std::ptr::null_mut()) >= 0);
        let streams = (*fmt).streams;
        let kind = |want| (0..(*fmt).nb_streams as usize).find(|&i| (*stream_codecpar(*streams.add(i))).codec_type == want);
        let (ai, vi) = (kind(1).expect("an audio stream"), kind(0).expect("a video stream"));
        let (ast, vst) = (*streams.add(ai), *streams.add(vi));
        let mut dec = crate::ff_pcm::PcmDecoder::open(stream_codecpar(ast), crate::ff_pcm::STEREO_48K).expect("the decoder opens");
        let lend = Lend::new();
        let pkt = av_packet_alloc();
        // `None` is the start of the clip, as opened; a target is a seek to it (then the decoder is flushed).
        for target_ms in [None, Some(0), Some(2_000), Some(3_500), Some(5_000), Some(6_500)] {
            if let Some(ms) = target_ms {
                let ts = av_rescale_q(ms * 1_000_000, NS_TB, stream_time_base(vst));
                assert!(av_seek_frame(fmt, vi as c_int, ts, AVSEEK_FLAG_BACKWARD) >= 0);
                dec.reset_stream();
            }
            let (mut first_pts, mut first_sound) = (None, None);
            let before = dec.bad_packets();
            let mut read = 0;
            while read < 70 && av_read_frame(fmt, pkt) >= 0 {
                if (*pkt).stream_index as usize == ai {
                    read += 1;
                    let bytes = std::slice::from_raw_parts((*pkt).data, (*pkt).size as usize).to_vec();
                    let au = Au { pts_ns: pts_ns(pkt, ast), bytes };
                    first_pts.get_or_insert(au.pts_ns);
                    let (_, pcm) = lend.decode(&mut dec, &au).expect("the stream is not declared dead");
                    if !pcm.is_empty() {
                        first_sound.get_or_insert(au.pts_ns);
                    }
                }
                av_packet_unref(pkt);
            }
            let (first_pts, first_sound) = (first_pts.expect("audio follows"), first_sound.expect("sound follows"));
            let wait_ms = (first_sound - first_pts) / 1_000_000;
            eprintln!("xHE-AAC {target_ms:?}: first sound {wait_ms} ms after the first audio packet, {} failed", dec.bad_packets() - before);
            assert_eq!(dec.bad_packets(), before, "{target_ms:?}: no packet fails");
            assert!(wait_ms <= LONGEST_WAIT_MS, "{target_ms:?}: sound after {wait_ms} ms");
        }
        let mut pkt = pkt;
        av_packet_free(&mut pkt);
        avformat_close_input(&mut fmt);
    }
}

/// A playback-speed session decodes the track itself ([`SpeedDecoder`], then stretched), and starts the same way:
/// from the start of the clip and after a seek, nothing comes out of the packets before the first independent frame
/// (it would be noise), sound comes from that frame on, and none is louder than the clip's own.
#[test]
#[ignore = "requires the bundled host FFmpeg and PLX_XHE_SAMPLE, a clip with an xHE-AAC track; run make check-ffmpeg"]
fn a_speed_session_starts_a_real_xhe_aac_track_at_an_independent_frame_and_never_makes_noise() {
    let _g = plx_base::testlock::serial();
    let Some(clip) = sample() else { return };
    let _ffmpeg = bind_host_ffmpeg();
    let (mut pcm, aus) = decoder_and_packets(&clip);
    let lend = Lend::new();
    let clip_peak = aus.iter().map(|au| peak(&lend.decode(&mut pcm, au).expect("the clip decodes").1)).max().unwrap_or(0);
    let (dec, _) = open_track(&clip, |par| unsafe { SpeedDecoder::open(par, 1_500) });
    let mut dec = dec.expect("the speed decoder opens");
    let feed = |dec: &mut SpeedDecoder, range: std::ops::Range<usize>| -> Vec<(i64, Vec<u8>)> {
        let mut out = Vec::new();
        for au in &aus[range] {
            unsafe {
                (*lend.0).data = au.bytes.as_ptr() as *mut u8;
                (*lend.0).size = au.bytes.len() as c_int;
                out.extend(dec.decode(lend.0, au.pts_ns));
                (*lend.0).data = std::ptr::null_mut();
                (*lend.0).size = 0;
            }
        }
        out
    };
    let next_independent = |from: usize| (from..aus.len()).find(|&i| aus[i].independent());

    // The start of the clip, which is mid-stream; then a seek to the landing with the longest wait.
    let first = next_independent(0).expect("an independent frame");
    let landing = (41..aus.len())
        .filter_map(|i| next_independent(i).map(|n| (i, n)))
        .max_by_key(|(i, n)| n - i)
        .expect("a landing")
        .0;
    let resume = next_independent(landing).expect("an independent frame after the landing");
    let before_first = feed(&mut dec, 0..first);
    let from_first = feed(&mut dec, first..40);
    dec.seeked();
    let before_resume = feed(&mut dec, landing..resume);
    let from_resume = feed(&mut dec, resume..(resume + 40).min(aus.len()));
    let loudest = [&before_first, &from_first, &before_resume, &from_resume]
        .iter()
        .flat_map(|aus| aus.iter().map(|(_, b)| peak(b)))
        .max()
        .unwrap_or(0);
    eprintln!(
        "xHE-AAC at 1.5x: the start: {} AUs before the first independent frame (packet {first}), {} after; the seek to packet \
         {landing}: {} AUs before the next one (packet {resume}), {} after; peak {loudest}, the clip's {clip_peak}",
        before_first.len(), from_first.len(), before_resume.len(), from_resume.len(),
    );
    assert!(before_first.is_empty(), "no sound before the clip's first independent frame");
    assert!(before_resume.is_empty(), "no sound after the seek before the next independent frame");
    assert!(!from_first.is_empty() && !from_resume.is_empty(), "sound from each independent frame on");
    assert!(loudest <= clip_peak + clip_peak / 4, "peak {loudest} against the clip's {clip_peak}: noise");
}
