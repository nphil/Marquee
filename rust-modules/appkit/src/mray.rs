//! **M-Ray's pure model**: what the pause screen's cast layer shows and where focus goes, with no
//! drawing and no IO (the player screen owns both). The plugin is off by default; while it is, the
//! player never builds a [`Model`] input with `on` set, and nothing here runs.
//!
//! * **When**: [`Model::tick`] asks for the scene once the film has been paused for [`DELAY_MS`],
//!   re-asks every [`POLL_MS`] while the service answers `loading`, and keeps answers in a bounded
//!   cache keyed by (rating key, [`bucket`]).
//! * **What**: faces at or above [`MIN_CONFIDENCE`] become name tags; none usable falls back to the
//!   cast row; a scene with nothing to show leaves the pause screen exactly as it was.
//! * **Where**: [`place_tags`] puts each tag beside its face (right, else left, below, above), clear
//!   of every face, the screen margins and the zones the other pieces occupy.
//! * **Focus**: [`Model::key`] walks tags (left to right), the dock, the trivia pill and the cast
//!   row, and reports when focus leaves for the transport.
//! * **Motion**: [`Motion`] is the item-menu spring (`APPEAR_K`), staggered, or an opacity-only
//!   ramp when reduced motion is asked for.

use plx_plex::plex::mray::{Face, FaceBox, MrayError, Person, Phase, Scene, Trivia, MIN_CONFIDENCE};
use plx_ui::consts::{MARGIN_X, MARGIN_Y, SCR_H, SCR_W};
use plx_ui::Rect;

/// Pause time before the first ask.
pub const DELAY_MS: u32 = 1000;
/// Re-ask period while the service says `loading`.
pub const POLL_MS: u32 = 1000;
/// The loading pill gives up after this long without a scene; the pause screen is then left as it was.
pub const LOAD_TIMEOUT_MS: u32 = 4000;
/// The key-hint chip fades this long after the last key.
pub const HINT_MS: u32 = 6000;
/// Scenes within one bucket of the same title share a cache entry.
pub const BUCKET_MS: u64 = 10_000;
/// Scenes kept in memory.
pub const CACHE_MAX: usize = 8;
/// A focused tag lifts this far, in px.
pub const FOCUS_LIFT: f32 = 4.0;
/// Focus transitions take this long.
pub const FOCUS_MS: u32 = 150;
/// Items enter this far apart, the first six only.
pub const STAGGER_MS: u32 = 30;
/// Rise at the start of an entry, px.
pub const RISE: f32 = 16.0;
/// Reduced motion fades over at most this long.
pub const REDUCED_MS: u32 = 120;
/// A spring this close to zero on its way out is gone (`CLOSING_GONE`).
pub const GONE: f32 = 0.02;
/// The dim around the focused face, at most.
pub const DIM_MAX: f32 = 0.30;

pub const TAG_H: f32 = 88.0;
pub const TAG_GAP: f32 = 18.0;
pub const DOCK_H: f32 = 72.0;
pub const PILL_GAP: f32 = 24.0;
pub const CAST_R: f32 = 72.0;
pub const CAST_STEP: f32 = 92.0;

pub fn bucket(position_ms: u64) -> u64 {
    position_ms / BUCKET_MS
}

/// What is on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// Nothing: not paused long enough, off, or nothing to show.
    None,
    /// Dock plus the "Finding who's on screen" pill.
    Loading,
    /// Tags, dock, trivia.
    Tags,
    /// The cast row (fallback, or opened from the dock), trivia.
    Cast,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Tag(usize),
    Dock,
    Trivia,
    Cast(usize),
    /// Handed to the player's own transport.
    Transport,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

/// What a key did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keyed {
    /// Not M-Ray's; the player handles it.
    Pass,
    Consumed,
    /// Focus left for the transport (Down off the dock/trivia/cast row).
    ToTransport,
    /// Open this person's page.
    Person(u64),
    /// The trivia pill's pager moved.
    Trivia,
}

/// One face's tag, placed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tag {
    pub rect: Rect,
    pub face: Rect,
    pub side: Side,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Right,
    Left,
    Below,
    Above,
}

pub fn face_rect(b: &FaceBox) -> Rect {
    Rect::new(b.x * SCR_W, b.y * SCR_H, b.w * SCR_W, b.h * SCR_H)
}

