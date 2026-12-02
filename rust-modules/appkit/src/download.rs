//! The Download button's state and the details sheet behind it. The button says one short word and
//! fills as bytes arrive; everything else a download can say is a row of the sheet.
use crate::progress_words as progress_text;
use plx_machine::machine::Measure;
use plx_platform::i18n::msg;
use plx_plex::plex::nzbget::{Post, PostStage};
use plx_plex::plex::progress::{Snapshot, Stage};
use plx_plex::plex::seerr::Kind;
use plx_ui::icons::{self, Icon};
use plx_ui::text_view::TextView;
use plx_ui::consts::{MARGIN_X, SCR_H, SCR_W};
use plx_ui::theme::{self, size, space};
use plx_ui::underlay::UnderlayField;
use plx_ui::widgets::{self, panel_ground, Button, ControlGround, ControlStyle, Ground};
use plx_ui::{Env, Painter, Rect, View};
use std::ffi::CStr;

/// The details sheet (and the Refine sheet beside it): a side panel at the right margin, from under
/// the strip to the bottom margin.
pub const SHEET_W: f32 = 860.0;
pub const SHEET_X: f32 = SCR_W - MARGIN_X - SHEET_W;
pub const SHEET_Y: f32 = 154.0;
pub const SHEET_BOTTOM: f32 = SCR_H - 64.0;

/// How the Download pill is tinted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    /// The pill fills with the accent as bytes arrive.
    Fill,
    /// A problem: the warning tint.
    Warn,
}

/// The Download button while its title is in flight: one capsule that is the progress bar. The accent
/// fills from the left as far as `fill`, the label in dark ink over it and in light ink beside it, so
/// no letter is split by the edge's own colour. A problem is the warning tint, unfilled. `whole` is the
/// capsule with the details segment, when one is joined to it. `pop` is the control's focus scale, 1.0 at rest.
pub fn flight_pill(p: Painter, label: &CStr, icon: Icon, tone: Tone, main: Rect, whole: Rect, fill: f32, pop: f32, measure: &dyn Measure) {
    // The focus pop, about the capsule's centre, so a pill with no focus plate of its own still shows where focus is.
    let grow = |r: Rect| Rect::new(whole.cx() + (r.x - whole.cx()) * pop, whole.cy() + (r.y - whole.cy()) * pop, r.w * pop, r.h * pop);
    let (main, whole) = (grow(main), grow(whole));
    let style = if tone == Tone::Warn { ControlStyle::Danger } else { ControlStyle::Accent };
    Button::new(c"".as_ptr(), size::BODY, whole).style(style).draw(&Env::inert(), p);
    let reach = if tone == Tone::Fill { main.w * fill.clamp(0.0, 1.0) } else { 0.0 };
    let (rest_ink, fill_ink) = match tone {
        Tone::Warn => (theme::CONTROL_DANGER_IDLE_INK, theme::CONTROL_DANGER_IDLE_INK),
        _ => (theme::CONTROL_IDLE_INK, theme::ACCENT_INK),
    };
    // `Painter::clipped` only narrows a value; the scissor is what cuts the capsule.
    let within = |r: Rect, draw: &dyn Fn()| {
        p.clip(r);
        draw();
        p.clip_clear();
    };
    if reach > 0.0 {
        within(Rect::new(main.x, main.y, reach, main.h), &|| {
            widgets::draw_control_face(p, whole, theme::ACCENT, false, ControlGround::Keyed);
        });
    }
    let word = |ink: [f32; 4]| {
        let sz = size::BODY;
        let box_w = sz as f32 * 1.15;
        let tw = measure.width(label, sz, true);
        let x = main.cx() - (box_w + 12.0 + tw) * 0.5;
        icons::draw(p, icon, Rect::new(x, main.cy() - box_w * 0.5, box_w, box_w), ink);
        p.text(label.as_ptr(), x + box_w + 12.0, plx_gfx::text::text_vcenter_y(sz, 1, main.cy()), sz, ink, 0, 1);
    };
    within(Rect::new(main.x + reach, main.y, main.w - reach, main.h), &|| word(rest_ink));
    if reach > 0.0 {
        within(Rect::new(main.x, main.y, reach, main.h), &|| word(fill_ink));
    }
}

