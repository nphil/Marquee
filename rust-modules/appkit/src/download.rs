//! The Download button's state and the details sheet behind it. The button says one short word and
//! fills as bytes arrive; everything else a download can say is a row of the sheet.
use crate::progress_words as progress_text;
use plx_machine::machine::Measure;
use plx_platform::i18n::msg;
use plx_plex::plex::nzbget::{Post, PostStage};
use plx_plex::plex::progress::{Idle, Snapshot, Stage};
use plx_plex::plex::seerr::Kind;
use plx_ui::icons::{self, Icon};
use plx_ui::consts::{MARGIN_X, SAFE, SCR_W};
use plx_ui::detail_layout::{PEOPLE_W, TITLE_BOTTOM};
use plx_ui::table::{Row, Section, TableView};
use plx_ui::theme::{self, size};
use plx_ui::underlay::UnderlayField;
use plx_ui::widgets::{self, panel_ground, Button, ControlGround, ControlStyle, Ground};
use plx_ui::{Env, Painter, Rect, View};
use std::ffi::CStr;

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
    /// Approved, but nothing is queued or downloading yet: no fill.
    Waiting,
    /// Approved and on its way: queued, downloading, finishing or importing.
    Active,
    /// Failed or needs attention.
    Problem,
}

pub fn flight(stage: Option<Stage>) -> Flight {
    match stage {
        Some(Stage::Requested) => Flight::Asked,
        Some(Stage::Approved) => Flight::Waiting,
        Some(Stage::Queued | Stage::Downloading | Stage::Paused | Stage::Finishing | Stage::Importing | Stage::Imported) => Flight::Active,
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
    match d.idle {
        Some(Idle::WaitingForRelease) => out.push(Line::Soft(msg::requests_dl_waiting_release().to_string())),
        Some(Idle::Searching) => out.push(Line::Soft(msg::requests_dl_searching().to_string())),
        None => {}
    }
    if let Some(when) = &d.last_search {
        out.push(Line::Row(msg::requests_dl_last_search(), day(when)));
    }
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

/// A press this soon after opening is the opening press itself, still arriving.
pub(crate) const OPEN_GUARD_MS: u32 = 300;
/// The corner radius every popover panel of the app wears.
pub(crate) const PANEL_RAD: f32 = 20.0;

/// The details sheet: the library's menu rows (`TableView`) in a read-only panel that stands over
/// the title page's text column, above the control that opened it. UP and DOWN move the focus pill,
/// which scrolls the rows.
pub struct Sheet {
    open: bool,
    opened_ms: u32,
    anchor: Rect,
    table: TableView,
}

impl Default for Sheet {
    fn default() -> Self {
        Self { open: false, opened_ms: 0, anchor: Rect::default(), table: TableView::new() }
    }
}

impl Sheet {
    pub fn is_open(&self) -> bool { self.open }

    pub fn open(&mut self, now: u32, anchor: Rect, lines: &[Line]) {
        *self = Self { open: true, opened_ms: now, anchor, table: TableView::new() };
        // Label-and-figure rows, not a picker of titles over details: the menus' one-line rows.
        self.table.compact = true;
        self.table.list_focused = true;
        self.table.set_sections(sections(lines), 0, false);
        if self.table.next_selectable(0, 0).is_none() {
            self.table.sel = -1;
        }
    }

    /// New figures under the viewer: the rows change, focus and scroll stay.
    pub fn set_lines(&mut self, lines: &[Line]) {
        let (sel, scroll) = (self.table.sel, self.table.scroll_pos());
        self.table.restore_sections(sections(lines), Some(sel), scroll);
    }

    pub fn close(&mut self) { self.open = false; }

    /// A press that closes the sheet, unless it is the one that opened it.
    pub fn press_closes(&self, now: u32) -> bool { self.open && now.wrapping_sub(self.opened_ms) >= OPEN_GUARD_MS }

    /// One row up or down; the ends stop.
    pub fn scroll(&mut self, down: bool) {
        if let Some(next) = self.table.next_selectable(self.table.sel, if down { 1 } else { -1 }) {
            self.table.sel = next;
        }
    }

    fn frame_h(&self) -> f32 {
        self.frame().h
    }

    /// One frame of the focus pill's and the scroll's motion. True while the sheet is up.
    pub fn step(&mut self, dt: f32) -> bool {
        if self.open {
            self.table.update(dt, self.frame_h());
        }
        self.open
    }

    pub fn state(&self) -> (bool, u32) { (self.open, self.table.sel.max(0) as u32) }

    /// The panel takes the place of the hero's text column (the title down to the facts, which it
    /// covers whole, so no line runs out from under an edge) and stops short of the people column
    /// at the right. Its foot is the opener's top, so the lit control stays in view; the rows scroll
    /// when the room above it is short.
    pub(crate) fn frame(&self) -> Rect {
        let right = SCR_W - MARGIN_X - PEOPLE_W - theme::space::MD;
        let bottom = self.anchor.y - theme::space::MD;
        let column_top = TITLE_BOTTOM - theme::logo::HERO_BAND_H;
        let top = (bottom - self.table.measured_height()).min(column_top).max(SAFE.y);
        Rect::new(MARGIN_X, top, right - MARGIN_X, bottom - top)
    }
}

/// The sheet's lines as table sections: a `Section` line starts one, a `Soft` line is a quiet note.
fn sections(lines: &[Line]) -> Vec<Section> {
    let mut out = vec![Section::new("")];
    for line in lines {
        let row = match line {
            Line::Section(name) => {
                out.push(Section::new(*name));
                continue;
            }
            Line::Head(s) => Row::new(s.clone()).server_label(),
            Line::Soft(s) => Row::note(s.clone()),
            Line::Row(label, value) => Row::new(*label).value(value.clone()),
            Line::Season(label, value) => Row::new(label.clone()).value(value.clone()),
            Line::Warn(s) => Row::new(s.clone()).server_label().licon(Icon::Alert),
            Line::Step { label, mark, when } => {
                let icon = match mark {
                    Mark::Done => Icon::Check,
                    Mark::Now => Icon::Clock,
                    Mark::Bad => Icon::Alert,
                    Mark::Todo => Icon::Minus,
                };
                let row = Row::new(*label).licon(icon).dim(*mark == Mark::Todo);
                match when {
                    Some(when) => row.value(when.clone()),
                    None => row,
                }
            }
        };
        if let Some(section) = out.last_mut() {
            section.rows.push(row);
        }
    }
    out.retain(|s| !s.rows.is_empty());
    out
}

/// The dim a panel lays over the page: `level` is one of the library's `theme::underlay` dims.
pub(crate) fn dim_page(p: Painter, level: f32) {
    let dim = theme::scrim_black(level);
    p.rect(Rect::new(0.0, 0.0, plx_ui::consts::SCR_W, plx_ui::consts::SCR_H), 0.0, dim, dim, 0.0);
}

/// Paint the sheet: a dim over the page, the panel and its rows.
pub fn draw(p: Painter, sheet: &Sheet, field: Option<&UnderlayField>, measure: &dyn Measure) {
    // A read-only panel over the hero's text dims the page as *Also available* does.
    dim_page(p, theme::underlay::DIM_PANEL);
    let frame = sheet.frame();
    panel_ground(p, frame, PANEL_RAD, field, Ground::Sheet);
    sheet.table.draw(p, frame, measure);
}

#[cfg(test)]
#[path = "download_tests.rs"]
pub mod tests;