fn overlap(a: Rect, b: Rect) -> f32 {
    let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
    let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
    if w > 0.0 && h > 0.0 { w * h } else { 0.0 }
}

fn inside_safe(r: Rect) -> bool {
    r.x >= MARGIN_X && r.y >= MARGIN_Y && r.x + r.w <= SCR_W - MARGIN_X && r.y + r.h <= SCR_H - MARGIN_Y
}

fn clamp_safe(mut r: Rect) -> Rect {
    r.x = r.x.clamp(MARGIN_X, (SCR_W - MARGIN_X - r.w).max(MARGIN_X));
    r.y = r.y.clamp(MARGIN_Y, (SCR_H - MARGIN_Y - r.h).max(MARGIN_Y));
    r
}

/// **Tag placement.** `faces` is every face rect (px) with its tag's size, in drawing order;
/// `keep_out` is what the tags must not touch besides faces and each other (dock, trivia, hint
/// chip, the transport). Each tag tries right of its face, then left, below, above; the first
/// candidate inside the safe area and touching no face, no other tag and no keep-out wins. With
/// none, the candidate with the least overlap, clamped into the safe area.
pub fn place_tags(faces: &[(Rect, (f32, f32))], keep_out: &[Rect]) -> Vec<Tag> {
    let mut placed: Vec<Tag> = Vec::with_capacity(faces.len());
    for (face, (w, h)) in faces {
        let cands = [
            (Side::Right, Rect::new(face.x + face.w + TAG_GAP, face.cy() - h * 0.5, *w, *h)),
            (Side::Left, Rect::new(face.x - TAG_GAP - w, face.cy() - h * 0.5, *w, *h)),
            (Side::Below, Rect::new(face.cx() - w * 0.5, face.y + face.h + TAG_GAP, *w, *h)),
            (Side::Above, Rect::new(face.cx() - w * 0.5, face.y - TAG_GAP - h, *w, *h)),
        ];
        let cost = |r: Rect| -> f32 {
            let mut c = 0.0;
            for (f, _) in faces {
                c += overlap(r, f.inset(-4.0));
            }
            for t in &placed {
                c += overlap(r, t.rect.inset(-8.0));
            }
            for k in keep_out {
                c += overlap(r, *k);
            }
            c
        };
        let mut best: Option<(f32, Side, Rect)> = None;
        let mut chosen = None;
        for (side, r) in cands {
            let r = if matches!(side, Side::Below | Side::Above) { Rect { x: r.x.clamp(MARGIN_X, (SCR_W - MARGIN_X - r.w).max(MARGIN_X)), ..r } } else { r };
            let c = cost(r) + if inside_safe(r) { 0.0 } else { 1.0e6 };
            if c == 0.0 {
                chosen = Some((side, r));
                break;
            }
            if best.is_none_or(|(b, ..)| c < b) {
                best = Some((c, side, r));
            }
        }
        let (side, rect) = chosen.unwrap_or_else(|| {
            let (_, s, r) = best.expect("four candidates");
            (s, clamp_safe(r))
        });
        placed.push(Tag { rect, face: *face, side });
    }
    placed
}

/// Where the fixed pieces sit, above the transport (`hud_top` is the top of the HUD's tallest
/// stop). Sizes are the drawn ones.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zones {
    pub dock: Rect,
    pub cast_row: Rect,
    pub trivia: Rect,
    pub hint: Rect,
    pub hud: Rect,
}

/// The measured widths (and the trivia pill's height) the zones are laid out from.
#[derive(Clone, Copy, Debug)]
pub struct Widths {
    pub dock: f32,
    pub cast: f32,
    pub trivia: f32,
    pub trivia_h: f32,
    pub hint: f32,
}

pub fn layout_zones(hud_top: f32, w: Widths) -> Zones {
    let Widths { dock: dock_w, cast: cast_w, trivia: trivia_w, trivia_h, hint: hint_w } = w;
    let y = hud_top - PILL_GAP - DOCK_H;
    Zones {
        dock: Rect::new(MARGIN_X, y, dock_w, DOCK_H),
        cast_row: Rect::new(MARGIN_X, y - 40.0, cast_w, DOCK_H + 40.0),
        trivia: Rect::new(SCR_W - MARGIN_X - trivia_w, hud_top - PILL_GAP - trivia_h, trivia_w, trivia_h),
        hint: Rect::new(SCR_W - MARGIN_X - hint_w, MARGIN_Y, hint_w, 48.0),
        hud: Rect::new(0.0, hud_top, SCR_W, SCR_H - hud_top),
    }
}

