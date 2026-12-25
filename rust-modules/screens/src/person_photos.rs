//! **The photo window of the person page**: the performer's pictures, newest first, one large and its
//! neighbours beside it, over a strip of all of them. Opened by OK on the portrait, which grows into
//! it ([`plx_ui::grown`]); LEFT and RIGHT walk, OK fills the screen with the picture and back, BACK
//! leaves.
//!
//! The list comes from the viewer's M-Ray service ([`PreferenceCmd::MrayPhotos`]). Until it answers,
//! and for good when there is none, the window holds the portrait alone and is no wider than it
//! needs: it is never an empty frame. The window hugs what it holds in both directions, so the strip
//! of small pictures is there only when the large ones do not all fit.
//!
//! One spring walks both strips ([`plx_ui::photo_strip`]). Everything on screen is a function of it,
//! of the zoom spring and of the container's appear.

use crate::registry::portrait::{from_bits, large, who, PORTRAIT_RES};
use crate::registry::{AppFx, AppLike, PersonLike, PreferenceCmd};
use plx_data::person::Person;
use plx_machine::machine::{
    Canon, Cx, Edge, Effects, EntryId, FocusKey, Fx, GroupId, Handled, InputKind, Key, LogicalState, Machine, Measure, NavOp,
};
use plx_machine::present::Provenance;
use plx_plex::plex::mray::photos::{Dated, Photo, Photos, Who};
use plx_plex::plex::mray::FaceBox;
use plx_ui::consts::{K_SCALE, K_SCROLL, SCR_H, SCR_W};
use plx_ui::grown::{between, Grown};
use plx_ui::label::{HAlign, Label};
use plx_ui::photo_strip::{full_w, Slot, Spec, Strip};
use plx_ui::screen::{At, Dir, DrawFrame, Focusable, GroupSpec, Placed, RenderStrategy, Screen, ScreenEvent, Scrim, Step};
use plx_ui::widgets::{self, Art};
use plx_ui::{theme, Painter, Rect, Spring};
use std::ffi::CString;
use std::os::raw::c_int;
use std::sync::mpsc::{channel, Receiver, TryRecvError};

/// The large pictures: the height of the one in focus, the air between them, and how the others
/// stand back (size and light).
const STAGE: Spec = Spec { h: 696.0, gap: 32.0, rest: 0.86, inset: theme::alert::PAD };
const REST_LIGHT: f32 = 0.5;
const STAGE_TOP: f32 = theme::space::LG;
const STAGE_RAD: f32 = 20.0;
/// Shapes past these are cropped, so one panorama does not push everything else out.
const ASPECT: (f32, f32) = (0.5, 1.7);

/// The strip of small pictures, and the size they are fetched at (they also stand in for a large
/// picture on its way). No smaller: with more of them in view than `ON_SCREEN_ART_MAX` leaves room for
/// beside the large ones, fetching ahead would push out what is on screen, over and over.
const DECK: Spec = Spec { h: 112.0, gap: 12.0, rest: 0.84, inset: theme::alert::PAD };
const DECK_W: f32 = 84.0;
const DECK_RAD: f32 = 11.0;
const THUMB_RES: (c_int, c_int) = (126, 189);

/// The window: as wide as its pictures up to this, and one of two heights. From the top: the
/// pictures, the caption, who took it, the strip.
const MAX_W: f32 = 1728.0;
const MIN_W: f32 = 720.0;
const CAPTION_CY: f32 = STAGE_TOP + STAGE.h + 34.0;
const CREDIT_CY: f32 = CAPTION_CY + 34.0;
const DECK_CY: f32 = CREDIT_CY + 84.0;
const TALL: f32 = DECK_CY + DECK.h * 0.5 + 30.0;
const SHORT: f32 = CREDIT_CY + 36.0;

pub const SHAPE: &str = "PersonPhotosScreen{count:u32,at:u32,zoomed:bool,pos:Spring{pos:f32,vel:f32}}";

/// The caption of the picture in focus, set when the picture or the list changes.
#[derive(Default)]
struct Caption {
    /// The date (bold when it is the day the picture was taken), then the event.
    lead: CString,
    lead_w: f32,
    bold: bool,
    event: CString,
    event_w: f32,
    credit: CString,
    credit_w: f32,
}

