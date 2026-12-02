//! The title page's trailer: Plex's own trailer for the title, played behind the hero once the page
//! has settled, blended into the backdrop. UP from the hero takes it full screen; leaving the hero
//! stops it. The preview machine, its one engine, its watch-state promise (no scrobble, no
//! timeline) and the "Autoplay trailers" setting are the library page's own (`plx_media::player::
//! preview`); this file decides only when to ask for it and how the page looks while it plays.
//!
//! **A trailer plays once per visit.** It does not restart on returning to the top: a title page the
//! viewer scrolls up and down would otherwise keep waking the decoder and the panel behind the art.

use plx_media::player::preview::{View, DWELL_S};
use plx_plex::plex::discover_titles::Clip;

/// What the page knows of the title's trailer.
enum Source {
    Unasked,
    Asked,
    Found(Clip),
    Absent,
}

/// How the page is drawn this frame, eased between the still and the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Look {
    /// The backdrop still's alpha over the video plane: 1 is the art, 0 is the picture alone.
    pub art: f32,
    /// How hard the side scrim works; raised over a picture, gone in full screen.
    pub field: f32,
    /// Everything else on the page (text, pills, the rows below): 1 normally, 0 in full screen.
    pub chrome: f32,
    /// A picture is bound, so the framebuffer must stay transparent over the plane.
    pub picture: bool,
}

impl Look {
    pub(super) const STILL: Self = Self { art: 1.0, field: 1.0, chrome: 1.0, picture: false };
}

/// One frame's facts, read by the page: the preview machine's own state and where focus is.
pub(super) struct Frame {
    pub dt: f32,
    /// The hero is focused, on screen and owns input.
    pub active: bool,
    pub view: View,
    /// A preview of any page occupies the machine.
    pub occupies: bool,
    /// Autoplay is off, or the machine has a reason not to play this one.
    pub blocked: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Act {
    None,
    Start(Clip),
    Stop,
}

pub(super) struct Out {
    pub act: Act,
    /// Something is moving (a dwell or an ease), so the page needs the next frame.
    pub motion: bool,
}

pub(super) struct HeroTrailer {
    source: Source,
    dwell: f32,
    /// Asked to play on this visit: never asked again, whatever came of it.
    played: bool,
    /// Our request may be live.
    started: bool,
    promoted: bool,
    had_picture: bool,
    look: Look,
}

impl HeroTrailer {
    pub(super) fn new() -> Self {
        Self { source: Source::Unasked, dwell: 0.0, played: false, started: false, promoted: false,
            had_picture: false, look: Look::STILL }
    }

    /// Is it time to ask which trailer the title has? Once.
    pub(super) fn wants_clip(&mut self) -> bool {
        if matches!(self.source, Source::Unasked) {
            self.source = Source::Asked;
            return true;
        }
        false
    }

    pub(super) fn found(&mut self, clip: Option<Clip>) {
        self.source = clip.map_or(Source::Absent, Source::Found);
    }

    pub(super) fn look(&self) -> Look { self.look }
    pub(super) fn promoted(&self) -> bool { self.promoted }
    /// A picture is up that UP could take full screen.
    pub(super) fn can_promote(&self) -> bool { self.look.picture && !self.promoted }

    pub(super) fn promote(&mut self) { self.promoted = self.look.picture; }
    pub(super) fn collapse(&mut self) -> bool { std::mem::take(&mut self.promoted) }

    /// The page is gone or covered: nothing of ours may keep playing. Whether to tell the machine.
    pub(super) fn hidden(&mut self) -> bool {
        self.promoted = false;
        self.dwell = 0.0;
        std::mem::take(&mut self.started)
    }

