//! The page's header: the library's one row (`plx_ui::page_header`, text edges x 96 and x 1771, 56
//! tall at y 148) wearing the Discover controls. Search, Refine and Moods stand at the left, Undo and
//! the library's own sort control at the right; the focus capsule that travels, the press pop and
//! the paint are the row's, the same ones the Library, Collections and Watchlist wear. An open
//! search field is the Search item grown to [`FIELD_W`], so the typed words stand on the same
//! plate the control had.
use super::*;
use plx_platform::i18n::msg;
use plx_ui::icons::Icon;
use plx_ui::page_header::{HeaderItem, HeaderRow, PageHeader, PageHeaderSpec, Slot, GLYPH_GAP, GLYPH_SIZE};
use plx_ui::theme::size;

/// The open search field's width, glyph to the air after the words.
pub(super) const FIELD_W: f32 = 560.0;
/// The least the open field is left when the controls beside it need the room.
const FIELD_MIN_W: f32 = 240.0;
/// The gap before the caret.
const CARET_GAP: f32 = 6.0;

/// What the header says: the words and which controls stand on it.
pub(super) struct Spec<'a> {
    /// The field is being typed in or holds a query: it is open at [`FIELD_W`].
    pub(super) open: bool,
    /// Refine and Moods stand on the row (not while a typed search shows its results).
    pub(super) pills: bool,
    pub(super) query: &'a str,
    pub(super) caret: usize,
    pub(super) refine: &'a str,
    pub(super) filtered: bool,
    pub(super) undo: Option<&'a str>,
    pub(super) sort: Option<&'a str>,
}

/// The row laid out, with where the caret stands in the open field.
pub(super) struct Head {
    row: HeaderRow,
    /// The caret's distance from the field's text edge.
    caret_dx: f32,
}

impl Head {
    pub(super) fn new(measure: &dyn Measure, spec: &Spec<'_>) -> Self {
        // The open field gives up width, down to a floor, before it would run into the controls at the right.
        let first = Self::lay(measure, spec, FIELD_W);
        let gap = first.row.layout.items.windows(2).filter(|w| matches!((w[0].slot, w[1].slot), (Slot::Left(_), Slot::Right(_)))).map(|w| w[1].plate.x - w[0].plate.x - w[0].plate.w).next();
        match gap {
            Some(gap) if spec.open && gap < 0.0 => Self::lay(measure, spec, (FIELD_W + gap).max(FIELD_MIN_W)),
            _ => first,
        }
    }

    fn lay(measure: &dyn Measure, spec: &Spec<'_>, field_w: f32) -> Self {
        let blank = spec.query.trim().is_empty();
        let room = field_w - GLYPH_SIZE - GLYPH_GAP - CARET_GAP;
        let mut caret_dx = 0.0;
        let search = if spec.open {
            let words = if blank { msg::requests_placeholder() } else { spec.query };
            let (run, words_w) = measure.fit_line_measured(words, room, size::BODY, false);
            let head = if blank { 0.0 } else { measure.width_str(spec.query.get(..spec.caret).unwrap_or(spec.query), size::BODY, false).min(words_w) };
            caret_dx = GLYPH_SIZE + GLYPH_GAP + head;
            HeaderItem { label: run.to_string_lossy().into_owned(), glyph: Some(Icon::Search), focusable: true, field_w: Some(field_w), ..Default::default() }
        } else {
            HeaderItem { label: msg::requests_placeholder().to_owned(), glyph: Some(Icon::Search), focusable: true, ..Default::default() }
        };
        let mut stops = vec![FIELD];
        let mut left = vec![search];
        if spec.pills {
            left.push(HeaderItem { label: spec.refine.to_owned(), selected_plate: spec.filtered, focusable: true, ..Default::default() });
            left.push(HeaderItem { label: msg::requests_moods().to_owned(), focusable: true, ..Default::default() });
            stops.extend([REFINE, MOODS]);
        }
        let mut right = Vec::new();
        if let Some(undo) = spec.undo {
            right.push(HeaderItem { label: undo.to_owned(), focusable: true, ..Default::default() });
            stops.push(UNDO);
        }
        if let Some(sort) = spec.sort {
            right.push(HeaderItem::sort_control(msg::browse_library_sort(), sort));
            stops.push(SORT);
        }
        let page = PageHeader::new(PageHeaderSpec { left, right, ..Default::default() }, &[], measure);
        let layout = page.layout(SCR_W, measure);
        let stops = stops.into_iter().enumerate().map(|(i, elem)| (elem, i)).collect();
        Self { row: HeaderRow::new(page, layout, stops), caret_dx }
    }

    pub(super) fn row(&self) -> &HeaderRow {
        &self.row
    }

    /// The control's plate, in document space: its focus and hit rectangle.
    pub(super) fn plate(&self, elem: u32) -> Option<Rect> {
        self.row.plate(elem)
    }

    /// The caret's x in the open field, in document space.
    pub(super) fn caret_x(&self) -> Option<f32> {
        let plate = self.plate(FIELD)?;
        Some(plate.x + plx_ui::page_header::OVERHANG + self.caret_dx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plx_ui::fixture::FixtureMeasure;
    use plx_ui::page_header::{HEIGHT, TEXT_X0, TEXT_X1, TOP};

    fn head(open: bool, pills: bool) -> Head {
        let spec = Spec { open, pills, query: "heist", caret: 5, refine: "Refine \u{b7} 6", filtered: true, undo: Some("Undo watched"), sort: Some("Most voted") };
        Head::new(&FixtureMeasure, &spec)
    }

    #[test]
    fn the_controls_stand_on_the_librarys_row_in_reading_order_inside_its_edges() {
        for (open, pills) in [(false, true), (true, true), (true, false)] {
            let head = head(open, pills);
            let plates: Vec<Rect> = [FIELD, REFINE, MOODS, UNDO, SORT].into_iter().filter_map(|e| head.plate(e)).collect();
            assert_eq!(plates.len(), if pills { 5 } else { 3 });
            assert!(plates.iter().all(|r| r.y == TOP && r.h == HEIGHT));
            assert!(plates.windows(2).all(|w| w[0].x + w[0].w <= w[1].x), "no two controls overlap (open {open}): {plates:?}");
            assert!(plates[0].x + plx_ui::page_header::OVERHANG >= TEXT_X0 - 0.5);
            assert!(plates.last().map(|r| r.x + r.w - plx_ui::page_header::OVERHANG).unwrap() <= TEXT_X1 + 0.5);
        }
    }

    #[test]
    fn the_open_field_holds_its_words_and_the_caret_stands_inside_it() {
        let (rest, open) = (head(false, true), head(true, true));
        assert!(open.plate(FIELD).unwrap().w >= FIELD_W);
        assert!(rest.plate(FIELD).unwrap().w < FIELD_W);
        let (plate, caret) = (open.plate(FIELD).unwrap(), open.caret_x().unwrap());
        assert!(caret > plate.x && caret < plate.x + plate.w);
        assert!(open.plate(REFINE).unwrap().x >= plate.x + plate.w, "Refine stands clear of the open field");
    }
}
