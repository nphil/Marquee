//! **M-Ray on the player page**: the pause screen's name tags, Cast dock and trivia pill.
//!
//! The pure half (when to ask, placement, focus, motion, cache) is `plx_appkit::mray`; this file
//! feeds it from the page and paints it. It is a layer of [`PlayerScreen`], not a focus group of the
//! engine: while it holds focus it answers the keys first (`mray_key`) and the transport shows no
//! focus of its own; its pointer stops are registered over the transport's (`record_mray_stops`).
//! Off, it costs one boolean per frame on the pause screen and one look a half second at the title
//! playing (`Prepare`).
//!
//! Flat translucent glass, not the backdrop glass: the video plane's frame is not readable by the
//! compositor, so the pills are one flat fill ([`theme::MRAY_GLASS`]) under the glass rim.

use std::cell::RefCell;
use std::ffi::CString;
use std::os::raw::{c_int, c_uint};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use plx_appkit::mray::{self as model, Dir, Focus, Input, Keyed, Model, View};
use plx_data::metadata::{Cast, Detail};
use plx_plex::plex::mray::{Keyframe, MrayError, Person, Scene, Source, MAX_CAST, MAX_TRIVIA};
use plx_machine::machine::Measure;
use plx_ui::consts::{MARGIN_X, MARGIN_Y, SCR_H, SCR_W};
use plx_ui::widgets::{self, Art, Spinner};
use plx_ui::{theme, Env, Painter, Rect, View as _};

use super::*;
use crate::registry::{ContentArg, ContentReq, PreferenceCmd};

struct Pending {
    rk: String,
    position_ms: u64,
    rx: Receiver<Result<Scene, MrayError>>,
}

/// A title has played this long before the service is told to prepare it.
const PREPARE_AFTER_MS: u32 = 5000;
/// How often the title playing is looked at.
const PREPARE_LOOK_MS: u32 = 500;

/// Once per title, a few seconds into playback, the service is asked to get the title ready; and
/// again when a conversion starts over (a seek), which moves the keyframe it is told about.
#[derive(Default)]
struct Prepare {
    rk: String,
    since: u32,
    /// The keyframe the last request carried; `None` while the title has had none.
    sent: Option<Option<Keyframe>>,
    next_look: u32,
}

impl Prepare {
    fn due(&mut self, rk: &str, kf: Option<Keyframe>, now: u32) -> bool {
        if rk != self.rk {
            self.rk.clear();
            self.rk.push_str(rk);
            self.since = now;
            self.sent = None;
        }
        let news = self.sent.map_or(true, |last| kf.is_some() && last != kf);
        let due = news && !rk.is_empty() && now.saturating_sub(self.since) >= PREPARE_AFTER_MS;
        if due {
            self.sent = Some(kf);
        }
        due
    }
}

/// Where the tags went, with what that was decided from: the search runs once a scene, again only
/// when a face's tag or a piece to stand clear of changes.
#[derive(Default)]
struct Placed {
    faces: Vec<(Rect, (f32, f32))>,
    keep: Vec<Rect>,
    tags: Vec<model::Tag>,
}

impl Placed {
    fn of(&mut self, faces: Vec<(Rect, (f32, f32))>, keep: Vec<Rect>) -> &[model::Tag] {
        if self.faces != faces || self.keep != keep {
            self.tags = model::place_tags(&faces, &keep);
            (self.faces, self.keep) = (faces, keep);
        }
        &self.tags
    }
}

pub struct Layer {
    pub model: Model,
    placed: RefCell<Placed>,
    pending: Option<Pending>,
    prepare: Prepare,
    /// The pressable pieces the last frame drew: element and rect.
    stops: Vec<(u32, Rect)>,
}

impl Layer {
    pub fn new() -> Self {
        Self { model: Model::new(false), placed: RefCell::default(), pending: None, prepare: Prepare::default(), stops: Vec::new() }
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

/// M-Ray's pointer elements, clear of every transport range.
const ELEM_BASE: u32 = 0x2000;
const ELEM_DOCK: u32 = ELEM_BASE + 8;
const ELEM_TRIVIA: u32 = ELEM_BASE + 9;
const ELEM_NAME: u32 = ELEM_BASE + 10;
const ELEM_CAST: u32 = ELEM_BASE + 16;
const ELEM_END: u32 = ELEM_CAST + MAX_CAST as u32;

/// The piece a click on `elem` means.
fn elem_focus(elem: u32) -> Option<Focus> {
    match elem {
        ELEM_DOCK => Some(Focus::Dock),
        ELEM_TRIVIA => Some(Focus::Trivia),
        e if (ELEM_BASE..ELEM_DOCK).contains(&e) => Some(Focus::Tag((e - ELEM_BASE) as usize)),
        e if (ELEM_NAME..ELEM_NAME + model::MAX_NAMES as u32).contains(&e) => Some(Focus::Name((e - ELEM_NAME) as usize)),
        e if (ELEM_CAST..ELEM_END).contains(&e) => Some(Focus::Cast((e - ELEM_CAST) as usize)),
        _ => None,
    }
}

pub(super) fn is_elem(elem: u32) -> bool {
    (ELEM_BASE..ELEM_END).contains(&elem)
}

const AVATAR: f32 = 64.0;
const PAD: f32 = 12.0;
const HEAD_RES: (c_int, c_int) = (192, 192);
/// The focused circle grows and lifts this much; the others in a focused row step back.
const CIRCLE_GROW: f32 = 0.22;
const CIRCLE_LIFT: f32 = 8.0;
const CIRCLE_REST_DIM: f32 = 0.3;
const TRIVIA_W: f32 = 760.0;
/// Left of the text: the bulb and its air.
pub(super) const TRIVIA_LEAD: f32 = 70.0;
/// Right of the text: the pager's dots and their air.
const TRIVIA_TAIL: f32 = 24.0 + MAX_TRIVIA as f32 * PAGER_STEP - (PAGER_STEP - PAGER_DOT) + 24.0;
const TRIVIA_TEXT_W: f32 = TRIVIA_W - TRIVIA_LEAD - TRIVIA_TAIL;
const PAGER_DOT: f32 = 8.0;
const PAGER_STEP: f32 = 14.0;
pub(super) const TRIVIA_LINE: f32 = 30.0;
/// The source line under the text, and the site's mark on it.
const TRIVIA_SOURCE: f32 = 34.0;
const SOURCE_MARK: f32 = 20.0;

fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

/// The detail page's cast, when it is the playing item's (or, for an episode, its show's).
fn credits<'a>(detail: Option<&'a Detail>, titles: &[&str]) -> Option<&'a Detail> {
    detail.filter(|d| titles.contains(&d.rk.as_str()))
}

