//! The Requests page's paint: the header, the moods, the poster rows or the Films grid, and the
//! status read-outs. What opens over the page is `layer::draw`.
use super::*;
use plx_platform::i18n::msg;
use plx_ui::consts::MARGIN_X;
use plx_ui::icons::Icon;
use plx_ui::label::{HAlign, Label};
use plx_ui::widgets::{focus_pill, Button, ControlStyle, StatusKind, StatusOverlay, BTN_PILL_AIR, CTRL_FOCUS_SCALE};
use plx_ui::{theme, Env, Painter, View};
use std::ffi::CStr;
use std::rc::Rc;

const CARET_W: f32 = 4.0;
const CARET_GAP: f32 = 6.0;

/// The pill's words as drawn, measured once per edit.
#[derive(Default)]
pub(super) struct Resources {
    query: String,
    caret: usize,
    run: Option<Rc<CStr>>,
    /// Where the caret stands, from the pill's centre: the button centres its icon and words as one
    /// run, so the words start at `run / 2 - words` from the centre.
    caret_dx: f32,
}

impl Resources {
    pub(super) fn prepare<H: ContentLike>(&mut self, query: &str, caret: usize, cx: &Cx<'_, H>) {
        if self.run.is_some() && self.query == query && self.caret == caret {
            return;
        }
        self.query.clear();
        self.query.push_str(query);
        self.caret = caret;
        let size = theme::size::BODY;
        // What the pill carries around its words: the icon, its gap and the air.
        let chrome = Button::pill_w_measured(c"", size, true, None, cx.measure);
        let width = layout::FIELD.w - chrome - CARET_W - CARET_GAP;
        let blank = query.trim().is_empty();
        let words = if blank { msg::requests_placeholder() } else { query };
        let (run, words_w) = cx.measure.fit_line_measured(words, width, size, true);
        let head_w = if blank { 0.0 } else { cx.measure.width_str(query.get(..caret).unwrap_or(query), size, true).min(words_w) };
        let run_w = Button::pill_w_measured(&run, size, true, None, cx.measure) - BTN_PILL_AIR;
        self.caret_dx = run_w / 2.0 - words_w + head_w;
        self.run = Some(run);
    }
}

pub(super) fn draw<H: ContentLike>(screen: &RequestsScreen, f: &mut DrawFrame<'_, '_, H>) {
    plx_gfx::gfx::frame_clear(theme::CLEAR_RGB.0, theme::CLEAR_RGB.1, theme::CLEAR_RGB.2);
    let p = f.painter.alpha(f.page_alpha);
    let mode = screen.mode();
    head(screen, f, p, mode);
    match mode {
        Mode::Landing => {
            moods(screen, f, p);
            if screen.shown().next().is_none() {
                landing_status(screen, p);
            }
            rows(screen, f, p);
        }
        Mode::Films => films(screen, f, p),
        Mode::Search => {
            if screen.shown().next().is_none() {
                search_status(screen, p);
            }
            rows(screen, f, p);
        }
    }
    layer::draw(screen, f, p);
}

/// `text` if it fits `room`, else as much of it as does.
fn fit_in<'a>(measure: &dyn Measure, text: &'a CStr, room: f32, size: i32, bold: bool, slot: &'a mut Option<Rc<CStr>>) -> &'a CStr {
    if measure.width(text, size, bold) <= room {
        return text;
    }
    &**slot.insert(measure.fit_line(text.to_str().unwrap_or_default(), room, size, bold))
}

fn shift(rect: Rect, dy: f32) -> Rect {
    Rect::new(rect.x, rect.y + dy, rect.w, rect.h)
}

/// A control of the page, in the glass pill every control of the app wears.
struct Pill<'a> {
    label: &'a CStr,
    icon: Option<Icon>,
    trailing: Option<Icon>,
    selected: bool,
    focused: bool,
}