// ---- motion -----------------------------------------------------------------------------------

/// One staggered entry spring per item slot (tags 0..5, dock, trivia, hint), the shared
/// `APPEAR_K` spring each, or a linear opacity ramp under reduced motion.
#[derive(Clone, Debug)]
pub struct Motion {
    pos: [f32; 8],
    vel: [f32; 8],
    on: bool,
    since: u32,
    reduced: bool,
}

impl Motion {
    pub fn new(reduced: bool) -> Self {
        Self { pos: [0.0; 8], vel: [0.0; 8], on: false, since: 0, reduced }
    }
    pub fn set_reduced(&mut self, r: bool) {
        self.reduced = r;
    }
    pub fn reduced(&self) -> bool {
        self.reduced
    }
    /// Aim every slot at in (`true`) or out. Entering restarts the stagger clock.
    pub fn aim(&mut self, on: bool, now: u32) {
        if on && !self.on {
            self.since = now;
        }
        self.on = on;
    }
    pub fn is_on(&self) -> bool {
        self.on
    }
    /// Step one frame. Returns whether anything still moves.
    pub fn step(&mut self, t: plx_machine::machine::Tick, present: &mut plx_machine::machine::PresentHandle<'_>) -> bool {
        let mut moving = false;
        for i in 0..8 {
            let delay = STAGGER_MS * (i as u32).min(5);
            let go = self.on && t.ms >= self.since.saturating_add(delay);
            let target = if go { 1.0 } else { 0.0 };
            if self.reduced {
                let step = t.dt() * 1000.0 / REDUCED_MS as f32;
                self.pos[i] = if target > self.pos[i] { (self.pos[i] + step).min(1.0) } else { (self.pos[i] - step).max(0.0) };
                self.vel[i] = 0.0;
                if self.pos[i] != target {
                    present.note(plx_machine::present::PresentEvent::Motion);
                }
            } else {
                plx_machine::motion::spring(&mut self.pos[i], &mut self.vel[i], target, plx_ui::containers::modal::APPEAR_K, t, present);
                if target == 0.0 && self.pos[i] < GONE {
                    self.pos[i] = 0.0;
                    self.vel[i] = 0.0;
                }
            }
            if (self.pos[i] - target).abs() < 0.002 {
                self.pos[i] = target;
                self.vel[i] = 0.0;
            } else {
                moving = true;
            }
        }
        moving
    }
    /// 0..1 opacity of slot `i`.
    pub fn alpha(&self, i: usize) -> f32 {
        self.pos[i.min(7)].clamp(0.0, 1.0)
    }
    /// Rise remaining at slot `i`, px (0 under reduced motion).
    pub fn rise(&self, i: usize) -> f32 {
        if self.reduced { 0.0 } else { (1.0 - self.pos[i.min(7)]).clamp(0.0, 1.0) * RISE }
    }
    /// Nothing visible any more.
    pub fn gone(&self) -> bool {
        !self.on && self.pos.iter().all(|p| *p < GONE)
    }
    /// Is anything not yet at rest?
    pub fn animating(&self) -> bool {
        let target = if self.on { 1.0 } else { 0.0 };
        self.pos.iter().any(|p| (p - target).abs() > 0.002)
    }
}

// ---- cache ------------------------------------------------------------------------------------

#[derive(Default)]
pub struct Cache {
    entries: Vec<(String, u64, Scene)>,
}

