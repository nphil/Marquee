//! **xHE-AAC (USAC) is decoded in the app.** The television's hardware AAC decoder takes AAC-LC and
//! HE-AAC and nothing newer: an xHE-AAC track (some web releases carry only that) loads without an
//! error and plays with no sound. The bundled FFmpeg's native `aac` decoder handles USAC, so such a
//! track goes through the lossy app decode ([`crate::ff_pcm::PcmDecoder`], stereo 48 kHz PCM) like a
//! DTS core the set cannot play.
//!
//! **Plex cannot tell the two apart**: it sends `codec="aac"` and no profile for xHE, exactly as for
//! AAC-LC. Only the file knows: its AudioSpecificConfig names object type 42 and FFmpeg turns that into
//! profile 41 (`AVCodecParameters::profile`, [`is_xhe_aac`]), so the demuxer finds out when the file is
//! opened ([`publish_found`]) and the pump reloads the same direct play with the PCM Load
//! (`pump::retry_xhe_aac`, `route::note_xhe_aac`). That costs one extra Load, so the
//! finding is remembered for the process ([`remember`]): a replay, a resume or the next attempt of the
//! same track loads the PCM Load at once (`route::adopt_remembered_xhe_aac`). The decision is made once
//! per Load, here and in the Load's declaration; nothing looks at a packet's profile.
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// FFmpeg's `AV_PROFILE_AAC_USAC` (`libavcodec/defs.h`). An AAC profile number is the audio object type
/// minus one (`AV_PROFILE_AAC_LC` 1 is object type 2, `AV_PROFILE_AAC_HE` 4 is 5), so USAC, object
/// type [`OBJECT_TYPE_USAC`], is **41**. v0.17.0 compared the profile with 42 and never matched.
const PROFILE_USAC: i32 = 41;

/// The audio object type of USAC (xHE-AAC), as an AudioSpecificConfig spells it.
const OBJECT_TYPE_USAC: u32 = 42;

/// The audio object type an AudioSpecificConfig opens with: 5 bits, and 31 escapes to `32 + the next 6
/// bits` (ISO/IEC 14496-3, 1.6.2.1). `None` for a config too short to say.
pub(crate) fn audio_object_type(asc: &[u8]) -> Option<u32> {
    let first = u32::from(*asc.first()?) >> 3;
    if first != 31 {
        return Some(first);
    }
    let (a, b) = (*asc.first()?, *asc.get(1)?);
    Some(32 + ((u32::from(a & 0b111) << 3) | (u32::from(b) >> 5)))
}

/// Whether an opened stream is xHE-AAC: the codec is AAC and either FFmpeg reports the USAC profile
/// or the stream's own AudioSpecificConfig (`extradata`) names object type 42. The config is the
/// ground truth the profile is derived from, and it is there even when the profile is still unset
/// (`AV_PROFILE_UNKNOWN`), so asking both leaves no open the answer depends on probing.
pub(crate) fn is_xhe_aac(codec_id: i32, profile: i32, extradata: &[u8]) -> bool {
    codec_id == crate::ff::AV_CODEC_ID_AAC
        && (profile == PROFILE_USAC || audio_object_type(extradata) == Some(OBJECT_TYPE_USAC))
}

/// Whether the stream `avcodec_get_name` calls `name` is one the app decodes ONLY because the Load
/// declared the lossy PCM for it: AAC, which gets that Load for xHE alone (`route::stream_pcm_is_lossy`).
/// It is no row of `devcaps::APP_DECODED`, which is policy for codecs the set may decode itself.
pub(crate) fn app_decodes(name: &str) -> bool {
    name == "aac"
}

/// The demuxer opened an xHE-AAC track under a Load that declared it as the set's own AAC, and
/// stopped; the pump reloads with the PCM Load ([`take_found`]).
static FOUND: AtomicBool = AtomicBool::new(false);

/// A new play request starts: a finding the last one never collected is forgotten.
pub(crate) fn new_request() {
    FOUND.store(false, Ordering::Release);
}

/// The demuxer's answer for the stream it just opened (written once per open, so a stale `true` from
/// an earlier open cannot reach a later one).
pub(crate) fn publish_found(found: bool) {
    FOUND.store(found, Ordering::Release);
}

/// Collect the finding, once ([`publish_found`]).
pub(crate) fn take_found() -> bool {
    FOUND.swap(false, Ordering::AcqRel)
}

/// How many tracks are remembered. A season of episodes fits; the oldest is forgotten first.
const REMEMBERED_TRACKS: usize = 64;

/// The tracks found to be xHE-AAC this process: a ring of [`key`]s (`0` = empty), so it owns no heap
/// and nothing can grow it. Lookups happen once per Load, on the main thread.
static REMEMBERED: Mutex<Remembered> = Mutex::new(Remembered { keys: [0; REMEMBERED_TRACKS], next: 0 });

struct Remembered {
    keys: [u64; REMEMBERED_TRACKS],
    next: usize,
}

impl Remembered {
    fn contains(&self, key: u64) -> bool {
        self.keys.contains(&key)
    }

    fn insert(&mut self, key: u64) {
        if !self.contains(key) {
            self.keys[self.next] = key;
            self.next = (self.next + 1) % REMEMBERED_TRACKS;
        }
    }
}

/// What names one audio track of one file: the server, the item, the version and the track's Plex
/// stream id (the one the route selects it by, `0` for the server's default). Never `0`.
pub(crate) fn key(server: impl Hash, rating_key: &str, media_index: usize, audio_sid: i64) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    server.hash(&mut h);
    rating_key.hash(&mut h);
    media_index.hash(&mut h);
    audio_sid.hash(&mut h);
    h.finish().max(1)
}