/// The title's own cast as the cast row's people: the actors with a headshot and something to
/// open, in billing order.
fn own_cast(detail: Option<&Detail>, titles: &[&str]) -> Vec<Person> {
    let Some(d) = credits(detail, titles) else { return Vec::new() };
    d.cast
        .iter()
        .filter(|c| !c.thumb.is_empty() && !c.tag.is_empty() && !c.person_key().is_empty())
        .take(MAX_CAST)
        .map(|c| Person { tmdb: 0, name: c.tag.clone(), character: c.role.clone(), headshot: c.thumb.clone(), mentioned: false })
        .collect()
}

/// The title's own credit for the person called `name`, with something Plex's person page opens.
fn own_credit<'a>(detail: Option<&'a Detail>, titles: &[&str], name: &str) -> Option<(&'a Detail, &'a Cast)> {
    let d = credits(detail, titles)?;
    d.cast.iter().find(|c| c.tag == name && !c.person_key().is_empty()).map(|c| (d, c))
}

/// The page `person` opens: the Requests person page while Seerr is set up and the service named
/// them, else Plex's own person page where the title credits them, else none.
fn person_page(person: &Person, seerr: bool, detail: Option<&Detail>, titles: &[&str]) -> Option<ContentArg> {
    if let Some(tmdb) = u32::try_from(person.tmdb).ok().filter(|&id| seerr && id > 0) {
        return Some(ContentArg::RequestPerson { tmdb });
    }
    let (d, c) = own_credit(detail, titles, &person.name)?;
    Some(ContentArg::Person { sid: d.sid, key: c.person_key(), guid: c.tag_key.clone(), name: c.tag.clone(), thumb: c.thumb.clone() })
}

impl PlayerScreen {
    /// M-Ray is up and its entrance over: what a scripted capture waits for before its first key.
    pub fn mray_settled(&self) -> bool {
        self.mray.model.view() != View::None && !self.mray.model.motion.animating()
    }

    /// Tells the service which title is playing, once, a few seconds in.
    fn mray_prepare<H: PlayerLike>(&mut self, now: u32, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) {
        let p = &mut self.mray.prepare;
        if now < p.next_look {
            return;
        }
        p.next_look = now.saturating_add(PREPARE_LOOK_MS);
        let ps = H::session(cx);
        if !plx_media::player::is_playing(ps)
            || plx_media::route::is_preview(ps)
            || !matches!(plx_media::route::cur_kind(ps), "movie" | "episode")
        {
            return;
        }
        let rk = plx_media::route::cur_rk(ps);
        let kf = plx_media::player::conversion_keyframe(ps);
        if p.due(&rk, kf, now) {
            // the app drops it unless the plugin is on and linked
            fx.push(Fx::App(AppFx::Preferences(PreferenceCmd::MrayPrepare { item: rk, kf })));
        }
    }

    /// One frame of the layer: poll the reply, run the model, step the motion.
    pub(super) fn step_mray<H: PlayerLike + crate::registry::MetadataLike>(
        &mut self, tick: &plx_machine::machine::Tick, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>,
    ) {
        self.mray_prepare(tick.ms, cx, fx);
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
        // face boxes are relative to the film's picture, wherever the picture mode puts it
        let v = plx_media::player::video_viewport(SCR_W as i32, SCR_H as i32);
        let picture = Rect::new(v.x as f32, v.y as f32, v.width as f32, v.height as f32);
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
        let ask = self.mray.model.tick(Input { now: tick.ms, on, paused, shown, rk: &rk, position_ms, picture });
        if let Some(a) = ask {
            let (tx, rx) = channel();
            self.mray.pending = Some(Pending { rk: a.rk.clone(), position_ms: a.position_ms, rx });
            let kf = plx_media::player::conversion_keyframe(ps);
            fx.push(Fx::App(AppFx::Preferences(PreferenceCmd::MrayScene { item: a.rk, position_ms: a.position_ms, kf, reply: tx })));
        }
        if self.mray.model.wants_fallback() {
            // no request: the cast the title page already holds
            let cast = own_cast(H::metadata(cx).current(), &[rk.as_str(), plx_media::route::cur_show_rk(ps)]);
            self.mray.model.use_own_cast(cast, tick.ms);
        }
        if let Some(id) = self.mray.model.reading() {
            self.mray_card.card.seen(id);
        }
        if let Some(id) = self.mray.model.take_read(tick.ms) {
            self.mray_card.card.pause_showed(id, tick.ms);
            fx.push(Fx::App(AppFx::Preferences(PreferenceCmd::MrayShown { ids: vec![id] })));
        }
        let mut present = fx.present();
        self.mray.model.motion.step(*tick, &mut present);
        if self.mray.model.fading(tick.ms) {
            present.note(plx_machine::present::PresentEvent::Motion);
        }
    }

    fn open_person<H: AppLike>(&self, ps: &plx_media::route::PlaybackSession, meta: plx_data::metadata::MetadataView<'_>, fx: &mut Effects<'_, H>) {
        let Some(person) = self.mray.model.focused_person() else { return };
        let rk = plx_media::route::cur_rk(ps);
        let titles = [rk.as_str(), plx_media::route::cur_show_rk(ps)];
        if let Some(arg) = person_page(person, self.model.mray_seerr, meta.current(), &titles) {
            fx.push(Fx::App(AppFx::Content(ContentReq::Present(arg))));
        }
    }

    /// Focus was handed down from M-Ray: it lands on the progress bar.
    fn focus_scrub<H: AppLike>(&mut self, fx: &mut Effects<'_, H>) {
        self.hud.nav.focus = GROUP_SCRUB;
        Self::repair_focus(fx, GROUP_SCRUB);
    }

