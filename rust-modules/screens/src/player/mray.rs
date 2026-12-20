//! **M-Ray on the player page**: the pause screen's name tags, Cast dock and trivia pill.
//!
//! The pure half (when to ask, placement, focus, motion, cache) is `plx_appkit::mray`; this file
//! feeds it from the page and paints it. It is a layer of [`PlayerScreen`], not a focus group of the
//! engine: while it holds focus it answers the keys first (`mray_key`), and the transport takes
//! them when focus is handed down. Off, it costs one boolean per frame: no request, timer or
//! cache, and the pause screen is the HUD alone.
//!
//! Flat translucent glass, not the backdrop glass: the video plane's frame is not readable by the
//! compositor, so the pills use the same flat track material the hold hint falls back to.

use std::ffi::CString;
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use plx_appkit::mray::{self as model, Dir, Focus, Input, Keyed, Model, View};
use plx_plex::plex::mray::{MrayError, Person, Scene, Source};
use plx_machine::machine::Measure;
use plx_ui::consts::{MARGIN_Y, SCR_H, SCR_W};
use plx_ui::widgets::{self, Art, Spinner};
use plx_ui::{theme, Env, Painter, Rect, View as _};

use super::*;
use crate::registry::{ContentArg, ContentReq, PreferenceCmd};

struct Pending {
    rk: String,
    position_ms: u64,
    rx: Receiver<Result<Scene, MrayError>>,
}

pub struct Layer {
    pub model: Model,
    pending: Option<Pending>,
    /// The people of the title's own cast row ([`Self::model`]'s `own_cast`), in row order: what
    /// Plex's person page opens from.
    own: Vec<OwnPerson>,
}

/// One person of the title's own cast: the Detail page's `Role[]` identity.
struct OwnPerson {
    sid: plx_plex::plex::ServerId,
    key: String,
    guid: String,
    name: String,
    thumb: String,
}

impl Layer {
    pub fn new() -> Self {
        Self { model: Model::new(false), pending: None, own: Vec::new() }
    }
    /// Nothing drawn, nothing asked, nothing waiting.
    fn dormant(&self) -> bool {
        self.pending.is_none() && self.model.view() == View::None && self.model.motion.gone()
    }
    /// What the idle gate folds in: see `Model::fingerprint`.
    pub fn fingerprint(&self, now: u32) -> u64 {
        self.model.fingerprint(now)
    }
}

const AVATAR: f32 = 64.0;
const PAD: f32 = 12.0;
const HEAD_RES: (std::os::raw::c_int, std::os::raw::c_int) = (192, 192);
trait RectExt {
    fn translate_y(self, dy: f32) -> Rect;
}
impl RectExt for Rect {
    fn translate_y(self, dy: f32) -> Rect {
        Rect { y: self.y + dy, ..self }
    }
}

const BLACK: [f32; 3] = [0.0, 0.0, 0.0];

fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