pub struct PersonPhotosScreen {
    entry: EntryId,
    from: Rect,
    /// The person on the page, taken once: the window is about them whatever the store does.
    person: Option<(u16, String, String)>,
    inbox: Option<Receiver<Photos>>,
    /// The first answer worth showing is in; the next one taken is the finished list.
    listed: bool,
    /// Never empty once the person is known: the portrait until the list is here.
    photos: Vec<Photo>,
    at: usize,
    /// A key has walked or zoomed: the picture in focus is the viewer's choice from here.
    touched: bool,
    zoomed: bool,
    pos: Spring,
    zoom: Spring,
    wide: Spring,
    /// 0 without the strip of small pictures, 1 with it.
    deck: Spring,
    caption: Caption,
    caption_due: bool,
}

impl PersonPhotosScreen {
    pub fn new(entry: EntryId, from: [u32; 4]) -> Self {
        Self {
            entry,
            from: from_bits(from),
            person: None,
            inbox: None,
            listed: false,
            photos: Vec::new(),
            at: 0,
            touched: false,
            zoomed: false,
            pos: Spring::at(0.0),
            zoom: Spring::at(0.0),
            wide: Spring::at(MIN_W),
            deck: Spring::at(0.0),
            caption: Caption::default(),
            caption_due: true,
        }
    }

    fn open(&mut self, p: &Person) -> Who {
        self.photos = vec![Photo {
            id: String::new(),
            date: None,
            caption: String::new(),
            credit: String::new(),
            aspect: 2.0 / 3.0,
            face: None,
            thumb: p.thumb.clone(),
            url: large(&p.thumb),
        }];
        self.person = Some((p.sid.raw(), p.name.clone(), p.thumb.clone()));
        self.wide.jump(self.want_w());
        who(p)
    }

    fn width(&self, i: usize) -> f32 {
        STAGE.h * self.photos[i].aspect.clamp(ASPECT.0, ASPECT.1)
    }

    fn want_w(&self) -> f32 {
        full_w(self.photos.len(), |i| self.width(i), STAGE).clamp(MIN_W, MAX_W)
    }

    fn has_deck(&self) -> bool {
        full_w(self.photos.len(), |i| self.width(i), STAGE) > MAX_W
    }