    /// M-Ray's keys, ahead of the transport's. `None` leaves the key to the player.
    pub(super) fn mray_key<H: AppLike>(
        &mut self, ps: &plx_media::route::PlaybackSession, key: consts::Key, edge: Edge, now: u32,
        meta: plx_data::metadata::MetadataView<'_>, fx: &mut Effects<'_, H>,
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
                if (edge == Edge::Down || (edge == Edge::Repeat && moves_on_repeat))
                    && self.mray.model.key(dir, now) == Keyed::ToTransport
                {
                    self.focus_scrub(fx);
                }
                return Some(Handled::Yes);
            }
            return match key {
                Key::Ok => {
                    if edge == Edge::Down && self.mray.model.press(now) == Keyed::Person {
                        self.open_person(ps, meta, fx);
                    }
                    Some(Handled::Yes)
                }
                Key::Back => {
                    if edge == Edge::Down && self.mray.model.back(now) {
                        self.focus_scrub(fx);
                    }
                    Some(Handled::Yes)
                }
                _ => None,
            };
        }
        // Focus is on the transport: Up off its top row enters M-Ray.
        (key == Key::Up
            && edge == Edge::Down
            && !self.hud.sections.any()
            && self.on_top_row(plx_appkit::chapters_panel::has_chapters(meta))
            && self.mray.model.recall(now))
        .then_some(Handled::Yes)
    }

    fn on_top_row(&self, chapters: bool) -> bool {
        self.travel_order(chapters).top() == Some(self.hud.nav.focus)
    }

    /// One Up from the transport's top row enters M-Ray; from the progress bar or below, two.
    fn ups_to_enter(&self, chapters: bool) -> u8 {
        if self.on_top_row(chapters) { 1 } else { 2 }
    }

    /// A pointer click on one of M-Ray's stops.
    pub(super) fn mray_click<H: AppLike>(
        &mut self, ps: &plx_media::route::PlaybackSession, elem: u32, now: u32,
        meta: plx_data::metadata::MetadataView<'_>, fx: &mut Effects<'_, H>,
    ) {
        let Some(focus) = elem_focus(elem) else { return };
        self.mray.model.point(focus, now);
        if self.mray.model.press(now) == Keyed::Person {
            self.open_person(ps, meta, fx);
        }
    }

    /// Registers what the last [`Self::draw_mray`] drew, over the transport's stops.
    pub(super) fn record_mray_stops<H: PlayerLike>(&self, f: &mut DrawFrame<'_, '_, H>) {
        if !f.records_stops() || self.repair_alert.visible() {
            return;
        }
        for &(elem, rect) in &self.mray.stops {
            f.stop(
                Painter::root(),
                Stop {
                    key: FocusKey { entry: self.entry, elem },
                    rect,
                    rest_rect: rect,
                    clip: Rect::FULL,
                    hover: Hover::Ignore,
                    activate: Activate::Direct,
                },
            );
        }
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

    /// The spotlight on the focused tag's face: drawn over the picture only, under the captions and
    /// the transport.
    pub(super) fn draw_mray_dim<H: Host>(&self, f: &DrawFrame<'_, '_, H>, now: u32) {
        let m = &self.mray.model;
        if !m.visible() {
            return;
        }
        let faces = m.faces();
        let t = m.focus_t(now);
        for (focus, amount) in [(m.focus, t), (m.focus_changed().0, 1.0 - t)] {
            let Focus::Tag(i) = focus else { continue };
            let Some(face) = faces.get(i) else { continue };
            let r = model::face_rect(&face.bbox, m.picture());
            let a = model::DIM_MAX * amount * m.motion.alpha(i.min(model::P_DOCK - 1));
            dim_around(f.painter, model::visible_face(r).unwrap_or(r), a);
        }
    }

    pub(super) fn draw_mray<H: PlayerLike + crate::registry::MetadataLike>(&mut self, f: &DrawFrame<'_, '_, H>, ps: &plx_media::route::PlaybackSession, now: u32) {
        let mut stops = std::mem::take(&mut self.mray.stops);
        stops.clear();
        if self.mray.model.visible() {
            let names = self.paint_mray(f, ps, now, &mut stops);
            self.mray.model.set_names(names, now);
        }
        self.mray.stops = stops;
    }

    fn paint_mray<H: PlayerLike + crate::registry::MetadataLike>(
        &self, f: &DrawFrame<'_, '_, H>, ps: &plx_media::route::PlaybackSession, now: u32, stops: &mut Vec<(u32, Rect)>,
    ) -> usize {
        let m = &self.mray.model;
        let measure = f.measure;
        let p = f.painter;
        let sid = plx_media::route::cur_sid(ps).raw();
        let wanted = m.motion.wanted();
        let alpha = |i: usize| m.motion.alpha(i);
        let piece = |i: usize| p.alpha(m.motion.alpha(i)).translate(0.0, m.motion.rise(i));
        let pressable = |i: usize| wanted & (1 << i) != 0;

        let faces = m.faces();
        let order = m.tag_order();
        let cast = m.cast();
        let off_screen = m.off_screen();

        // ---- sizes of the fixed pieces
        let dock_label = cstr(&plx_platform::i18n::msg::mray_dock());
        let dock_w = if cast.is_empty() { 0.0 } else { dock_width(measure, &dock_label, off_screen.clone()) };
        let cast_w = cast.len().min(model::CAST_VISIBLE) as f32 * model::CAST_STEP;
        let trivia = m.trivia();
        let lines = |i: usize| trivia.get(i).map(|t| (wrap(measure, &t.text, TRIVIA_TEXT_W), t.source));
        let line = lines(m.trivia_index());
        let fade = m.trivia_fade(now);
        let old_line = fade.and_then(|(from, _)| lines(from));
        let rows = [&line, &old_line].iter().filter_map(|l| l.as_ref().map(|(lines, _)| lines.len())).max().unwrap_or(0);
        let trivia_w = if line.is_some() { TRIVIA_W } else { 0.0 };
        let trivia_h = (rows as f32 * TRIVIA_LINE + TRIVIA_SOURCE + 42.0).max(model::DOCK_H);
        let note = (alpha(model::P_NOTE) > 0.0).then(|| {
            let text = plx_platform::i18n::msg::mray_finding_c().to_string_lossy();
            let line = measure.fit_line(&text, 520.0, theme::size::BODY, false);
            let w = 28.0 + Spinner::inline_gutter() + measure.width(&line, theme::size::BODY, false) + 28.0;
            (line, w)
        });
        let inside = m.holds_focus();
        let meta = H::metadata(f.cx);
        let glyph = match m.focus {
            Focus::Tag(_) | Focus::Cast(_) | Focus::Name(_) => m.focused_person().filter(|person| {
                let rk = plx_media::route::cur_rk(ps);
                let titles = [rk.as_str(), plx_media::route::cur_show_rk(ps)];
                (self.model.mray_seerr && person.tmdb > 0) || own_credit(meta.current(), &titles, &person.name).is_some()
            }).map(|_| plx_ui::icons::Icon::User),
            Focus::Dock => Some(plx_ui::icons::Icon::Crowd),
            Focus::Trivia => (trivia.len() > 1).then_some(plx_ui::icons::Icon::Bulb),
            Focus::Transport => None,
        };
        // from anywhere on the transport the chip says how to get in: Up, then the person
        let hint_on = inside || (!self.hud.sections.any() && m.can_enter());
        let ups = self.ups_to_enter(plx_appkit::chapters_panel::has_chapters(meta));
        let hint = hint_layout(measure, inside, glyph, ups);
        let caption = self.render.subtitle_bounds;
        let z = model::layout_zones(
            self.mray_hud_top(f.cx),
            caption,
            m.cast_open(),
            model::Widths {
                dock: dock_w,
                cast: cast_w,
                trivia: trivia_w,
                trivia_h,
                note: note.as_ref().map_or(0.0, |n| n.1),
                hint: hint.width,
            },
        );

        // ---- tags
        let mut hint_at = Some(z.hint);
        if !faces.is_empty() {
            let sizes: Vec<(Rect, (f32, f32))> = order
                .iter()
                .map(|&i| {
                    let r = model::face_rect(&faces[i].bbox, m.picture());
                    (model::visible_face(r).unwrap_or(r), tag_size(measure, &faces[i].person))
                })
                .collect();
            // the chip is wider inside M-Ray: stand clear of its widest, so focus moves no tag
            let chip = hint_layout(measure, true, Some(plx_ui::icons::Icon::User), ups).width;
            let mut keep = vec![z.below];
            if !cast.is_empty() {
                keep.push(if m.cast_open() { z.cast_row } else { z.dock });
            }
            if trivia_w > 0.0 {
                keep.push(z.trivia);
            }
            if let Some(c) = caption {
                keep.push(c.inset(-8.0));
            }
            let t = m.focus_t(now);
            let prev = m.focus_changed().0;
            let mut placed = self.mray.placed.borrow_mut();
            let tags = placed.of(sizes, keep);
            hint_at = model::hint_slot(z.hint, chip, tags);
            for (n, tag) in tags.iter().enumerate() {
                let fi = order[n];
                let focus = if m.focus == Focus::Tag(fi) { t } else if prev == Focus::Tag(fi) { 1.0 - t } else { 0.0 };
                let slot = n.min(model::P_DOCK - 1);
                draw_tag(piece(slot), measure, tag.rect, &faces[fi].person, sid, focus);
                if pressable(slot) {
                    stops.push((ELEM_BASE + fi as u32, tag.rect));
                }
            }
        }

        // ---- named pills, where there are no tags
        let right = if trivia_w > 0.0 { z.trivia.x - model::PILL_GAP } else { SCR_W - MARGIN_X };
        let pills = m.pills();
        let names = model::name_pills(z.dock, right, pills.iter().map(|person| tag_size(measure, person).0));
        for (i, &r) in names.iter().enumerate() {
            let slot = model::P_NAMES + i;
            if alpha(slot) > 0.0 {
                draw_tag(piece(slot), measure, r, &pills[i], sid, focus_amount(m, Focus::Name(i), now));
            }
            if pressable(slot) {
                stops.push((ELEM_NAME + i as u32, r));
            }
        }

        // ---- dock and cast row (crossfading), trivia, note
        if alpha(model::P_DOCK) > 0.0 && !cast.is_empty() {
            draw_dock(piece(model::P_DOCK), measure, z.dock, &dock_label, off_screen, sid, focus_amount(m, Focus::Dock, now));
            if pressable(model::P_DOCK) {
                stops.push((ELEM_DOCK, z.dock));
            }
        }
        if alpha(model::P_CAST) > 0.0 && !cast.is_empty() {
            let shown = draw_cast_row(piece(model::P_CAST), measure, z.cast_row, cast, sid, m, now);
            if pressable(model::P_CAST) {
                stops.extend(shown.map(|(i, r)| (ELEM_CAST + i as u32, r)));
            }
        }
        if let (true, Some(line)) = (alpha(model::P_TRIVIA) > 0.0, line.as_ref()) {
            let at = m.trivia_index();
            let old = old_line.as_ref().zip(fade).map(|(l, (_, t))| (l, 1.0 - t));
            draw_trivia(
                piece(model::P_TRIVIA), z.trivia, (line, fade.map_or(1.0, |f| f.1)), old,
                trivia.len(), at, focus_amount(m, Focus::Trivia, now),
            );
            if pressable(model::P_TRIVIA) {
                stops.push((ELEM_TRIVIA, z.trivia));
            }
        }
        if let Some((line, _)) = &note {
            draw_note(piece(model::P_NOTE), z.note, line, now);
        }

        // ---- the key hint chip
        let ha = m.hint_alpha(now) * alpha(model::P_HINT);
        if let Some(r) = hint_at.filter(|_| ha > 0.0 && hint_on) {
            draw_hint(p.alpha(ha), measure, r, &hint);
        }
        names.len()
    }
}

