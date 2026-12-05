//! **A list popover for a page that hosts it itself**: the library's menu panel (`Style::Compact`
//! rows on a sheet-ground panel with the 20 px corner, hung off the control that opened it, as
//! `screens::versions_panel` draws the Play Version list) for choices a title page asks while it
//! is the one in front: the themes a title has, the seasons a Download takes.
//!
//! The page routes UP / DOWN / OK / BACK to it and paints it after everything else; it reports the
//! row that was pressed and the page decides what that means.
use plx_machine::machine::Measure;
use plx_ui::form::{Form, FormId, FormSection, FormTable, RowKey};
use plx_ui::popover::under_or_above;
use plx_ui::underlay::UnderlayField;
use plx_ui::widgets::{panel_ground, Ground};
use plx_ui::{Painter, Rect};
use std::convert::Infallible;

/// The corner radius every menu panel of the app wears.
const PANEL_RAD: f32 = 20.0;
/// A press this soon after the popover opened is the opening press still arriving.
const OPEN_GUARD_MS: u32 = 300;

/// A row's identity: its position in the section the popover was built from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PopRow(pub u16);

impl FormId for PopRow {
    fn key(&self) -> RowKey {
        RowKey(u32::from(self.0))
    }
}

pub type PopSection<A> = FormSection<PopRow, A, Infallible>;

pub struct ListPop<A> {
    form: FormTable<PopRow, A, Infallible>,
    /// The control the panel hangs off, in screen space.
    anchor: Rect,
    opened_ms: u32,
}

impl<A: Clone> ListPop<A> {
    /// A popover of `section`'s rows under (or above) `anchor`, focus on the first row.
    pub fn new(section: PopSection<A>, anchor: Rect, now: u32) -> Self {
        let mut form = FormTable::new(plx_ui::table_screen::BAND_BASE);
        form.table.compact = false;
        form.set(Form::new().section(section), None);
        Self { form, anchor, opened_ms: now }
    }

    /// Rebuild the rows in place (a season toggled): focus stays on its row and the scroll is kept.
    pub fn replace(&mut self, section: PopSection<A>) {
        self.form.refresh(Form::new().section(section));
    }

    pub fn frame(&self, measure: &dyn Measure) -> Rect {
        under_or_above(self.anchor, self.form.table.measured_width(measure), self.form.table.measured_height())
    }

    /// The row focus is on.
    pub fn cursor(&self) -> usize {
        self.form.table.sel.max(0) as usize
    }

    /// One row up or down; the ends stop.
    pub fn step(&mut self, down: bool) {
        let Some(from) = self.form.selected_key() else { return };
        if let Some(next) = self.form.step_key(from, if down { 1 } else { -1 }).and_then(|k| self.form.index_of_key(k)) {
            self.form.table.sel = next as i32;
        }
    }

    /// OK: the focused row's position and action, unless this is the opening press.
    pub fn press(&self, now: u32) -> Option<(u16, A)> {
        if now.wrapping_sub(self.opened_ms) < OPEN_GUARD_MS {
            return None;
        }
        let index = usize::try_from(self.form.table.sel).ok()?;
        match self.form.activate(index)? {
            plx_ui::form::Activation::Action(a) => Some((self.form.id_at(index)?.0, a)),
            plx_ui::form::Activation::Push(never) => match never {},
        }
    }

    /// One frame of the focus pill's and the scroll's motion.
    pub fn step_motion(&mut self, dt: f32, measure: &dyn Measure) {
        let h = self.frame(measure).h;
        self.form.table.update(dt, h);
    }

    /// The dim over the page and the panel with its rows.
    pub fn draw(&self, p: Painter, field: Option<&UnderlayField>, measure: &dyn Measure) {
        crate::download::dim_page(p, plx_ui::theme::underlay::DIM_COMPACT);
        let frame = self.frame(measure);
        panel_ground(p, frame, PANEL_RAD, field, Ground::Sheet);
        self.form.table.draw(p, frame, measure);
    }
}