impl PlayerScreen {
    /// One frame of the layer: poll the reply, run the model, step the motion.
    pub(super) fn step_mray<H: PlayerLike + crate::registry::MetadataLike>(
        &mut self, tick: &plx_machine::machine::Tick, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>,
    ) {
        let on = self.model.mray_on;
        if !on && self.mray.dormant() {
            return;
        }
        let ps = H::session(cx);
        let paused = on
            && self.model.paused
            && plx_media::player::is_playing(ps)
            && !plx_media::route::is_preview(ps)
            && matches!(plx_media::route::cur_kind(ps), "movie" | "episode");
        let shown = paused
            && self.hud_up(ps, tick.ms)
            && !self.hud.sections.any()
            && !self.repair_alert.visible()
            && !player_hud::transport_hidden(ps);
        let rk = if paused { plx_media::route::cur_rk(ps) } else { String::new() };
        let position_ms = (self.model.playpos_ns.max(0) / 1_000_000) as u64;
        if !on {
            self.mray.pending = None;
        }
        if let Some(p) = &self.mray.pending {
            let got = match p.rx.try_recv() {
                Ok(r) => Some(r),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(MrayError::Failed)),
            };
            if let Some(r) = got {
                let p = self.mray.pending.take().expect("checked above");
                self.mray.model.deliver(&p.rk, p.position_ms, r, tick.ms);
            }
        }
        self.mray.model.motion.set_reduced(self.model.reduced_motion);
        let ask = self.mray.model.tick(Input { now: tick.ms, on, paused, shown, rk: &rk, position_ms });
        if let Some(a) = ask {
            let (tx, rx) = channel();
            self.mray.pending = Some(Pending { rk: a.rk.clone(), position_ms: a.position_ms, rx });
            fx.push(Fx::App(AppFx::Preferences(PreferenceCmd::MrayScene { item: a.rk, position_ms: a.position_ms, reply: tx })));
        }
        if self.mray.model.wants_fallback() {
            // no request: the cast the title page already holds
            let (cast, own) = own_cast(H::metadata(cx).current(), &[rk.as_str(), plx_media::route::cur_show_rk(ps)]);
            self.mray.own = own;
            self.mray.model.use_own_cast(cast, tick.ms);
        }
        let mut present = fx.present();
        self.mray.model.motion.step(*tick, &mut present);
        let m = &self.mray.model;
        if m.visible() && (m.focus_t(tick.ms) < 1.0 || (m.hint_visible(tick.ms) && m.hint_alpha(tick.ms) < 1.0)) {
            present.note(plx_machine::present::PresentEvent::Motion);
        }
    }

    /// M-Ray's keys, ahead of the transport's. `None` leaves the key to the player.
    pub(super) fn mray_key<H: AppLike>(
        &mut self, key: consts::Key, edge: Edge, now: u32, chapters: bool, fx: &mut Effects<'_, H>,
    ) -> Option<Handled> {
        use consts::Key;
        if !self.model.mray_on || self.mray.model.view() == View::None {
            return None;
        }
        if matches!(key, Key::Play | Key::Pause | Key::PlayPause) {
            // the resume hides it; the layer resets itself when the film runs again
            if edge == Edge::Down {
                self.mray.model.hide();
            }
            return None;
        }
        if self.mray.model.holds_focus() {
            let dir = match key {
                Key::Left { .. } => Some(Dir::Left),
                Key::Right { .. } => Some(Dir::Right),
                Key::Up => Some(Dir::Up),
                Key::Down => Some(Dir::Down),
                _ => None,
            };
            if let Some(dir) = dir {
                let moves_on_repeat = matches!(dir, Dir::Left | Dir::Right);
                if edge == Edge::Down || (edge == Edge::Repeat && moves_on_repeat) {
                    if self.mray.model.key(dir, now) == Keyed::ToTransport {
                        self.hud.nav.focus = GROUP_SCRUB;
                        Self::repair_focus(fx, GROUP_SCRUB);
                    }
                }
                return Some(Handled::Yes);
            }
            return match key {
                Key::Ok => {
                    if edge == Edge::Down {
                        if let Keyed::Person(id) = self.mray.model.press(now) {
                            if self.mray.model.own_cast() {
                                let at = if let Focus::Cast(i) = self.mray.model.focus { i } else { usize::MAX };
                                if let Some(o) = self.mray.own.get(at) {
                                    let arg = ContentArg::Person { sid: o.sid, key: o.key.clone(), guid: o.guid.clone(), name: o.name.clone(), thumb: o.thumb.clone() };
                                    fx.push(Fx::App(AppFx::Content(ContentReq::Present(arg))));
                                }
                            } else if let Ok(tmdb) = u32::try_from(id) {
                                fx.push(Fx::App(AppFx::Content(ContentReq::Present(ContentArg::RequestPerson { tmdb }))));
                            }
                        }
                    }
                    Some(Handled::Yes)
                }
                Key::Back if edge == Edge::Down => {
                    self.mray.model.back(now);
                    Some(Handled::Yes)
                }
                Key::Back => Some(Handled::Yes),
                _ => None,
            };
        }
        // Focus is on the transport: Up off its top row brings M-Ray back.
        if key == Key::Up && edge == Edge::Down && !self.hud.sections.any() {
            let group = self.hud.nav.focus;
            if self.travel_order(chapters).top() == Some(group) && self.mray.model.recall(now) {
                return Some(Handled::Yes);
            }
        }
        None
    }

    /// The top of everything the transport draws, where the dock and the trivia pill must stand clear.
    fn mray_hud_top<H: PlayerLike + crate::registry::MetadataLike>(&self, cx: &Cx<'_, H>) -> f32 {
        let g = self.hud_geometry(cx);
        [g.title, g.playbar, g.row, g.tab_row]
            .iter()
            .filter(|r| r.h > 0.0)
            .map(|r| r.y)
            .fold(SCR_H - MARGIN_Y - 200.0, f32::min)
            - 12.0
    }

    pub(super) fn draw_mray<H: PlayerLike + crate::registry::MetadataLike>(&self, f: &DrawFrame<'_, '_, H>, ps: &plx_media::route::PlaybackSession, now: u32) {
        let m = &self.mray.model;
        if !m.visible() {
            return;
        }
        let measure = f.measure;
        let p = f.painter;
        let sid = plx_media::route::cur_sid(ps).raw();
        let top = self.mray_hud_top(f.cx);
        let m_alpha = |i: usize| m.motion.alpha(i);

        let faces = m.faces();
        let order = m.tag_order();
        let loading = m.view() == View::Loading;
        let cast = m.cast();
        let tags_view = m.view() == View::Tags;

        // ---- sizes of the fixed pieces
        let dock_label = cstr(&plx_platform::i18n::msg::mray_dock());
        let dock_w = dock_width(measure, &dock_label, cast);
        let cast_n = cast.len().min(model::CAST_VISIBLE);
        let cast_w = (cast_n as f32 * model::CAST_STEP).max(dock_w);
        let trivia = m.trivia_now();
        let trivia_w = if loading { 560.0 } else { 760.0 };
        let trivia_lines = trivia.map(|t| wrap2(measure, &t.text, trivia_w - 160.0));
        let trivia_h = if loading { model::DOCK_H } else if trivia_lines.as_ref().is_some_and(|l| l.1.is_some()) { 104.0 } else { model::DOCK_H };
        let hint = hint_layout(measure);
        let z = model::layout_zones(top, model::Widths { dock: dock_w, cast: cast_w, trivia: trivia_w, trivia_h, hint: hint.width });

        // ---- tag placement
        let sizes: Vec<(Rect, (f32, f32))> = order
            .iter()
            .map(|&i| {
                let fc = faces[i];
                (model::face_rect(&fc.bbox), tag_size(measure, &fc.person))
            })
            .collect();
        let cast_zone = if m.cast_open() { z.cast_row } else { z.dock };
        let keep = [cast_zone, z.trivia, z.hint, z.hud];
        let tags = if tags_view { model::place_tags(&sizes, &keep) } else { Vec::new() };

        // ---- the dim around the focused face(s)
        let t = m.focus_t(now);
        let (prev, _) = m.focus_changed();
        let face_of = |f: Focus| -> Option<Rect> {
            let Focus::Tag(fi) = f else { return None };
            let at = order.iter().position(|x| *x == fi)?;
            Some(sizes[at].0)
        };
        let appear = m_alpha(0);
        if let Some(r) = face_of(m.focus) {
            dim_around(p, r, model::DIM_MAX * t * appear);
        }
        if t < 1.0 {
            if let Some(r) = face_of(prev) {
                dim_around(p, r, model::DIM_MAX * (1.0 - t) * appear);
            }
        }

        // ---- tags
        for (n, tag) in tags.iter().enumerate() {
            let fi = order[n];
            let person = &faces[fi].person;
            let focus = if m.focus == Focus::Tag(fi) { t } else if prev == Focus::Tag(fi) { 1.0 - t } else { 0.0 };
            let q = p.alpha(m_alpha(n)).translate(0.0, m.motion.rise(n));
            draw_tag(q, measure, tag.rect, person, sid, focus);
        }

        // ---- dock or cast row, trivia / loading pill
        let slot_dock = tags.len();
        if tags_view && !m.cast_open() || loading {
            let q = p.alpha(m_alpha(slot_dock)).translate(0.0, m.motion.rise(slot_dock));
            let focus = focus_amount(m, Focus::Dock, now);
            draw_dock(q, measure, z.dock, &dock_label, cast, sid, focus);
        } else if m.view() != View::None && !cast.is_empty() && (m.cast_open() || m.view() == View::Cast) {
            let q = p.alpha(m_alpha(slot_dock)).translate(0.0, m.motion.rise(slot_dock));
            draw_cast_row(q, measure, z.cast_row, cast, sid, m, now);
        }
        let slot_pill = slot_dock + 1;
        let q = p.alpha(m_alpha(slot_pill)).translate(0.0, m.motion.rise(slot_pill));
        if loading {
            draw_loading(q, measure, z.trivia, now);
        } else if let (Some(t), Some((l1, l2))) = (trivia, trivia_lines) {
            let focus = focus_amount(m, Focus::Trivia, now);
            draw_trivia(q, measure, z.trivia, t, &l1, l2.as_deref(), m.trivia().len(), m.trivia_index(), focus);
        }

        // ---- the key hint chip
        let ha = m.hint_alpha(now);
        if ha > 0.0 {
            draw_hint(p.alpha(ha * m_alpha(7)), measure, z.hint, &hint);
        }
    }
}