fn focus_amount(m: &Model, which: Focus, now: u32) -> f32 {
    let t = m.focus_t(now);
    if m.focus == which { t } else if m.focus_changed().0 == which { 1.0 - t } else { 0.0 }
}

/// Raised glass: focus lifts the piece's shadow and brightens it, with no outline.
pub(super) fn glass(p: Painter, r: Rect, rad: f32, focus: f32) {
    let boost = theme::GLASS_RIM_LIGHT[3] - theme::GLASS_RIM[3];
    if focus > 0.0 {
        p.focus_shadow_outside(r, rad, focus);
    }
    p.rect_rimmed(r, rad, theme::MRAY_GLASS, theme::MRAY_GLASS, theme::GLASS_RIM, boost);
    if focus > 0.0 {
        p.rrect(r, rad, rad, [1.0, 1.0, 1.0, 0.18 * focus]);
    }
}

const SPOT_PX: usize = 128;
/// The clear middle of the spotlight, as a share of its radius.
const SPOT_CLEAR: f32 = 0.25;
static SPOT_TEX: AtomicU32 = AtomicU32::new(0);

/// A white radial ramp, clear in the middle and opaque from the inscribed circle outward.
fn spot_tex() -> c_uint {
    let cached = SPOT_TEX.load(Relaxed);
    if cached != 0 {
        return cached;
    }
    let mut px = vec![255u8; SPOT_PX * SPOT_PX * 4];
    let mid = (SPOT_PX - 1) as f32 * 0.5;
    for y in 0..SPOT_PX {
        for x in 0..SPOT_PX {
            let (dx, dy) = (x as f32 - mid, y as f32 - mid);
            let d = (dx * dx + dy * dy).sqrt() / mid;
            let t = ((d - SPOT_CLEAR) / (1.0 - SPOT_CLEAR)).clamp(0.0, 1.0);
            px[(y * SPOT_PX + x) * 4 + 3] = (t * t * (3.0 - 2.0 * t) * 255.0).round() as u8;
        }
    }
    let tex = plx_gfx::gfx::upload_rgba(0, SPOT_PX as c_int, SPOT_PX as c_int, px.as_ptr());
    SPOT_TEX.store(tex, Relaxed);
    tex
}

