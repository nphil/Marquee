//! xHE-AAC detection on a REAL file, through the demuxer the television uses.
//!
//! **Why this exists.** v0.17.0 shipped the app decode of xHE-AAC with a detection that never fired
//! on the set: `ff_xheaac::is_xhe_aac` compared `AVCodecParameters::profile` with 42, the USAC
//! *audio object type* of the AudioSpecificConfig, while FFmpeg's profile number for it is
//! `AV_PROFILE_AAC_USAC` = 41 (an AAC profile is the object type minus one). The unit test pinned the
//! same wrong number, and the one real-file test only decoded, so nothing opened a real xHE-AAC
//! file and asked whether the demuxer noticed. These do.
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