    pub(super) fn step(&mut self, f: &Frame) -> Out {
        let mut act = Act::None;
        // Leaving the hero ends it, as does anything else that takes the viewer off it; full screen
        // is the one mode that is not "on the hero" and stays.
        if self.started && f.occupies && !f.active && !self.promoted {
            self.started = false;
            self.dwell = 0.0;
            act = Act::Stop;
        }
        // The picture is gone: it ended, or it failed. Either way the session is over.
        if self.had_picture && !f.view.picture {
            self.started = false;
        }
        self.had_picture = f.view.picture;
        if !f.view.picture {
            self.promoted = false;
        }

        let mut motion = false;
        let can_dwell = f.active && !self.promoted && !self.played && !f.occupies && !f.blocked
            && !f.view.picture && matches!(self.source, Source::Found(_));
        if can_dwell {
            self.dwell += f.dt;
            motion = true;
            if self.dwell >= DWELL_S {
                if let Source::Found(clip) = &self.source {
                    act = Act::Start(clip.clone());
                }
                self.dwell = 0.0;
                self.played = true;
                self.started = true;
            }
        } else if !f.view.picture {
            self.dwell = 0.0;
        }

        let full = self.promoted && f.view.picture;
        let (art, field, chrome) = (f.view.art, if full { 0.0 } else { f.view.field }, if full { 0.0 } else { 1.0 });
        motion |= ease(&mut self.look.art, art, f.dt)
            | ease(&mut self.look.field, field, f.dt)
            | ease(&mut self.look.chrome, chrome, f.dt);
        self.look.picture = f.view.picture;
        Out { act, motion }
    }
}

/// The library page's own ease: a 0.35 s time constant.
fn ease(value: &mut f32, target: f32, dt: f32) -> bool {
    let next = *value + (target - *value) * (dt / 0.35).clamp(0.0, 1.0);
    let moved = (next - *value).abs() > 0.001;
    *value = next;
    moved
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip() -> Clip { Clip { title: "Film".into(), master: "https://vod.plexvideos.com/m.m3u8".into() } }
    const PLAYING: View = View { art: 0.0, prose: 0.0, field: 1.35, picture: true, playing: true };

    fn frame(active: bool, view: View) -> Frame { Frame { dt: 0.5, active, view, occupies: view.picture, blocked: false } }

    fn found() -> HeroTrailer {
        let mut t = HeroTrailer::new();
        assert!(t.wants_clip());
        t.found(Some(clip()));
        t
    }

    fn settle(t: &mut HeroTrailer) -> Act {
        (0..4).map(|_| t.step(&frame(true, View::STILL)).act).find(|a| *a != Act::None).unwrap_or(Act::None)
    }

    #[test]
    fn the_clip_is_asked_for_once() {
        let mut t = HeroTrailer::new();
        assert!(t.wants_clip());
        assert!(!t.wants_clip());
    }

    #[test]
    fn it_starts_only_after_the_hero_has_settled_for_two_seconds() {
        let mut t = found();
        for _ in 0..3 {
            assert_eq!(t.step(&frame(true, View::STILL)).act, Act::None);
        }
        assert_eq!(t.step(&frame(true, View::STILL)).act, Act::Start(clip()));
    }

    #[test]
    fn leaving_the_hero_resets_the_dwell() {
        let mut t = found();
        for _ in 0..3 {
            t.step(&frame(true, View::STILL));
        }
        t.step(&frame(false, View::STILL));
        for _ in 0..3 {
            assert_eq!(t.step(&frame(true, View::STILL)).act, Act::None);
        }
    }

    #[test]
    fn no_clip_or_a_blocked_machine_never_starts() {
        let mut none = HeroTrailer::new();
        none.wants_clip();
        none.found(None);
        assert_eq!(settle(&mut none), Act::None);
        let mut off = found();
        for _ in 0..8 {
            let mut f = frame(true, View::STILL);
            f.blocked = true;
            assert_eq!(off.step(&f).act, Act::None);
        }
        let mut unasked = HeroTrailer::new();
        assert_eq!(settle(&mut unasked), Act::None);
    }

    #[test]
    fn leaving_the_hero_stops_it_and_coming_back_does_not_restart_it() {
        let mut t = found();
        assert_eq!(settle(&mut t), Act::Start(clip()));
        assert_eq!(t.step(&frame(true, PLAYING)).act, Act::None);
        assert_eq!(t.step(&frame(false, PLAYING)).act, Act::Stop);
        for _ in 0..8 {
            assert_eq!(t.step(&frame(true, View::STILL)).act, Act::None, "play once per visit");
        }
    }

    #[test]
    fn a_trailer_that_ends_is_not_replayed() {
        let mut t = found();
        settle(&mut t);
        t.step(&frame(true, PLAYING));
        for _ in 0..8 {
            assert_eq!(t.step(&frame(true, View::STILL)).act, Act::None);
        }
    }

    #[test]
    fn only_a_picture_can_go_full_screen_and_full_screen_survives_losing_focus_not_the_picture() {
        let mut t = found();
        settle(&mut t);
        t.promote();
        assert!(!t.promoted(), "no picture yet");
        t.step(&frame(true, PLAYING));
        assert!(t.can_promote());
        t.promote();
        assert!(t.promoted());
        assert_eq!(t.step(&frame(false, PLAYING)).act, Act::None, "full screen is not the hero's to stop");
        for _ in 0..20 {
            t.step(&frame(true, PLAYING));
        }
        assert!(t.look().chrome < 0.01 && t.look().field < 0.01 && t.look().art < 0.01, "{:?}", t.look());
        assert!(t.collapse());
        for _ in 0..20 {
            t.step(&frame(true, PLAYING));
        }
        assert!(t.look().chrome > 0.99 && t.look().field > 1.3, "{:?}", t.look());
        t.step(&frame(true, View::STILL));
        assert!(!t.promoted());
    }

    #[test]
    fn the_art_cross_fades_to_the_picture_and_back() {
        let mut t = found();
        settle(&mut t);
        for _ in 0..20 {
            t.step(&frame(true, PLAYING));
        }
        assert!(t.look().art < 0.01 && t.look().picture);
        for _ in 0..20 {
            t.step(&frame(true, View::STILL));
        }
        assert!(t.look().art > 0.99 && !t.look().picture);
    }

    #[test]
    fn hiding_the_page_reports_a_live_request_once() {
        let mut t = found();
        settle(&mut t);
        assert!(t.hidden());
        assert!(!t.hidden());
    }
}
