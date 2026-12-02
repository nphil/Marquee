use super::super::about::{self, line};
use super::model::Ready;
use plx_machine::machine::Measure;
use plx_ui::consts::{MARGIN_X, SCR_W};
use plx_ui::text_view::TextView;
use plx_ui::theme::{self, hero, size, space};
use plx_ui::widgets::{self, Art};
use plx_ui::{Painter, Rect};

/// The portrait is a circle, as the cast bubbles it opened from are.
const PORTRAIT: f32 = 300.0;
const TOP: f32 = theme::space::XL + space::SM;
pub(super) const HERO_H: f32 = TOP + PORTRAIT + space::LG;
const COLUMN_X: f32 = MARGIN_X + PORTRAIT + space::XL;
/// What a key fact's label has room for; its value starts `LABEL_W + space::SM` from the column.
pub(super) const LABEL_W: f32 = 260.0;
const PORTRAIT_RES: (std::os::raw::c_int, std::os::raw::c_int) = (300, 300);

/// The name, then born, died and known-for, beside the portrait and centred on it.
pub(super) fn hero(p: Painter, top: f32, ready: &Ready, measure: &dyn Measure) {
    let portrait = Rect::new(MARGIN_X, top + TOP, PORTRAIT, PORTRAIT);
    let art = match ready.art {
        Some(sid) if !ready.bio.photo.is_empty() => Art::Person { sid: sid.raw(), key: &ready.bio.photo, res: PORTRAIT_RES },
        _ => Art::Poster(None),
    };
    widgets::card(p, portrait, art, PORTRAIT * 0.5, false, 1.0, 0.0);

    let width = SCR_W - MARGIN_X - COLUMN_X;
    let name = TextView::new(&ready.bio.name, size::DISPLAY, theme::TEXT_PRIMARY)
        .bold()
        .max_lines(2)
        .leading(hero::TITLE_LEAD)
        .with_measure(measure);
    let name_h = name.measure_h(width.min(hero::TEXT_W));
    let facts_h = ready.key_facts.len() as f32 * about::LEAD;
    let gap = if facts_h > 0.0 { space::MD } else { 0.0 };
    let mut y = top + TOP + (PORTRAIT - (name_h + gap + facts_h)).max(0.0) * 0.5;
    name.draw(p, Rect::new(COLUMN_X, y, width.min(hero::TEXT_W), name_h));
    y += name_h + gap;
    for fact in &ready.key_facts {
        line(p, fact.label, size::CAPTION, theme::TEXT_SECONDARY, Rect::new(COLUMN_X, y, LABEL_W, about::LEAD), measure);
        line(p, &fact.value, size::LABEL, theme::TEXT_PRIMARY, Rect::new(COLUMN_X + LABEL_W + space::SM, y, width - LABEL_W - space::SM, about::LEAD), measure);
        y += about::LEAD;
    }
}
