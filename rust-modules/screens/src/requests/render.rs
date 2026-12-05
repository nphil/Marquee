//! The Requests page's paint: the header, the moods, the poster rows or the Films grid, and the
//! status read-outs. What opens over the page is `layer::draw`.
use super::*;
use plx_platform::i18n::msg;
use plx_ui::consts::MARGIN_X;
use plx_ui::widgets::{StatusKind, StatusOverlay};
use plx_ui::{theme, Env, Painter, View};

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
            search_title(screen, f, p);
            if screen.shown().next().is_none() {
                search_status(screen, p);
            }
            rows(screen, f, p);
        }
    }
    layer::draw(screen, f, p);
}

fn focus_elem<H: ContentLike>(screen: &RequestsScreen, f: &DrawFrame<'_, '_, H>) -> Option<u32> {
    f.cx.focus.current.filter(|k| k.entry == screen.entry).map(|k| k.elem)
}

/// The header row and the open field's caret.
fn head<H: ContentLike>(screen: &RequestsScreen, f: &mut DrawFrame<'_, '_, H>, p: Painter) {
    let top = -screen.stack.scroll();
    let at = top - screen.lift();
    if !plx_ui::on_axis(top, screen.head_height(), SCR_H, 0.0) {
        return;
    }
    let head = screen.head(f.cx.measure);
    let pop = screen.pop.scale_with(0, f.press.scale);
    head.row().draw(p, -at, &screen.capsules, pop, screen.lifted());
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

/// Header control `elem` as the focused control a menu grew out of, above the menu's dim: the page's
/// pass leaves it out ([`RequestsScreen::lifted`]).
pub(super) fn lift_opener<H: ContentLike>(screen: &RequestsScreen, f: &DrawFrame<'_, '_, H>, p: Painter, elem: u32) {
    let at = -screen.stack.scroll() - screen.lift();
    let pop = screen.pop.scale_with(0, f.press.scale);
    screen.head(f.cx.measure).row().draw_opener(p, -at, pop, elem);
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
        plx_ui::cards::draw_heading_c(p, row.heading(), &row.count, c"", MARGIN_X, top - shelf.heading_lift(), 1.0, f.cx.measure);
        if let Some(src) = screen.cards_of(screen.sec(row.lane)) {
            shelf.draw(f, p, &src, frame);
        }
    }
}

/// The Films page: the grid, or what stands in its place.
fn films<H: ContentLike>(screen: &RequestsScreen, f: &mut DrawFrame<'_, '_, H>, p: Painter) {
    let key = Sec::Grid(screen.grid_gen);
    let (Some(grid), Some(src)) = (screen.stack.grid(key), screen.cards_of(key)) else {
        note(screen, f, p);
        return;
    };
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

/// The searched words as the page's title and the line naming what is searched, where the library's
/// search stands its own.
fn search_title<H: ContentLike>(screen: &RequestsScreen, f: &mut DrawFrame<'_, '_, H>, p: Painter) {
    let y = layout::SEARCH_TITLE_Y - screen.lift() - screen.stack.scroll();
    let w = SCR_W - 2.0 * MARGIN_X;
    let title = Rect::new(MARGIN_X, y, w, layout::SEARCH_TITLE_H);
    {
        let _clip = f.clip(p, title);
        plx_ui::label::Label::new(screen.search_title.as_ptr(), theme::size::HERO, theme::TEXT_PRIMARY).bold().draw(p, title);
    }
    let scope = Rect::new(MARGIN_X, y + layout::SEARCH_TITLE_H, w, layout::SEARCH_SCOPE_H);
    plx_ui::label::Label::new(screen.search_scope.as_ptr(), theme::size::CAPTION, theme::TEXT_TERTIARY).draw(p, scope);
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
