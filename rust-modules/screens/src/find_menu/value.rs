//! What a row of the panel does, and the builder that lays rows out as a [`Form`].
use super::panes::{Bound, Pane, Source, Years};
use plx_ui::form::{Form, FormSection, RowKey, RowKind};
use plx_ui::table::Row as Line;
use std::convert::Infallible;

/// What pressing a row of the panel does. It is also the row's identity: focus follows a row by it
/// across a rebuild.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Value {
    Open(Pane),
    /// A mood of the Moods page, by its place in the list.
    Mood(usize),
    HideWatched,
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
    Floor(Source, Option<u8>),
    RealFilms,
    Language(Option<&'static str>),
    Length(Option<u16>, Option<u16>),
}

pub(super) type PanelForm = Form<Value, Value, Infallible>;
type PanelSection = FormSection<Value, Value, Infallible>;

/// The rows of a page, in table order, each keyed by its place.
pub(super) struct Built {
    form: PanelForm,
    open: Option<PanelSection>,
    next: u32,
    /// A row says the page is waiting for something.
    pub(super) working: bool,
    /// The first row that shows a check: the choice a single-choice page is set to.
    checked: Option<Value>,
}

impl Built {
    pub(super) fn new() -> Self {
        Self { form: Form::new(), open: None, next: 0, working: false, checked: None }
    }

    fn close(&mut self) {
        if let Some(section) = self.open.take() {
            self.form = std::mem::take(&mut self.form).section(section);
        }
    }

    /// Begin a section; an empty header draws none.
    pub(super) fn section(&mut self, header: &str) {
        self.close();
        self.open = Some(FormSection::new(header));
    }

    pub(super) fn line(&mut self, row: Line, act: Value) {
        let section = self.open.take().unwrap_or_else(|| FormSection::new(""));
        if row.checked && self.checked.is_none() {
            self.checked = Some(act);
        }
        let key = RowKey(self.next);
        self.next += 1;
        self.open = Some(section.item_keyed(act, key, RowKind::Choice, act, row));
    }

    pub(super) fn note(&mut self, text: &str) {
        let section = self.open.take().unwrap_or_else(|| FormSection::new(""));
        self.open = Some(section.note(text));
    }

    pub(super) fn working(&mut self, text: &str) {
        self.working = true;
        self.note(text);
    }

    pub(super) fn checked(&self) -> Option<Value> {
        self.checked
    }

    pub(super) fn finish(mut self) -> PanelForm {
        self.close();
        self.form
    }
}
