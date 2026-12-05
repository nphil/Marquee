//! What opens over the page: the Refine and Moods menus, the Sort menu and a poster's hold menu. One
//! layer at a time, drawn above a dim and holding focus until it closes. The header's menus are the
//! Library's Sort & Filter: a glass panel that grows out of its control and covers it
//! (`popover::cover_opener`), the control lifted above the dim while the morph consumes it. The hold
//! menu is the item menu's: beside the poster (`item_menu::panel_at`), fading in. Its rows are a
//! `TableView`, so it reads like every other list in the app.
use super::layout::KEYBOARD_H;
use super::refine::{Bound, Genres, Pane, Years};
use super::taste::Hold;
use super::*;
use plx_machine::machine::Measure;
use plx_platform::i18n::msg;
use plx_ui::popover::Popover;
use plx_ui::screen::{Activate, Hover, Stop};
use plx_ui::table::{Row as Line, Section, TableView, ROW_H};
use plx_ui::theme::{self, size, space};
use plx_ui::widgets::{focus_pill, Ground};
use plx_ui::Painter;

pub(super) const GROUP: GroupId = GroupId(0x5251_0003);
/// A layer row's element number is `BASE` plus its place in the table. Far below the strip's.
const BASE: u32 = 0x2000_0000;
const SPAN: u32 = 0x1000_0000;
const PANEL_RAD: f32 = 20.0;
/// The Library menu's height range (`library::menu`'s frame).
const MIN_H: f32 = 120.0;
const MAX_H: f32 = 740.0;
const SCREEN: Rect = Rect { x: 0.0, y: 0.0, w: SCR_W, h: SCR_H };

pub(super) fn elem(row: usize) -> u32 {
    BASE + row as u32
}

pub(super) fn row_of(elem: u32) -> Option<usize> {
    elem.checked_sub(BASE).filter(|n| *n < SPAN).map(|n| n as usize)
}

/// What pressing a row of the layer does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Value {
    /// A row that only says something.
    Note,
    Open(Pane),
    /// A mood of the Moods page, by its place in the list.
    Mood(usize),
    HideWatched,
    Show,
    ClearAll,
    Genre(Option<u32>),
    Years(Years),
    ApplyRange,
    Year(Bound, Option<u16>),
    Theme(u32),
    ClearThemes,
    FindTheme,
    ThemePage(u32),
    RetryGenres,
    Rating(Option<u8>),
    Floor(refine::Source, Option<u8>),
    RealFilms,
    Language(Option<&'static str>),
    Length(Option<u16>, Option<u16>),
    Sort(Sort),
    Hold(Hold),
}

/// The rows of a layer's page, with what each one does, in table order.
pub(super) struct Built {
    pub(super) sections: Vec<Section>,
    pub(super) acts: Vec<Value>,
    /// A row says the page is waiting for something.
    pub(super) working: bool,
}

impl Built {
    pub(super) fn new() -> Self {
        Self { sections: Vec::new(), acts: Vec::new(), working: false }
    }

    /// Begin a section; an empty header draws none.
    pub(super) fn section(&mut self, header: &str) {
        self.sections.push(Section::new(header));
    }

    pub(super) fn line(&mut self, row: Line, act: Value) {
        if self.sections.is_empty() {
            self.section("");
        }
        if let Some(section) = self.sections.last_mut() {
            section.rows.push(row);
            self.acts.push(act);
        }
    }

    pub(super) fn note(&mut self, text: &str) {
        self.line(Line::note(text), Value::Note);
    }

    pub(super) fn working(&mut self, text: &str) {
        self.working = true;
        self.note(text);
    }

