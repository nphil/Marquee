//! **The biography window of the person page**: a tall portrait on the left, the whole biography beside
//! it in reading size. Opened by OK on the header's three-line biography, and only when there is more
//! of it than those lines hold (`PersonScreen::bio_more`, the predicate the `MORE` mark is drawn from).
//! UP and DOWN read on, BACK leaves.
//!
//! The header's round portrait grows into the tall one and the text comes in beside it
//! ([`plx_ui::grown`]). The window is as tall as the text needs, between two limits, and the portrait
//! keeps a photograph's shape at every height; past the upper limit the text scrolls
//! ([`plx_ui::prose_scroll`]).
//!
//! Paragraphs are separate views: `TextView::wrap` splits on whitespace and would flow a biography's
//! blank lines away.

use crate::registry::portrait::{draw_portrait, from_bits, large};
use crate::registry::{LibraryLike, PersonLike};
use plx_data::person::Person;
use plx_machine::machine::{
    Canon, Cx, Edge, Effects, EntryId, FocusKey, Fx, GroupId, Handled, InputKind, Key, LogicalState, Machine, Measure, NavOp,
};
use plx_machine::present::Provenance;
use plx_ui::consts::{SCR_H, SCR_W};
use plx_ui::grown::Grown;
use plx_ui::label::{Label, VAlign};
use plx_ui::prose_scroll::{self, paging, Face, ProseScroll};
use plx_ui::screen::{At, Dir, DrawFrame, Focusable, GroupSpec, Placed, RenderStrategy, Screen, ScreenEvent, Scrim, Step};
use plx_ui::widgets::{self, DottedRun};
use plx_ui::{theme, Painter, Rect};
use std::os::raw::{c_int, c_uint};

const MIN_H: f32 = 640.0;
const MAX_H: f32 = 940.0;
/// Width over height of the portrait column.
const PORTRAIT: f32 = 2.0 / 3.0;
/// The reading column: some sixty characters a line.
const TEXT_W: f32 = 860.0;
const PAD_X: f32 = 68.0;
const PAD_Y: f32 = theme::space::XL;
/// Between the text and the rail, and between the rail and the window's edge.
const RAIL_AIR: f32 = theme::space::LG;
const FACE: Face = Face { sz: theme::size::READING, lead: 50.0 };
const STEP: f32 = prose_scroll::step_for(FACE.lead);

pub const SHAPE: &str = "PersonBioScreen{page:usize,scroll:Spring{pos:f32,vel:f32}}";

/// Where the parts of the window stand; the text's place is its scrolling view.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Layout {
    window: Rect,
    /// `None` for a person nobody has a picture of.
    portrait: Option<Rect>,
    text: Rect,
}

/// `content` is the height of the whole biography, `head` that of the name and the facts.
fn layout(content: f32, head: f32, pictured: bool) -> Layout {
    let h = (content + head + 2.0 * PAD_Y).clamp(MIN_H, MAX_H);
    let photo = if pictured { h * PORTRAIT } else { 0.0 };
    let w = photo + PAD_X + TEXT_W + 2.0 * RAIL_AIR + widgets::RAIL_W;
    let window = Rect::new((SCR_W - w) * 0.5, (SCR_H - h) * 0.5, w, h);
    Layout {
        window,
        portrait: pictured.then(|| Rect::new(window.x, window.y, photo, h)),
        text: Rect::new(window.x + photo + PAD_X, window.y + PAD_Y + head, TEXT_W, h - 2.0 * PAD_Y - head),
    }
}

/// The name, the facts under it, and the air down to the text.
fn head_h(measure: &dyn Measure) -> f32 {
    measure.cap_h(theme::size::DISPLAY) + theme::space::MD + measure.cap_h(theme::size::LABEL) + theme::space::LG
}

/// The biography split into paragraphs: blank-line delimited, trimmed, empty ones dropped.
pub fn paragraphs(bio: &str) -> Vec<&str> {
    bio.split("\n\n").flat_map(|b| b.split("\r\n\r\n")).map(str::trim).filter(|s| !s.is_empty()).collect()
}