/// The title's own cast as the cast row's people, when the loaded page is the playing item (or,
/// for an episode, its show): the
/// actors with a headshot and something to open, in billing order, plus what opens each.
fn own_cast(detail: Option<&plx_data::metadata::Detail>, titles: &[&str]) -> (Vec<Person>, Vec<OwnPerson>) {
    let Some(d) = detail.filter(|d| titles.contains(&d.rk.as_str())) else { return (Vec::new(), Vec::new()) };
    d.cast
        .iter()
        .filter(|c| !c.thumb.is_empty() && !c.tag.is_empty() && !c.person_key().is_empty())
        .take(plx_plex::plex::mray::MAX_CAST)
        .map(|c| {
            let person = Person { tmdb: 0, name: c.tag.clone(), character: c.role.clone(), headshot: c.thumb.clone() };
            let open = OwnPerson { sid: d.sid, key: c.person_key(), guid: c.tag_key.clone(), name: c.tag.clone(), thumb: c.thumb.clone() };
            (person, open)
        })
        .unzip()
}

fn focus_amount(m: &Model, which: Focus, now: u32) -> f32 {
    let t = m.focus_t(now);
    if m.focus == which { t } else if m.focus_changed().0 == which { 1.0 - t } else { 0.0 }
}

fn glass(p: Painter, r: Rect, rad: f32, focus: f32) {
    let boost = theme::GLASS_RIM_LIGHT[3] - theme::GLASS_RIM[3];
    p.rect_rimmed(r, rad, theme::TAB_TRACK_TOP, theme::TAB_TRACK_BOT, theme::GLASS_RIM, boost);
    if focus > 0.0 {
        // brightness +0.18, no outline
        p.rrect(r, rad, rad, [1.0, 1.0, 1.0, 0.18 * focus]);
    }
}

