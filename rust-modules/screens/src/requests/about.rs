//! The About block both of Discover's detail pages share: a reading column on the left, paged when
//! it runs long, and label/value facts on the right.
use plx_machine::machine::Measure;
use plx_ui::consts::{MARGIN_X, SCR_W};
use plx_ui::label::{HAlign, Label, VAlign};
use plx_ui::prose_scroll::{self, ProseScroll};
use plx_ui::text_view::TextView;
use plx_ui::theme::{self, hero, size, space};
use plx_ui::{Painter, Rect};
use std::ffi::CStr;

/// One labelled fact of the block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Fact {
    pub label: &'static str,
    pub value: String,
}

pub(super) const LEAD: f32 = plx_ui::HERO_SYN_LEAD;
const HEAD: f32 = space::XL;
pub(super) const STEP: f32 = prose_scroll::step_for(LEAD);
const FACT_W: f32 = SCR_W - 2.0 * MARGIN_X - 3.0 * space::LG - hero::TEXT_W;
/// What a fact's label has room for before its value starts.
pub(super) const LABEL_W: f32 = FACT_W * 0.38 - space::SM;

/// How the reading column lays out: its width, the height it takes and how far it pages.
#[derive(Clone, Copy)]
pub(super) struct AboutFlow {
    w: f32,
    h: f32,
    pub max_scroll: f32,
    pub pages: usize,
}

impl AboutFlow {
    /// `text` over at most `lines` lines a page.
    pub(super) fn new(text: &str, lines: usize, measure: &dyn Measure) -> Self {
        let w = prose_scroll::text_w(hero::TEXT_W);
        let view = lines as f32 * LEAD;
        let h = if text.is_empty() { 0.0 } else { prose(text, measure).measure_h(w) };
        if h <= view {
            return Self { w, h, max_scroll: 0.0, pages: 1 };
        }
        let (max_scroll, pages) = prose_scroll::paging(h + prose_scroll::BODY_TAIL, view, STEP);
        Self { w, h: view, max_scroll, pages }
    }
}

/// One line of `text` that never wraps, drawn only when there is some.
pub(super) fn line(p: Painter, text: &str, sz: i32, ink: [f32; 4], r: Rect, measure: &dyn Measure) {
    if !text.is_empty() {
        TextView::new(text, sz, ink).max_lines(1).with_measure(measure).draw(p, r);
    }
}

fn prose<'a>(text: &'a str, measure: &'a dyn Measure) -> TextView<'a> {
    TextView::new(text, size::LABEL, theme::TEXT_READING).leading(LEAD).break_long_words().with_measure(measure)
}

/// The block's section height.
pub(super) fn height(flow: &AboutFlow, facts: usize) -> f32 {
    HEAD + flow.h.max(LEAD * facts as f32) + 3.0 * space::MD
}

/// The plate a focused block lights.
pub(super) fn rect(r: Rect, facts: usize) -> Rect {
    let w = if facts == 0 { hero::TEXT_W + 2.0 * space::LG } else { SCR_W - 2.0 * MARGIN_X };
    Rect::new(MARGIN_X, r.y, w, r.h - space::MD)
}

/// `hot`: the block holds focus. `reading`: OK has entered it, so Up and Down turn its pages; the plate
/// firms up to say so, and a focused block that pages offers MORE where its heading ends.
pub(super) fn draw(p: Painter, r: Rect, heading: &CStr, text: Option<&str>, facts: &[Fact], flow: &AboutFlow, hot: bool, reading: bool, scroll: &ProseScroll, measure: &dyn Measure) {
    let plate = rect(r, facts.len());
    if hot {
        let ink = if reading { theme::TAB_PLATE_SELECTED } else { theme::OVERLAY_FOCUS_PILL };
        p.rect(plate, theme::CARD_RING_RAD, ink, ink, 0.0);
    }
    let x = plate.x + space::LG;
    let y = plate.y + space::MD;
    plx_ui::cards::draw_heading_c(p.translate(0.0, y), heading, c"", c"", x, 0.0, 1.0, measure);
    if hot && !reading && flow.pages > 1 && text.is_some() {
        let cap = measure.cap_h(size::HEADLINE);
        Label::new(plx_ui::text_view::more_mark().as_ptr(), size::CAPTION, theme::TEXT_SECONDARY)
            .v(VAlign::Baseline)
            .h(HAlign::Right)
            .draw(p.translate(0.0, y), Rect::new(x, 0.0, flow.w, cap));
    }
    if let Some(text) = text {
        let view = Rect::new(x, y + HEAD, flow.w, flow.h);
        let prose = prose(text, measure);
        if flow.pages == 1 {
            prose.draw(p, view);
        } else {
            let offset = scroll.offset(flow.max_scroll);
            let top = (offset > 0.5).then_some((view.y, view.y + prose_scroll::FEATHER));
            let bottom = (offset < flow.max_scroll - 0.5)
                .then_some((view.y + view.h - prose_scroll::FEATHER, view.y + view.h));
            p.clip(view);
            prose.edge_fade(top, bottom).draw(p, Rect::new(view.x, view.y - offset, view.w, 0.0));
            p.clip_clear();
            prose_scroll::draw_rail(p, view, x + hero::TEXT_W, scroll.page, flow.pages);
        }
    }
    let fact_x = if text.is_some() { x + hero::TEXT_W + space::LG } else { x };
    let label_w = LABEL_W + space::SM;
    for (i, fact) in facts.iter().enumerate() {
        let fy = y + HEAD + i as f32 * LEAD;
        line(p, fact.label, size::CAPTION, theme::TEXT_SECONDARY, Rect::new(fact_x, fy, LABEL_W, LEAD), measure);
        line(p, &fact.value, size::LABEL, theme::TEXT_PRIMARY, Rect::new(fact_x + label_w, fy, FACT_W - label_w, LEAD), measure);
    }
}