/// The info segment: joined to a flight pill (`whole` is the capsule it shares, a hairline divides
/// them) or a capsule of its own. Focus lights the segment alone.
pub fn details_segment(p: Painter, seg: Rect, whole: Option<Rect>, hot: bool) {
    let plate = |q: Painter, r: Rect| Button::new(c"".as_ptr(), size::BODY, r).focused(hot).draw(&Env::inert(), q);
    match whole {
        Some(whole) => {
            if hot {
                p.clip(seg);
                plate(p, whole);
                p.clip_clear();
            }
            let ink = theme::with_a(theme::TEXT_PRIMARY, 0.30);
            p.rect(Rect::new(seg.x, seg.y + seg.h * 0.25, 1.0, seg.h * 0.5), 0.0, ink, ink, 0.0);
        }
        None => plate(p, seg),
    }
    let g = size::BODY as f32 * 1.15;
    let ink = if hot { theme::ACCENT_INK } else { theme::CONTROL_IDLE_INK };
    icons::draw(p, Icon::Info, Rect::new(seg.cx() - g * 0.5, seg.cy() - g * 0.5, g, g), ink);
}

/// What the button says about the title, from the progress stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flight {
    /// Nothing is under way: the button is the plain request.
    None,
    /// Asked for, waiting for approval.
    Asked,
    /// Approved and on its way: queued, downloading, finishing or importing.
    Active,
    /// Failed or needs attention.
    Problem,
}

pub fn flight(stage: Option<Stage>) -> Flight {
    match stage {
        Some(Stage::Requested) => Flight::Asked,
        Some(Stage::Approved | Stage::Queued | Stage::Downloading | Stage::Paused | Stage::Finishing | Stage::Importing | Stage::Imported) => Flight::Active,
        Some(Stage::Attention | Stage::Failed) => Flight::Problem,
        Some(Stage::Partial | Stage::Declined | Stage::Available) | None => Flight::None,
    }
}

/// How far the pill is filled, as a fraction.
#[derive(Clone, Copy, Debug, Default)]
pub struct Fill {
    shown: f32,
    aim: f32,
}

/// Per second, the share of the way to the newest sample the fill closes.
const FOLLOW: f32 = 4.0;
/// Closer than this to its aim, the fill lands, so it stops asking for frames.
const LANDED: f32 = 0.0005;

impl Fill {
    pub fn shown(&self) -> f32 { self.shown }

    /// Take a new sample. Bytes already counted are never taken back: a sample below the last one (a
    /// source lagging behind another) leaves the fill where it is.
    pub fn aim(&mut self, snap: &Snapshot) {
        let to = match snap.stage {
            Some(Stage::Finishing | Stage::Importing | Stage::Imported) => 1.0,
            Some(Stage::Downloading | Stage::Paused) => match snap.detail.bytes {
                Some((done, total)) if total > 0 => (done as f64 / total as f64) as f32,
                _ => snap.percent.map_or(0.0, |n| f32::from(n) / 100.0),
            },
            _ => 0.0,
        };
        self.aim = self.aim.max(to.clamp(0.0, 1.0));
    }

    /// Back to empty: the title left flight.
    pub fn clear(&mut self) { *self = Self::default(); }

    /// Ease toward the newest sample. True while it moves, so the page asks for frames only while
    /// bytes are moving.
    pub fn step(&mut self, dt: f32) -> bool {
        if self.shown >= self.aim { return false; }
        let gap = self.aim - self.shown;
        self.shown = if gap < LANDED { self.aim } else { self.shown + gap * (1.0 - plx_machine::motion::exp(-FOLLOW * dt.max(0.0))) };
        true
    }
}

/// How a step of the timeline stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark { Done, Now, Todo, Bad }

