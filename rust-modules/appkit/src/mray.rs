//! **M-Ray's pure model**: what the pause screen's cast layer shows and where focus goes, with no
//! drawing and no IO (the player screen owns both). The plugin is off by default; while it is, the
//! player never builds a [`Model`] input with `on` set, and nothing here runs.
//!
//! * **When**: [`Model::tick`] asks for the scene [`DEBOUNCE_MS`] into a pause, shows nothing
//!   before [`SHOW_MS`], re-asks every [`POLL_MS`] while the service answers `loading` (showing the
//!   cast and trivia those replies already carry) and stops after [`LIMIT_MS`]. Final answers go
//!   in a bounded cache. A scene is one frame: the cache and the running pause are keyed by the
//!   title and the film's own time, [`SAME_FRAME_MS`] apart at most.
//! * **What**: faces at or above [`MIN_CONFIDENCE`] that are on screen become name tags; a face
//!   the picture mode crops off joins the cast. Without tags the first of the cast stand beside the
//!   dock as named pills ([`name_pills`]); the cast row opens only from the dock.
//! * **Where**: face boxes are relative to the film's picture ([`face_rect`]); [`place_tags`] puts
//!   each tag beside its face (right, else left, below, above), clear of every face, the screen
//!   margins and the zones the other pieces and the captions occupy.
//! * **Focus**: it stays on the transport until the viewer enters ([`Model::recall`]), so OK keeps
//!   resuming. A late answer never moves a focus the viewer has set.
//! * **Motion**: [`Motion`] gives each piece its own item-menu spring (`APPEAR_K`), so whatever
//!   arrives later enters then, or an opacity-only ramp when reduced motion is asked for.

use plx_plex::plex::mray::{Face, FaceBox, MrayError, Person, Phase, Scene, Trivia, MAX_CAST, MIN_CONFIDENCE};
use plx_ui::consts::{MARGIN_X, MARGIN_Y, SCR_H, SCR_W};
use plx_ui::Rect;

/// Pause time before the first ask, so a scrub does not ask for every frame it passes.
pub const DEBOUNCE_MS: u32 = 250;
/// Pause time before anything is drawn.
pub const SHOW_MS: u32 = 1000;
/// Re-ask period while the service says `loading`.
pub const POLL_MS: u32 = 1000;
/// Asking stops this long into a pause; a new scene takes 10 to 18 s.
pub const LIMIT_MS: u32 = 45_000;
/// The key-hint chip fades this long after the last key or arrival.
pub const HINT_MS: u32 = 6000;
/// A trivia line this long on screen counts as read and is reported to the service.
pub const READABLE_MS: u32 = 3000;
/// Film times this close are the same frame: the boxes of an answer belong to one frame only, and a
/// playhead settling after the pause must not ask twice.
pub const SAME_FRAME_MS: u64 = 120;
/// Scenes kept in memory.
pub const CACHE_MAX: usize = 8;
/// A focused tag lifts this far, in px.
pub const FOCUS_LIFT: f32 = 4.0;
/// Focus transitions and the trivia crossfade take this long.
pub const FOCUS_MS: u32 = 150;
/// Pieces arriving together enter this far apart, the first six only.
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
/// The focused circle's name pill, and the air between it and the circles.
pub const CAST_LABEL_H: f32 = 48.0;
pub const CAST_LABEL_GAP: f32 = 32.0;
/// Circles drawn at once: as many as end left of the trivia pill.
pub const CAST_VISIBLE: usize = 10;

/// The pieces [`Motion`] animates: one slot per name tag (`0..5`), then these.
pub const P_DOCK: usize = 5;
pub const P_CAST: usize = 6;
pub const P_TRIVIA: usize = 7;
/// The "finding" note.
pub const P_NOTE: usize = 8;
pub const P_HINT: usize = 9;
/// The first named pill; [`MAX_NAMES`] slots from here.
pub const P_NAMES: usize = 10;
/// Named pills beside the dock, at most.
pub const MAX_NAMES: usize = 5;
const PIECES: usize = P_NAMES + MAX_NAMES;

fn same_frame(a: u64, b: u64) -> bool {
    a.abs_diff(b) <= SAME_FRAME_MS
}

/// What the layer is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// Nothing: not paused long enough, off, or nothing to show.
    None,
    /// The "finding" note, with whatever cast and trivia have arrived.
    Loading,
    /// Tags, dock, trivia.
    Tags,
    /// No faces, or the title's own cast: the dock, named pills, trivia.
    Cast,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Tag(usize),
    Dock,
    Trivia,
    Cast(usize),
    /// A named pill: the cast's `i`th person.
    Name(usize),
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
    /// Focus left for the transport (Down off the bottom).
    ToTransport,
    /// Open [`Model::focused_person`]'s page.
    Person,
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

/// A face box on the screen. The box is relative to the film's own picture, which `picture` places
/// on the canvas: letterboxed, pillarboxed, or larger than the screen under Fill and Zoom.
pub fn face_rect(b: &FaceBox, picture: Rect) -> Rect {
    Rect::new(picture.x + b.x * picture.w, picture.y + b.y * picture.h, b.w * picture.w, b.h * picture.h)
}