/// The dim around a focused face: clear inside an ellipse about the face, darkening outward to
/// `a` in feathered bands, then flat to the screen edge.
fn dim_around(p: Painter, face: Rect, a: f32) {
    if a <= 0.004 {
        return;
    }
    const BANDS: usize = 8;
    let (ex, ey) = (face.w * 0.9 + 60.0, face.h * 0.75 + 60.0);
    let base = Rect::new(face.cx() - ex, face.cy() - ey, ex * 2.0, ey * 2.0);
    let step = 36.0;
    let col = |k: usize| [BLACK[0], BLACK[1], BLACK[2], a * (k as f32 + 1.0) / BANDS as f32];
    for k in 0..BANDS {
        let outer = base.inset(-(k as f32 + 1.0) * step);
        p.rring(outer, outer.w.min(outer.h) * 0.5, step, col(k));
    }
    let edge = base.inset(-(BANDS as f32) * step);
    let full = [BLACK[0], BLACK[1], BLACK[2], a];
    p.rrect(Rect::new(0.0, 0.0, SCR_W, edge.y.max(0.0)), 0.0, 0.0, full);
    p.rrect(Rect::new(0.0, edge.y + edge.h, SCR_W, (SCR_H - edge.y - edge.h).max(0.0)), 0.0, 0.0, full);
    p.rrect(Rect::new(0.0, edge.y, edge.x.max(0.0), edge.h), 0.0, 0.0, full);
    p.rrect(Rect::new(edge.x + edge.w, edge.y, (SCR_W - edge.x - edge.w).max(0.0), edge.h), 0.0, 0.0, full);
}

fn headshot(p: Painter, r: Rect, sid: u16, person: &Person) {
    widgets::card(p, r, Art::Person { sid, key: &person.headshot, res: HEAD_RES }, r.w * 0.5, false, 1.0, 0.0);
}

fn tag_size(m: &dyn Measure, person: &Person) -> (f32, f32) {
    let name = m.width_str(&person.name, theme::size::BODY, true);
    let role = m.width_str(&person.character, theme::size::CAPTION, false);
    (PAD + AVATAR + 14.0 + name.max(role).min(300.0) + 24.0, model::TAG_H)
}