/// One line of the sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    Head(String),
    Soft(String),
    Row(&'static str, String),
    Section(&'static str),
    /// What an app says is wrong, in its own words.
    Warn(String),
    Step { label: &'static str, mark: Mark, when: Option<String> },
    Season(String, String),
}

impl Line {
    fn height(&self) -> f32 {
        match self {
            Line::Head(_) => 56.0,
            Line::Soft(_) | Line::Row(..) | Line::Step { .. } | Line::Season(..) => 44.0,
            Line::Section(_) => 64.0,
            Line::Warn(_) => 84.0,
        }
    }
}

fn post_word(stage: PostStage) -> &'static str {
    // placeholder-exempt: NZBGet's own Loading post-processing stage (reading par2 files), not a wait for data
    match stage {
        PostStage::Waiting => msg::requests_dl_post_waiting(),
        PostStage::Loading => msg::requests_dl_post_loading(),
        PostStage::Verifying => msg::requests_dl_post_verifying(),
        PostStage::Repairing => msg::requests_dl_post_repairing(),
        PostStage::Unpacking => msg::requests_dl_post_unpacking(),
        PostStage::Moving => msg::requests_dl_post_moving(),
        PostStage::Script => msg::requests_dl_post_script(),
        PostStage::Finished => msg::requests_dl_post_finished(),
    }
}

fn post_text(post: Post) -> String {
    let word = post_word(post.stage);
    match post.percent {
        Some(n) => msg::requests_dl_post_step(i64::from(n), word),
        None => word.to_string(),
    }
}

/// The step the timeline has reached: those before it are done, it is under way (or the problem), the
/// rest are to come; and whether it is a problem.
fn reached(stage: Stage) -> (usize, bool) {
    match stage {
        Stage::Declined => (1, true),
        Stage::Requested => (1, false),
        Stage::Approved => (2, false),
        Stage::Queued | Stage::Downloading | Stage::Paused => (3, false),
        Stage::Attention | Stage::Failed => (3, true),
        Stage::Finishing => (4, false),
        Stage::Importing => (5, false),
        Stage::Imported | Stage::Partial => (6, false),
        Stage::Available => (7, false),
    }
}

fn day(iso: &str) -> String { plx_ui::fmt::pretty_date_medium(iso, 0) }

fn timeline(snap: &Snapshot, stage: Stage, out: &mut Vec<Line>) {
    let (at, bad) = reached(stage);
    let labels = [
        msg::requests_dl_step_requested(), msg::requests_dl_step_approved(), msg::requests_dl_step_found(), msg::requests_dl_step_downloading(),
        msg::requests_dl_step_repair(), msg::requests_dl_step_imported(), msg::requests_dl_step_library(),
    ];
    out.push(Line::Section(msg::requests_dl_timeline()));
    for (i, label) in labels.into_iter().enumerate() {
        let mark = match i.cmp(&at) {
            std::cmp::Ordering::Less => Mark::Done,
            std::cmp::Ordering::Equal if bad => Mark::Bad,
            std::cmp::Ordering::Equal => Mark::Now,
            std::cmp::Ordering::Greater => Mark::Todo,
        };
        // Only the two steps Seerr dates carry a day; the later ones have none to give.
        let when = match (i, mark) {
            (0, Mark::Done) => snap.detail.asked_on.as_deref().map(day),
            (1, Mark::Done) => snap.detail.approved_on.as_deref().map(day),
            _ => None,
        };
        out.push(Line::Step { label, mark, when });
    }
}

/// The sheet's lines for a title's progress: the headline, the figures a source reported, what the
/// apps say is wrong, the stages and the seasons. A line for something nobody reported is left out.
pub fn lines(snap: &Snapshot, kind: Kind) -> Vec<Line> {
    let mut out = Vec::new();
    let Some(stage) = snap.stage else { return out };
    let words = progress_text::lines(snap, kind);
    if stage == Stage::Requested {
        out.push(Line::Head(msg::requests_dl_awaiting().to_string()));
    } else if let Some(words) = &words {
        out.push(Line::Head(words.headline.clone()));
        if let Some(detail) = &words.detail { out.push(Line::Soft(detail.clone())); }
    }
    let d = &snap.detail;
    if let Some(speed) = d.speed {
        out.push(Line::Row(msg::requests_dl_speed(), msg::requests_dl_per_second(&plx_ui::fmt::bytes(i64::try_from(speed).unwrap_or(i64::MAX), (1, 1, 0)))));
    }
    if let Some((done, total)) = d.bytes {
        let size = |n: u64| plx_ui::fmt::bytes(i64::try_from(n).unwrap_or(i64::MAX), (1, 1, 0));
        out.push(Line::Row(msg::requests_dl_size(), msg::requests_dl_size_of(&size(done), &size(total))));
    }
    if let Some(health) = d.health {
        out.push(Line::Row(msg::requests_dl_health(), msg::requests_progress_percent(i64::from(health / 10))));
    }
    if let Some(post) = d.post {
        out.push(Line::Row(msg::requests_dl_processing(), post_text(post)));
    }
    if let Some(client) = snap.client.as_deref().filter(|c| !c.is_empty()) {
        out.push(Line::Row(msg::requests_dl_client(), client.to_string()));
    }
    if let Some(indexer) = &d.indexer {
        out.push(Line::Row(msg::requests_dl_indexer(), indexer.clone()));
    }
    if !d.notes.is_empty() {
        out.push(Line::Section(msg::requests_dl_messages()));
        out.extend(d.notes.iter().cloned().map(Line::Warn));
    }
    timeline(snap, stage, &mut out);
    if !snap.seasons.is_empty() {
        out.push(Line::Section(msg::requests_seasons()));
        for row in &snap.seasons {
            let mut value = progress_text::short(row.stage, row.percent).into_owned();
            if let Some(eta) = row.eta_s { value = format!("{value} · {}", progress_text::eta(eta)); }
            out.push(Line::Season(progress_text::season_name(row.number), value));
        }
    }
    if let Some(note) = words.and_then(|w| w.note) { out.push(Line::Soft(note)); }
    out
}

/// Inside the panel: the padding at each side, the title band, and the rows' viewport.
pub(crate) const PAD: f32 = 40.0;
pub(crate) const BAND: f32 = 88.0;
pub(crate) const PANEL_RAD: f32 = 20.0;
/// How far one UP or DOWN moves the rows.
const STEP: f32 = 132.0;
/// Presses this soon after opening are the opening press itself, still arriving.
pub(crate) const OPEN_GUARD_MS: u32 = 300;
/// Per second, the share of the way to the new scroll the rows close.
const SCROLL_FOLLOW: f32 = 14.0;

fn view_h() -> f32 { SHEET_BOTTOM - SHEET_Y - BAND - space::LG }

pub fn content_h(lines: &[Line]) -> f32 { lines.iter().map(Line::height).sum() }

/// The details sheet's own state: open or not, how far its rows are scrolled.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sheet {
    open: bool,
    aim: f32,
    pos: f32,
    opened_ms: u32,
}

