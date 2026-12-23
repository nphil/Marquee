//! **`HudModel`: the per-frame, read-only snapshot of every value the HUD's presentation reads.**
//!
//! Before the split the draw path read process globals in the middle of drawing: `TX.paused`, the
//! scrub target, `playpos_ns()`, `seek_display_ns()`, `duration_ns()`, `loading(ps)` and the
//! subtitle picks and bitmap cue. The player screen is a machine and reads no global
//! (`docs/sans-io.md`), so those reads become fields of this value, which `src/app/run.rs` fills ONCE
//! a frame and pushes into the screen the way it already pushes `busy` and `transport`. The renderer
//! reads it through its `Frame`, and the scrub preview takes it directly; a draw reads no player global.
//!
//! Pure data: every field is `Copy`, there is no borrowed string and no allocation, so building one is
//! a dozen atomic loads and the snapshot costs nothing to hand down the draw. It carries no
//! `PartialEq` because of [`HudModel::bitmap_by_key`], a function pointer.
//!
//! The model holds exactly what presentation reads. What the HUD's STATE logic samples for itself
//! ([`super::slot`], [`super::busy`], [`super::transport_hidden`], `HudMotion::step`) stays in
//! `state.rs` and `motion.rs`: those run at input and Tick time, and moving them onto a model sampled
//! at prepare time would shift them by a frame.

use plx_plex::plex::session::{SubtitleLook, SubtitlePosition, SubtitleSize, SubtitleTone};

/// The image-subtitle cue lookup [`HudModel::bitmap_by_key`] injects: the canvas size and the
/// rects of the selected track's display set with this `start_ns` key.
pub type BitmapLookup = fn(i64) -> Option<(i32, i32, Vec<plx_media::player::SubRect>)>;

