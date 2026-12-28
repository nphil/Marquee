//! **The trivia card shown while a title plays**: a small glass card in the top left, the one corner
//! of the picture nothing else of the player uses (captions bottom centre; title, transport, Skip
//! and Up Next along the bottom; clock and notices top right).
//!
//! When it comes and how it moves is `plx_appkit::mray_card`; this file says whether the picture is
//! clear and paints it. It takes no focus and no key. It asks for frames only while it moves.

use std::sync::mpsc::{channel, Receiver, TryRecvError};

use plx_appkit::mray_card::{Act, Card, Watch};
use plx_data::metadata::Marker;
use plx_machine::machine::Measure;
use plx_plex::plex::mray::{MrayError, Source, TitleTrivia, Trivia};
use plx_ui::consts::{MARGIN_X, MARGIN_Y};
use plx_ui::{theme, Painter, Rect};

use super::mray::{glass, source_height, trivia_bulb, trivia_text, wrap, Lines, TRIVIA_LEAD, TRIVIA_LINE};
use super::*;
use crate::registry::PreferenceCmd;

/// How often playback is looked at while no card is up.
const LOOK_MS: u32 = 500;
/// The text column: two lines of it hold what the service sends, a longer line is passed over.
const TEXT_W: f32 = 660.0;
const PAD_RIGHT: f32 = 30.0;
const PAD_Y: f32 = 20.0;
/// How far the card travels as it comes and goes; nothing with reduced motion.
const DRIFT: f32 = 16.0;

struct Laid {
    id: Option<u64>,
    lines: Lines,
    source: Source,
    size: (f32, f32),
}

#[derive(Default)]
pub struct CardLayer {
    pub card: Card,
    pending: Option<(String, Receiver<Result<TitleTrivia, MrayError>>)>,
    next_look: u32,
    laid: Option<Laid>,
    /// Developer trigger `mraycard`: the first line that fits, held at this presence.
    staged: Option<f32>,
}

fn fits(m: &dyn Measure, t: &Trivia) -> bool {
    let size = theme::size::CAPTION;
    wrap(m, &t.text, TEXT_W).len() <= 2 && t.text.split_whitespace().all(|w| m.width_str(w, size, false) <= TEXT_W)
}

fn lay_out(m: &dyn Measure, t: &Trivia) -> Laid {
    let lines = wrap(m, &t.text, TEXT_W);
    let width = lines
        .iter()
        .map(|l| m.width(l, theme::size::CAPTION, false))
        .chain(super::mray::source_width(m, t.source))
        .fold(0.0, f32::max);
    let height = TRIVIA_LINE * lines.len() as f32 + source_height(t.source) + 2.0 * PAD_Y;
    Laid { id: t.id, lines, source: t.source, size: (TRIVIA_LEAD + width.ceil() + PAD_RIGHT, height) }
}

fn rect((w, h): (f32, f32)) -> Rect {
    Rect::new(MARGIN_X, MARGIN_Y, w, h)
}

/// Is the playhead in, or about to reach, an intro or credits stretch.
fn near_marker(markers: &[Marker], position_ms: u64) -> bool {
    let pos = position_ms as i64;
    markers.iter().any(|m| pos + i64::from(plx_appkit::mray_card::STAY_MAX_MS) >= m.start_ms && pos < m.end_ms)
}

impl PlayerScreen {
    /// Nothing but the film is on the picture, and nothing is happening to it.
    fn card_has_room(&self, ps: &plx_media::route::PlaybackSession, now: u32) -> bool {
        let taken = |r: Rect| {
            let card = rect((TRIVIA_LEAD + TEXT_W + PAD_RIGHT, 140.0));
            r.x < card.x + card.w && card.x < r.x + r.w && r.y < card.y + card.h && card.y < r.y + r.h
        };
        !self.model.paused
            && !self.model.stats
            && !self.hud_up(ps, now)
            && self.hud_policy == HudPolicy::Normal
            && !self.hud.sections.any()
            && !self.repair_alert.visible()
            && matches!(self.busy, plx_appkit::player_hud::Busy::None)
            && matches!(self.eff_slot(), ControlSlot::Discs(_))
            && self.scrub.ns < 0
            && plx_media::player::seek_display_ns() < 0
            && plx_media::player::stall_notice() == plx_media::player::StallNotice::None
            && !plx_media::player::sidecar::notice_shown()
            && !self.render.subtitle_bounds.is_some_and(taken)
    }