fn draw_tag(p: Painter, m: &dyn Measure, r: Rect, person: &Person, sid: u16, focus: f32) {
    let r = r.scaled(1.0 + 0.04 * focus).translate_y(-model::FOCUS_LIFT * focus);
    glass(p, r, r.h * 0.5, focus);
    let av = Rect::new(r.x + PAD, r.cy() - AVATAR * 0.5, AVATAR, AVATAR);
    headshot(p, av, sid, person);
    let tx = av.x + AVATAR + 14.0;
    let budget = r.x + r.w - 20.0 - tx;
    let name = m.fit_line(&person.name, budget, theme::size::BODY, true);
    let has_role = !person.character.is_empty();
    let ny = if has_role { r.cy() - 28.0 } else { plx_gfx::text::text_vcenter_y(theme::size::BODY, 1, r.cy()) };
    p.text(name.as_ptr(), tx, ny, theme::size::BODY, theme::TEXT_PRIMARY, 0, 1);
    if has_role {
        let role = m.fit_line(&person.character, budget, theme::size::CAPTION, false);
        p.text(role.as_ptr(), tx, r.cy() + 4.0, theme::size::CAPTION, theme::TEXT_SECONDARY, 0, 0);
    }
}

fn dock_width(m: &dyn Measure, label: &CString, cast: &[Person]) -> f32 {
    let stack = 36.0 + 22.0 * (cast.len().min(3).saturating_sub(1)) as f32;
    let people = 28.0 + 12.0;
    let more = cast.len().saturating_sub(3);
    let more_w = if more > 0 { 12.0 + m.width_str(&format!("+{more}"), theme::size::CAPTION, false) } else { 0.0 };
    20.0 + people + m.width(label, theme::size::BODY, true) + 14.0 + stack + more_w + 24.0
}

fn draw_dock(p: Painter, m: &dyn Measure, r: Rect, label: &CString, cast: &[Person], sid: u16, focus: f32) {
    let r = r.scaled(1.0 + 0.04 * focus).translate_y(-model::FOCUS_LIFT * focus);
    glass(p, r, r.h * 0.5, focus);
    let mut x = r.x + 20.0;
    plx_ui::icons::draw(p, plx_ui::icons::Icon::Crowd, Rect::new(x, r.cy() - 14.0, 28.0, 28.0), theme::TEXT_SECONDARY);
    x += 28.0 + 12.0;
    p.text(label.as_ptr(), x, plx_gfx::text::text_vcenter_y(theme::size::BODY, 1, r.cy()), theme::size::BODY, theme::TEXT_PRIMARY, 0, 1);
    let lw = m.width(label, theme::size::BODY, true);
    let sx = x + lw + 14.0;
    for (i, person) in cast.iter().take(3).enumerate() {
        headshot(p, Rect::new(sx + 22.0 * i as f32, r.cy() - 18.0, 36.0, 36.0), sid, person);
    }
    let more = cast.len().saturating_sub(3);
    if more > 0 {
        let s = cstr(&format!("+{more}"));
        let ex = sx + 36.0 + 22.0 * (cast.len().min(3).saturating_sub(1)) as f32 + 12.0;
        p.text(s.as_ptr(), ex, plx_gfx::text::text_vcenter_y(theme::size::CAPTION, 0, r.cy()), theme::size::CAPTION, theme::TEXT_SECONDARY, 0, 0);
    }
}

fn draw_cast_row(p: Painter, m: &dyn Measure, r: Rect, cast: &[Person], sid: u16, model_: &Model, now: u32) {
    let y = r.y + 40.0 + (model::DOCK_H - model::CAST_R) * 0.5;
    let t = model_.focus_t(now);
    let prev = model_.focus_changed().0;
    let first = model::cast_first(if let Focus::Cast(i) = model_.focus { i } else { 0 });
    for (i, person) in cast.iter().enumerate().skip(first).take(model::CAST_VISIBLE) {
        let f = if model_.focus == Focus::Cast(i) { t } else if prev == Focus::Cast(i) { 1.0 - t } else { 0.0 };
        let base = Rect::new(r.x + (i - first) as f32 * model::CAST_STEP, y, model::CAST_R, model::CAST_R);
        let rr = base.scaled(1.0 + 0.12 * f).translate_y(-model::FOCUS_LIFT * f);
        headshot(p, rr, sid, person);
        if f > 0.0 {
            p.rrect(rr, rr.w * 0.5, rr.w * 0.5, [1.0, 1.0, 1.0, 0.18 * f]);
        }
    }
    if let Focus::Cast(i) = model_.focus {
        if let Some(person) = cast.get(i) {
            let line = if person.character.is_empty() { person.name.clone() } else { format!("{} · {}", person.name, person.character) };
            let s = m.fit_line(&line, 900.0, theme::size::BODY, true);
            let lw = m.width(&s, theme::size::BODY, true);
            let pill = Rect::new(r.x, r.y - 6.0, lw + 40.0, 48.0);
            glass(p, pill, pill.h * 0.5, 0.0);
            p.text(s.as_ptr(), pill.x + 20.0, plx_gfx::text::text_vcenter_y(theme::size::BODY, 1, pill.cy()), theme::size::BODY, theme::TEXT_PRIMARY, 0, 1);
        }
    }
}