    /// The first row that shows a check or an `on` toggle: the choice a single-choice page is set to.
    pub(super) fn checked(&self) -> Option<usize> {
        self.sections.iter().flat_map(|s| &s.rows).position(|r| r.checked && !r.sep)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LayerKind {
    Sheet(Pane),
    Sort,
    /// The hold menu of the poster with this element number.
    Hold(u32),
}

pub(super) struct Layer {
    pub(super) kind: LayerKind,
    /// The page of the sheet it opened on: Back closes the sheet there instead of stepping to a parent.
    pub(super) base: Pane,
    pub(super) table: TableView,
    /// What each row of the table does, by the table's row number.
    pub(super) acts: Vec<Value>,
    /// The rows that can hold focus, as table row numbers.
    pub(super) rows: Vec<usize>,
    /// What takes focus back when the layer closes.
    pub(super) opener: u32,
    /// The pill or poster a menu hangs from.
    pub(super) anchor: Rect,
    /// The years of a custom range, which apply only when asked to.
    pub(super) draft: Years,
    /// A row says the page is waiting for something.
    pub(super) working: bool,
    /// Moves whenever the rows change, for the page's revision.
    pub(super) stamp: u64,
    /// The arrival and the leaving: the header menus morph out of their control, the hold menu fades.
    pub(super) popover: Popover,
}

impl Layer {
    pub(super) fn new(kind: LayerKind, opener: u32, anchor: Rect) -> Self {
        let mut table = TableView::new();
        table.compact = true;
        table.list_focused = true;
        let morph = !matches!(kind, LayerKind::Hold(_));
        let mut popover = if morph { Popover::new().morphing().opener_fill(plx_ui::page_header::OPENER_FILL) } else { Popover::new() };
        popover.open_from(morph.then(|| focus_pill(anchor)));
        Self { kind, base: Pane::Main, table, acts: Vec::new(), rows: Vec::new(), opener, anchor, draft: (None, None), working: false, stamp: 0, popover }
    }

    /// The header control the panel grew out of, which the page lifts above the dim; none for a hold.
    pub(super) fn lifts(&self) -> Option<u32> {
        (!matches!(self.kind, LayerKind::Hold(_))).then_some(self.opener)
    }

    /// Install the rows. `sel` is the row to rest on (the table's opening row when `None`);
    /// `keep_scroll` leaves the list where it is, for a change to the rows under the viewer.
    pub(super) fn set(&mut self, built: Built, sel: Option<i32>, keep_scroll: bool) {
        // A long list opens near its row rather than gliding down to it from the top.
        let scroll = if keep_scroll { self.table.scroll_pos() } else { sel.map_or(0.0, |s| (s as f32 - 2.0).max(0.0) * ROW_H) };
        self.acts = built.acts;
        self.working = built.working;
        self.table.restore_sections(built.sections, sel, scroll);
        let n = self.table.n_rows();
        self.rows = (0..n).filter(|i| self.table.next_selectable(*i, 0).is_some()).map(|i| i as usize).collect();
        self.stamp = self.stamp.wrapping_add(1);
    }

    /// Where the panel stands: over the control it grew out of, as the Library's Sort & Filter does,
    /// or beside the poster a hold opened on, as the item menu does. `up` is the raised keyboard,
    /// which a panel stays above.
    pub(super) fn panel(&self, measure: &dyn Measure, up: bool) -> Rect {
        match self.kind {
            LayerKind::Sheet(_) | LayerKind::Sort => {
                let pill = focus_pill(self.anchor);
                let safe = plx_ui::consts::SAFE;
                let bottom = if up { SCR_H - KEYBOARD_H - space::SM } else { safe.y + safe.h };
                let keep = Rect::new(safe.x, safe.y, safe.w, bottom - safe.y);
                let h = self.table.measured_height().clamp(MIN_H, MAX_H).min(keep.h);
                plx_ui::popover::cover_opener(pill, (self.table.menu_panel_width_from(measure, pill), h), keep)
            }
            LayerKind::Hold(_) => crate::registry::item_menu_panel_at(self.anchor, self.table.menu_panel_width(measure), self.table.measured_height()),
        }
    }

    /// Where the table draws: the whole panel.
    pub(super) fn frame(&self, panel: Rect) -> Rect {
        panel
    }

    /// The part of row `row` the panel shows, which is what the row answers pointers on.
    pub(super) fn row_rect(&self, panel: Rect, row: usize) -> Rect {
        let frame = self.frame(panel);
        let Some(r) = self.table.row_frame(frame, row as i32) else { return Rect::new(frame.x, frame.y, 0.0, 0.0) };
        let top = r.y.max(frame.y);
        let bottom = (r.y + r.h).min(frame.y + frame.h);
        Rect::new(r.x, top, r.w, (bottom - top).max(0.0))
    }
}

impl RequestsScreen {
    /// Whether the raised keyboard is the sheet's (typing a theme), which the sheet stays above.
    pub(super) fn keyboard_up(&self) -> bool {
        self.editing && self.theme_editing()
    }

    pub(super) fn open_sheet<H: ContentLike>(&mut self, pane: Pane, opener: u32, anchor: Rect, fx: &mut Effects<'_, H>) {
        let mut layer = Layer::new(LayerKind::Sheet(pane), opener, anchor);
        layer.draft = (self.browse.from, self.browse.to);
        layer.base = pane;
        self.layer = Some(layer);
        self.show_pane(pane, None, fx);
    }

    pub(super) fn open_sort<H: ContentLike>(&mut self, anchor: Rect, fx: &mut Effects<'_, H>) {
        self.layer = Some(Layer::new(LayerKind::Sort, SORT, anchor));
        self.rebuild_layer(None, false);
        self.seat_layer(fx);
    }

    pub(super) fn open_hold<H: ContentLike>(&mut self, elem: u32, anchor: Rect, fx: &mut Effects<'_, H>) {
        self.layer = Some(Layer::new(LayerKind::Hold(elem), elem, anchor));
        self.rebuild_layer(None, false);
        self.seat_layer(fx);
    }

    /// Show page `pane` of the sheet, resting on the row `prefer` names (the one set, when it is a
    /// page of single choices).
    pub(super) fn show_pane<H: ContentLike>(&mut self, pane: Pane, prefer: Option<Value>, fx: &mut Effects<'_, H>) {
        if self.theme_editing() && pane != Pane::Find {
            if self.editing {
                self.keyboard(false, false, fx);
            }
            self.keyword_search = None;
            self.theme_input = TextBuffer::new(String::new(), 0);
        }
        if pane == Pane::Genre && matches!(self.genres, Genres::Unknown) {
            self.want_genres(fx);
        }
        let Some(layer) = &mut self.layer else { return };
        layer.kind = LayerKind::Sheet(pane);
        // A page drilled into names itself over a way back, as the player's menus do; the page the
        // menu opened on is the Library menu's root, which has none.
        layer.table.set_title((pane != layer.base).then(|| pane.title().to_owned()));
        self.rebuild_layer(prefer, false);
        if pane == Pane::Find && !self.editing {
            self.keyboard(true, false, fx);
        }
        self.seat_layer(fx);
    }

    /// Build the rows again from what the screen holds. `keep` is a change under the viewer's
    /// hands: the list stays where it is and so does the row they are on.
    pub(super) fn rebuild_layer(&mut self, prefer: Option<Value>, keep: bool) {
        let Some(layer) = &self.layer else { return };
        let (kind, draft) = (layer.kind, layer.draft);
        let built = match kind {
            LayerKind::Sheet(pane) => self.pane_rows(pane, draft),
            LayerKind::Sort => self.sort_rows(),
            LayerKind::Hold(elem) => self.hold_rows(elem),
        };
        let opens_on_set = match kind {
            LayerKind::Sheet(pane) => pane.opens_on_set(),
            LayerKind::Sort => true,
            LayerKind::Hold(_) => false,
        };
        let Some(layer) = &mut self.layer else { return };
        let current = if keep { layer.acts.get(layer.table.sel.max(0) as usize).copied() } else { None };
        let sel = prefer
            .or(current)
            .and_then(|act| built.acts.iter().position(|a| *a == act))
            .or_else(|| if opens_on_set && !keep { built.checked() } else { None });
        layer.set(built, sel.map(|i| i as i32), keep);
        self.rev = self.rev.wrapping_add(1);
    }

    /// Give focus to the row the table rests on.
    pub(super) fn seat_layer<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        let Some(layer) = &self.layer else { return };
        let sel = layer.table.sel;
        let Some(&row) = layer.rows.iter().find(|r| **r as i32 == sel).or(layer.rows.first()) else { return };
        self.reseat(FocusTarget::Elem(self.key(elem(row))), fx);
    }

    /// Remove the layer and leave focus where it is, for a caller that seats it itself. Input is the
    /// page's at once; the panel plays its arrival backwards over it until it is gone.
    pub(super) fn drop_layer<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        let Some(mut layer) = self.layer.take() else { return };
        layer.popover.dismiss();
        self.leaving = Some(layer);
        if self.editing && self.theme_editing() {
            self.keyboard(false, false, fx);
        }
        self.keyword_search = None;
        self.theme_input = TextBuffer::new(String::new(), 0);
        self.rev = self.rev.wrapping_add(1);
        fx.invalidate(Provenance::Input);
    }