    /// One look at playback; every frame only while a card is up.
    pub(super) fn step_mray_card<H: PlayerLike + crate::registry::MetadataLike>(
        &mut self, tick: &plx_machine::machine::Tick, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>,
    ) {
        let now = tick.ms;
        if let Some((rk, rx)) = &self.mray_card.pending {
            let got = match rx.try_recv() {
                Ok(answer) => Some(answer),
                Err(TryRecvError::Empty) => None,
                // dropped unanswered: the plugin or the switch is off
                Err(TryRecvError::Disconnected) => Some(Err(MrayError::Failed)),
            };
            if let Some(answer) = got {
                self.mray_card.card.deliver(rk, answer);
                self.mray_card.pending = None;
            }
        }
        if self.mray_card.card.line().is_none() {
            if now < self.mray_card.next_look {
                return;
            }
            self.mray_card.next_look = now.saturating_add(LOOK_MS);
        }
        let ps = H::session(cx);
        let kind = plx_media::route::cur_kind(ps);
        let playing = plx_media::player::is_playing(ps)
            && !plx_media::route::is_preview(ps)
            && matches!(kind, "movie" | "episode");
        let rk = if playing { plx_media::route::cur_rk(ps) } else { String::new() };
        let position_ms = (plx_media::player::playpos_ns().max(0) / 1_000_000) as u64;
        let duration_ms = (plx_media::player::duration_ns().max(0) / 1_000_000) as u64;
        let clear = playing
            && self.card_has_room(ps, now)
            && !near_marker(H::metadata(cx).playing_markers(), position_ms);
        if let Some(presence) = plx_base::devtrig::read("mraycard").and_then(|v| v.parse().ok()) {
            self.stage_mray_card(presence, rk, clear, cx.measure, fx);
            return;
        }
        let watch = Watch { now, rk: &rk, episode: kind == "episode", position_ms, duration_ms, clear };
        match self.mray_card.card.tick(watch, |t| fits(cx.measure, t)) {
            Act::Ask => self.ask_mray_trivia(rk, fx),
            Act::Shown(id) => fx.push(Fx::App(AppFx::Preferences(PreferenceCmd::MrayShown { ids: vec![id] }))),
            Act::None => {}
        }
        if let Some(t) = self.mray_card.card.line() {
            if !self.mray_card.laid.as_ref().is_some_and(|l| l.id == t.id) {
                self.mray_card.laid = Some(lay_out(cx.measure, t));
            }
        }
        if self.mray_card.card.moving(now) {
            fx.present().note(plx_machine::present::PresentEvent::Motion);
        }
    }

    fn ask_mray_trivia<H: AppLike>(&mut self, rk: String, fx: &mut Effects<'_, H>) {
        let (reply, rx) = channel();
        self.mray_card.pending = Some((rk.clone(), rx));
        // the app drops it unless the plugin and the switch are on
        fx.push(Fx::App(AppFx::Preferences(PreferenceCmd::MrayTrivia { item: rk, reply })));
    }

    /// The developer trigger's card: asked for at once and drawn still, at `presence`, whenever the
    /// picture is clear. For captures of the card at rest and part way in.
    fn stage_mray_card<H: AppLike>(
        &mut self, presence: f32, rk: String, clear: bool, m: &dyn Measure, fx: &mut Effects<'_, H>,
    ) {
        let layer = &mut self.mray_card;
        let was = layer.staged;
        layer.staged = clear.then_some(presence);
        if was != layer.staged {
            fx.present().note(plx_machine::present::PresentEvent::Motion);
        }
        if rk.is_empty() {
            return;
        }
        // the model is used only to ask and to hold the answer
        let watch = Watch { now: u32::MAX, rk: &rk, episode: false, position_ms: 0, duration_ms: 0, clear: false };
        if layer.card.tick(watch, |_| false) == Act::Ask {
            self.ask_mray_trivia(rk, fx);
        } else if self.mray_card.laid.is_none() {
            if let Some(t) = self.mray_card.card.first_line(|t| fits(m, t)) {
                self.mray_card.laid = Some(lay_out(m, t));
                #[cfg(feature = "devtriggers")]
                plx_base::eventlog::log("mraycard: line laid out");
                fx.present().note(plx_machine::present::PresentEvent::Motion);
            }
        }
    }

    /// What the idle gate folds in.
    pub(super) fn mray_card_fingerprint(&self, now: u32) -> u64 {
        self.mray_card.card.fingerprint(now)
            ^ self.mray_card.staged.map_or(0, |p| u64::from(p.to_bits()) << 8)
            ^ u64::from(self.mray_card.laid.is_some()) << 63
    }

    pub(super) fn draw_mray_card(&self, p: Painter, now: u32) {
        let layer = &self.mray_card;
        let presence = match layer.staged {
            Some(presence) => presence,
            None if layer.card.line().is_some() => layer.card.presence(now),
            None => 0.0,
        };
        let Some(laid) = layer.laid.as_ref().filter(|_| presence > 0.0) else { return };
        let drift = if self.model.reduced_motion { 0.0 } else { DRIFT * (1.0 - presence) };
        let mut r = rect(laid.size);
        r.x -= drift;
        let q = p.alpha(presence);
        glass(q, r, 30.0_f32.min(r.h * 0.5), 0.0);
        trivia_bulb(q, r, theme::TEXT_SECONDARY);
        trivia_text(q, r, &laid.lines, laid.source, theme::TEXT_SECONDARY, theme::TEXT_TERTIARY);
    }
}