fn draw_loading(p: Painter, m: &dyn Measure, r: Rect, now: u32) {
    glass(p, r, r.h * 0.5, 0.0);
    let s = plx_platform::i18n::msg::mray_finding_c();
    let budget = r.w - 40.0 - Spinner::inline_gutter() - 20.0;
    let line = m.fit_line(&s.to_string_lossy(), budget, theme::size::BODY, false);
    let x = r.x + 28.0;
    // placeholder-exempt: an inline busy NOTE beside one line of pill text, not a content stand-in
    Spinner::leading(x, r.cy()).phase(now).tint(theme::TEXT_SECONDARY).draw(&Env::inert(), p);
    p.text(line.as_ptr(), x + Spinner::inline_gutter(), plx_gfx::text::text_vcenter_y(theme::size::BODY, 0, r.cy()), theme::size::BODY, theme::TEXT_PRIMARY, 0, 0);
}

/// Two lines at most: the second is cut with an ellipsis.
fn wrap2(m: &dyn Measure, text: &str, budget: f32) -> (std::rc::Rc<std::ffi::CStr>, Option<std::rc::Rc<std::ffi::CStr>>) {
    let size = theme::size::CAPTION;
    let mut first = String::new();
    let mut rest = text;
    for (i, w) in text.split_inclusive(' ').enumerate() {
        let next = format!("{first}{w}");
        if i > 0 && m.width_str(next.trim_end(), size, false) > budget {
            break;
        }
        first = next;
        rest = &text[first.len()..];
    }
    let l1 = m.fit_line(first.trim_end(), budget, size, false);
    let l2 = (!rest.is_empty()).then(|| m.fit_line(rest.trim(), budget, size, false));
    (l1, l2)
}

#[allow(clippy::too_many_arguments)]
fn draw_trivia(
    p: Painter, _m: &dyn Measure, r: Rect, t: &plx_plex::plex::mray::Trivia,
    l1: &std::ffi::CStr, l2: Option<&std::ffi::CStr>, n: usize, at: usize, focus: f32,
) {
    let r = r.scaled(1.0 + 0.04 * focus).translate_y(-model::FOCUS_LIFT * focus);
    glass(p, r, 36.0_f32.min(r.h * 0.5), focus);
    let bulb = Rect::new(r.x + 24.0, r.cy() - 14.0, 28.0, 28.0);
    plx_ui::icons::draw(p, plx_ui::icons::Icon::Bulb, bulb, theme::TEXT_SECONDARY);
    let x = bulb.x + 28.0 + 18.0;
    let sz = theme::size::CAPTION;
    match l2 {
        Some(l2) => {
            p.text(l1.as_ptr(), x, r.cy() - 28.0, sz, theme::TEXT_PRIMARY, 0, 0);
            p.text(l2.as_ptr(), x, r.cy() + 2.0, sz, theme::TEXT_PRIMARY, 0, 0);
        }
        None => {
            p.text(l1.as_ptr(), x, plx_gfx::text::text_vcenter_y(sz, 0, r.cy()), sz, theme::TEXT_PRIMARY, 0, 0);
        }
    }
    // source badge, then the pager dots
    let b = Rect::new(r.x + r.w - 24.0 - 32.0, r.cy() - 16.0, 32.0, 32.0);
    p.rring(b, 16.0, 1.5, theme::TEXT_SECONDARY);
    let letter = match t.source {
        Source::Wikipedia => plx_platform::i18n::msg::mray_badge_wikipedia_c(),
        Source::Fandom => plx_platform::i18n::msg::mray_badge_fandom_c(),
    };
    p.text(letter.as_ptr(), b.x + 16.0, plx_gfx::text::text_vcenter_y(theme::size::MICRO, 1, b.cy()), theme::size::MICRO, theme::TEXT_PRIMARY, 1, 1);
    if n > 1 {
        for i in 0..n.min(4) {
            let c = if i == at { theme::TEXT_PRIMARY } else { theme::TEXT_TERTIARY };
            let d = Rect::new(b.x - 20.0 - 14.0 * (n.min(4) - i) as f32, r.cy() - 4.0, 8.0, 8.0);
            p.rrect(d, 4.0, 4.0, c);
        }
    }
}

struct HintLayout {
    width: f32,
    word: CString,
}