fn control(p: Painter, measure: &dyn Measure, rect: Rect, pill: &Pill<'_>) {
    let size = theme::size::BODY;
    let chrome = Button::pill_w_measured(c"", size, pill.icon.is_some(), pill.trailing, measure);
    let mut slot = None;
    let label = fit_in(measure, pill.label, (rect.w - chrome).max(0.0), size, true, &mut slot);
    // Leave half the gap clear on each side even for the widest pill.
    let scale = if pill.focused { CTRL_FOCUS_SCALE.min(1.0 + theme::space::SM / rect.w) } else { 1.0 };
    let mut button = Button::new(label.as_ptr(), size, rect)
        .style(ControlStyle::Glass { selected: pill.selected })
        .scale(scale)
        .focused(pill.focused);
    if let Some(icon) = pill.icon {
        button = button.icon(icon);
    }
    if let Some(icon) = pill.trailing {
        button = button.trailing_icon(icon);
    }
    button.draw(&Env::inert(), p);
}

fn focus_elem<H: ContentLike>(screen: &RequestsScreen, f: &DrawFrame<'_, '_, H>) -> Option<u32> {
    f.cx.focus.current.filter(|k| k.entry == screen.entry).map(|k| k.elem)
}

/// The search pill and the controls beside it, with the words of the filter on the Films page.
fn head<H: ContentLike>(screen: &RequestsScreen, f: &mut DrawFrame<'_, '_, H>, p: Painter, mode: Mode) {
    let top = -screen.stack.scroll();
    let at = top - screen.lift();
    if !plx_ui::on_axis(top, screen.head_height(), SCR_H, 0.0) {
        return;
    }
    let measure = f.cx.measure;
    let focus = focus_elem(screen, f);
    let open = screen.field_open(focus);
    field(screen, f, p, open);
    let head = screen.head_layout(measure);
    // The open field stands over Refine and the filter words; they come back when focus leaves it.
    if let Some(rect) = head.refine.filter(|_| !open) {
        let pill = Pill { label: &screen.refine_label, icon: None, trailing: None, selected: screen.is_filtered(), focused: focus == Some(REFINE) };
        control(p, measure, shift(rect, at), &pill);
        stop(screen, f, p, REFINE);
    }
    if mode == Mode::Films && !open && head.words.w > 0.0 && !screen.words.as_bytes().is_empty() {
        let rect = shift(head.words, at);
        let mut slot = None;
        let text = fit_in(measure, &screen.words, rect.w, theme::size::BODY, false, &mut slot);
        Label::new(text.as_ptr(), theme::size::CAPTION, theme::TEXT_TERTIARY).draw(p, rect);
    }
    if let (Some(rect), Some(label)) = (head.undo, screen.undo_label.as_deref()) {
        control(p, measure, shift(rect, at), &Pill { label, icon: None, trailing: None, selected: false, focused: focus == Some(UNDO) });
        stop(screen, f, p, UNDO);
    }
    if let Some(rect) = head.sort {
        let pill = Pill { label: &screen.sort_label, icon: None, trailing: Some(Icon::ChevronDown), selected: false, focused: focus == Some(SORT) };
        control(p, measure, shift(rect, at), &pill);
        stop(screen, f, p, SORT);
    }
}

fn field<H: ContentLike>(screen: &RequestsScreen, f: &mut DrawFrame<'_, '_, H>, p: Painter, open: bool) {
    let base = if open { layout::FIELD } else { layout::ICON };
    let rect = Rect::new(base.x, base.y - screen.lift() - screen.stack.scroll(), base.w, base.h);
    let editing = screen.editing && !screen.theme_editing();
    let hot = editing || f.cx.focus.current == Some(screen.key(FIELD));
    let face = if hot { focus_pill(rect) } else { rect };
    let run = screen.render.run.as_ref().filter(|_| open);
    let button = Button::new(run.map_or(c"".as_ptr(), |run| run.as_ptr()), theme::size::BODY, face)
        .style(ControlStyle::Glass { selected: false })
        .icon(Icon::Search)
        .focused(hot);
    button.draw(&Env::inert(), p);
    if editing && screen.blink_us < BLINK_US && run.is_some() {
        caret(p, rect, screen.render.caret_dx);
    }
    stop(screen, f, p, FIELD);
}