/// The dim around a focused face: one smooth falloff from clear over the face to `a`, then flat to
/// the screen edge.
fn dim_around(p: Painter, face: Rect, a: f32) {
    if a <= 0.004 {
        return;
    }
    let (rx, ry) = (face.w * 1.5 + 220.0, face.h * 1.2 + 220.0);
    let q = Rect::new((face.cx() - rx).round(), (face.cy() - ry).round(), (rx * 2.0).round(), (ry * 2.0).round());
    let ink = [0.0, 0.0, 0.0, a];
    p.tex(spot_tex(), q, 0.0, ink);
    let flat = |r: Rect| {
        if r.w > 0.0 && r.h > 0.0 {
            p.rrect(r, 0.0, 0.0, ink);
        }
    };
    let (top, bottom) = (q.y.max(0.0), (q.y + q.h).min(SCR_H));
    flat(Rect::new(0.0, 0.0, SCR_W, top));
    flat(Rect::new(0.0, bottom, SCR_W, SCR_H - bottom));
    flat(Rect::new(0.0, top, q.x.max(0.0), bottom - top));
    flat(Rect::new(q.x + q.w, top, SCR_W - q.x - q.w, bottom - top));
}

fn headshot(p: Painter, r: Rect, sid: u16, person: &Person) {
    widgets::card(p, r, Art::Person { sid, key: &person.headshot, res: HEAD_RES }, r.w * 0.5, false, 1.0, 0.0);
}

fn tag_size(m: &dyn Measure, person: &Person) -> (f32, f32) {
    let name = m.width_str(&person.name, theme::size::BODY, true);
    let role = m.width_str(&person.character, theme::size::CAPTION, false);
    (PAD + AVATAR + 14.0 + name.max(role).min(360.0) + 24.0, model::TAG_H)
}

fn draw_tag(p: Painter, m: &dyn Measure, r: Rect, person: &Person, sid: u16, focus: f32) {
    let s = 1.0 + 0.04 * focus;
    let r = Rect { y: r.y - model::FOCUS_LIFT * focus, ..r }.scaled(s);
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
        // the brighter glass of a focused tag needs the brighter ink
        let ink = std::array::from_fn(|i| theme::TEXT_READING[i] + (theme::TEXT_PRIMARY[i] - theme::TEXT_READING[i]) * focus);
        p.text(role.as_ptr(), tx, r.cy() + 4.0, theme::size::CAPTION, ink, 0, 0);
    }
}

/// The dock's photos show this many people; "+N" counts the rest.
const DOCK_PHOTOS: usize = 3;

/// The photo stack of `n` people, each overlapping the one before.
fn stack_width(n: usize) -> f32 {
    if n == 0 { 0.0 } else { 36.0 + 22.0 * (n.min(DOCK_PHOTOS) - 1) as f32 }
}

fn dock_width<'a>(m: &dyn Measure, label: &CString, people: impl Iterator<Item = &'a Person>) -> f32 {
    let n = people.count();
    let icon = 28.0 + 12.0;
    let stack = if n > 0 { 14.0 + stack_width(n) } else { 0.0 };
    let more = n.saturating_sub(DOCK_PHOTOS);
    let more_w = if more > 0 { 12.0 + m.width_str(&format!("+{more}"), theme::size::CAPTION, false) } else { 0.0 };
    20.0 + icon + m.width(label, theme::size::BODY, true) + stack + more_w + 24.0
}

fn draw_dock<'a>(
    p: Painter, m: &dyn Measure, r: Rect, label: &CString, people: impl Iterator<Item = &'a Person> + Clone, sid: u16,
    focus: f32,
) {
    let r = Rect { y: r.y - model::FOCUS_LIFT * focus, ..r }.scaled(1.0 + 0.04 * focus);
    glass(p, r, r.h * 0.5, focus);
    let mut x = r.x + 20.0;
    plx_ui::icons::draw(p, plx_ui::icons::Icon::Crowd, Rect::new(x, r.cy() - 14.0, 28.0, 28.0), theme::TEXT_PRIMARY);
    x += 28.0 + 12.0;
    p.text(label.as_ptr(), x, plx_gfx::text::text_vcenter_y(theme::size::BODY, 1, r.cy()), theme::size::BODY, theme::TEXT_PRIMARY, 0, 1);
    let lw = m.width(label, theme::size::BODY, true);
    let sx = x + lw + 14.0;
    for (i, person) in people.clone().take(DOCK_PHOTOS).enumerate() {
        headshot(p, Rect::new(sx + 22.0 * i as f32, r.cy() - 18.0, 36.0, 36.0), sid, person);
    }
    let n = people.count();
    let more = n.saturating_sub(DOCK_PHOTOS);
    if more > 0 {
        let s = cstr(&format!("+{more}"));
        let ex = sx + stack_width(n) + 12.0;
        let ink = if focus > 0.0 { theme::TEXT_PRIMARY } else { theme::TEXT_READING };
        p.text(s.as_ptr(), ex, plx_gfx::text::text_vcenter_y(theme::size::CAPTION, 0, r.cy()), theme::size::CAPTION, ink, 0, 0);
    }
}