    /// Close the layer; focus returns to what opened it.
    pub(super) fn close_layer<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        let Some(opener) = self.layer.as_ref().map(|l| l.opener) else { return };
        self.drop_layer(fx);
        self.reseat(FocusTarget::Elem(self.key(opener)), fx);
    }

    /// Back out of the layer one page: a drilled-in page of the sheet returns to the one it came
    /// from, the page the sheet opened on and any menu close it.
    pub(super) fn layer_back<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        let Some(layer) = &self.layer else { return };
        match layer.kind {
            // The theme list reached from the Moods page goes back to it, not to Refine.
            LayerKind::Sheet(Pane::Themes) if layer.base == Pane::Moods => self.show_pane(Pane::Moods, Some(Value::Open(Pane::Themes)), fx),
            LayerKind::Sheet(pane) => match pane.parent().filter(|_| pane != layer.base) {
                Some(parent) => self.show_pane(parent, Some(Value::Open(pane)), fx),
                None => self.close_layer(fx),
            },
            LayerKind::Sort | LayerKind::Hold(_) => self.close_layer(fx),
        }
    }

    /// Row `row` was pressed.
    pub(super) fn layer_choose<H: ContentLike>(&mut self, row: usize, fx: &mut Effects<'_, H>) -> Handled {
        let Some(layer) = &self.layer else { return Handled::No };
        let (kind, Some(&value)) = (layer.kind, layer.acts.get(row)) else { return Handled::Yes };
        match (kind, value) {
            (_, Value::Note) => Handled::Yes,
            (LayerKind::Sheet(pane), value) => self.sheet_choose(pane, value, fx),
            (LayerKind::Sort, Value::Sort(sort)) => {
                self.set_sort(sort, fx);
                self.close_layer(fx);
                Handled::Yes
            }
            (LayerKind::Hold(elem), Value::Hold(hold)) => self.hold_choose(elem, hold, fx),
            _ => Handled::Yes,
        }
    }

    /// The keys that act on the layer as a whole: Back and Left step out, Right goes into a row
    /// that opens a page. Up, Down and OK are the focus engine's and the press's.
    pub(super) fn layer_key<H: ContentLike>(&mut self, key: Key, fx: &mut Effects<'_, H>) -> Handled {
        match key {
            Key::Back | Key::Left => self.layer_back(fx),
            Key::Right => {
                let opens = self.layer.as_ref().filter(|l| l.table.row_opens(l.table.sel)).map(|l| l.table.sel);
                if let Some(sel) = opens {
                    return self.layer_choose(sel as usize, fx);
                }
            }
            _ => return Handled::No,
        }
        Handled::Yes
    }

    /// The wheel moves the row the viewer is on; the page behind does not scroll.
    pub(super) fn layer_wheel<H: ContentLike>(&mut self, dy: f32, fx: &mut Effects<'_, H>) {
        let Some(layer) = &self.layer else { return };
        let delta = if dy > 0.0 { -1 } else { 1 };
        if let Some(next) = layer.table.next_selectable(layer.table.sel, delta) {
            self.reseat(FocusTarget::Elem(self.key(elem(next as usize))), fx);
        }
    }

    /// Let the table's springs run. The page redraws on its own while they move: their state is
    /// part of what it reports.
    pub(super) fn layer_tick<H: ContentLike>(&mut self, dt: f32, cx: &Cx<'_, H>) {
        if let Some(leaving) = &mut self.leaving {
            leaving.popover.update(dt);
            if !leaving.popover.visible() {
                self.leaving = None;
            }
        }
        let up = self.keyboard_up();
        let Some(layer) = &mut self.layer else { return };
        layer.popover.update(dt);
        let frame = layer.frame(layer.panel(cx.measure, up));
        layer.table.update(dt, frame.h);
    }

    /// The header control a menu over the page has lifted out of the row, open or leaving.
    pub(super) fn lifted(&self) -> Option<u32> {
        self.layer.as_ref().or(self.leaving.as_ref()).and_then(Layer::lifts)
    }

    /// The Sort menu's rows.
    pub(super) fn sort_rows(&self) -> Built {
        let mut out = Built::new();
        out.section(msg::browse_library_sort_by());
        for sort in Sort::ALL {
            out.line(Line::new(refine::sort_label(sort)).checked(sort == self.films.sort), Value::Sort(sort));
        }
        if self.mdblist.usable() {
            for sort in Sort::RATINGS {
                out.line(Line::new(refine::sort_label(sort)).checked(sort == self.films.sort), Value::Sort(sort));
            }
        }
        out
    }
}