    /// Takes the answers that arrived. Two are shown: the first with pictures, and the finished one.
    /// The steps between would only shuffle the strip under the viewer.
    fn receive(&mut self) -> bool {
        let Some(rx) = &self.inbox else { return false };
        let mut latest = None;
        loop {
            match rx.try_recv() {
                Ok(photos) => latest = Some(photos),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.inbox = None;
                    break;
                }
            }
        }
        let Some(photos) = latest.filter(|p| !p.list.is_empty() && !(self.listed && p.building)) else { return false };
        self.take(photos);
        true
    }

    fn take(&mut self, photos: Photos) {
        let keep = (self.listed && self.touched).then(|| self.photos[self.at].id.clone());
        self.listed = true;
        self.photos = photos.list;
        let last = self.photos.len() - 1;
        // an untouched window stays on the newest; a chosen picture stays under the viewer's eyes
        let at = keep.map_or(0, |id| self.photos.iter().position(|p| p.id == id).unwrap_or(self.at.min(last)));
        self.pos.pos += at as f32 - self.at as f32;
        self.at = at;
        self.caption_due = true;
    }

    fn walk(&mut self, to: usize) -> bool {
        let to = to.min(self.photos.len().saturating_sub(1));
        let moved = to != self.at;
        self.at = to;
        self.touched = true;
        self.caption_due |= moved;
        moved
    }

    fn toggle_zoom(&mut self) {
        self.zoomed = !self.zoomed;
        self.touched = true;
    }

    fn tick(&mut self, dt: f32, measure: &dyn Measure) {
        if self.photos.is_empty() {
            return;
        }
        self.pos.step(self.at as f32, K_SCROLL, dt);
        self.zoom.step(f32::from(self.zoomed), K_SCROLL, dt);
        self.wide.step(self.want_w(), K_SCROLL, dt);
        self.deck.step(f32::from(self.has_deck()), K_SCALE, dt);
        if std::mem::take(&mut self.caption_due) {
            self.caption = self.compose(measure);
        }
    }

    fn compose(&self, measure: &dyn Measure) -> Caption {
        let photo = &self.photos[self.at];
        let room = self.want_w() - 2.0 * STAGE.inset;
        let (lead, bold) = match &photo.date {
            Some((iso, Dated::Taken)) => (plx_ui::fmt::pretty_date_medium(iso, 0), true),
            Some((iso, Dated::Added)) => (plx_platform::i18n::msg::browse_person_photo_added(&plx_ui::fmt::pretty_date_medium(iso, 0)), false),
            None if self.listed => (String::new(), false),
            None => (self.person.as_ref().map_or_else(String::new, |p| p.1.clone()), true),
        };
        let lead = measure.fit_line(&lead, room, theme::size::BODY, bold);
        let lead_w = measure.width(&lead, theme::size::BODY, bold);
        let event = measure.fit_line(&photo.caption, (room - lead_w - EVENT_GAP).max(0.0), theme::size::BODY, false);
        let credit = measure.fit_line(&photo.credit, room, theme::size::CAPTION, false);
        Caption {
            lead_w,
            bold,
            event_w: measure.width(&event, theme::size::BODY, false),
            credit_w: measure.width(&credit, theme::size::CAPTION, false),
            lead: lead.as_ref().to_owned(),
            event: event.as_ref().to_owned(),
            credit: credit.as_ref().to_owned(),
        }
    }

    // ---- geometry ----

    fn window(&self) -> Rect {
        let (w, h) = (self.wide.pos, SHORT + (TALL - SHORT) * self.deck.pos.clamp(0.0, 1.0));
        Rect::new((SCR_W - w) * 0.5, (SCR_H - h) * 0.5, w, h)
    }

    fn stage(&self) -> Strip<impl Fn(usize) -> f32 + '_> {
        Strip::new(self.photos.len(), |i| self.width(i), STAGE, self.pos.pos, self.wide.pos)
    }

    fn small(&self) -> Strip<impl Fn(usize) -> f32 + '_> {
        Strip::new(self.photos.len(), |_| DECK_W, DECK, self.pos.pos, self.wide.pos)
    }

    /// Picture `i` alone on the screen; the others are a screen away to either side.
    fn filled(&self, i: usize) -> Rect {
        let aspect = self.photos[i].aspect.clamp(ASPECT.0, ASPECT.1);
        let h = SCR_H.min(SCR_W / aspect);
        let w = h * aspect;
        Rect::new((SCR_W - w) * 0.5 + (i as f32 - self.pos.pos) * SCR_W, (SCR_H - h) * 0.5, w, h)
    }

    fn click(&mut self, x: f32, y: f32) {
        if self.photos.is_empty() || self.zoomed {
            self.zoomed = false;
            return;
        }
        let win = self.window();
        let deck = self.has_deck() && (y - (win.y + DECK_CY)).abs() <= DECK.h * 0.5;
        let hit = if deck { self.small().at(x - win.x) } else { self.stage().at(x - win.x) };
        match hit {
            Some(i) if i == self.at && !deck => self.toggle_zoom(),
            Some(i) => { self.walk(i); }
            None => {}
        }
    }

    // ---- draw ----

    fn thumb(&self, i: usize) -> Art<'_> {
        let sid = self.person.as_ref().map_or(0, |p| p.0);
        if self.listed {
            Art::Thumb { sid, key: &self.photos[i].thumb, res: THUMB_RES }
        } else {
            Art::Person { sid, key: &self.photos[i].thumb, res: PORTRAIT_RES }
        }
    }

    fn res(&self, i: usize, zoomed: bool) -> (c_int, c_int) {
        let r = if zoomed { self.filled(i) } else { Rect::new(0.0, 0.0, self.width(i), STAGE.h) };
        (r.w.round() as c_int, r.h.round() as c_int)
    }

    /// Picture `i` in `r`: its large version over the small one, and once the picture fills the
    /// screen the version fetched for that.
    fn draw_photo(&self, p: Painter, i: usize, r: Rect, rad: f32, f: f32) {
        let sid = self.person.as_ref().map_or(0, |p| p.0);
        let key = self.photos[i].url.as_str();
        let base = widgets::resolve_card_art(p, r, &Art::Thumb { sid, key, res: self.res(i, false) });
        if base.tex == 0 || base.shown < 1.0 {
            self.draw_thumb(p, i, r, rad, f);
        }
        if base.tex != 0 {
            put(p.alpha(base.shown), base.tex, r.cover_uv(base.w, base.h, plx_ui::Crop::Headshot), r, rad, f);
        }
        if self.zoomed && i == self.at {
            let (w, h) = self.res(i, true);
            let (tex, tw, th) = widgets::resolve_tex_wh_on(sid, key, w, h, 0);
            if tex != 0 {
                p.tex_uv(tex, r.cover_uv(tw, th, plx_ui::Crop::Headshot), r, rad, theme::TINT_WHITE);
            }
        }
    }

    /// The small picture `i` in `r`, cropped around the face where the service found it.
    fn draw_thumb(&self, p: Painter, i: usize, r: Rect, rad: f32, f: f32) {
        let art = self.thumb(i);
        let image = widgets::resolve_card_art(p, r, &art);
        if image.tex == 0 {
            widgets::card_named_led(p, r, art, None, rad, false, 1.0, f, Some(image));
            return;
        }
        let uv = match self.photos[i].face {
            Some(face) => r.cover_uv_at(image.w, image.h, middle(face)),
            None => r.cover_uv(image.w, image.h, plx_ui::Crop::Headshot),
        };
        put(p.alpha(image.shown), image.tex, uv, r, rad, f);
    }

    fn paint<H: AppLike>(&self, f: &DrawFrame<'_, '_, H>) {
        let Some((sid, _, portrait)) = &self.person else { return };
        let p = Painter::root();
        let grown = Grown::new(self.from, self.from.w * 0.5, f.page_alpha);
        let (seen, z) = (grown.content(), self.zoom.pos.clamp(0.0, 1.0));
        let win = self.window();
        let frame = grown.rect(between(win, Rect::FULL, z));
        let rad = grown.rad(theme::ALERT_PANEL_RAD * (1.0 - z));
        widgets::panel_ground(p, frame, rad, f.underlay, widgets::Ground::Sheet);
        if z > 0.0 {
            p.rrect(frame, rad, rad, theme::scrim_black(z));
        }

        p.clip(frame);
        let place = |i: usize, s: Slot| {
            let r = Rect::new(win.x + s.x, win.y + STAGE_TOP + (STAGE.h - s.h) * 0.5, s.w, s.h);
            between(r, self.filled(i), z)
        };
        let corner = STAGE_RAD * (1.0 - z);
        let mut here = None;
        self.stage().each(|i, s| {
            let r = place(i, s);
            if i == self.at {
                here = Some((r, s.focus));
            } else if seen > 0.0 && r.x < frame.x + frame.w && r.x + r.w > frame.x {
                let light = REST_LIGHT + (1.0 - REST_LIGHT) * s.focus.max(z);
                self.draw_photo(p.alpha(seen).rgb(light), i, r, corner, s.focus);
            }
        });
        let Some((r, focus)) = here else {
            p.clip_clear();
            return;
        };
        // the header's portrait flies to where the picture in focus stands, and turns into it
        let (flying, turn) = (grown.rect(r), grown.rad(corner));
        if f.page_alpha < 1.0 {
            widgets::card(p, flying, Art::Person { sid: *sid, key: portrait, res: PORTRAIT_RES }, turn, false, 1.0, focus);
        }
        if seen > 0.0 {
            let light = REST_LIGHT + (1.0 - REST_LIGHT) * focus.max(z);
            self.draw_photo(p.alpha(seen).rgb(light), self.at, flying, turn, focus);
        }

        let chrome = seen * (1.0 - z);
        if chrome > 0.0 {
            // the words belong to the picture they stand under, so they come in as it arrives
            let words = chrome * ((focus - 0.6) / 0.4).clamp(0.0, 1.0);
            self.draw_caption(p.alpha(words), win, r.cx());
            let deck = chrome * self.deck.pos.clamp(0.0, 1.0);
            if deck > 0.0 {
                self.small().each(|i, s| {
                    let r = Rect::new(win.x + s.x, win.y + DECK_CY - s.h * 0.5, s.w, s.h);
                    if r.x < win.x + win.w && r.x + r.w > win.x {
                        let light = REST_LIGHT + (1.0 - REST_LIGHT) * s.focus;
                        self.draw_thumb(p.alpha(deck).rgb(light), i, r, DECK_RAD, 0.0);
                    }
                });
            }
        }
        p.clip_clear();
        if f.page_alpha >= 1.0 {
            self.fetch_ahead(*sid);
        }
    }

    fn draw_caption(&self, p: Painter, win: Rect, cx: f32) {
        let c = &self.caption;
        let line = c.lead_w + if c.event_w > 0.0 { EVENT_GAP + c.event_w } else { 0.0 };
        let left = |w: f32| (cx - w * 0.5).clamp(win.x + STAGE.inset, (win.x + win.w - STAGE.inset - w).max(win.x + STAGE.inset));
        let at = |x: f32, cy: f32| Rect::new(x, win.y + cy - 20.0, 0.0, 40.0);
        let x = left(line);
        let ink = if c.bold { theme::TEXT_PRIMARY } else { theme::TEXT_SECONDARY };
        let lead = Label::new(c.lead.as_ptr(), theme::size::BODY, ink).h(HAlign::Left);
        (if c.bold { lead.bold() } else { lead }).draw(p, at(x, CAPTION_CY));
        if c.event_w > 0.0 {
            Label::new(c.event.as_ptr(), theme::size::BODY, theme::TEXT_SECONDARY).h(HAlign::Left).draw(p, at(x + c.lead_w + EVENT_GAP, CAPTION_CY));
        }
        if c.credit_w > 0.0 {
            Label::new(c.credit.as_ptr(), theme::size::CAPTION, theme::TEXT_TERTIARY).h(HAlign::Left).draw(p, at(left(c.credit_w), CREDIT_CY));
        }
    }

    /// The next picture to come into view on the right, so a step finds it ready. One and no more:
    /// two that are not on screen can only have the store's last free slot by turns, each fetched and
    /// decoded again as the other lands.
    fn next_hidden(&self) -> Option<usize> {
        let mut next = None;
        self.stage().each(|i, s| {
            if next.is_none() && i > self.at && s.x >= self.wide.pos {
                next = Some(i);
            }
        });
        next
    }

    fn fetch_ahead(&self, sid: u16) {
        if let Some(i) = self.next_hidden() {
            let (w, h) = self.res(i, false);
            widgets::warm_tex_on(sid, &self.photos[i].url, w, h, 0);
        }
    }
}