/// The open cast row; the focused circle stands out and is named above. Returns the circles drawn.
fn draw_cast_row<'a>(
    p: Painter, m: &dyn Measure, r: Rect, cast: &'a [Person], sid: u16, model_: &Model, now: u32,
) -> impl Iterator<Item = (usize, Rect)> + 'a {
    let y = r.y + model::CAST_LABEL_H + model::CAST_LABEL_GAP + (model::DOCK_H - model::CAST_R) * 0.5;
    let first = model::cast_first(model_.cast_at());
    let base = move |i: usize| Rect::new(r.x + (i - first) as f32 * model::CAST_STEP, y, model::CAST_R, model::CAST_R);
    let shown = first..cast.len().min(first + model::CAST_VISIBLE);
    let amount = |i: usize| focus_amount(model_, Focus::Cast(i), now);
    // how far the row as a whole holds focus
    let row = shown.clone().map(amount).sum::<f32>().min(1.0);
    for i in shown.clone() {
        let f = amount(i);
        let rr = Rect { y: y - CIRCLE_LIFT * f, ..base(i) }.scaled(1.0 + CIRCLE_GROW * f);
        let q = p.alpha(1.0 - CIRCLE_REST_DIM * (row - f).max(0.0));
        if f > 0.0 {
            q.focus_shadow(rr, rr.w * 0.5, f);
        }
        headshot(q, rr, sid, &cast[i]);
        if f > 0.0 {
            q.rrect(rr, rr.w * 0.5, rr.w * 0.5, [1.0, 1.0, 1.0, 0.12 * f]);
        }
    }
    if let Focus::Cast(i) = model_.focus {
        if let Some(person) = cast.get(i) {
            let line = if person.character.is_empty() { person.name.clone() } else { format!("{} · {}", person.name, person.character) };
            let s = m.fit_line(&line, 900.0, theme::size::BODY, true);
            let w = m.width(&s, theme::size::BODY, true) + 40.0;
            let x = (base(i).cx() - w * 0.5).clamp(MARGIN_X, SCR_W - MARGIN_X - w);
            let pill = Rect::new(x, r.y, w, model::CAST_LABEL_H);
            let q = p.alpha(model_.focus_t(now));
            glass(q, pill, pill.h * 0.5, 0.0);
            q.text(s.as_ptr(), pill.x + 20.0, plx_gfx::text::text_vcenter_y(theme::size::BODY, 1, pill.cy()), theme::size::BODY, theme::TEXT_PRIMARY, 0, 1);
        }
    }
    shown.map(move |i| (i, base(i)))
}

fn draw_note(p: Painter, r: Rect, line: &std::ffi::CStr, now: u32) {
    glass(p, r, r.h * 0.5, 0.0);
    let x = r.x + 28.0;
    // placeholder-exempt: an inline busy NOTE beside one line of pill text, not a content stand-in
    Spinner::leading(x, r.cy()).phase(now).tint(theme::TEXT_SECONDARY).draw(&Env::inert(), p);
    p.text(line.as_ptr(), x + Spinner::inline_gutter(), plx_gfx::text::text_vcenter_y(theme::size::BODY, 0, r.cy()), theme::size::BODY, theme::TEXT_PRIMARY, 0, 0);
}

pub(super) type Lines = Vec<std::rc::Rc<std::ffi::CStr>>;

/// The trivia text in its column, as many lines as it takes: nothing the service sends is cut.
pub(super) fn wrap(m: &dyn Measure, text: &str, budget: f32) -> Lines {
    let size = theme::size::CAPTION;
    let mut lines = Vec::new();
    let (mut start, mut end) = (0, 0);
    for word in text.split_inclusive(' ') {
        let next = end + word.len();
        if end > start && m.width_str(text[start..next].trim_end(), size, false) > budget {
            lines.push(m.fit_line(text[start..end].trim_end(), budget, size, false));
            start = end;
        }
        end = next;
    }
    lines.push(m.fit_line(text[start..].trim_end(), budget, size, false));
    lines
}

/// The site's mark and name; none for the owner's own lines.
fn source_mark(source: Source) -> Option<(plx_ui::icons::Icon, &'static str)> {
    use plx_ui::icons::Icon;
    let mark = match source {
        Source::Wikipedia => Icon::Wikipedia,
        Source::Fandom => Icon::Fandom,
        Source::Reddit => Icon::Reddit,
        Source::Mine => return None,
    };
    source.name().map(|name| (mark, name))
}

/// The room the source line takes under the text: none for a line that names no source.
pub(super) fn source_height(source: Source) -> f32 {
    if source_mark(source).is_some() { TRIVIA_SOURCE } else { 0.0 }
}

pub(super) fn source_width(m: &dyn Measure, source: Source) -> Option<f32> {
    source_mark(source).map(|(_, name)| SOURCE_MARK + 10.0 + m.width_str(name, theme::size::MICRO, false))
}

/// The bulb, and [`trivia_text`]: the pause pill and the card shown while playing draw the same.
pub(super) fn trivia_bulb(p: Painter, r: Rect, ink: [f32; 4]) {
    let bulb = Rect::new(r.x + 24.0, r.cy() - 14.0, 28.0, 28.0);
    plx_ui::icons::draw(p, plx_ui::icons::Icon::Bulb, bulb, ink);
}

/// A line's text beside the bulb of glass `r`, its source's mark and name under it, centred as one
/// block.
pub(super) fn trivia_text(p: Painter, r: Rect, lines: &Lines, source: Source, ink: [f32; 4], source_ink: [f32; 4]) {
    let x = r.x + TRIVIA_LEAD;
    let sz = theme::size::CAPTION;
    let top = r.cy() - (TRIVIA_LINE * lines.len() as f32 + source_height(source)) * 0.5;
    let row = |i: usize| plx_gfx::text::text_vcenter_y(sz, 0, top + TRIVIA_LINE * (i as f32 + 0.5));
    for (i, l) in lines.iter().enumerate() {
        p.text(l.as_ptr(), x, row(i), sz, ink, 0, 0);
    }
    let Some((mark, name)) = source_mark(source) else { return };
    let cy = top + TRIVIA_LINE * lines.len() as f32 + TRIVIA_SOURCE * 0.5 + 4.0;
    plx_ui::icons::draw(p, mark, Rect::new(x, cy - SOURCE_MARK * 0.5, SOURCE_MARK, SOURCE_MARK), source_ink);
    let (name, sz) = (cstr(name), theme::size::MICRO);
    p.text(name.as_ptr(), x + SOURCE_MARK + 10.0, plx_gfx::text::text_vcenter_y(sz, 0, cy), sz, source_ink, 0, 0);
}

/// The trivia pill, its source named under the text; `old` is the line fading out under the one
/// fading in.
fn draw_trivia(
    p: Painter, r: Rect, line: (&(Lines, Source), f32), old: Option<(&(Lines, Source), f32)>, n: usize, at: usize, focus: f32,
) {
    let r = Rect { y: r.y - model::FOCUS_LIFT * focus, ..r }.scaled(1.0 + 0.04 * focus);
    glass(p, r, 36.0_f32.min(r.h * 0.5), focus);
    trivia_bulb(p, r, theme::TEXT_PRIMARY);
    for ((lines, source), alpha) in [Some(line), old].into_iter().flatten() {
        trivia_text(p.alpha(alpha), r, lines, *source, theme::TEXT_PRIMARY, theme::TEXT_SECONDARY);
    }
    // the pager, when there is more than one line to page
    let dots = if n > 1 { n } else { 0 };
    let left = r.x + r.w - 24.0 - PAGER_STEP * dots as f32 + (PAGER_STEP - PAGER_DOT);
    for i in 0..dots {
        let c = if i == at { theme::TEXT_PRIMARY } else { theme::TEXT_SECONDARY };
        let dot = Rect::new(left + PAGER_STEP * i as f32, r.cy() - PAGER_DOT * 0.5, PAGER_DOT, PAGER_DOT);
        p.rrect(dot, PAGER_DOT * 0.5, PAGER_DOT * 0.5, c);
    }
}