impl Cache {
    pub fn get(&mut self, rk: &str, b: u64) -> Option<&Scene> {
        let i = self.entries.iter().position(|(r, k, _)| r == rk && *k == b)?;
        let e = self.entries.remove(i);
        self.entries.push(e);
        self.entries.last().map(|(_, _, s)| s)
    }
    pub fn put(&mut self, rk: &str, b: u64, scene: Scene) {
        self.entries.retain(|(r, k, _)| !(r == rk && *k == b));
        if self.entries.len() >= CACHE_MAX {
            self.entries.remove(0);
        }
        self.entries.push((rk.to_owned(), b, scene));
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

// ---- the model --------------------------------------------------------------------------------

/// Per-frame input from the player.
#[derive(Clone, Copy, Debug)]
pub struct Input<'a> {
    pub now: u32,
    /// The plugin is enabled and linked.
    pub on: bool,
    /// The film is paused on a settled, playing session.
    pub paused: bool,
    /// The transport is up and nothing else (menu, section, failure) owns the frame. The panel
    /// dim drops this, and M-Ray goes with the transport.
    pub shown: bool,
    pub rk: &'a str,
    pub position_ms: u64,
}

/// The ask [`Model::tick`] wants made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub rk: String,
    pub position_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Load {
    Idle,
    /// Paused, waiting out [`DELAY_MS`].
    Waiting,
    Inflight,
    /// Service said `loading`; ask again at this time.
    Polling(u32),
    Done,
}

pub struct Model {
    pub motion: Motion,
    cache: Cache,
    load: Load,
    paused_at: u32,
    loading_since: u32,
    key: Option<(String, u64)>,
    scene: Option<Scene>,
    view: View,
    pub focus: Focus,
    last_tag: Option<usize>,
    cast_open: bool,
    /// The user hid M-Ray with the glyph; lasts until playback resumes.
    hidden: bool,
    /// The service gave nothing usable (timeout, error, unavailable): the page is asked for the
    /// title's own cast, see [`Self::use_own_cast`].
    fallback_due: bool,
    /// The cast row on show is the title's own, so its people open Plex's person page.
    own_cast: bool,
    /// Back closed M-Ray; the next Back is the player's.
    trivia_i: usize,
    last_key: u32,
    focus_at: u32,
    focus_prev: Focus,
}

impl Model {
    pub fn new(reduced: bool) -> Self {
        Self {
            motion: Motion::new(reduced),
            cache: Cache::default(),
            load: Load::Idle,
            paused_at: 0,
            loading_since: 0,
            key: None,
            scene: None,
            view: View::None,
            focus: Focus::Transport,
            last_tag: None,
            cast_open: false,
            hidden: false,
            fallback_due: false,
            own_cast: false,
            trivia_i: 0,
            last_key: 0,
            focus_at: 0,
            focus_prev: Focus::Transport,
        }
    }

    pub fn view(&self) -> View {
        self.view
    }
    pub fn scene(&self) -> Option<&Scene> {
        self.scene.as_ref()
    }
    pub fn cache_len(&self) -> usize {
        self.cache.len()
    }
    pub fn trivia_index(&self) -> usize {
        self.trivia_i
    }
    pub fn cast_open(&self) -> bool {
        self.cast_open
    }
    pub fn is_hidden(&self) -> bool {
        self.hidden
    }
    /// M-Ray has focus (any piece but the hand-off).
    pub fn holds_focus(&self) -> bool {
        self.view != View::None && !self.hidden && self.focus != Focus::Transport
    }
    /// Drawn at all this frame.
    pub fn visible(&self) -> bool {
        self.view != View::None && !self.motion.gone()
    }
    pub fn focus_changed(&self) -> (Focus, u32) {
        (self.focus_prev, self.focus_at)
    }
    /// Focus progress of the current element, 0..1 over [`FOCUS_MS`].
    pub fn focus_t(&self, now: u32) -> f32 {
        (now.saturating_sub(self.focus_at) as f32 / FOCUS_MS as f32).clamp(0.0, 1.0)
    }
    pub fn hint_visible(&self, now: u32) -> bool {
        self.holds_focus() && now.saturating_sub(self.last_key) < HINT_MS
    }
    pub fn hint_alpha(&self, now: u32) -> f32 {
        if !self.hint_visible(now) {
            return 0.0;
        }
        let left = HINT_MS - now.saturating_sub(self.last_key);
        (left as f32 / 400.0).clamp(0.0, 1.0)
    }