/// The part of a face the screen shows, or `None` when more than half of it is cropped away.
pub fn visible_face(r: Rect) -> Option<Rect> {
    let x = r.x.max(0.0);
    let y = r.y.max(0.0);
    let (w, h) = ((r.x + r.w).min(SCR_W) - x, (r.y + r.h).min(SCR_H) - y);
    (w > 0.0 && h > 0.0 && w * h >= 0.5 * r.w * r.h).then(|| Rect::new(x, y, w, h))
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

/// The box is the face, not the head, so a tag's distance grows with it: this share of the face's
/// width at the sides and below, more above for the hair.
const EARS: f32 = 0.12;
const HAIR: f32 = 0.2;
/// An overlap outweighs every preference.
const BLOCKED: f32 = 1.0e6;

/// The distance between two rects, edge to edge.
fn apart(a: Rect, b: Rect) -> f32 {
    let dx = (b.x - (a.x + a.w)).max(a.x - (b.x + b.w)).max(0.0);
    let dy = (b.y - (a.y + a.h)).max(a.y - (b.y + b.h)).max(0.0);
    (dx * dx + dy * dy).sqrt()
}

/// The head around a face box, and the chest under it: a tag lying on either reads as that person's.
fn head(f: Rect) -> Rect {
    Rect::new(f.x - 0.1 * f.w, f.y - 0.18 * f.w, 1.2 * f.w, f.h + 0.18 * f.w)
}
fn chest(f: Rect) -> Rect {
    Rect::new(f.cx() - f.w, f.y + f.h, 2.0 * f.w, 2.0 * f.h)
}

/// Where face `i`'s tag may go, each with what it costs on its own: right, left, above and below
/// (centred or aligned to an edge of the face), at the head's distance and, dearer, close in.
fn candidates(i: usize, faces: &[(Rect, (f32, f32))], keep_out: &[Rect]) -> Vec<(f32, Side, Rect)> {
    let (face, (w, h)) = faces[i];
    let across = |x: f32| x.clamp(MARGIN_X, (SCR_W - MARGIN_X - w).max(MARGIN_X));
    let mut out = Vec::with_capacity(16);
    for (side_gap, top_gap, close) in
        [(TAG_GAP + EARS * face.w, TAG_GAP + HAIR * face.w, 0.0), (TAG_GAP, TAG_GAP, 50.0)]
    {
        out.push((close, Side::Right, Rect::new(face.x + face.w + side_gap, face.cy() - h * 0.5, w, h)));
        out.push((close, Side::Left, Rect::new(face.x - side_gap - w, face.cy() - h * 0.5, w, h)));
        for (side, y) in [(Side::Above, face.y - top_gap - h), (Side::Below, face.y + face.h + side_gap)] {
            for (x, lean) in [(face.cx() - w * 0.5, 10.0), (face.x, 15.0), (face.x + face.w - w, 15.0)] {
                out.push((close + lean, side, Rect::new(across(x), y, w, h)));
            }
        }
    }
    for (cost, _, r) in &mut out {
        let r = *r;
        let mut blocked = keep_out.iter().map(|k| overlap(r, *k)).sum::<f32>();
        let own = apart(r, face);
        for (j, (other, _)) in faces.iter().enumerate() {
            blocked += overlap(r, *other);
            if j != i {
                // nearer someone else than its own face, or lying on them
                if apart(r, *other) < own {
                    *cost += 1000.0;
                }
                let area = (r.w * r.h).max(1.0);
                *cost += 200.0 * overlap(r, chest(*other)) / area + 600.0 * (overlap(r, head(*other)) / area).min(1.0);
            }
        }
        if !inside_safe(r) {
            blocked += BLOCKED;
        }
        if blocked > 0.0 {
            *cost += BLOCKED + blocked;
        }
    }
    // cheapest first (stable, so ties keep the order above): the search stops early on that
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

/// What two tags cost together: overlapping is as bad as covering a face, touching or stacking
/// makes both hard to attribute.
fn between(a: Rect, b: Rect) -> f32 {
    let o = overlap(a, b.inset(-8.0));
    if o > 0.0 {
        return BLOCKED + o;
    }
    let across = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
    let down = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
    let near = (across > 0.0 && -down < TAG_H * 0.5) || (down > 0.0 && -across < 32.0);
    if near { 100.0 } else { 0.0 }
}

/// The cheapest combination found so far, and how many partial ones were looked at.
struct Search {
    /// `rest[k]`: the least the tags from `k` on can add, each at its own cheapest spot.
    rest: Vec<f32>,
    cost: f32,
    spots: Vec<(Side, Rect)>,
    visited: usize,
}

impl Search {
    fn over(all: &[Vec<(f32, Side, Rect)>]) -> Search {
        let mut rest = vec![0.0; all.len() + 1];
        for (k, spots) in all.iter().enumerate().rev() {
            rest[k] = rest[k + 1] + spots.first().map_or(0.0, |s| s.0);
        }
        let mut best = Search { rest, cost: f32::INFINITY, spots: Vec::new(), visited: 0 };
        best.walk(all, 0.0, &mut Vec::with_capacity(all.len()));
        best
    }

    fn walk(&mut self, all: &[Vec<(f32, Side, Rect)>], cost: f32, chosen: &mut Vec<(Side, Rect)>) {
        self.visited += 1;
        let depth = chosen.len();
        let Some(next) = all.get(depth) else {
            self.cost = cost;
            self.spots.clone_from(chosen);
            return;
        };
        let after = self.rest[depth + 1];
        for &(own, side, r) in next {
            // sorted by own cost: nothing further down can do better either
            if cost + own + after >= self.cost {
                break;
            }
            let total = chosen.iter().fold(cost + own, |c, (_, t)| c + between(r, *t));
            if total + after < self.cost {
                chosen.push((side, r));
                self.walk(all, total, chosen);
                chosen.pop();
            }
        }
    }
}

/// **Tag placement.** `faces` is every face rect (px) with its tag's size; `keep_out` is what the
/// tags must not touch besides faces and each other (dock, trivia, hint chip, the transport). All
/// tags are placed together: of every combination of [`candidates`] the cheapest wins, so one tag
/// does not take the only spot that reads right for another. A scene has at most five faces
/// (the reply is cut there), which keeps the search small; the caller keeps the result.
pub fn place_tags(faces: &[(Rect, (f32, f32))], keep_out: &[Rect]) -> Vec<Tag> {
    let all: Vec<_> = (0..faces.len()).map(|i| candidates(i, faces, keep_out)).collect();
    Search::over(&all)
        .spots
        .into_iter()
        .zip(faces)
        .map(|((side, r), (face, _))| {
            let rect = if inside_safe(r) { r } else { clamp_safe(r) };
            Tag { rect, face: *face, side }
        })
        .collect()
}

/// Where the key hint chip goes once the tags are placed: its usual top right corner, else the
/// left one. The chip is up for a few seconds, so it never moves a tag. `widest` is the chip's
/// widest form, so moving focus does not move it; `None` where neither corner is clear of the tags
/// and their faces.
pub fn hint_slot(hint: Rect, widest: f32, tags: &[Tag]) -> Option<Rect> {
    let free = |x: f32| {
        let r = Rect::new(x, hint.y, widest, hint.h);
        tags.iter().all(|t| overlap(r, t.rect.inset(-8.0)) == 0.0 && overlap(r, t.face) == 0.0)
    };
    [(SCR_W - MARGIN_X - widest, SCR_W - MARGIN_X - hint.w), (MARGIN_X, MARGIN_X)]
        .into_iter()
        .find(|&(at, _)| free(at))
        .map(|(_, x)| Rect::new(x, hint.y, hint.w, hint.h))
}

/// Where the fixed pieces sit. Sizes are the drawn ones; a zero width is a piece that is not there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zones {
    pub dock: Rect,
    pub cast_row: Rect,
    pub trivia: Rect,
    pub note: Rect,
    pub hint: Rect,
    /// Everything from the floor down: the transport, and the captions when they are below.
    pub below: Rect,
}

/// The measured widths (and the trivia pill's height) the zones are laid out from.
#[derive(Clone, Copy, Debug, Default)]
pub struct Widths {
    pub dock: f32,
    pub cast: f32,
    pub trivia: f32,
    pub trivia_h: f32,
    pub note: f32,
    pub hint: f32,
}

/// Lays the pieces out above the transport (`hud_top` is the top of its tallest stop) and clear of
/// `caption`, the drawn captions' bounds: a low caption lifts the bottom pieces above it, a high
/// one pushes the hint chip below it.
pub fn layout_zones(hud_top: f32, caption: Option<Rect>, cast_open: bool, w: Widths) -> Zones {
    let (mut floor, mut top) = (hud_top, MARGIN_Y);
    if let Some(c) = caption.filter(|c| c.w > 0.0 && c.h > 0.0) {
        if c.cy() >= SCR_H * 0.5 {
            floor = floor.min(c.y);
        } else {
            top = top.max(c.y + c.h + PILL_GAP);
        }
    }
    let y = floor - PILL_GAP - DOCK_H;
    let dock = Rect::new(MARGIN_X, y, w.dock, DOCK_H);
    let head = CAST_LABEL_H + CAST_LABEL_GAP;
    let trivia = Rect::new(SCR_W - MARGIN_X - w.trivia, floor - PILL_GAP - w.trivia_h, w.trivia, w.trivia_h);
    let note = if cast_open {
        // the row holds the left: the note stands over the trivia pill
        let under = if w.trivia > 0.0 { trivia.y - PILL_GAP - DOCK_H } else { y };
        Rect::new(SCR_W - MARGIN_X - w.note, under, w.note, DOCK_H)
    } else {
        // beside the dock: no pill stands there while the service is still finding
        let x = if w.dock > 0.0 { MARGIN_X + w.dock + PILL_GAP } else { MARGIN_X };
        Rect::new(x, y, w.note, DOCK_H)
    };
    Zones {
        dock,
        cast_row: Rect::new(MARGIN_X, y - head, w.cast, DOCK_H + head),
        trivia,
        note,
        hint: Rect::new(SCR_W - MARGIN_X - w.hint, top, w.hint, 48.0),
        below: Rect::new(0.0, floor, SCR_W, SCR_H - floor),
    }
}

/// The named pills beside `dock`, bottoms aligned with it: as many of the first [`MAX_NAMES`]
/// `widths` (the cast's, in order) as end before `right`.
pub fn name_pills(dock: Rect, right: f32, widths: impl Iterator<Item = f32>) -> Vec<Rect> {
    let mut x = dock.x + dock.w + PILL_GAP;
    widths
        .take(MAX_NAMES)
        .map_while(|w| {
            let r = Rect::new(x, dock.y + dock.h - TAG_H, w, TAG_H);
            x += w + PILL_GAP;
            (r.x + r.w <= right).then_some(r)
        })
        .collect()
}

// ---- motion -----------------------------------------------------------------------------------

/// One entry spring per piece, the shared `APPEAR_K` spring each, or a linear opacity ramp under
/// reduced motion. A piece enters when it is first wanted, whenever that is.
#[derive(Clone, Debug)]
pub struct Motion {
    pos: [f32; PIECES],
    vel: [f32; PIECES],
    want: u16,
    since: [u32; PIECES],
    reduced: bool,
}

impl Motion {
    pub fn new(reduced: bool) -> Self {
        Self { pos: [0.0; PIECES], vel: [0.0; PIECES], want: 0, since: [0; PIECES], reduced }
    }
    pub fn set_reduced(&mut self, r: bool) {
        self.reduced = r;
    }
    pub fn reduced(&self) -> bool {
        self.reduced
    }
    /// Aim the slots whose bits are set at in, the rest at out. Slots that become wanted together
    /// are staggered.
    pub fn aim(&mut self, want: u16, now: u32) {
        let mut order = 0;
        for i in 0..PIECES {
            if want & !self.want & (1 << i) != 0 {
                self.since[i] = now.saturating_add(STAGGER_MS * order);
                order = (order + 1).min(5);
            }
        }
        self.want = want;
    }
    pub fn wanted(&self) -> u16 {
        self.want
    }
    /// Step one frame. Returns whether anything still moves.
    pub fn step(&mut self, t: plx_machine::machine::Tick, present: &mut plx_machine::machine::PresentHandle<'_>) -> bool {
        let mut moving = false;
        for i in 0..PIECES {
            let go = self.want & (1 << i) != 0 && t.ms >= self.since[i];
            let target = if go { 1.0 } else { 0.0 };
            if self.pos[i] == target && self.vel[i] == 0.0 {
                moving |= self.want & (1 << i) != 0 && !go;
                continue;
            }
            if self.reduced {
                let step = t.dt() * 1000.0 / REDUCED_MS as f32;
                self.pos[i] = if target > self.pos[i] { (self.pos[i] + step).min(1.0) } else { (self.pos[i] - step).max(0.0) };
                self.vel[i] = 0.0;
                present.note(plx_machine::present::PresentEvent::Motion);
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
        self.pos[i].clamp(0.0, 1.0)
    }
    /// Rise remaining at slot `i`, px (0 under reduced motion).
    pub fn rise(&self, i: usize) -> f32 {
        if self.reduced { 0.0 } else { (1.0 - self.pos[i]).clamp(0.0, 1.0) * RISE }
    }
    /// Nothing visible any more.
    pub fn gone(&self) -> bool {
        self.want == 0 && self.pos.iter().all(|p| *p < GONE)
    }
    /// Is anything not yet at rest?
    pub fn animating(&self) -> bool {
        (0..PIECES).any(|i| {
            let target = if self.want & (1 << i) != 0 { 1.0 } else { 0.0 };
            (self.pos[i] - target).abs() > 0.002
        })
    }
}

// ---- cache ------------------------------------------------------------------------------------

#[derive(Default)]
pub struct Cache {
    entries: Vec<(String, u64, Scene)>,
}

impl Cache {
    pub fn get(&mut self, rk: &str, position_ms: u64) -> Option<&Scene> {
        let i = self.entries.iter().position(|(r, t, _)| r == rk && same_frame(*t, position_ms))?;
        let e = self.entries.remove(i);
        self.entries.push(e);
        self.entries.last().map(|(_, _, s)| s)
    }
    pub fn put(&mut self, rk: &str, position_ms: u64, scene: Scene) {
        self.entries.retain(|(r, t, _)| !(r == rk && same_frame(*t, position_ms)));
        if self.entries.len() >= CACHE_MAX {
            self.entries.remove(0);
        }
        self.entries.push((rk.to_owned(), position_ms, scene));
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
    /// The film's time of the frame on screen.
    pub position_ms: u64,
    /// Where the video picture sits on the canvas.
    pub picture: Rect,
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
    /// Paused, waiting out [`DEBOUNCE_MS`].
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
    key: Option<(String, u64)>,
    /// The latest answer: partial while the service is still looking.
    data: Option<Scene>,
    picture: Rect,
    /// Indexes into `data.faces` of the faces on screen.
    faces: Vec<usize>,
    /// The cast row's people: the cropped-off faces', then the answer's.
    cast: Vec<Person>,
    view: View,
    pub focus: Focus,
    last_tag: Option<usize>,
    /// The circle last focused: where the row is scrolled and where focus returns to.
    cast_at: usize,
    cast_open: bool,
    /// How many named pills the last frame found room for ([`Model::set_names`]).
    names: usize,
    /// The viewer put M-Ray away (Back, Play/Pause); lasts until playback resumes.
    hidden: bool,
    /// The service gave nothing usable (error, unavailable): the page is asked for the title's own
    /// cast, see [`Self::use_own_cast`].
    fallback_due: bool,
    trivia_i: usize,
    /// The trivia line being faded out, and since when.
    trivia_from: Option<(usize, u32)>,
    last_key: u32,
    focus_at: u32,
    focus_prev: Focus,
    /// Counts data changes, for the idle gate.
    generation: u8,
    /// The numbered trivia line on screen, and since when.
    reading: Option<(u64, u32)>,
    /// The lines this pause has already reported as read.
    read: Vec<u64>,
}

const NO_PICTURE: Rect = Rect::new(0.0, 0.0, SCR_W, SCR_H);

impl Model {
    pub fn new(reduced: bool) -> Self {
        Self {
            motion: Motion::new(reduced),
            cache: Cache::default(),
            load: Load::Idle,
            paused_at: 0,
            key: None,
            data: None,
            picture: NO_PICTURE,
            faces: Vec::new(),
            cast: Vec::new(),
            view: View::None,
            focus: Focus::Transport,
            last_tag: None,
            cast_at: 0,
            cast_open: false,
            names: 0,
            hidden: false,
            fallback_due: false,
            trivia_i: 0,
            trivia_from: None,
            last_key: 0,
            focus_at: 0,
            focus_prev: Focus::Transport,
            generation: 0,
            reading: None,
            read: Vec::new(),
        }
    }

    pub fn view(&self) -> View {
        self.view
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
    /// The people who stand as named pills: in a scene with no tags, once the service has
    /// answered, those the subtitles name. A pill reads as "in this scene", so nobody else gets one.
    pub fn pills(&self) -> &[Person] {
        if self.view != View::Cast || !self.faces.is_empty() {
            return &[];
        }
        let named = self.cast.iter().take_while(|p| p.mentioned).count();
        &self.cast[..named.min(MAX_NAMES)]
    }
    /// The named pills there are to move onto: none while the cast row stands over them.
    pub fn names(&self) -> usize {
        if self.cast_open { 0 } else { self.names.min(self.pills().len()) }
    }
    /// The cast not already on screen as a tag or a drawn pill: what the dock's photos and count
    /// stand for.
    pub fn off_screen(&self) -> impl Iterator<Item = &Person> + Clone {
        let tagged = move |p: &Person| {
            self.data.as_ref().is_some_and(|s| {
                self.faces.iter().any(|&i| s.faces[i].person.tmdb == p.tmdb && s.faces[i].person.name == p.name)
            })
        };
        self.cast.iter().skip(self.names.min(self.pills().len())).filter(move |p| !tagged(p))
    }
    /// The page reports how many pills it drew.
    pub fn set_names(&mut self, n: usize, now: u32) {
        if n != self.names {
            self.names = n;
            self.settle_focus(now);
        }
    }
    /// The circle the cast row is scrolled to.
    pub fn cast_at(&self) -> usize {
        self.cast_at
    }
    pub fn is_hidden(&self) -> bool {
        self.hidden
    }
    pub fn picture(&self) -> Rect {
        self.picture
    }
    /// Still asking: the "finding" note is on.
    pub fn finding(&self) -> bool {
        matches!(self.load, Load::Inflight | Load::Polling(_))
    }
    /// M-Ray has focus (any piece but the hand-off).
    pub fn holds_focus(&self) -> bool {
        self.view != View::None && !self.hidden && self.focus != Focus::Transport
    }
    /// Drawn at all this frame.
    pub fn visible(&self) -> bool {
        !self.motion.gone()
    }
    /// Is there a piece to move onto?
    pub fn can_enter(&self) -> bool {
        self.view != View::None && (!self.faces.is_empty() || !self.cast.is_empty() || !self.trivia().is_empty())
    }
    pub fn focus_changed(&self) -> (Focus, u32) {
        (self.focus_prev, self.focus_at)
    }
    /// Focus progress of the current element, 0..1 over [`FOCUS_MS`].
    pub fn focus_t(&self, now: u32) -> f32 {
        (now.saturating_sub(self.focus_at) as f32 / FOCUS_MS as f32).clamp(0.0, 1.0)
    }
    /// The trivia line being faded out and how far the new one is in.
    pub fn trivia_fade(&self, now: u32) -> Option<(usize, f32)> {
        self.trivia_from
            .filter(|(_, at)| now.saturating_sub(*at) < FOCUS_MS)
            .map(|(from, at)| (from, now.saturating_sub(at) as f32 / FOCUS_MS as f32))
    }
    pub fn hint_visible(&self, now: u32) -> bool {
        self.view != View::None && !self.hidden && now.saturating_sub(self.last_key) < HINT_MS
    }
    pub fn hint_alpha(&self, now: u32) -> f32 {
        if !self.hint_visible(now) {
            return 0.0;
        }
        let left = HINT_MS - now.saturating_sub(self.last_key);
        (left as f32 / 400.0).clamp(0.0, 1.0)
    }

    /// Does anything on screen still change by itself: a focus fade, a trivia crossfade or the hint
    /// chip fading out. The entrance springs report their own motion.
    pub fn fading(&self, now: u32) -> bool {
        self.visible()
            && (self.focus_t(now) < 1.0
                || self.trivia_fade(now).is_some()
                || (self.hint_visible(now) && self.hint_alpha(now) < 1.0))
    }

    /// Faces M-Ray draws a tag for: confident and on screen.
    pub fn faces(&self) -> Vec<&Face> {
        self.data.as_ref().map_or_else(Vec::new, |s| self.faces.iter().map(|&i| &s.faces[i]).collect())
    }
    /// Tag order: left to right by face centre. Entries are indexes into [`Self::faces`].
    pub fn tag_order(&self) -> Vec<usize> {
        let faces = self.faces();
        let mut o: Vec<usize> = (0..faces.len()).collect();
        o.sort_by(|a, b| (faces[*a].bbox.x + faces[*a].bbox.w * 0.5).total_cmp(&(faces[*b].bbox.x + faces[*b].bbox.w * 0.5)));
        o
    }
    pub fn cast(&self) -> &[Person] {
        &self.cast
    }
    pub fn trivia(&self) -> &[Trivia] {
        self.data.as_ref().map_or(&[], |s| &s.trivia)
    }
    pub fn focused_person(&self) -> Option<&Person> {
        match self.focus {
            Focus::Tag(i) => self.faces.get(i).and_then(|&f| self.data.as_ref().map(|s| &s.faces[f].person)),
            Focus::Cast(i) | Focus::Name(i) => self.cast.get(i),
            _ => None,
        }
    }

    fn largest_face(&self) -> Option<usize> {
        let faces = self.faces();
        (0..faces.len()).max_by(|a, b| area(&faces[*a].bbox).total_cmp(&area(&faces[*b].bbox)))
    }

    /// Per-frame state: the pause clock, the ask, what is shown. Returns the ask to make.
    pub fn tick(&mut self, i: Input<'_>) -> Option<Ask> {
        if !i.on || !i.paused || i.rk.is_empty() {
            // Playing again, or off: everything resets except the cache.
            self.reset();
            self.motion.aim(0, i.now);
            return None;
        }
        if !self.key.as_ref().is_some_and(|(r, t)| r == i.rk && same_frame(*t, i.position_ms)) {
            // A new pause, a seek while paused or a corrected clock: another frame.
            self.drop_data();
            self.key = Some((i.rk.to_owned(), i.position_ms));
            self.load = Load::Waiting;
            self.paused_at = i.now;
        }
        let waited = i.now.saturating_sub(self.paused_at);
        if i.picture != self.picture {
            self.picture = i.picture;
            self.recompute();
        }
        let mut ask = None;
        if self.load == Load::Waiting && waited >= DEBOUNCE_MS {
            if let Some(s) = self.cache.get(i.rk, i.position_ms).cloned() {
                self.load = Load::Done;
                self.set_data(s);
            } else {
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
        if self.finding() && waited >= LIMIT_MS {
            // only the note leaves; what has arrived stays
            self.load = Load::Done;
            ask = None;
        }
        if !i.shown {
            // nothing may hold focus while it is not drawn
            self.set_focus(Focus::Transport, i.now);
        }
        self.refresh(i.now);
        self.motion.aim(if i.shown { self.pieces() } else { 0 }, i.now);
        // on screen means the pill is wanted and its entrance has all but finished
        let on_screen = (self.motion.wanted() & (1 << P_TRIVIA) != 0 && self.motion.alpha(P_TRIVIA) > 0.9)
            .then(|| self.trivia().get(self.trivia_i).and_then(|t| t.id))
            .flatten();
        if self.reading.map(|r| r.0) != on_screen {
            self.reading = on_screen.map(|id| (id, i.now));
        }
        ask
    }

    /// The numbered trivia line the viewer can see.
    pub fn reading(&self) -> Option<u64> {
        self.reading.map(|r| r.0)
    }

    /// The line that has just been on screen for [`READABLE_MS`]: each once a pause.
    pub fn take_read(&mut self, now: u32) -> Option<u64> {
        let (id, since) = self.reading?;
        if now.saturating_sub(since) < READABLE_MS || self.read.contains(&id) {
            return None;
        }
        self.read.push(id);
        Some(id)
    }

    /// The pieces on screen now.
    fn pieces(&self) -> u16 {
        if self.view == View::None || self.hidden {
            return 0;
        }
        let mut bits = 1 << P_HINT;
        if self.view == View::Tags {
            bits |= (1 << self.faces.len().min(P_DOCK)) - 1;
        }
        if !self.cast.is_empty() {
            bits |= 1 << if self.cast_open { P_CAST } else { P_DOCK };
        }
        if !self.cast_open {
            bits |= ((1 << self.pills().len()) - 1) << P_NAMES;
        }
        if !self.trivia().is_empty() {
            bits |= 1 << P_TRIVIA;
        }
        if self.view == View::Loading {
            bits |= 1 << P_NOTE;
        }
        bits
    }

    fn refresh(&mut self, now: u32) {
        let view = if now.saturating_sub(self.paused_at) < SHOW_MS {
            View::None
        } else if !self.faces.is_empty() {
            View::Tags
        } else if self.finding() {
            View::Loading
        } else if !self.cast.is_empty() || !self.trivia().is_empty() {
            View::Cast
        } else {
            View::None
        };
        if view != self.view {
            if self.view == View::None || view == View::Tags {
                self.last_key = now;
            }
            self.view = view;
        }
        self.settle_focus(now);
    }

    /// Focus never stays on a piece that is not there.
    fn settle_focus(&mut self, now: u32) {
        let shown = self.view != View::None;
        let ok = match self.focus {
            Focus::Tag(i) => self.view == View::Tags && i < self.faces.len(),
            Focus::Dock => shown && !self.cast_open && !self.cast.is_empty(),
            Focus::Cast(i) => shown && self.cast_open && i < self.cast.len(),
            Focus::Name(i) => i < self.names(),
            Focus::Trivia => shown && !self.trivia().is_empty(),
            Focus::Transport => true,
        };
        if !ok {
            let to = match self.focus {
                Focus::Dock | Focus::Cast(_) | Focus::Name(_) if shown && self.cast_open && !self.cast.is_empty() => Focus::Cast(0),
                // a pill that is gone never hands focus to another person
                Focus::Cast(_) | Focus::Name(_) if shown && !self.cast.is_empty() => Focus::Dock,
                _ => Focus::Transport,
            };
            self.set_focus(to, now);
        }
    }

    /// A reply to an earlier ask for (`rk`, `position_ms`). Stale replies are dropped.
    pub fn deliver(&mut self, rk: &str, position_ms: u64, r: Result<Scene, MrayError>, now: u32) {
        let asked = self.key.as_ref().is_some_and(|(r, t)| r == rk && same_frame(*t, position_ms));
        if !asked || self.load != Load::Inflight {
            return;
        }
        match r {
            Ok(s) => match s.phase {
                Phase::Loading => {
                    self.load = Load::Polling(now + POLL_MS);
                    if !s.cast.is_empty() || !s.trivia.is_empty() {
                        self.set_data(Scene { faces: Vec::new(), ..s });
                    }
                }
                Phase::Ready | Phase::NoFaces => {
                    self.cache.put(rk, position_ms, s.clone());
                    self.load = Load::Done;
                    self.set_data(s);
                }
                // an `error` reply keeps the cast it had resolved; any other has none
                Phase::Unavailable if !s.cast.is_empty() => {
                    self.load = Load::Done;
                    self.set_data(s);
                }
                Phase::Unavailable => self.give_up(),
            },
            Err(_) => self.give_up(),
        }
        self.refresh(now);
    }

    fn give_up(&mut self) {
        self.load = Load::Done;
        self.fallback_due = self.cast.is_empty();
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
        let trivia = self.trivia().to_vec();
        self.set_data(Scene { phase: Phase::NoFaces, faces: Vec::new(), cast, trivia });
        self.refresh(now);
    }

    pub fn awaiting_reply(&self) -> bool {
        self.load == Load::Inflight
    }
    pub fn timers_pending(&self, now: u32) -> bool {
        let waited = now.saturating_sub(self.paused_at);
        let due = match self.load {
            Load::Idle => return false,
            Load::Waiting => waited >= DEBOUNCE_MS,
            Load::Polling(at) => now >= at || waited >= LIMIT_MS,
            Load::Inflight => waited >= LIMIT_MS,
            Load::Done => false,
        };
        due || self.fallback_due || (self.view == View::None && waited >= SHOW_MS && (self.finding() || self.data.is_some()))
    }

    fn set_data(&mut self, s: Scene) {
        // focus stays with the person, wherever the new list puts them
        let person = match self.focus {
            Focus::Cast(i) => self.cast.get(i).map(|p| (p.tmdb, p.name.clone())),
            _ => None,
        };
        if self.trivia_i >= s.trivia.len() {
            self.trivia_i = 0;
        }
        self.trivia_from = None;
        self.data = Some(s);
        self.recompute();
        if let Some((tmdb, name)) = person {
            if let Some(i) = self.cast.iter().position(|p| p.tmdb == tmdb && p.name == name) {
                self.focus = Focus::Cast(i);
                self.cast_at = i;
            }
        }
    }

    fn recompute(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.faces.clear();
        self.cast.clear();
        let Some(s) = &self.data else { return };
        for (i, f) in s.faces.iter().enumerate().filter(|(_, f)| f.confidence >= MIN_CONFIDENCE) {
            if visible_face(face_rect(&f.bbox, self.picture)).is_some() {
                self.faces.push(i);
            } else {
                let mentioned = f.person.mentioned || s.cast.iter().any(|p| p.tmdb == f.person.tmdb && p.mentioned);
                self.cast.push(Person { mentioned, ..f.person.clone() });
            }
        }
        let cropped = self.cast.len();
        for p in &s.cast {
            if !self.cast[..cropped].iter().any(|c| c.tmdb == p.tmdb) {
                self.cast.push(p.clone());
            }
        }
        // whoever the subtitles are naming first; then the cropped faces and the billing order
        self.cast.sort_by_key(|p| !p.mentioned);
        self.cast.truncate(MAX_CAST);
    }

    fn drop_data(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.data = None;
        self.faces.clear();
        self.cast.clear();
        self.view = View::None;
        self.fallback_due = false;
        self.cast_open = false;
        self.cast_at = 0;
        self.focus = Focus::Transport;
        self.last_tag = None;
        self.trivia_i = 0;
        self.trivia_from = None;
        self.reading = None;
        self.read.clear();
    }

    fn reset(&mut self) {
        self.reading = None;
        self.read.clear();
        self.load = Load::Idle;
        self.key = None;
        self.hidden = false;
        self.fallback_due = false;
        self.focus = Focus::Transport;
        // kept drawn while it fades out; dropped once gone
        if self.motion.gone() && (self.data.is_some() || self.view != View::None) {
            self.drop_data();
        }
    }

    fn set_focus(&mut self, f: Focus, now: u32) {
        if let Focus::Cast(i) = f {
            self.cast_at = i;
        }
        if f != self.focus {
            self.focus_prev = self.focus;
            self.focus = f;
            self.focus_at = now;
        }
    }

    /// The last tag the viewer was on, else the largest face.
    fn tag_to_return_to(&self) -> Option<Focus> {
        if self.view != View::Tags {
            return None;
        }
        self.last_tag.filter(|t| *t < self.faces.len()).or_else(|| self.largest_face()).map(Focus::Tag)
    }

    /// A key press (down edge) while M-Ray holds focus. `Keyed::Pass` leaves it to the player.
    pub fn key(&mut self, dir: Dir, now: u32) -> Keyed {
        if !self.holds_focus() {
            return Keyed::Pass;
        }
        self.last_key = now;
        let has_trivia = !self.trivia().is_empty();
        let has_cast = !self.cast.is_empty();
        let names = self.names();
        let row = || Focus::Cast(self.cast_at.min(self.cast.len().saturating_sub(1)));
        let next = match (self.focus, dir) {
            (Focus::Tag(f), Dir::Left | Dir::Right) => {
                let order = self.tag_order();
                let at = order.iter().position(|x| *x == f).unwrap_or(0);
                let to = if dir == Dir::Left { at.checked_sub(1) } else { (at + 1 < order.len()).then_some(at + 1) };
                to.map(|i| Focus::Tag(order[i]))
            }
            (Focus::Tag(f), Dir::Down) => {
                self.last_tag = Some(f);
                Some(match () {
                    () if has_cast && self.cast_open => row(),
                    () if has_cast => Focus::Dock,
                    () if has_trivia => Focus::Trivia,
                    () => Focus::Transport,
                })
            }
            (Focus::Dock, Dir::Right) if names > 0 => Some(Focus::Name(0)),
            (Focus::Dock, Dir::Right) => has_trivia.then_some(Focus::Trivia),
            (Focus::Name(i), Dir::Left) => Some(i.checked_sub(1).map_or(Focus::Dock, Focus::Name)),
            (Focus::Name(i), Dir::Right) => {
                if i + 1 < names { Some(Focus::Name(i + 1)) } else { has_trivia.then_some(Focus::Trivia) }
            }
            (Focus::Dock | Focus::Trivia, Dir::Up) => self.tag_to_return_to(),
            (Focus::Dock | Focus::Trivia | Focus::Cast(_) | Focus::Name(_), Dir::Down) => {
                // without tags the row shows only while it is in use
                if self.view != View::Tags {
                    self.cast_open = false;
                }
                Some(Focus::Transport)
            }
            (Focus::Trivia, Dir::Left) if names > 0 => Some(Focus::Name(names - 1)),
            (Focus::Trivia, Dir::Left) => has_cast.then(|| if self.cast_open { row() } else { Focus::Dock }),
            (Focus::Cast(i), Dir::Left) => i.checked_sub(1).map(Focus::Cast),
            (Focus::Cast(i), Dir::Right) => {
                if i + 1 < self.cast.len() { Some(Focus::Cast(i + 1)) } else { has_trivia.then_some(Focus::Trivia) }
            }
            (Focus::Cast(_), Dir::Up) => {
                // back to the tags, or without them the dock, closing the row
                let to = self.tag_to_return_to().or_else(|| (self.view != View::Tags).then_some(Focus::Dock));
                if to.is_some() {
                    self.cast_open = false;
                }
                to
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
            Focus::Tag(_) | Focus::Cast(_) | Focus::Name(_) => Keyed::Person,
            Focus::Dock => {
                self.cast_open = true;
                self.set_focus(Focus::Cast(0), now);
                Keyed::Consumed
            }
            Focus::Trivia => {
                let n = self.trivia().len();
                if n > 1 {
                    self.trivia_from = Some((self.trivia_i, now));
                    self.trivia_i = (self.trivia_i + 1) % n;
                    Keyed::Trivia
                } else {
                    Keyed::Consumed
                }
            }
            Focus::Transport => Keyed::Pass,
        }
    }

    /// The pointer is on `f`, which is drawn: focus goes there.
    pub fn point(&mut self, f: Focus, now: u32) {
        if self.view == View::None || self.hidden {
            return;
        }
        if let Focus::Tag(i) = f {
            self.last_tag = Some(i);
        }
        self.set_focus(f, now);
        self.settle_focus(now);
        self.last_key = now;
    }

    /// Back from inside: puts M-Ray away. `false` when focus is not in it, so Back is the player's.
    pub fn back(&mut self, now: u32) -> bool {
        if !self.holds_focus() {
            return false;
        }
        self.hide();
        self.set_focus(Focus::Transport, now);
        true
    }

    /// A clean frame until playback resumes.
    pub fn hide(&mut self) {
        self.hidden = true;
    }

    /// Up from the transport enters M-Ray, bringing it back if it was put away: the largest face,
    /// else the first named pill, else the cast, else the trivia.
    pub fn recall(&mut self, now: u32) -> bool {
        if !self.can_enter() {
            return false;
        }
        let f = match self.largest_face().filter(|_| self.view == View::Tags) {
            Some(t) => {
                self.last_tag = Some(t);
                Focus::Tag(t)
            }
            None if self.names() > 0 => Focus::Name(0),
            None if !self.cast.is_empty() => {
                if self.cast_open { Focus::Cast(0) } else { Focus::Dock }
            }
            None => Focus::Trivia,
        };
        self.hidden = false;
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
            Focus::Name(i) => 64 + i as u64,
            Focus::Transport => 60,
        };
        (self.view as u64)
            | (f << 4)
            | (u64::from(self.hidden) << 12)
            | (u64::from(self.cast_open) << 13)
            | (u64::from(self.hint_visible(now)) << 14)
            | (u64::from(self.timers_pending(now)) << 15)
            | ((self.trivia_i as u64) << 16)
            | (u64::from(self.trivia_fade(now).is_some()) << 20)
            | (u64::from(self.motion.animating()) << 21)
            | (u64::from(self.generation) << 24)
            | (u64::from(self.motion.wanted()) << 32)
            // the ask in flight is polled by the screen, ten times a second
            | (if self.awaiting_reply() { u64::from(now / 100) << 42 } else { 0 })
    }
}

/// The first cast circle drawn when the row is at circle `at`: it scrolls so `at` is the last shown.
pub fn cast_first(at: usize) -> usize {
    (at + 1).saturating_sub(CAST_VISIBLE)
}

fn area(b: &FaceBox) -> f32 {
    b.w * b.h
}

#[cfg(test)]
#[path = "mray_tests.rs"]
mod tests;