/// Glyph steps of the hint: move, then OK to a person, then Back to hide. No words, as the house style asks.
const HINT_GLYPH: f32 = 32.0;

fn hint_layout(m: &dyn Measure) -> HintLayout {
    let word = cstr("M-Ray");
    let sz = theme::size::CAPTION;
    let width = 24.0 + m.width(&word, sz, true) + 24.0 + HINT_GLYPH + 26.0 + 2.0 * (HINT_GLYPH + 18.0 + HINT_GLYPH) + 26.0 + 24.0;
    HintLayout { width, word }
}

fn draw_hint(p: Painter, m: &dyn Measure, r: Rect, h: &HintLayout) {
    use plx_ui::icons::{draw, Icon};
    glass(p, r, r.h * 0.5, 0.0);
    let sz = theme::size::CAPTION;
    let cy = r.cy();
    let mut x = r.x + 24.0;
    p.text(h.word.as_ptr(), x, plx_gfx::text::text_vcenter_y(sz, 1, cy), sz, theme::TEXT_PRIMARY, 0, 1);
    x += m.width(&h.word, sz, true) + 24.0;
    let g = |x: f32| Rect::new(x, cy - HINT_GLYPH * 0.5, HINT_GLYPH, HINT_GLYPH);
    draw(p, Icon::Dpad, g(x), theme::TEXT_PRIMARY);
    x += HINT_GLYPH + 26.0;
    for (from, to) in [(Icon::Select, Icon::User), (Icon::Undo, Icon::EyeSlash)] {
        draw(p, from, g(x), theme::TEXT_PRIMARY);
        draw(p, Icon::Chevron, Rect::new(x + HINT_GLYPH + 2.0, cy - 9.0, 18.0, 18.0), theme::TEXT_SECONDARY);
        draw(p, to, g(x + HINT_GLYPH + 18.0), theme::TEXT_PRIMARY);
        x += 2.0 * HINT_GLYPH + 18.0 + 26.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plx_appkit::mray::Input;
    use plx_machine::machine::{Host, InputOwner, InstanceId, MachineId, Tick};
    use plx_plex::plex::mray::{Face, FaceBox, Phase};

    struct TestHost;
    impl Host for TestHost {
        type Arg = plx_ui::fixture::FixtureArg;
        type Fx = AppFx;
        type Msg = crate::registry::AppMsg;
        type Elem = u32;
        type Views<'a> = &'a plx_media::route::PlaybackSession;
        type Init = plx_ui::fixture::FixtureArg;
        type Memory = crate::registry::PageMemory;
    }
    impl PlayerLike for TestHost {
        fn session<'a>(cx: &Cx<'a, Self>) -> &'a plx_media::route::PlaybackSession { cx.views }
    }
    thread_local! {
        static STORE: std::cell::UnsafeCell<plx_data::stores::metadata::MetadataStore> =
            std::cell::UnsafeCell::new(plx_data::stores::metadata::MetadataStore::default());
    }
    impl crate::registry::MetadataLike for TestHost {
        fn metadata<'a>(_cx: &Cx<'a, Self>) -> plx_data::metadata::MetadataView<'a> {
            STORE.with(|c| unsafe { &mut *c.get() }.view())
        }
    }

    fn person(id: u64) -> Person {
        Person { tmdb: id, name: format!("P{id}"), character: "C".into(), headshot: format!("/p{id}.jpg") }
    }
    fn scene(faces: u64, cast: u64) -> Scene {
        Scene {
            phase: Phase::Ready,
            faces: (0..faces)
                .map(|i| Face { person: person(10 + i), confidence: 0.9, bbox: FaceBox { x: 0.1 + 0.2 * i as f32, y: 0.3, w: 0.08, h: 0.14 } })
                .collect(),
            cast: (100..100 + cast).map(person).collect(),
            trivia: vec![],
        }
    }
    /// A page whose layer shows `s`, as it would after the pause delay and the service's reply.
    fn shown(s: Scene) -> PlayerScreen {
        let mut page = PlayerScreen::new(EntryId(1), plx_appkit::player_hud::loaded::classic_for_test());
        page.model.mray_on = true;
        let at = |now| Input { now, on: true, paused: true, shown: true, rk: "7", position_ms: 5_000 };
        page.mray.model.tick(at(0));
        assert!(page.mray.model.tick(at(model::DELAY_MS)).is_some());
        page.mray.model.deliver("7", 5_000, Ok(s), model::DELAY_MS + 10);
        page
    }
    fn press(page: &mut PlayerScreen, key: consts::Key, now: u32) -> (Option<Handled>, Vec<AppFx>) {
        let mut out = Vec::new();
        let mut present = plx_machine::present::Present::new();
        let r = page.mray_key(key, Edge::Down, now, false, &mut Effects::<TestHost>::new(&mut out, MachineId::Instance(InstanceId(1)), &mut present));
        (r, out.into_iter().filter_map(|e| match e.fx { Fx::App(a) => Some(a), _ => None }).collect())
    }

    #[test]
    fn the_titles_own_cast_keeps_billing_order_and_drops_people_without_a_headshot_or_an_id() {
        let cast = |tag: &str, thumb: &str, id: i64| plx_data::metadata::Cast { tag: tag.into(), role: format!("as {tag}"), thumb: thumb.into(), id, tag_key: String::new() };
        let d = plx_data::metadata::Detail {
            rk: "7".into(),
            cast: vec![cast("A", "/a.jpg", 1), cast("B", "", 2), cast("C", "/c.jpg", 0), cast("D", "/d.jpg", 4)],
            ..Default::default()
        };
        let (people, open) = own_cast(Some(&d), &["7"]);
        assert_eq!(people.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["A", "D"]);
        assert_eq!(open.iter().map(|o| o.key.as_str()).collect::<Vec<_>>(), ["1", "4"]);
        assert!(own_cast(Some(&d), &["8", ""]).0.is_empty(), "another title's page is not this title's cast");
        assert!(own_cast(None, &["7"]).0.is_empty());
        assert_eq!(own_cast(Some(&d), &["9", "7"]).0.len(), 2, "an episode falls back on its show's cast");
    }

    #[test]
    fn plugin_off_asks_for_nothing() {
        let _g = plx_base::testlock::serial();
        let ps = plx_media::route::PlaybackSession::IDLE;
        let mut page = PlayerScreen::new(EntryId(1), plx_appkit::player_hud::loaded::classic_for_test());
        page.model.paused = true;
        let mut out = Vec::new();
        let mut present = plx_machine::present::Present::new();
        let cx = Cx::<TestHost> { views: &ps, tick: Tick::default(), measure: &plx_ui::fixture::FixtureMeasure, focus: Default::default(), press: Default::default(), owner: InputOwner::Entry(EntryId(1)) };
        for ms in [0, 1000, 1500, 5000] {
            let tick = Tick { ms, dt_us: 16_000 };
            page.step_mray(&tick, &cx, &mut Effects::new(&mut out, MachineId::Instance(InstanceId(1)), &mut present));
        }
        assert!(out.is_empty(), "no request, no focus move, nothing at all");
        assert!(page.mray.dormant());
        let (r, fx) = press(&mut page, consts::Key::Ok, 6000);
        assert!(r.is_none() && fx.is_empty(), "keys stay the player's");
    }

    #[test]
    fn ok_on_a_tag_opens_that_persons_page_and_focus_stays_for_the_return() {
        let mut page = shown(scene(2, 4));
        let focus = page.mray.model.focus;
        let (r, fx) = press(&mut page, consts::Key::Ok, 2000);
        assert_eq!(r, Some(Handled::Yes));
        assert!(matches!(fx.as_slice(), [AppFx::Content(ContentReq::Present(ContentArg::RequestPerson { tmdb: 10 | 11 }))]));
        // the page underneath is untouched, so Back from the person page lands on the same tag
        assert_eq!(page.mray.model.focus, focus);
        assert!(page.mray.model.holds_focus());
    }

    #[test]
    fn down_hands_focus_to_the_transport() {
        let mut page = shown(scene(1, 4));
        press(&mut page, consts::Key::Down, 2000);
        let (_, fx) = press(&mut page, consts::Key::Down, 2010);
        assert!(fx.is_empty());
        assert_eq!(page.hud.nav.focus, GROUP_SCRUB);
        assert_eq!(page.mray.model.focus, Focus::Transport);
    }

    #[test]
    fn back_hides_once_then_belongs_to_the_player() {
        let mut page = shown(scene(1, 4));
        assert_eq!(press(&mut page, consts::Key::Back, 2000).0, Some(Handled::Yes));
        assert!(page.mray.model.is_hidden());
        assert_eq!(press(&mut page, consts::Key::Back, 2100).0, None);
    }

    #[test]
    fn play_hides_it_without_taking_the_key() {
        let mut page = shown(scene(1, 4));
        assert_eq!(press(&mut page, consts::Key::PlayPause, 2000).0, None);
        assert!(page.mray.model.is_hidden());
    }
}