/// Every global the HUD's presentation reads, sampled once for the frame. The doc comment of each
/// field quotes the exact expression `src/app/run.rs` samples it with.
#[derive(Clone, Copy, Debug)]
pub struct HudModel {
    /// `plx_media::player::TX.paused.load(Relaxed)`: the viewer is logically paused. Drives the
    /// title's reveal and the playbar's state mark.
    pub paused: bool,
    /// The playing metadata is a genuine episode, independent of queue neighbours.
    pub is_episode: bool,
    /// The projected local wall-clock finish `[hour, minute]` of a movie or episode that is playing
    /// steadily, supplied by the app for this frame; `None` while paused, seeking, scrubbing or
    /// loading, for a trailer, and when the wall clock or the speed is unknown.
    pub end_time: Option<[i32; 2]>,
    /// `plx_media::player::TX.scrub_ns.load(Relaxed)`: the live scrub preview's target, -1 when no
    /// scrub is in progress.
    pub scrub_ns: i64,
    /// `plx_media::player::playpos_ns()`: the PUBLISHED playhead.
    pub playpos_ns: i64,
    /// `plx_media::player::seek_display_ns()`: the target a loading seek freezes the playhead at,
    /// -1 when none.
    pub seek_display_ns: i64,
    /// `plx_media::player::duration_ns()`.
    pub duration_ns: i64,
    /// `plx_media::player::loading(ps)`: a seek is resolving (the playbar shows `seek_display_ns`).
    pub loading: bool,
    /// `plx_media::route::subtitle_size()`: the viewer's caption size pick.
    pub sub_size: SubtitleSize,
    /// `plx_media::route::subtitle_position()`: the viewer's caption position pick.
    pub sub_position: SubtitlePosition,
    /// `plx_media::player::subtitle_tone()`: the caption ink's tone.
    pub sub_tone: SubtitleTone,
    /// `plx_media::route::subtitle_look()`: the viewer's caption look. Its brightness dims image
    /// subtitles too, and the style preview's sample line is drawn in it.
    pub sub_look: SubtitleLook,
    /// `plx_media::player::desired_sub_idx()`: the selected subtitle track, -1 when off.
    pub sub_sel: i32,
    /// `plx_media::player::active_bitmap_key(plx_media::player::playpos_ns())`: the `start_ns` key
    /// of the selected track's image cue active now, `None` between cues.
    pub bitmap_key: Option<i64>,
    /// `Controls::now(ps)`: which of the Previous/Next pair the playing episode has, and whether
    /// Previous restarts. The enabled predicates of `Previous` and `Next` read it
    /// ([`super::command::HudCommand::enabled`]).
    pub controls: super::state::Controls,
    /// `plx_appkit::chapters_panel::has_chapters(meta)`: the playing item has chapters.
    pub chapters: bool,
    /// `plx_appkit::info_panel::detail_rk(meta).is_some()`: the playing item has a ratingKey to
    /// open the page of (`go_to_detail`).
    pub detail: bool,
    /// The viewer's Skip interval in whole seconds (`plx_media::route::skip_interval().ns() / 1e9`): the
    /// rung a `seek by: setting` control's `by_interval` face is picked at.
    pub skip_secs: u32,
    /// Stats for nerds is up (`app::diagnostics::enabled()`): the `on` of a `toggle_stats` face.
    pub stats: bool,
    /// `plx_media::player::bitmap_by_key`: the lookup `draw_subtitle_bitmap` calls when the key
    /// changes. Injected so this module never names the player.
    pub bitmap_by_key: BitmapLookup,
    /// `plx_media::seekprev::feed()`: the seek-preview generator's epoch, and whether it makes
    /// stills for this playback when its server keeps none.
    pub seek_stills: plx_media::seekprev::Feed,
    /// `plx_media::seekprev::take`: a picture the generator made since the last call. Injected,
    /// like `bitmap_by_key`.
    pub take_still: fn() -> Option<plx_media::seekprev::Picture>,
    /// M-Ray is switched on and linked, read only while paused (`app/run.rs::hud_model`). The screen
    /// asks for no scene and draws nothing of it while this is false.
    pub mray_on: bool,
    /// Seerr is set up, read with `mray_on`: a person M-Ray names opens the Requests person page.
    pub mray_seerr: bool,
    /// Reduced motion was asked for (`PLX_REDUCED_MOTION`): M-Ray fades in opacity only, 120 ms at most.
    pub reduced_motion: bool,
}

/// The lookup an idle model carries: no cue.
fn no_bitmap(_key: i64) -> Option<(i32, i32, Vec<plx_media::player::SubRect>)> {
    None
}

/// The queue an idle model carries: no picture.
fn no_still() -> Option<plx_media::seekprev::Picture> {
    None
}

impl Default for HudModel {
    /// What an idle process reads from those globals: their initialisers. Not paused, no scrub and no
    /// seek target (-1), the playhead and duration at 0, nothing loading, the default caption picks
    /// (Medium, Low, white), no subtitle track (-1) and no cue.
    fn default() -> Self {
        Self {
            paused: false,
            is_episode: false,
            end_time: None,
            scrub_ns: -1,
            playpos_ns: 0,
            seek_display_ns: -1,
            duration_ns: 0,
            loading: false,
            sub_size: SubtitleSize::default(),
            sub_position: SubtitlePosition::default(),
            sub_tone: SubtitleTone::default(),
            sub_look: SubtitleLook::DEFAULT,
            sub_sel: -1,
            controls: super::state::Controls::NONE,
            chapters: false,
            detail: false,
            skip_secs: 10,
            stats: false,
            bitmap_key: None,
            bitmap_by_key: no_bitmap,
            seek_stills: plx_media::seekprev::Feed::default(),
            take_still: no_still,
            mray_on: false,
            mray_seerr: false,
            reduced_motion: false,
        }
    }
}

