//! The Requests page's paint: the header, the moods, the poster rows or the Films grid, and the
//! status read-outs. What opens over the page is `layer::draw`.
use super::*;
use plx_platform::i18n::msg;
use plx_ui::consts::MARGIN_X;
use plx_ui::label::{HAlign, Label};
use plx_ui::widgets::{StatusKind, StatusOverlay};
use plx_ui::{theme, Env, Painter, View};
use std::ffi::CStr;
use std::rc::Rc;

const CARET_W: f32 = 4.0;

pub(super) fn draw<H: ContentLike>(screen: &RequestsScreen, f: &mut DrawFrame<'_, '_, H>) {
    plx_gfx::gfx::frame_clear(theme::CLEAR_RGB.0, theme::CLEAR_RGB.1, theme::CLEAR_RGB.2);
    let p = f.painter.alpha(f.page_alpha);
    let mode = screen.mode();
    head(screen, f, p);
    match mode {
        Mode::Landing => {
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

fn focus_elem<H: ContentLike>(screen: &RequestsScreen, f: &DrawFrame<'_, '_, H>) -> Option<u32> {
    f.cx.focus.current.filter(|k| k.entry == screen.entry).map(|k| k.elem)
}

/// The header row, and the words of the filter under it on the Films page.
fn head<H: ContentLike>(screen: &RequestsScreen, f: &mut DrawFrame<'_, '_, H>, p: Painter) {
    let top = -screen.stack.scroll();
    let at = top - screen.lift();
    if !plx_ui::on_axis(top, screen.head_height(), SCR_H, 0.0) {
        return;
    }
    let head = screen.head(f.cx.measure);
    let pop = screen.pop.scale_with(0, f.press.scale);
    head.row().draw(p, -at, &screen.capsules, pop, None);
    if screen.editing && !screen.theme_editing() && screen.blink_us < BLINK_US {
        if let (Some(x), Some(plate)) = (head.caret_x(), head.plate(FIELD)) {
            let ink = if f.cx.focus.current == Some(screen.key(FIELD)) { plx_ui::ACCENT_INK } else { theme::TEXT_PRIMARY };
            caret(p, Rect::new(x, plate.y + at, 0.0, plate.h), 0.0, ink);
        }
    }
    for elem in [FIELD, REFINE, MOODS, UNDO, SORT] {
        if screen.head_has(elem) {
            stop(screen, f, p, elem);
        }
    }
}

pub(super) fn caret(p: Painter, rect: Rect, dx: f32, ink: [f32; 4]) {
    let (cap_top, cap_base) = plx_gfx::text::text_cap_band(theme::size::BODY, 1);
    let y = plx_gfx::text::text_vcenter_y(theme::size::BODY, 1, rect.cy());
    p.rect(Rect::new(rect.cx() + dx, y + cap_top, CARET_W, cap_base - cap_top), 0.0, ink, ink, 0.0);
}

/// The browse rows, or a search's results.
fn rows<H: ContentLike>(screen: &RequestsScreen, f: &mut DrawFrame<'_, '_, H>, p: Painter) {
    for row in screen.shown() {
        let Some((frame, shelf)) = screen.row_frame(f.cx, row.lane) else { continue };
        let top = frame.y - layout::HEAD_TO_ROW;
        if !plx_ui::on_axis(top, layout::block_h(shelf.under_band()), SCR_H, 0.0) {
            continue;
        }
        plx_ui::cards::draw_heading_c(p, row.heading(), c"", c"", MARGIN_X, top - shelf.heading_lift(), 1.0, f.cx.measure);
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
    let line = layout::status_line(screen.lift() + scroll);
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
        let mut reach = after + measure.width(status, size, false) + theme::space::LG;
        if !screen.words.as_bytes().is_empty() {
            let words = Rect::new(line.x + reach, line.y, (line.w - reach).max(0.0), line.h);
            let mut slot = None;
            let text = fit_in(measure, &screen.words, words.w, size, false, &mut slot);
            Label::new(text.as_ptr(), size, ink).draw(p, words);
            reach += measure.width(text, size, false) + theme::space::LG;
        }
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
    let rect = layout::status_band(layout::HEAD_H - screen.lift() - screen.stack.scroll(), screen.editing);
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