struct HintLayout {
    width: f32,
    word: CString,
    /// Focus is in M-Ray: move, OK, Back. Else: Up leads to a person.
    inside: bool,
    /// What OK does on the focused piece; `None` where it does nothing.
    ok: Option<plx_ui::icons::Icon>,
    /// How many Ups lead in from where the transport's focus is.
    ups: u8,
}

const HINT_GLYPH: f32 = 32.0;
/// One "key > result" pair, and the air after it.
const HINT_PAIR: f32 = 2.0 * HINT_GLYPH + 18.0;
const HINT_SEP: f32 = 26.0;
/// A key pressed twice: its glyph again, this far on.
const HINT_REPEAT: f32 = HINT_GLYPH - 6.0;

/// The hint is glyphs only, no words, as the house style asks.
fn hint_layout(m: &dyn Measure, inside: bool, ok: Option<plx_ui::icons::Icon>, ups: u8) -> HintLayout {
    let word = cstr("M-Ray");
    let pairs = if inside { 1.0 + f32::from(ok.is_some()) } else { 1.0 };
    let dpad = if inside { HINT_GLYPH + HINT_SEP } else { 0.0 };
    let again = if inside { 0.0 } else { f32::from(ups.saturating_sub(1)) * HINT_REPEAT };
    let width = 24.0 + m.width(&word, theme::size::CAPTION, true) + 24.0 + dpad + again + pairs * HINT_PAIR
        + (pairs - 1.0) * HINT_SEP + 24.0;
    HintLayout { width, word, inside, ok, ups }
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
    let pairs = if h.inside {
        draw(p, Icon::Dpad, g(x), theme::TEXT_PRIMARY);
        x += HINT_GLYPH + HINT_SEP;
        [h.ok.map(|to| (Icon::Select, to)), Some((Icon::Undo, Icon::EyeSlash))]
    } else {
        for _ in 1..h.ups {
            draw(p, Icon::ChevronUp, g(x), theme::TEXT_PRIMARY);
            x += HINT_REPEAT;
        }
        [Some((Icon::ChevronUp, Icon::User)), None]
    };
    for (from, to) in pairs.into_iter().flatten() {
        draw(p, from, g(x), theme::TEXT_PRIMARY);
        draw(p, Icon::Chevron, Rect::new(x + HINT_GLYPH + 2.0, cy - 9.0, 18.0, 18.0), theme::TEXT_SECONDARY);
        draw(p, to, g(x + HINT_GLYPH + 18.0), theme::TEXT_PRIMARY);
        x += HINT_PAIR + HINT_SEP;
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
        Person { tmdb: id, name: format!("P{id}"), character: "C".into(), headshot: format!("/p{id}.jpg"), mentioned: false }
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
    /// A page whose layer shows `s`, as it would a second into the pause.
    fn shown(s: Scene) -> PlayerScreen {
        let mut page = PlayerScreen::new(EntryId(1), plx_appkit::player_hud::loaded::classic_for_test());
        page.model.mray_on = true;
        let at = |now| Input { now, on: true, paused: true, shown: true, rk: "7", position_ms: 5_000, picture: Rect::new(0.0, 0.0, SCR_W, SCR_H) };
        page.mray.model.tick(at(0));
        assert!(page.mray.model.tick(at(model::DEBOUNCE_MS)).is_some());
        page.mray.model.deliver("7", 5_000, Ok(s), model::DEBOUNCE_MS + 10);
        page.mray.model.tick(at(model::SHOW_MS));
        page.hud.nav.focus = page.travel_order(false).top().expect("a transport");
        page
    }
    fn apps(out: Vec<plx_machine::machine::Stamped<TestHost>>) -> Vec<AppFx> {
        out.into_iter().filter_map(|e| match e.fx { Fx::App(a) => Some(a), _ => None }).collect()
    }
    fn press(page: &mut PlayerScreen, key: consts::Key, now: u32) -> (Option<Handled>, Vec<AppFx>) {
        let ps = plx_media::route::PlaybackSession::IDLE;
        let meta = STORE.with(|c| unsafe { &mut *c.get() }.view());
        let mut out = Vec::new();
        let mut present = plx_machine::present::Present::new();
        let r = page.mray_key(&ps, key, Edge::Down, now, meta, &mut Effects::<TestHost>::new(&mut out, MachineId::Instance(InstanceId(1)), &mut present));
        (r, apps(out))
    }

    #[test]
    fn the_titles_own_cast_keeps_billing_order_and_drops_people_without_a_headshot_or_an_id() {
        let d = detail(vec![cast("A", "/a.jpg", 1), cast("B", "", 2), cast("C", "/c.jpg", 0), cast("D", "/d.jpg", 4)]);
        let people = own_cast(Some(&d), &["7"]);
        assert_eq!(people.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["A", "D"]);
        assert!(own_cast(Some(&d), &["8", ""]).is_empty(), "another title's page is not this title's cast");
        assert!(own_cast(None, &["7"]).is_empty());
        assert_eq!(own_cast(Some(&d), &["9", "7"]).len(), 2, "an episode falls back on its show's cast");
    }

    fn cast(tag: &str, thumb: &str, id: i64) -> Cast {
        Cast { tag: tag.into(), role: format!("as {tag}"), thumb: thumb.into(), id, tag_key: String::new() }
    }
    fn detail(cast: Vec<Cast>) -> Detail {
        Detail { rk: "7".into(), cast, ..Default::default() }
    }

    #[test]
    fn without_seerr_a_person_opens_plexs_page_or_nothing() {
        let d = detail(vec![cast("P10", "/a.jpg", 1)]);
        let p = person(10);
        assert!(matches!(person_page(&p, true, Some(&d), &["7"]), Some(ContentArg::RequestPerson { tmdb: 10 })));
        assert!(matches!(person_page(&p, false, Some(&d), &["7"]), Some(ContentArg::Person { .. })));
        assert!(person_page(&person(11), false, Some(&d), &["7"]).is_none());
        assert!(person_page(&p, false, None, &["7"]).is_none());
    }

    #[test]
    fn a_title_is_prepared_once_a_few_seconds_in() {
        let mut p = Prepare::default();
        assert!(!p.due("1", None, 0));
        assert!(!p.due("1", None, PREPARE_AFTER_MS - 1));
        assert!(p.due("1", None, PREPARE_AFTER_MS));
        assert!(!p.due("1", None, 60_000));
        assert!(!p.due("2", None, 61_000));
        assert!(p.due("2", None, 61_000 + PREPARE_AFTER_MS));
    }

    #[test]
    fn a_conversion_is_prepared_again_only_when_it_starts_over() {
        let at = |ms| Some(Keyframe { ms, size: 9 });
        let mut p = Prepare::default();
        p.due("1", at(83), 0);
        assert!(p.due("1", at(83), PREPARE_AFTER_MS));
        assert!(!p.due("1", at(83), 10_000));
        assert!(!p.due("1", None, 11_000), "between two conversions");
        assert!(p.due("1", at(120_083), 12_000), "a seek started another");
        assert!(!p.due("1", at(120_083), 13_000));
    }

    #[test]
    fn a_control_loses_its_focused_look_while_mray_holds_focus() {
        let mut page = shown(scene(2, 4));
        let settle = |page: &mut PlayerScreen| (0..120u32).for_each(|i| page.step_row(0.016, 2000 + i * 16));
        let btn = page.hud.nav.btn;
        settle(&mut page);
        assert!(page.row.scale(btn) > 1.02, "the focused control stands out");
        press(&mut page, consts::Key::Up, 4000);
        assert!(page.mray.model.holds_focus());
        settle(&mut page);
        assert!((page.row.scale(btn) - 1.0).abs() < 0.002, "{}", page.row.scale(btn));
    }

    #[test]
    fn the_hint_shows_up_twice_from_the_progress_bar_and_once_from_the_buttons() {
        let mut page = shown(scene(1, 4));
        assert_eq!(page.ups_to_enter(false), 1);
        page.hud.nav.focus = GROUP_SCRUB;
        assert_eq!(page.ups_to_enter(false), 2);
        let m = &plx_ui::fixture::FixtureMeasure;
        let (once, twice) = (hint_layout(m, false, None, 1), hint_layout(m, false, None, 2));
        assert_eq!(twice.width - once.width, HINT_REPEAT);
        assert!(hint_layout(m, true, Some(plx_ui::icons::Icon::User), 2).width > twice.width, "tags stand clear of it");
    }

    #[test]
    fn the_longest_trivia_wraps_without_losing_a_word() {
        // the service sends up to 140 characters
        let text = "The paintball episode was shot over eleven nights on the library set, which was rebuilt afterwards \
                    because the walls could not be repainted.";
        let lines = wrap(&plx_ui::fixture::FixtureMeasure, text, TRIVIA_TEXT_W);
        let read: Vec<&str> = lines.iter().map(|l| l.to_str().unwrap()).collect();
        assert_eq!(read.join(" "), text);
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
    fn ok_resumes_until_up_enters_and_then_opens_the_person() {
        let mut page = shown(scene(2, 4));
        page.model.mray_seerr = true;
        assert_eq!(press(&mut page, consts::Key::Ok, 2000).0, None, "OK is the player's");
        assert_eq!(press(&mut page, consts::Key::Up, 2000).0, Some(Handled::Yes));
        let focus = page.mray.model.focus;
        let (r, fx) = press(&mut page, consts::Key::Ok, 2100);
        assert_eq!(r, Some(Handled::Yes));
        assert!(matches!(fx.as_slice(), [AppFx::Content(ContentReq::Present(ContentArg::RequestPerson { tmdb: 10 | 11 }))]));
        // the page underneath is untouched, so Back from the person page lands on the same tag
        assert_eq!(page.mray.model.focus, focus);
        assert!(page.mray.model.holds_focus());
    }

    #[test]
    fn a_click_on_a_piece_is_that_pieces_press() {
        let mut page = shown(scene(2, 4));
        page.model.mray_seerr = true;
        let ps = plx_media::route::PlaybackSession::IDLE;
        let meta = STORE.with(|c| unsafe { &mut *c.get() }.view());
        let mut out = Vec::new();
        let mut present = plx_machine::present::Present::new();
        let mut fx = Effects::<TestHost>::new(&mut out, MachineId::Instance(InstanceId(1)), &mut present);
        page.mray_click(&ps, ELEM_BASE + 1, 2000, meta, &mut fx);
        page.mray_click(&ps, ELEM_DOCK, 2100, meta, &mut fx);
        assert!(page.mray.model.cast_open());
        page.mray_click(&ps, ELEM_CAST + 2, 2200, meta, &mut fx);
        assert!(matches!(
            apps(out).as_slice(),
            [
                AppFx::Content(ContentReq::Present(ContentArg::RequestPerson { tmdb: 11 })),
                AppFx::Content(ContentReq::Present(ContentArg::RequestPerson { tmdb: 102 }))
            ]
        ));
    }

    #[test]
    fn down_hands_focus_to_the_transport() {
        let mut page = shown(scene(1, 4));
        press(&mut page, consts::Key::Up, 2000);
        press(&mut page, consts::Key::Down, 2000);
        let (_, fx) = press(&mut page, consts::Key::Down, 2010);
        assert!(fx.is_empty());
        assert_eq!(page.hud.nav.focus, GROUP_SCRUB);
        assert_eq!(page.mray.model.focus, Focus::Transport);
    }

    #[test]
    fn back_from_inside_hides_it_and_focuses_the_progress_bar() {
        let mut page = shown(scene(1, 4));
        assert_eq!(press(&mut page, consts::Key::Back, 2000).0, None, "from the transport Back is the player's");
        press(&mut page, consts::Key::Up, 2000);
        assert_eq!(press(&mut page, consts::Key::Back, 2100).0, Some(Handled::Yes));
        assert!(page.mray.model.is_hidden());
        assert_eq!(page.hud.nav.focus, GROUP_SCRUB);
        assert_eq!(press(&mut page, consts::Key::Back, 2200).0, None);
    }

    #[test]
    fn play_hides_it_without_taking_the_key() {
        let mut page = shown(scene(1, 4));
        assert_eq!(press(&mut page, consts::Key::PlayPause, 2000).0, None);
        assert!(page.mray.model.is_hidden());
    }
}