/// Completed years from `born` to `on`, both `[year, month, day]`; `None` for dates that make no age.
fn years(born: &str, on: Option<[i32; 3]>) -> Option<i32> {
    let mut parts = born.split('-').map(|n| n.parse::<i32>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    let on = on?;
    let age = on[0] - y - i32::from((on[1], on[2]) < (m, d));
    (0..130).contains(&age).then_some(age)
}

fn day(iso: &str) -> Option<[i32; 3]> {
    let mut parts = iso.split('-').map(|n| n.parse::<i32>().ok());
    Some([parts.next()??, parts.next()??, parts.next()??])
}

/// The line under the name: what they do, born, died, where, with the age in brackets after the date
/// that ends it. What is not known is absent.
pub fn facts(person: &Person, today: Option<[i32; 3]>) -> Vec<String> {
    let mut runs = Vec::new();
    if !person.roles.is_empty() {
        runs.push(person.roles.join(", "));
    }
    let with_age = |date: String, on: Option<[i32; 3]>| match years(&person.born, on) {
        Some(age) => format!("{date} ({age})"),
        None => date,
    };
    let (born, died) = (plx_ui::fmt::pretty_date_medium(&person.born, 0), plx_ui::fmt::pretty_date_medium(&person.died, 0));
    if !born.is_empty() {
        let born = if died.is_empty() { with_age(born, today) } else { born };
        runs.push(plx_platform::i18n::msg::browse_person_born(&born));
    }
    if !died.is_empty() {
        runs.push(plx_platform::i18n::msg::browse_person_died(&with_age(died, day(&person.died))));
    }
    if !person.birthplace.trim().is_empty() {
        runs.push(person.birthplace.trim().to_owned());
    }
    runs
}

pub struct PersonBioScreen {
    entry: EntryId,
    from: Rect,
    scroll: ProseScroll,
}

impl PersonBioScreen {
    pub fn new(entry: EntryId, from: [u32; 4]) -> Self {
        Self { entry, from: from_bits(from), scroll: ProseScroll::new() }
    }

    fn laid(person: &Person, measure: &dyn Measure) -> (Layout, f32) {
        let content = prose_scroll::content_h(&paragraphs(&person.bio), TEXT_W, FACE);
        (layout(content, head_h(measure), !person.thumb.is_empty()), content)
    }

    fn tick(&mut self, dt: f32, person: Option<&Person>, measure: &dyn Measure) {
        // the store can land a longer biography while the window is up
        let (max, pages) = person.map_or((0.0, 1), |p| {
            let (at, content) = Self::laid(p, measure);
            paging(content, at.text.h, STEP)
        });
        self.scroll.follow(dt, max, pages, STEP, "personbio.scroll");
    }

    fn paint<H: LibraryLike>(&self, person: &Person, f: &DrawFrame<'_, '_, H>) {
        let p = Painter::root();
        let grown = Grown::new(self.from, self.from.w * 0.5, f.page_alpha);
        let (at, content) = Self::laid(person, f.measure);
        let frame = grown.rect(at.window);
        widgets::panel_ground(p, frame, grown.rad(theme::ALERT_PANEL_RAD), f.underlay, widgets::Ground::Sheet);
        if let Some(r) = at.portrait {
            // Only the window's own corners are round: the picture runs on under its straight edge
            // by one corner, and the clip cuts it there.
            let (r, rad) = (grown.rect(r), grown.rad(theme::ALERT_PANEL_RAD));
            let run_on = theme::ALERT_PANEL_RAD * grown.t;
            p.clip(r);
            let res = ((at.window.h * PORTRAIT).round() as c_int, at.window.h.round() as c_int);
            draw_portrait(p, person.sid.raw(), &person.thumb, &large(&person.thumb), Rect::new(r.x, r.y, r.w + run_on, r.h), rad, res, 0.0);
            p.clip_clear();
        }
        let seen = grown.content();
        if seen <= 0.0 {
            return;
        }
        let p = p.alpha(seen);
        self.draw_head(p, person, &at, f);
        let (max, pages) = paging(content, at.text.h, STEP);
        prose_scroll::draw(p, &paragraphs(&person.bio), FACE, at.text, self.scroll.offset(max), max);
        if pages > 1 {
            prose_scroll::draw_rail(p, at.text, at.window.x + at.window.w - RAIL_AIR, self.scroll.page, pages);
        }
    }

    fn draw_head<H: LibraryLike>(&self, p: Painter, person: &Person, at: &Layout, f: &DrawFrame<'_, '_, H>) {
        let (x, y) = (at.text.x, at.window.y + PAD_Y);
        let name = f.measure.fit_line(&person.name, TEXT_W, theme::size::DISPLAY, true);
        Label::new(name.as_ptr(), theme::size::DISPLAY, theme::TEXT_PRIMARY).bold().v(VAlign::CapTop).draw(p, Rect::new(x, y, TEXT_W, 0.0));
        let line = DottedRun::new(theme::size::LABEL, theme::TEXT_SECONDARY, theme::space::XS).measured(f.measure);
        let mut runs = facts(person, H::today(f.cx));
        // the last fact, the birthplace, is the one a full line can lose
        while runs.len() > 1 && line.width(f.measure, &runs) > TEXT_W {
            runs.pop();
        }
        let (cap_top, _) = plx_gfx::text::text_cap_band(theme::size::LABEL, 0);
        let y = y + f.measure.cap_h(theme::size::DISPLAY) + theme::space::MD;
        line.draw(p, &runs, x, y - cap_top);
    }
}

impl<H: LibraryLike + PersonLike> Machine<H> for PersonBioScreen {
    type Ev = ScreenEvent<H>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        match ev {
            ScreenEvent::Tick(t) => {
                self.tick(t.dt(), H::person(cx).current(), cx.measure);
                Handled::Yes
            }
            ScreenEvent::Input(input) => match input.kind {
                // OK does not close it: OK opened it, and a held one must not leave again
                InputKind::Key { key: Key::Back, edge: Edge::Down, .. } => {
                    fx.push(Fx::Nav(NavOp::Dismiss(self.entry)));
                    Handled::Yes
                }
                InputKind::Key { sym, edge: Edge::Down | Edge::Repeat, .. } => {
                    if self.scroll.step_page(sym as c_uint) {
                        fx.invalidate(Provenance::Input);
                    }
                    Handled::Yes
                }
                // modal: a click must not fall through to the page beneath
                InputKind::Click { .. } | InputKind::Pointer { .. } => Handled::Yes,
                _ => Handled::No,
            },
            _ => Handled::No,
        }
    }
}