/// The Unix second the item will end at if it plays on from `position_ns` at the pipeline's applied
/// speed (`rate_permille`, 1000 = normal), from the wall clock `now_utc_ms`. The wall clock and the
/// remaining time are added at sub-second precision and only then cut to seconds, so the minute the
/// HUD shows does not flicker. Time zone rules are applied by the caller at the projected instant,
/// which keeps a daylight-saving change before the end right. Any unknown or unrepresentable input
/// gives `None`; an unknown speed is not assumed to be normal.
///
/// Adapted from upstream commit 835114dec.
pub fn projected_end_unix_seconds(
    now_utc_ms: i64,
    position_ns: i64,
    duration_ns: i64,
    rate_permille: Option<i32>,
) -> Option<i64> {
    let rate_permille = rate_permille?;
    if now_utc_ms <= 0 || position_ns < 0 || duration_ns <= position_ns || rate_permille <= 0 {
        return None;
    }
    let remaining_ns = i128::from(duration_ns) - i128::from(position_ns);
    let wall_ns = remaining_ns * 1_000 / i128::from(rate_permille);
    let end_ns = i128::from(now_utc_ms) * 1_000_000 + wall_ns;
    let end_ms = i64::try_from(end_ns / 1_000_000).ok()?;
    Some(end_ms / 1_000)
}

#[cfg(test)]
mod end_time_tests {
    use super::projected_end_unix_seconds;

    #[test]
    fn projected_finish_uses_remaining_content_time_and_applied_speed() {
        let now = 1_794_219_544_000;
        let thirty_five_minutes = 35 * 60 * 1_000_000_000i64;
        assert_eq!(projected_end_unix_seconds(now, 0, thirty_five_minutes, Some(1000)), Some(now / 1_000 + 2100));
        assert_eq!(projected_end_unix_seconds(now, 0, thirty_five_minutes, Some(2000)), Some(now / 1_000 + 1050));
        assert_eq!(projected_end_unix_seconds(now, 0, thirty_five_minutes, Some(500)), Some(now / 1_000 + 4200));
        assert_eq!(projected_end_unix_seconds(now, 0, thirty_five_minutes, Some(1250)), Some(now / 1_000 + 1680));
        assert_eq!(
            projected_end_unix_seconds(now, 10 * 60 * 1_000_000_000, 45 * 60 * 1_000_000_000, Some(1500)),
            Some(now / 1_000 + 1400)
        );
        assert_eq!(
            projected_end_unix_seconds(86_390_000, 0, 20_000_000_000, Some(1000)),
            Some(86_410),
            "the projection crosses midnight as a Unix timestamp, not local clock arithmetic"
        );
    }

    #[test]
    fn projected_finish_rejects_unknown_invalid_and_overflowing_inputs() {
        let now = 1_794_219_544_000;
        assert_eq!(projected_end_unix_seconds(now, -1, 100, Some(1000)), None);
        assert_eq!(projected_end_unix_seconds(now, 0, 0, Some(1000)), None);
        assert_eq!(projected_end_unix_seconds(now, 10, 10, Some(1000)), None);
        assert_eq!(projected_end_unix_seconds(now, 0, 100, Some(0)), None);
        assert_eq!(projected_end_unix_seconds(now, 0, 100, None), None, "unknown applied rate is not assumed to be 1x");
        assert_eq!(projected_end_unix_seconds(0, 0, 100, Some(1000)), None);
        assert_eq!(projected_end_unix_seconds(i64::MAX, 0, i64::MAX, Some(1)), None);
    }

    #[test]
    fn finish_time_is_stable_near_a_minute_boundary() {
        let duration = 78_300_000_000;
        for elapsed_ms in [0, 500, 1000, 1500] {
            assert_eq!(projected_end_unix_seconds(1_000_200 + elapsed_ms, elapsed_ms * 1_000_000, duration, Some(1000)), Some(1078));
        }
        assert_eq!(projected_end_unix_seconds(1_079_999, 0, 1_000_000, Some(1000)), Some(1080));
    }
}