/// Air between the date and the event.
const EVENT_GAP: f32 = 18.0;

/// A picture as a card, or bare once its corners are square (full screen): the card's shader draws
/// its shadow outside the corners, and with none the picture's own edge would run on into it.
fn put(p: Painter, tex: u32, uv: [f32; 4], r: Rect, rad: f32, f: f32) {
    if rad < 1.0 {
        p.tex_uv(tex, uv, r, 0.0, theme::TINT_WHITE);
    } else {
        p.tex_carded(tex, uv, r, rad, theme::TINT_WHITE, f);
    }
}

fn middle(face: FaceBox) -> (f32, f32) {
    (face.x + face.w * 0.5, face.y + face.h * 0.5)
}

impl<H: AppLike + PersonLike> Machine<H> for PersonPhotosScreen {
    type Ev = ScreenEvent<H>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                if self.person.is_none() {
                    if let Some(p) = H::person(cx).current() {
                        let who = self.open(p);
                        let (reply, inbox) = channel();
                        self.inbox = Some(inbox);
                        fx.push(Fx::App(AppFx::Preferences(PreferenceCmd::MrayPhotos { who, reply })));
                    }
                }
                if self.receive() {
                    fx.invalidate(Provenance::Landing(fx.from()));
                }
                self.tick(t.dt(), cx.measure);
                Handled::Yes
            }
            ScreenEvent::Input(input) => match input.kind {
                InputKind::Key { key: Key::Back, edge: Edge::Down, .. } => {
                    if self.zoomed {
                        self.toggle_zoom();
                        fx.invalidate(Provenance::Input);
                    } else {
                        fx.push(Fx::Nav(NavOp::Dismiss(self.entry)));
                    }
                    Handled::Yes
                }
                InputKind::Key { key, edge: edge @ (Edge::Down | Edge::Repeat), .. } => {
                    match key {
                        Key::Left => { self.walk(self.at.saturating_sub(1)); }
                        Key::Right => { self.walk(self.at + 1); }
                        // a held OK opened the window: only a press of its own zooms
                        Key::Ok if edge == Edge::Down => self.toggle_zoom(),
                        _ => return Handled::Yes,
                    }
                    fx.invalidate(Provenance::Input);
                    Handled::Yes
                }
                InputKind::Click { x, y, .. } => {
                    self.click(x, y);
                    fx.invalidate(Provenance::Input);
                    Handled::Yes
                }
                InputKind::Wheel { dy } => {
                    let to = if dy < 0.0 { self.at + 1 } else { self.at.saturating_sub(1) };
                    if dy != 0.0 && self.walk(to) {
                        fx.invalidate(Provenance::Input);
                    }
                    Handled::Yes
                }
                // modal: nothing falls through to the page beneath
                InputKind::Pointer { .. } => Handled::Yes,
                _ => Handled::No,
            },
            _ => Handled::No,
        }
    }
}