pub(super) fn caret(p: Painter, rect: Rect, dx: f32) {
    let (cap_top, cap_base) = plx_gfx::text::text_cap_band(theme::size::BODY, 1);
    let y = plx_gfx::text::text_vcenter_y(theme::size::BODY, 1, rect.cy());
    p.rect(Rect::new(rect.cx() + dx, y + cap_top, CARET_W, cap_base - cap_top), 0.0, theme::TEXT_PRIMARY, theme::TEXT_PRIMARY, 0.0);
}

/// The moods: a rail of pills under a heading, each with the genre and theme it opens.
fn moods<H: ContentLike>(screen: &RequestsScreen, f: &mut DrawFrame<'_, '_, H>, p: Painter) {
    let top = layout::HEAD_H - screen.lift() - screen.stack.scroll();
    if !plx_ui::on_axis(top, layout::MOODS_H, SCR_H, 0.0) {
        return;
    }
    let measure = f.cx.measure;
    let focus = focus_elem(screen, f);
    plx_ui::cards::draw_heading_c(p, msg::requests_moods_c(), c"", c"", MARGIN_X, top + layout::MOODS_AIR, 1.0, measure);
    for n in 0..moods::LEN {
        let rect = moods::rect(n, screen.mood_scroll.pos, top);
        if rect.x >= SCR_W || rect.x + rect.w <= 0.0 {
            continue;
        }
        let elem = moods::elem(n);
        let label = moods::MOODS.get(n).map_or_else(msg::requests_moods_all_c, |mood| (mood.title)());
        control(p, measure, rect, &Pill { label, icon: None, trailing: None, selected: false, focused: focus == Some(elem) });
        if let Some(sub) = screen.mood_subs.get(n) {
            let mut slot = None;
            let sub = fit_in(measure, sub, rect.w, theme::size::CAPTION, false, &mut slot);
            let band = Rect::new(rect.x, rect.y + layout::MOOD_H, rect.w, layout::MOOD_SUB_H);
            Label::new(sub.as_ptr(), theme::size::CAPTION, theme::TEXT_SECONDARY).h(HAlign::Center).draw(p, band);
        }
        stop(screen, f, p, elem);
    }
}

/// The browse rows, or a search's results.
fn rows<H: ContentLike>(screen: &RequestsScreen, f: &mut DrawFrame<'_, '_, H>, p: Painter) {
    for row in screen.shown() {
        let Some((frame, shelf)) = screen.row_frame(f.cx, row.lane) else { continue };
        let top = frame.y - layout::HEAD_TO_ROW;
        if !plx_ui::on_axis(top, layout::block_h(shelf.under_band()), SCR_H, 0.0) {
            continue;
        }
        plx_ui::cards::draw_heading_c(p, row.lane.heading(), c"", c"", MARGIN_X, top - shelf.heading_lift(), 1.0, f.cx.measure);
        if let Some(src) = screen.cards_of(screen.sec(row.lane)) {
            shelf.draw(f, p, &src, frame);
        }
    }
}

/// The Films page: how many films and which page, then the grid or what stands in its place.
fn films<H: ContentLike>(screen: &RequestsScreen, f: &mut DrawFrame<'_, '_, H>, p: Painter) {
    let scroll = screen.stack.scroll();
    let key = Sec::Grid(screen.grid_gen);
    let (Some(grid), Some(src)) = (screen.stack.grid(key), screen.cards_of(key)) else {
        note(screen, f, p);
        return;
    };
    let line = Rect::new(MARGIN_X, layout::HEAD_H - screen.lift() - scroll, SCR_W - 2.0 * MARGIN_X, layout::STATUS_H);
    if plx_ui::on_axis(line.y, line.h, SCR_H, 0.0) {
        let measure = f.cx.measure;
        let size = theme::size::CAPTION;
        // One quiet line at the left margin: the count, then which page of how many. A long list
        // asks to be narrowed at the right margin.
        let count = screen.count_text.as_c_str();
        let status = screen.status_text.as_c_str();
        let ink = theme::TEXT_TERTIARY;
        Label::new(count.as_ptr(), size, ink).draw(p, line);
        let after = measure.width(count, size, false) + theme::space::LG;
        let rest = Rect::new(line.x + after, line.y, (line.w - after).max(0.0), line.h);
        Label::new(status.as_ptr(), size, ink).draw(p, rest);
        let reach = after + measure.width(status, size, false) + theme::space::LG;
        let room = line.w - reach;
        if screen.films.pages() > films::NARROW_PAGES && room > 0.0 {
            let mut slot = None;
            let nudge = fit_in(measure, msg::requests_narrow_c(), room, size, false, &mut slot);
            Label::new(nudge.as_ptr(), size, ink).h(HAlign::Right).draw(p, line);
        }
    }
    grid.draw(f, p, &src);
}