/// Paint the layer over the page: a dim, then the panel and its rows, then the control it grew out
/// of, lifted above the dim while the morph consumes it. Each stop is recorded where it is drawn, the
/// dim and the panel under the rows so that a press on either never reaches the page. A leaving
/// layer is drawn the same way, without stops, until its panel has gone.
pub(super) fn draw<H: ContentLike>(screen: &RequestsScreen, f: &mut DrawFrame<'_, '_, H>, p: Painter) {
    if let Some(leaving) = &screen.leaving {
        paint(screen, leaving, f, p);
    }
    let Some(layer) = &screen.layer else { return };
    let (panel, frame) = paint(screen, layer, f, p);
    let measure = f.cx.measure;
    if f.records_stops() {
        for (elem, rect) in [(SCRIM, SCREEN), (PANEL, panel)] {
            f.stop(
                p,
                Stop { key: screen.key(elem), rect, rest_rect: rect, clip: SCREEN, hover: Hover::Ignore, activate: Activate::Immediate },
            );
        }
    }
    if layer.working {
        plx_ui::placeholder::note(p, plx_ui::placeholder::Reason::WorkingReadout, "requests-refine-working");
    }
    if let LayerKind::Sheet(Pane::Find) = layer.kind {
        if screen.editing && screen.blink_us < BLINK_US && f.cx.focus.current == Some(screen.key(elem(0))) {
            let text = screen.theme_input.text();
            if let Some(row) = layer.table.row_frame(frame, 0) {
                let head = measure.width_str(text.get(..screen.theme_input.caret()).unwrap_or(text), size::BODY, false);
                let x = row.x - plx_ui::table::SIDE + plx_ui::table::LABEL_X + head;
                render::caret(p, Rect::new(x, row.y, 0.0, row.h), 0.0, theme::TEXT_PRIMARY);
            }
        }
    }
    for &row in &layer.rows {
        render::stop(screen, f, p, elem(row));
    }
}

/// One layer's dim, panel, rows and lifted opener; answers the panel and the table's frame.
fn paint<H: ContentLike>(screen: &RequestsScreen, layer: &Layer, f: &mut DrawFrame<'_, '_, H>, p: Painter) -> (Rect, Rect) {
    let measure = f.cx.measure;
    let panel = layer.panel(measure, screen.keyboard_up());
    let frame = layer.frame(panel);
    let pop = &layer.popover;
    let ramp = pop.dim(1.0).ramp.unwrap_or_else(|| pop.appear());
    let dim = theme::scrim_black(theme::underlay::DIM_COMPACT * ramp * f.page_alpha);
    p.rect(SCREEN, 0.0, dim, dim, 0.0);
    let m = pop.content_painter_on(f.painter, 0.0);
    pop.panel(m, panel, PANEL_RAD, f.underlay, Ground::Menu);
    pop.morph_rows(m, panel, PANEL_RAD, |m| layer.table.draw(m, frame, measure));
    if let Some(elem) = layer.lifts() {
        render::lift_opener(screen, f, p.alpha(pop.opener_alpha()), elem);
    }
    (panel, frame)
}
