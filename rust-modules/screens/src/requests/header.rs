//! The page's header: the library's one row (`plx_ui::page_header`, text edges x 96 and x 1771, 56
//! tall at y 148) wearing the Discover controls as the library wears its own: one cluster at the
//! right edge, the count read-out first, then the filtered mark with its clear, then (on the Films
//! page) the divider and the library's sort control. Search, Refine and Moods are the top-right
//! pill's glyphs; the search field stands on the row only while it is open. With no names at its left the row stands where a
//! one-library page's does ([`HeaderLayout::lower_nameless`]). The focus capsule that travels, the
//! press pop and the paint are the row's, the same ones the Library, Collections and Watchlist wear.
//! An open search field is the Search item grown to [`FIELD_W`], so the typed words stand on the
//! same plate the control had; the cluster is anchored at the right, so the field grows leftward.
//!
//! [`HeaderLayout::lower_nameless`]: plx_ui::page_header::HeaderLayout::lower_nameless
use super::*;
use plx_platform::i18n::msg;
use plx_ui::icons::Icon;
use plx_ui::page_header::{HeaderItem, HeaderRow, PageHeader, PageHeaderSpec, GLYPH_GAP, GLYPH_SIZE, TEXT_X0};
use plx_ui::theme::size;

/// The open search field's width, glyph to the air after the words.
pub(super) const FIELD_W: f32 = 560.0;
/// The least the open field is left when the cluster would otherwise run past the row's left edge.
const FIELD_MIN_W: f32 = 240.0;
/// The gap before the caret.
const CARET_GAP: f32 = 6.0;

/// What the header says: the words and which controls stand on it.
pub(super) struct Spec<'a> {
    /// The field is being typed in or holds a query: it is open at [`FIELD_W`].
    pub(super) open: bool,
    pub(super) query: &'a str,
    pub(super) caret: usize,
    /// The Films page's count ("48 films"), the library's read-out.
    pub(super) readout: Option<&'a str>,
    /// The filtered mark, which clears the filter when pressed.
    pub(super) clear: Option<&'a str>,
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
        // The open field gives up width, down to a floor, before the cluster would run past the row's left edge.
        let first = Self::lay(measure, spec, FIELD_W);
        let over = first.row.layout.items.first().map_or(0.0, |item| TEXT_X0 - item.text.x);
        if spec.open && over > 0.0 { Self::lay(measure, spec, (FIELD_W - over).max(FIELD_MIN_W)) } else { first }
    }

    fn lay(measure: &dyn Measure, spec: &Spec<'_>, field_w: f32) -> Self {
        let blank = spec.query.trim().is_empty();
        let room = field_w - GLYPH_SIZE - GLYPH_GAP - CARET_GAP;
        let mut caret_dx = 0.0;
        let search = spec.open.then(|| {
            let words = if blank { msg::requests_placeholder() } else { spec.query };
            let (run, words_w) = measure.fit_line_measured(words, room, size::BODY, false);
            let head = if blank { 0.0 } else { measure.width_str(spec.query.get(..spec.caret).unwrap_or(spec.query), size::BODY, false).min(words_w) };
            caret_dx = GLYPH_SIZE + GLYPH_GAP + head;
            HeaderItem { label: run.to_string_lossy().into_owned(), glyph: Some(Icon::Search), focusable: true, field_w: Some(field_w), ..Default::default() }
        });
        let mut right = Vec::new();
        if let Some(readout) = spec.readout {
            right.push(HeaderItem { label: readout.to_owned(), readout: true, ..Default::default() });
        }
        let mut stops = Vec::new();
        if let Some(search) = search {
            right.push(search);
            stops.push(FIELD);
        }
        if let Some(clear) = spec.clear {
            right.push(HeaderItem { label: clear.to_owned(), glyph: Some(Icon::Close), focusable: true, ..Default::default() });
            stops.push(CLEAR);
        }
        if let Some(undo) = spec.undo {
            right.push(HeaderItem { label: undo.to_owned(), focusable: true, ..Default::default() });
            stops.push(UNDO);
        }
        if let Some(sort) = spec.sort {
            right.push(HeaderItem { divider: true, ..Default::default() });
            right.push(HeaderItem::sort_control(msg::browse_library_sort(), sort));
            stops.push(SORT);
        }
        let page = PageHeader::new(PageHeaderSpec { right, ..Default::default() }, &[], measure);
        let mut layout = page.layout(SCR_W, measure);
        layout.lower_nameless();
        // The n-th focusable item is the n-th control: the read-out and the divider are no stops.
        let stops = layout.items.iter().enumerate().filter(|(_, item)| item.focusable).map(|(i, _)| i).zip(stops).map(|(i, elem)| (elem, i)).collect();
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
    use plx_ui::page_header::{HEIGHT, NAMELESS_DY, TEXT_X1, TOP};

    fn head(open: bool) -> Head {
        let spec = Spec { open, query: "heist", caret: 5, readout: Some("48 films"), clear: Some("Filtered · Clear"), undo: Some("Undo watched"), sort: Some("Most voted") };
        Head::new(&FixtureMeasure, &spec)
    }

    /// The library's row: one cluster ending at the right text edge, in reading order, on the
    /// one-library row's line.
    #[test]
    fn the_controls_stand_in_the_librarys_right_cluster_in_reading_order() {
        for open in [false, true] {
            let head = head(open);
            let plates: Vec<Rect> = [FIELD, CLEAR, UNDO, SORT].into_iter().filter_map(|e| head.plate(e)).collect();
            assert_eq!(plates.len(), if open { 4 } else { 3 }, "the search field stands on the row only while open");
            assert!(plates.iter().all(|r| r.y == TOP + NAMELESS_DY && r.h == HEIGHT));
            assert!(plates.windows(2).all(|w| w[0].x + w[0].w <= w[1].x), "no two controls overlap (open {open}): {plates:?}");
            let last = plates.last().unwrap();
            assert!((last.x + last.w - plx_ui::page_header::OVERHANG - TEXT_X1).abs() < 0.5, "the cluster ends at the row's right edge");
            let first = head.row.layout.items.first().unwrap();
            assert!(first.text.x >= TEXT_X0 - 0.5, "the cluster stays inside the row (open {open})");
            assert!(!first.focusable && first.text.x + first.text.w <= plates[0].x, "the read-out leads the cluster and takes no focus");
        }
    }

    #[test]
    fn the_open_field_grows_leftward_and_the_caret_stands_inside_it() {
        let (rest, open) = (head(false), head(true));
        assert!(open.plate(FIELD).unwrap().w >= FIELD_W);
        assert!(rest.plate(FIELD).is_none());
        assert_eq!(open.plate(SORT), rest.plate(SORT), "opening the field moves nothing at its right");
        let (plate, caret) = (open.plate(FIELD).unwrap(), open.caret_x().unwrap());
        assert!(caret > plate.x && caret < plate.x + plate.w);
    }
}