    /// Faces M-Ray draws a tag for.
    pub fn faces(&self) -> Vec<&Face> {
        self.scene.as_ref().map_or_else(Vec::new, |s| s.faces.iter().filter(|f| f.confidence >= MIN_CONFIDENCE).collect())
    }
    /// Tag order: left to right by face centre. Entries are indexes into [`Self::faces`].
    pub fn tag_order(&self) -> Vec<usize> {
        let faces = self.faces();
        let mut o: Vec<usize> = (0..faces.len()).collect();
        o.sort_by(|a, b| (faces[*a].bbox.x + faces[*a].bbox.w * 0.5).total_cmp(&(faces[*b].bbox.x + faces[*b].bbox.w * 0.5)));
        o
    }
    pub fn cast(&self) -> &[Person] {
        self.scene.as_ref().map_or(&[], |s| &s.cast)
    }
    pub fn trivia(&self) -> &[Trivia] {
        self.scene.as_ref().map_or(&[], |s| &s.trivia)
    }
    pub fn trivia_now(&self) -> Option<&Trivia> {
        self.trivia().get(self.trivia_i)
    }

    /// Per-frame state: the pause clock, the ask, the fade target. Returns the ask to make.
    pub fn tick(&mut self, i: Input<'_>) -> Option<Ask> {
        if !i.on || !i.paused || i.rk.is_empty() {
            // Playing again, or off: everything resets except the cache.
            self.reset(i.now);
            self.motion.aim(false, i.now);
            return None;
        }
        if self.load == Load::Idle {
            self.load = Load::Waiting;
            self.paused_at = i.now;
        }
        let bk = bucket(i.position_ms);
        let same = self.key.as_ref().is_some_and(|(r, b)| r == i.rk && *b == bk);
        if !same && self.load != Load::Waiting {
            // A seek while paused: a different scene.
            self.drop_scene();
            self.load = Load::Waiting;
            self.paused_at = i.now;
        }
        let mut ask = None;
        if self.load == Load::Waiting && i.now.saturating_sub(self.paused_at) >= DELAY_MS {
            self.key = Some((i.rk.to_owned(), bk));
            if let Some(s) = self.cache.get(i.rk, bk).cloned() {
                self.adopt(s, i.now);
            } else {
                self.view = View::Loading;
                self.loading_since = i.now;
                self.load = Load::Inflight;
                ask = Some(Ask { rk: i.rk.to_owned(), position_ms: i.position_ms });
            }
        }
        if let Load::Polling(at) = self.load {
            if i.now >= at {
                self.load = Load::Inflight;
                ask = Some(Ask { rk: i.rk.to_owned(), position_ms: i.position_ms });
            }
        }
        if self.view == View::Loading && i.now.saturating_sub(self.loading_since) >= LOAD_TIMEOUT_MS {
            self.view = View::None;
            self.load = Load::Done;
            self.fallback_due = true;
            ask = None;
        }
        let want = self.view != View::None && !self.hidden && i.shown;
        self.motion.aim(want, i.now);
        if self.motion.gone() && self.view == View::None {
            self.focus = Focus::Transport;
        }
        ask
    }

    /// A reply to an earlier ask for (`rk`, `position_ms`). Stale replies are dropped.
    pub fn deliver(&mut self, rk: &str, position_ms: u64, r: Result<Scene, MrayError>, now: u32) {
        if self.key.as_ref() != Some(&(rk.to_owned(), bucket(position_ms))) || self.load != Load::Inflight {
            return;
        }
        match r {
            Ok(s) => match s.phase {
                Phase::Loading => self.load = Load::Polling(now + POLL_MS),
                Phase::Ready | Phase::NoFaces => {
                    self.cache.put(rk, bucket(position_ms), s.clone());
                    self.adopt(s, now);
                }
                // an `error` reply keeps the cast it had resolved; any other has none
                Phase::Unavailable if !s.cast.is_empty() => self.adopt(s, now),
                Phase::Unavailable => self.give_up(),
            },
            Err(_) => self.give_up(),
        }
    }

    fn give_up(&mut self) {
        self.view = View::None;
        self.load = Load::Done;
        self.fallback_due = true;
    }

    /// The service gave nothing usable and the page should offer the title's own cast.
    pub fn wants_fallback(&self) -> bool {
        self.fallback_due
    }
    /// Answers [`Self::wants_fallback`]: the cast row from the title's own Plex cast, no request
    /// made. Empty leaves the pause screen as it was.
    pub fn use_own_cast(&mut self, cast: Vec<Person>, now: u32) {
        self.fallback_due = false;
        if cast.is_empty() {
            return;
        }
        self.adopt(Scene { phase: Phase::NoFaces, faces: Vec::new(), cast, trivia: Vec::new() }, now);
        self.own_cast = true;
    }
    pub fn own_cast(&self) -> bool {
        self.own_cast
    }