/// What a Films page without posters says: it is reading, nothing matches, or it could not.
fn note<H: ContentLike>(screen: &RequestsScreen, f: &mut DrawFrame<'_, '_, H>, p: Painter) {
    let Some(note) = screen.films.note() else { return };
    let top = layout::FILMS_HEAD_H - screen.lift() - screen.stack.scroll();
    let rect = screen.note_band(top);
    let env = Env::inert();
    match note {
        // placeholder-exempt: counted where drawn (StatusOverlay::draw_geometry, Working)
        films::Note::Working => StatusOverlay::new(rect, msg::requests_loading_c(), StatusKind::Working).draw(&env, p),
        films::Note::Empty => StatusOverlay::new(rect, msg::requests_filter_none_c(), StatusKind::Empty)
            .reason(msg::requests_filter_none_reason_c())
            .draw(&env, p),
        films::Note::Failed => {
            let focused = focus_elem(screen, f) == Some(RETRY);
            StatusOverlay::new(rect, msg::requests_failed_c(), StatusKind::Failed)
                .action(msg::requests_filter_retry_c())
                .focused(focused)
                .draw_measured(&env, p, f.cx.measure);
            stop(screen, f, p, RETRY);
        }
    }
}

/// What the landing says where its rows would be: it is reaching Seerr, it could not, or nothing is there.
fn landing_status(screen: &RequestsScreen, p: Painter) {
    let rect = layout::status_band(layout::HEAD_H + layout::MOODS_H - screen.lift() - screen.stack.scroll(), screen.editing);
    let env = Env::inert();
    match (screen.phase, &screen.failure) {
        (Phase::Failed, Some(reason)) => {
            StatusOverlay::new(rect, msg::requests_failed_c(), StatusKind::Failed).reason(reason).draw(&env, p)
        }
        (Phase::Failed, None) => StatusOverlay::new(rect, msg::requests_failed_c(), StatusKind::Failed).draw(&env, p),
        // placeholder-exempt: counted where drawn (StatusOverlay::draw_geometry, Working)
        _ if !screen.settled() => {
            StatusOverlay::new(rect, msg::requests_loading_c(), StatusKind::Working).draw(&env, p)
        }
        _ => StatusOverlay::new(rect, msg::requests_empty_c(), StatusKind::Empty).draw(&env, p),
    }
}

/// What a search says while it has no rows: it is out, or it found nothing.
fn search_status(screen: &RequestsScreen, p: Painter) {
    let rect = layout::status_band(layout::SEARCH_HEAD_H - screen.lift() - screen.stack.scroll(), screen.editing);
    let env = Env::inert();
    if screen.searching {
        StatusOverlay::new(rect, msg::requests_searching_c(), StatusKind::Working).draw(&env, p);
    } else {
        let line = std::ffi::CString::new(msg::requests_no_results(&screen.searched)).unwrap_or_default();
        StatusOverlay::new(rect, &line, StatusKind::Empty).draw(&env, p);
    }
}

/// An element's hit target, recorded where it is drawn.
pub(super) fn stop<H: ContentLike>(screen: &RequestsScreen, f: &mut DrawFrame<'_, '_, H>, p: Painter, elem: u32) {
    if !f.records_stops() {
        return;
    }
    use plx_ui::screen::{Activate, At, Focusable, Hover, Stop};
    let Some(placed) = <RequestsScreen as Focusable<H>>::place(screen, &elem, f.cx, At::Drawn) else {
        return;
    };
    f.stop(
        p,
        Stop {
            key: screen.key(elem),
            rect: placed.rect,
            rest_rect: placed.rest_rect,
            clip: placed.clip,
            hover: Hover::Focus,
            activate: Activate::Immediate,
        },
    );
}