/// No focusable element: the window's one cursor is the picture in focus, moved by its own keys. The
/// large strip slides under a hovering pointer, so a hover must not move it.
impl<H: AppLike + PersonLike> Focusable<H> for PersonPhotosScreen {
    fn groups(&self, _cx: &Cx<'_, H>, _out: &mut Vec<GroupSpec>) {}
    fn group_of(&self, _key: &u32, _cx: &Cx<'_, H>) -> Option<GroupId> {
        None
    }
    fn neighbour(&self, _key: FocusKey<u32>, _dir: Dir, _cx: &Cx<'_, H>) -> Step<u32> {
        Step::Edge
    }
    fn place(&self, _key: &u32, _cx: &Cx<'_, H>, _at: At) -> Option<Placed> {
        None
    }
    fn reconcile(&self, want: FocusKey<u32>, _cx: &Cx<'_, H>) -> FocusKey<u32> {
        want
    }
    fn seat(&self, _g: GroupId, _from: Placed, _cx: &Cx<'_, H>) -> FocusKey<u32> {
        FocusKey { entry: self.entry, elem: 0 }
    }
}

impl LogicalState for PersonPhotosScreen {
    fn write(&self, c: &mut Canon) {
        c.u32(self.photos.len() as u32).u32(self.at as u32).bool(self.zoomed).f32(self.pos.pos).f32(self.pos.vel);
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&format!("photos count={} at={} zoomed={} listed={}", self.photos.len(), self.at, u8::from(self.zoomed), u8::from(self.listed)));
    }
}