    pub fn awaiting_reply(&self) -> bool {
        self.load == Load::Inflight
    }
    pub fn timers_pending(&self, now: u32) -> bool {
        if self.fallback_due || (self.view == View::Loading && now.saturating_sub(self.loading_since) >= LOAD_TIMEOUT_MS) {
            return true;
        }
        match self.load {
            Load::Waiting => now.saturating_sub(self.paused_at) >= DELAY_MS,
            Load::Polling(at) => now >= at,
            _ => false,
        }
    }

    fn drop_scene(&mut self) {
        self.scene = None;
        self.view = View::None;
        self.fallback_due = false;
        self.own_cast = false;
        self.cast_open = false;
        self.focus = Focus::Transport;
        self.last_tag = None;
        self.trivia_i = 0;
    }

    fn reset(&mut self, _now: u32) {
        if self.load != Load::Idle || self.view != View::None || self.hidden {
            self.load = Load::Idle;
            self.fallback_due = false;
            self.key = None;
            self.hidden = false;
            // keep `scene` drawn while it fades out; it is dropped once gone
            if self.motion.gone() {
                self.drop_scene();
            }
        } else if self.motion.gone() && self.scene.is_some() {
            self.drop_scene();
        }
    }

    fn adopt(&mut self, s: Scene, now: u32) {
        self.load = Load::Done;
        self.scene = Some(s);
        self.trivia_i = 0;
        let nf = self.faces().len();
        let has_cast = !self.cast().is_empty();
        let has_trivia = !self.trivia().is_empty();
        if nf > 0 {
            self.view = View::Tags;
            self.cast_open = false;
            let faces = self.faces();
            let largest = (0..faces.len()).max_by(|a, b| area(&faces[*a].bbox).total_cmp(&area(&faces[*b].bbox))).unwrap_or(0);
            self.set_focus(Focus::Tag(largest), now);
            self.last_tag = Some(largest);
        } else if has_cast {
            self.view = View::Cast;
            self.cast_open = true;
            self.set_focus(Focus::Cast(0), now);
        } else if has_trivia {
            self.view = View::Cast;
            self.cast_open = false;
            self.set_focus(Focus::Trivia, now);
        } else {
            self.view = View::None;
        }
        self.last_key = now;
    }

    fn set_focus(&mut self, f: Focus, now: u32) {
        if f != self.focus {
            self.focus_prev = self.focus;
            self.focus = f;
            self.focus_at = now;
        }
    }

    /// A key press (down edge). `Keyed::Pass` leaves it to the player.
    pub fn key(&mut self, dir: Dir, now: u32) -> Keyed {
        if !self.holds_focus() {
            return Keyed::Pass;
        }
        self.last_key = now;
        let order = self.tag_order();
        let has_trivia = !self.trivia().is_empty();
        let has_cast = !self.cast().is_empty();
        let next = match (self.focus, dir) {
            (Focus::Tag(f), Dir::Left | Dir::Right) => {
                let at = order.iter().position(|x| *x == f).unwrap_or(0);
                let to = if dir == Dir::Left { at.checked_sub(1) } else { (at + 1 < order.len()).then_some(at + 1) };
                to.map(|i| Focus::Tag(order[i]))
            }
            (Focus::Tag(f), Dir::Down) => {
                self.last_tag = Some(f);
                Some(if has_cast { Focus::Dock } else if has_trivia { Focus::Trivia } else { Focus::Transport })
            }
            (Focus::Tag(_), Dir::Up) => None,
            (Focus::Dock, Dir::Right) => has_trivia.then_some(Focus::Trivia),
            (Focus::Dock, Dir::Up) | (Focus::Trivia, Dir::Up) => self.last_tag.filter(|t| order.contains(t)).map(Focus::Tag),
            (Focus::Dock | Focus::Trivia | Focus::Cast(_), Dir::Down) => Some(Focus::Transport),
            (Focus::Trivia, Dir::Left) if self.cast_open => Some(Focus::Cast(self.cast().len().saturating_sub(1))),
            (Focus::Trivia, Dir::Left) => has_cast.then_some(Focus::Dock),
            (Focus::Cast(i), Dir::Left) => i.checked_sub(1).map(Focus::Cast),
            (Focus::Cast(i), Dir::Right) => {
                let last = self.cast().len().saturating_sub(1);
                if i < last { Some(Focus::Cast(i + 1)) } else { has_trivia.then_some(Focus::Trivia) }
            }
            (Focus::Cast(_), Dir::Up) => {
                // back to the tags, closing the row
                if self.view == View::Tags {
                    self.cast_open = false;
                    self.last_tag.filter(|t| order.contains(t)).map(Focus::Tag)
                } else {
                    None
                }
            }
            _ => None,
        };
        match next {
            Some(Focus::Transport) => {
                self.set_focus(Focus::Transport, now);
                Keyed::ToTransport
            }
            Some(f) => {
                self.set_focus(f, now);
                Keyed::Consumed
            }
            None => Keyed::Consumed,
        }
    }