/// Remember that the track `key` names is xHE-AAC.
pub(crate) fn remember(key: u64) {
    REMEMBERED.lock().unwrap_or_else(|e| e.into_inner()).insert(key);
}

/// Whether the track `key` names was found to be xHE-AAC earlier in this process.
pub(crate) fn is_remembered(key: u64) -> bool {
    REMEMBERED.lock().unwrap_or_else(|e| e.into_inner()).contains(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The AudioSpecificConfig of a real xHE-AAC track (One Punch Man S03E09, 48 kHz stereo, Matroska
    /// `CodecPrivate`): the first bytes of the 77 the demuxer hands over. `f9 46` is the escape (31),
    /// then `32 + 10`: object type 42.
    const USAC_ASC: [u8; 12] = [0xf9, 0x46, 0x43, 0x22, 0x3c, 0xc0, 0xd3, 0xc9, 0xe0, 0x20, 0x00, 0x00];
    /// AAC-LC, 44.1 kHz stereo (what `ffmpeg -c:a aac` writes): object type 2.
    const LC_ASC: [u8; 2] = [0x12, 0x10];
    /// AAC-LC, 48 kHz stereo.
    const LC_48K_ASC: [u8; 2] = [0x11, 0x90];
    /// HE-AAC (explicit SBR signalling): object type 5.
    const HE_ASC: [u8; 4] = [0x2b, 0x11, 0x88, 0x00];

    #[test]
    fn the_object_type_is_read_from_the_first_five_bits_and_the_escape() {
        assert_eq!(audio_object_type(&LC_ASC), Some(2));
        assert_eq!(audio_object_type(&LC_48K_ASC), Some(2));
        assert_eq!(audio_object_type(&HE_ASC), Some(5));
        assert_eq!(audio_object_type(&USAC_ASC), Some(42), "31 = escape, then 32 + 10");
        assert_eq!(audio_object_type(&[0xf8, 0x00]), Some(32), "the smallest escaped type");
        assert_eq!(audio_object_type(&[0xff, 0xe0]), Some(32 + 63), "the largest");
        assert_eq!(audio_object_type(&[]), None);
        assert_eq!(audio_object_type(&[0xf9]), None, "an escape with its second byte missing");
    }

    #[test]
    fn ffmpegs_usac_profile_is_the_object_type_minus_one() {
        // `AV_PROFILE_AAC_USAC` (libavcodec/defs.h) is 41 and the object type is 42. v0.17.0 compared
        // the profile with 42, so no real xHE-AAC track was ever recognized.
        assert_eq!(PROFILE_USAC, 41);
        assert_eq!(OBJECT_TYPE_USAC, 42);
        assert_eq!(PROFILE_USAC + 1, OBJECT_TYPE_USAC as i32);
    }

    #[test]
    fn only_usac_aac_is_xhe() {
        let aac = crate::ff::AV_CODEC_ID_AAC;
        // The profile FFmpeg reports once it has probed the stream, with or without the config.
        assert!(is_xhe_aac(aac, 41, &USAC_ASC));
        assert!(is_xhe_aac(aac, 41, &[]));
        // The profile still unset (`AV_PROFILE_UNKNOWN`, -99): the config alone decides.
        assert!(is_xhe_aac(aac, -99, &USAC_ASC));
        for profile in [-99, 0, 1, 2, 3, 4, 5, 28, 42] {
            assert!(!is_xhe_aac(aac, profile, &[]), "profile {profile} with no config");
            assert!(!is_xhe_aac(aac, profile, &LC_ASC), "profile {profile} with an AAC-LC config");
            assert!(!is_xhe_aac(aac, profile, &LC_48K_ASC), "profile {profile} with an AAC-LC config");
            assert!(!is_xhe_aac(aac, profile, &HE_ASC), "profile {profile} with an HE-AAC config");
        }
        assert!(!is_xhe_aac(crate::ff::AV_CODEC_ID_H264, 41, &USAC_ASC), "another codec");
    }

    #[test]
    fn a_finding_is_collected_once() {
        let _guard = plx_base::testlock::serial();
        new_request();
        assert!(!take_found());
        publish_found(true);
        assert!(take_found());
        assert!(!take_found(), "collected");
        publish_found(true);
        publish_found(false);
        assert!(!take_found(), "the next open's answer replaces the last");
    }

    #[test]
    fn the_memory_is_bounded_and_forgets_the_oldest_track_first() {
        let mut m = Remembered { keys: [0; REMEMBERED_TRACKS], next: 0 };
        for k in 1..=REMEMBERED_TRACKS as u64 {
            m.insert(k);
        }
        m.insert(1);
        assert_eq!(m.next, 0, "a track already known takes no slot");
        assert!(m.contains(1) && m.contains(REMEMBERED_TRACKS as u64));
        m.insert(1_000);
        assert!(!m.contains(1), "the oldest went");
        assert!(m.contains(2) && m.contains(1_000));
    }

    #[test]
    fn a_key_names_the_track_not_just_the_file() {
        let base = key(7u16, "22436", 0, 91);
        assert_eq!(base, key(7u16, "22436", 0, 91));
        assert_ne!(base, key(7u16, "22436", 0, 92), "the other audio track");
        assert_ne!(base, key(7u16, "22436", 1, 91), "the other version");
        assert_ne!(base, key(7u16, "22437", 0, 91), "the next episode");
        assert_ne!(base, key(8u16, "22436", 0, 91), "the other server");
    }

    #[test]
    fn a_remembered_track_is_found_again() {
        let _guard = plx_base::testlock::serial();
        let k = key(3u16, "xhe-test-memory", 0, 5);
        assert!(!is_remembered(k));
        remember(k);
        assert!(is_remembered(k));
        assert!(!is_remembered(key(3u16, "xhe-test-memory", 0, 6)));
    }
}