impl<H: AppLike + PersonLike> Screen<H> for PersonPhotosScreen {
    fn name(&self) -> &'static str {
        "photos"
    }
    fn state(&self) -> &dyn LogicalState {
        self
    }
    fn crumb(&self, _cx: &Cx<'_, H>) -> Option<std::borrow::Cow<'_, str>> {
        None
    }
    fn prepare(&mut self, _b: &mut plx_ui::frame::Budget, _cx: &Cx<'_, H>) {}
    fn scrim(&self) -> Scrim {
        Scrim::dim(theme::underlay::DIM_PROSE)
    }
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, H>) {
        // a surface is never part of a blur source
        if plx_gfx::gfx::blur_source_pass() {
            return;
        }
        plx_ui::profile::phase("dt.photos", || self.paint(f));
    }
    fn render(&self) -> RenderStrategy {
        RenderStrategy::Page
    }
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plx_ui::fixture::FixtureMeasure;

    const DT: f32 = 1.0 / 60.0;

    fn photo(id: &str, aspect: f32) -> Photo {
        Photo {
            id: id.into(),
            date: None,
            caption: String::new(),
            credit: String::new(),
            aspect,
            face: None,
            thumb: format!("https://t/{id}"),
            url: format!("https://u/{id}"),
        }
    }

    fn list(building: bool, ids: &[&str]) -> Photos {
        Photos { building, list: ids.iter().map(|id| photo(id, 0.667)).collect() }
    }

    /// The window as it stands before the service answers, and the service's end of the channel.
    fn opened() -> (PersonPhotosScreen, std::sync::mpsc::Sender<Photos>) {
        let mut s = PersonPhotosScreen::new(EntryId(1), [0; 4]);
        s.photos = vec![photo("", 0.667)];
        s.person = Some((0, "Ann".into(), "https://p".into()));
        let (tx, rx) = channel();
        s.inbox = Some(rx);
        (s, tx)
    }

    fn settle(s: &mut PersonPhotosScreen) {
        for _ in 0..240 {
            s.tick(DT, &FixtureMeasure);
        }
    }

    #[test]
    fn the_window_hugs_what_it_holds_and_the_strip_comes_only_when_the_pictures_do_not_fit() {
        let _g = plx_base::testlock::serial();
        let (mut s, tx) = opened();
        settle(&mut s);
        assert_eq!((s.window().w, s.window().h), (MIN_W, SHORT), "the portrait alone");
        tx.send(list(false, &["a", "b"])).unwrap();
        assert!(s.receive());
        settle(&mut s);
        assert!(s.window().w > MIN_W && s.window().w < MAX_W && !s.has_deck());
        let (mut s, tx) = opened();
        tx.send(list(false, &["a", "b", "c", "d", "e", "f"])).unwrap();
        s.receive();
        settle(&mut s);
        assert!((s.window().w - MAX_W).abs() < 0.1 && (s.window().h - TALL).abs() < 0.1, "{:?}", s.window());
        assert!(s.window().y >= plx_ui::consts::MARGIN_Y - 1.0, "inside the safe area: {:?}", s.window());
    }

    #[test]
    fn a_full_window_paints_no_more_pictures_than_the_store_keeps_for_a_screen() {
        let _g = plx_base::testlock::serial();
        let (mut s, tx) = opened();
        let list = (0..60).map(|i| photo(&i.to_string(), ASPECT.0)).collect();
        tx.send(Photos { building: false, list }).unwrap();
        s.receive();
        settle(&mut s);
        for step in 0..236 {
            s.pos.jump(step as f32 * 0.25);
            let mut n = 0;
            let mut count = |_: usize, slot: Slot| n += usize::from(slot.x < s.wide.pos && slot.x + slot.w > 0.0);
            s.stage().each(&mut count);
            s.small().each(&mut count);
            assert!(n <= plx_ui::tex::ON_SCREEN_ART_MAX, "{n} at {}", s.pos.pos);
        }
        s.at = 3;
        s.pos.jump(3.0);
        let next = s.next_hidden().unwrap();
        assert!(s.stage().slot(next - 1).unwrap().x < s.wide.pos && s.stage().slot(next).unwrap().x >= s.wide.pos);
    }

    #[test]
    fn the_finished_list_keeps_the_picture_the_viewer_chose() {
        let (mut s, tx) = opened();
        tx.send(list(true, &["b", "c", "d"])).unwrap();
        assert!(s.receive());
        assert_eq!(s.at, 0);
        s.walk(1);
        s.pos.jump(1.0);
        tx.send(list(true, &["x", "b", "c", "d"])).unwrap();
        assert!(!s.receive(), "a step between the first answer and the last is not shown");
        tx.send(list(false, &["a", "b", "b2", "c", "d"])).unwrap();
        assert!(s.receive());
        assert_eq!((s.photos[s.at].id.as_str(), s.pos.pos), ("c", 3.0), "it does not move on screen");
    }

    #[test]
    fn an_untouched_window_ends_on_the_newest() {
        let (mut s, tx) = opened();
        tx.send(list(true, &["b", "c"])).unwrap();
        s.receive();
        tx.send(list(false, &["a", "b", "c"])).unwrap();
        s.receive();
        assert_eq!(s.photos[s.at].id, "a");
    }

    #[test]
    fn no_answer_leaves_the_portrait() {
        let (mut s, tx) = opened();
        tx.send(list(false, &[])).unwrap();
        assert!(!s.receive());
        drop(tx);
        assert!(!s.receive());
        assert!(s.inbox.is_none() && s.photos.len() == 1);
        s.walk(5);
        assert_eq!(s.at, 0);
    }

    #[test]
    fn a_click_walks_to_the_picture_under_it_and_zooms_the_one_in_focus() {
        let _g = plx_base::testlock::serial();
        let (mut s, tx) = opened();
        tx.send(list(false, &["a", "b", "c", "d", "e", "f"])).unwrap();
        s.receive();
        settle(&mut s);
        let win = s.window();
        let second = s.stage().slot(1).unwrap();
        s.click(win.x + second.x + 5.0, 400.0);
        assert_eq!(s.at, 1);
        settle(&mut s);
        let last = s.small().slot(5).unwrap();
        s.click(win.x + last.x + 5.0, win.y + DECK_CY);
        assert_eq!((s.at, s.zoomed), (5, false));
        settle(&mut s);
        let here = s.stage().slot(5).unwrap();
        s.click(win.x + here.x + 5.0, 400.0);
        assert!(s.zoomed);
    }
}