impl Sheet {
    pub fn is_open(&self) -> bool { self.open }

    pub fn open(&mut self, now: u32) { *self = Self { open: true, aim: 0.0, pos: 0.0, opened_ms: now }; }

    pub fn close(&mut self) { self.open = false; }

    /// A press that closes the sheet, unless it is the one that opened it.
    pub fn press_closes(&self, now: u32) -> bool { self.open && now.wrapping_sub(self.opened_ms) >= OPEN_GUARD_MS }

    pub fn scroll(&mut self, down: bool, lines: &[Line]) {
        let most = (content_h(lines) - view_h()).max(0.0);
        self.aim = (self.aim + if down { STEP } else { -STEP }).clamp(0.0, most);
    }

    /// Ease the rows to where they were sent. True while they move.
    pub fn step(&mut self, dt: f32, lines: &[Line]) -> bool {
        if !self.open { return false; }
        self.aim = self.aim.min((content_h(lines) - view_h()).max(0.0));
        if (self.pos - self.aim).abs() < 0.5 {
            let moved = self.pos != self.aim;
            self.pos = self.aim;
            return moved;
        }
        self.pos += (self.aim - self.pos) * (1.0 - plx_machine::motion::exp(-SCROLL_FOLLOW * dt.max(0.0)));
        true
    }

    pub fn state(&self) -> (bool, u32) { (self.open, self.pos as u32) }
}

pub fn panel() -> Rect { Rect::new(SHEET_X, SHEET_Y, SHEET_W, SHEET_BOTTOM - SHEET_Y) }

fn mark_ink(mark: Mark) -> [f32; 4] {
    match mark {
        Mark::Done => theme::ACCENT,
        Mark::Now => theme::TEXT_PRIMARY,
        Mark::Todo => theme::with_a(theme::TEXT_SECONDARY, 0.5),
        Mark::Bad => theme::DANGER,
    }
}

pub(crate) fn text(p: Painter, s: &str, sz: i32, ink: [f32; 4], r: Rect, bold: bool, lines: usize, measure: &dyn Measure) {
    if s.is_empty() { return; }
    let view = TextView::new(s, sz, ink).max_lines(lines).with_measure(measure);
    (if bold { view.bold() } else { view }).draw(p, r);
}

/// The dim a sheet lays over the page.
pub(crate) fn dim_page(p: Painter) {
    let dim = theme::scrim_black(theme::underlay::DIM_COMPACT);
    p.rect(Rect::new(0.0, 0.0, plx_ui::consts::SCR_W, plx_ui::consts::SCR_H), 0.0, dim, dim, 0.0);
}