    /// OK on the focused piece.
    pub fn press(&mut self, now: u32) -> Keyed {
        if !self.holds_focus() {
            return Keyed::Pass;
        }
        self.last_key = now;
        match self.focus {
            Focus::Tag(f) => self.faces().get(f).map_or(Keyed::Consumed, |x| Keyed::Person(x.person.tmdb)),
            Focus::Cast(i) => self.cast().get(i).map_or(Keyed::Consumed, |p| Keyed::Person(p.tmdb)),
            Focus::Dock => {
                self.cast_open = true;
                self.set_focus(Focus::Cast(0), now);
                Keyed::Consumed
            }
            Focus::Trivia => {
                let n = self.trivia().len();
                if n > 1 {
                    self.trivia_i = (self.trivia_i + 1) % n;
                    Keyed::Trivia
                } else {
                    Keyed::Consumed
                }
            }
            Focus::Transport => Keyed::Pass,
        }
    }

    /// Back: closes the cast row (when it was opened from the dock), else hides M-Ray. The
    /// returned bool is whether M-Ray took the key; after hiding, the next Back is the player's.
    pub fn back(&mut self, now: u32) -> bool {
        if self.view == View::None || self.hidden {
            return false;
        }
        if self.view == View::Tags && self.cast_open {
            self.cast_open = false;
            self.set_focus(Focus::Dock, now);
            return true;
        }
        if !self.holds_focus() && self.view != View::Loading {
            return false;
        }
        self.hidden = true;
        true
    }

    /// The hide glyph: a clean frame until playback resumes.
    pub fn hide(&mut self) {
        self.hidden = true;
    }

    /// Up from the transport brings M-Ray back with focus on the tags (or the dock).
    pub fn recall(&mut self, now: u32) -> bool {
        if self.view == View::None {
            return false;
        }
        self.hidden = false;
        let f = match (self.view, self.last_tag) {
            (View::Tags, Some(t)) => Focus::Tag(t),
            (View::Cast, _) if self.cast_open => Focus::Cast(0),
            (_, _) if !self.cast().is_empty() => Focus::Dock,
            _ => Focus::Trivia,
        };
        self.set_focus(f, now);
        self.last_key = now;
        true
    }

    /// Bits the idle gate folds into the frame fingerprint.
    pub fn fingerprint(&self, now: u32) -> u64 {
        let f = match self.focus {
            Focus::Tag(i) => 1 + i as u64,
            Focus::Dock => 10,
            Focus::Trivia => 11,
            Focus::Cast(i) => 12 + i as u64,
            Focus::Transport => 40,
        };
        (self.view as u64)
            | (f << 4)
            | (u64::from(self.hidden) << 12)
            | (u64::from(self.cast_open) << 13)
            | (u64::from(self.hint_visible(now)) << 14)
            | (u64::from(self.timers_pending(now)) << 15)
            | ((self.trivia_i as u64) << 16)
            | (u64::from(self.motion.is_on()) << 20)
            | (u64::from(self.motion.animating()) << 21)
            // the ask in flight is polled by the screen, ten times a second
            | (if self.awaiting_reply() { u64::from(now / 100) << 24 } else { 0 })
    }
}

/// Cast row length on screen.
pub const CAST_VISIBLE: usize = 12;

/// The first cast circle drawn when `focus` is on circle `focus`: the row scrolls so the focused one is the last shown.
pub fn cast_first(focus: usize) -> usize {
    (focus + 1).saturating_sub(CAST_VISIBLE)
}

fn area(b: &FaceBox) -> f32 {
    b.w * b.h
}

#[cfg(test)]
#[path = "mray_tests.rs"]
mod tests;
