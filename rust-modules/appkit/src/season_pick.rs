//! The season choice a show's Download opens when the request server takes some seasons and not
//! others: every season it could ask for, all checked, and a Download row under them.
use crate::download::{self, panel, text, BAND, PAD, PANEL_RAD, OPEN_GUARD_MS};
use crate::progress_words::season_name;
use plx_machine::machine::Measure;
use plx_platform::i18n::msg;
use plx_ui::icons::{self, Icon};
use plx_ui::theme::{self, size, space};
use plx_ui::underlay::UnderlayField;
use plx_ui::widgets::{panel_ground, Button, Ground};
use plx_ui::{Env, Painter, Rect, View};

const ROW_H: f32 = 64.0;
/// The Download row's band at the foot of the panel.
const CONFIRM_H: f32 = 112.0;

/// What a press on the sheet did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pressed {
    /// A season was toggled, or the press was too early to count.
    Stay,
    /// Download, with these seasons.
    Request(Vec<u32>),
}

#[derive(Clone, Debug)]
pub struct SeasonPick {
    seasons: Vec<u32>,
    on: Vec<bool>,
    /// The row focus is on: a season, or one past the last for the Download row.
    cursor: usize,
    opened_ms: u32,
}

impl SeasonPick {
    /// Every season in `seasons` checked.
    pub fn new(seasons: Vec<u32>, now: u32) -> Self {
        let on = vec![true; seasons.len()];
        Self { seasons, on, cursor: 0, opened_ms: now }
    }

    pub fn step(&mut self, down: bool) {
        let last = self.seasons.len();
        self.cursor = if down { (self.cursor + 1).min(last) } else { self.cursor.saturating_sub(1) };
    }

    pub fn chosen(&self) -> Vec<u32> {
        self.seasons.iter().zip(&self.on).filter(|(_, on)| **on).map(|(n, _)| *n).collect()
    }

    /// OK: toggle the season under focus, or send the request from the Download row. A press this
    /// soon after opening is the opening press still arriving.
    pub fn press(&mut self, now: u32) -> Pressed {
        if now.wrapping_sub(self.opened_ms) < OPEN_GUARD_MS {
            return Pressed::Stay;
        }
        if self.cursor == self.seasons.len() {
            let chosen = self.chosen();
            return if chosen.is_empty() { Pressed::Stay } else { Pressed::Request(chosen) };
        }
        self.on[self.cursor] = !self.on[self.cursor];
        Pressed::Stay
    }

    /// For the screen's change detection: where focus is and what is checked.
    pub fn state(&self) -> (usize, u32) {
        (self.cursor, self.on.iter().fold(0u32, |bits, on| bits.rotate_left(1) ^ u32::from(*on)))
    }

    fn view_h() -> f32 {
        panel().h - BAND - CONFIRM_H
    }

    /// The first row's offset: the least that keeps the focused season in view.
    fn scroll(&self) -> f32 {
        let end = (self.cursor.min(self.seasons.len().saturating_sub(1)) + 1) as f32 * ROW_H;
        (end - Self::view_h()).max(0.0)
    }
}

/// Paint the sheet: the dim over the page, the panel, the season rows and the Download row.
pub fn draw(p: Painter, pick: &SeasonPick, field: Option<&UnderlayField>, measure: &dyn Measure) {
    download::dim_page(p);
    let panel = panel();
    panel_ground(p, panel, PANEL_RAD, field, Ground::Sheet);
    let inner = Rect::new(panel.x + PAD, panel.y, panel.w - 2.0 * PAD, panel.h);
    text(p, msg::requests_seasons(), size::HEADLINE, theme::TEXT_PRIMARY, Rect::new(inner.x, inner.y + space::MD, inner.w, BAND - space::MD), true, 1, measure);
    let port = Rect::new(inner.x, panel.y + BAND, inner.w, SeasonPick::view_h());
    let q = p.clipped(port);
    let top = port.y - pick.scroll();
    for (i, (n, on)) in pick.seasons.iter().zip(&pick.on).enumerate() {
        let row = Rect::new(inner.x, top + i as f32 * ROW_H, inner.w, ROW_H);
        if row.y + row.h <= port.y || row.y >= port.y + port.h {
            continue;
        }
        if pick.cursor == i {
            let plate = theme::with_a(theme::TEXT_PRIMARY, 0.12);
            q.rect(row, 14.0, plate, plate, 0.0);
        }
        let g = 32.0;
        let tick = Rect::new(row.x + space::MD, row.cy() - g * 0.5, g, g);
        let (fill, ink) = if *on { (theme::ACCENT, theme::ACCENT_INK) } else { (theme::with_a(theme::TEXT_SECONDARY, 0.25), theme::ACCENT_INK) };
        q.rect(tick, 8.0, fill, fill, 0.0);
        if *on {
            icons::draw(q, Icon::Check, tick, ink);
        }
        let label = Rect::new(tick.x + g + space::MD, row.y, row.w - g - 3.0 * space::MD, row.h);
        text(q, &season_name(*n), size::BODY, theme::TEXT_PRIMARY, label, false, 1, measure);
    }
    let foot = Rect::new(inner.x, panel.y + panel.h - CONFIRM_H, inner.w, CONFIRM_H);
    let label = std::ffi::CString::new(msg::requests_request()).unwrap_or_default();
    let button = Rect::new(foot.x, foot.y + (CONFIRM_H - 64.0) * 0.5, foot.w, 64.0);
    let hot = pick.cursor == pick.seasons.len();
    Button::new(label.as_ptr(), size::BODY, button).icon(Icon::Bookmark).focused(hot).draw(&Env::inert(), p);
}

#[cfg(test)]
mod tests {
    use super::*;

    const LATER: u32 = 10_000;

    #[test]
    fn every_season_starts_checked_and_a_press_toggles_it() {
        let mut pick = SeasonPick::new(vec![1, 2, 3], 0);
        assert_eq!(pick.chosen(), [1, 2, 3]);
        assert_eq!(pick.press(LATER), Pressed::Stay);
        assert_eq!(pick.chosen(), [2, 3]);
        pick.step(true);
        pick.press(LATER);
        assert_eq!(pick.chosen(), [3], "each press toggles only the season under focus");
    }

    #[test]
    fn download_sends_the_checked_seasons_and_nothing_when_none_is() {
        let mut pick = SeasonPick::new(vec![1, 2], 0);
        pick.step(true);
        pick.step(true);
        pick.step(true);
        assert_eq!(pick.press(LATER), Pressed::Request(vec![1, 2]), "focus stops on the Download row");
        let mut none = SeasonPick::new(vec![4], 0);
        none.press(LATER);
        none.step(true);
        assert_eq!(none.press(LATER), Pressed::Stay);
    }

    #[test]
    fn the_press_that_opened_the_sheet_does_not_count() {
        let mut pick = SeasonPick::new(vec![1], 5_000);
        assert_eq!(pick.press(5_100), Pressed::Stay);
        assert_eq!(pick.chosen(), [1]);
    }

    #[test]
    fn the_focused_season_stays_in_view() {
        let mut pick = SeasonPick::new((1..=40).collect(), 0);
        assert_eq!(pick.scroll(), 0.0);
        for _ in 0..39 {
            pick.step(true);
        }
        let end = 40.0 * ROW_H;
        assert!(pick.scroll() > 0.0 && pick.scroll() <= end - SeasonPick::view_h() + 0.01);
    }
}