/// Paint the sheet: a dim over the page, the panel, its title and the scrolled rows.
pub fn draw(p: Painter, sheet: &Sheet, lines: &[Line], field: Option<&UnderlayField>, measure: &dyn Measure) {
    dim_page(p);
    let panel = panel();
    panel_ground(p, panel, PANEL_RAD, field, Ground::Sheet);
    let inner = Rect::new(panel.x + PAD, panel.y, panel.w - 2.0 * PAD, panel.h);
    text(p, msg::requests_dl_details(), size::HEADLINE, theme::TEXT_PRIMARY, Rect::new(inner.x, inner.y + space::MD, inner.w, BAND - space::MD), true, 1, measure);
    let port = Rect::new(inner.x, panel.y + BAND, inner.w, view_h());
    let q = p.clipped(port);
    let mut y = port.y - sheet.pos;
    for line in lines {
        let h = line.height();
        if y + h > port.y && y < port.y + port.h {
            let row = Rect::new(inner.x, y, inner.w, h);
            draw_line(q, line, row, measure);
        }
        y += h;
    }
}

fn draw_line(p: Painter, line: &Line, row: Rect, measure: &dyn Measure) {
    let mid = |h: f32| Rect::new(row.x, row.y + (row.h - h) * 0.5, row.w, h);
    match line {
        Line::Head(s) => text(p, s, size::TITLE, theme::TEXT_PRIMARY, mid(row.h), true, 1, measure),
        Line::Soft(s) => text(p, s, size::BODY, theme::TEXT_SECONDARY, mid(row.h), false, 1, measure),
        Line::Section(s) => text(p, s, size::CAPTION, theme::TEXT_SECONDARY, Rect::new(row.x, row.y + row.h - 40.0, row.w, 32.0), true, 1, measure),
        Line::Row(label, value) => pair(p, label, value, row, measure),
        Line::Season(label, value) => pair(p, label, value, row, measure),
        Line::Warn(s) => text(p, s, size::BODY, theme::TEXT_PRIMARY, Rect::new(row.x, row.y + 8.0, row.w, row.h - 8.0), false, 2, measure),
        Line::Step { label, mark, when } => {
            let ink = mark_ink(*mark);
            let g = 28.0;
            let glyph = Rect::new(row.x, row.cy() - g * 0.5, g, g);
            match mark {
                Mark::Done => icons::draw(p, Icon::Check, glyph, ink),
                Mark::Now => icons::draw(p, Icon::Clock, glyph, ink),
                Mark::Bad => icons::draw(p, Icon::Alert, glyph, ink),
                Mark::Todo => {
                    let dot = Rect::new(glyph.cx() - 4.0, glyph.cy() - 4.0, 8.0, 8.0);
                    p.rect(dot, 4.0, ink, ink, 0.0);
                }
            }
            let tint = if *mark == Mark::Todo { theme::TEXT_SECONDARY } else { theme::TEXT_PRIMARY };
            let x = row.x + g + space::MD;
            match when {
                Some(when) => pair_at(p, label, when, Rect::new(x, row.y, (row.x + row.w) - x, row.h), tint, measure),
                None => text(p, label, size::BODY, tint, Rect::new(x, row.y, (row.x + row.w) - x, row.h), false, 1, measure),
            }
        }
    }
}

fn pair(p: Painter, label: &str, value: &str, row: Rect, measure: &dyn Measure) {
    pair_at(p, label, value, row, theme::TEXT_PRIMARY, measure);
}

/// A label at the left and its value at the right of `row`; a value too long for what the label leaves
/// is cut, never the label.
fn pair_at(p: Painter, label: &str, value: &str, row: Rect, ink: [f32; 4], measure: &dyn Measure) {
    let lw = measure.width_str(label, size::BODY, false);
    let room = (row.w - lw - space::LG).max(0.0);
    let vw = measure.width_str(value, size::BODY, false).min(room);
    text(p, label, size::BODY, theme::TEXT_SECONDARY, Rect::new(row.x, row.y, lw, row.h), false, 1, measure);
    text(p, value, size::BODY, ink, Rect::new((row.x + row.w) - vw, row.y, vw, row.h), false, 1, measure);
}

#[cfg(test)]
#[path = "download_tests.rs"]
pub mod tests;