/// No focusable element: the window's one cursor is how far the text is read.
impl<H: LibraryLike + PersonLike> Focusable<H> for PersonBioScreen {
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

impl LogicalState for PersonBioScreen {
    fn write(&self, c: &mut Canon) {
        self.scroll.write(c);
    }
    fn probe(&self, out: &mut String) {
        out.push_str("bio");
    }
}

impl<H: LibraryLike + PersonLike> Screen<H> for PersonBioScreen {
    fn name(&self) -> &'static str {
        "bio"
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
        let Some(person) = H::person(f.cx).current() else { return };
        plx_ui::profile::phase("dt.bio", || self.paint(person, f));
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

    #[test]
    fn the_window_is_as_tall_as_the_text_needs_and_the_portrait_keeps_its_shape() {
        let short = layout(100.0, 120.0, true);
        assert_eq!(short.window.h, MIN_H);
        let middle = layout(500.0, 120.0, true);
        assert_eq!((middle.window.h, middle.text.h), (748.0, 500.0), "no scrolling while it fits");
        let long = layout(5000.0, 120.0, true);
        assert_eq!(long.window.h, MAX_H);
        for l in [short, middle, long] {
            let photo = l.portrait.unwrap();
            assert!((photo.w / photo.h - PORTRAIT).abs() < 1e-4);
            assert!(l.window.x > 96.0 && l.text.x + l.text.w < l.window.x + l.window.w);
        }
        let bare = layout(500.0, 120.0, false);
        assert!(bare.portrait.is_none() && bare.window.w < middle.window.w - 400.0, "no empty column for a missing picture");
    }

    #[test]
    fn paragraphs_split_on_blank_lines_and_drop_the_empty_ones() {
        assert_eq!(paragraphs("One.\n\nTwo\nstill two.\r\n\r\nThree.\n\n\n"), ["One.", "Two\nstill two.", "Three."]);
        assert!(paragraphs(" \n\n ").is_empty());
    }

    #[test]
    fn an_age_counts_completed_years() {
        assert_eq!(years("1996-09-01", Some([2026, 12, 25])), Some(30));
        assert_eq!(years("1996-12-26", Some([2026, 12, 25])), Some(29));
        assert_eq!(years("1996-12-25", Some([2026, 12, 25])), Some(30));
        assert_eq!((years("1996", Some([2026, 1, 1])), years("1996-09-01", None), years("", Some([2026, 1, 1]))), (None, None, None));
    }
}
