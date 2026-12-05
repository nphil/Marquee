//! The season choice a show's Download opens when the request server takes some seasons and not
//! others: every season it could ask for, checked, and a Download row under them, in the library's
//! list popover.
use crate::list_pop::{ListPop, PopRow, PopSection};
use crate::progress_words::season_name;
use plx_machine::machine::Measure;
use plx_platform::i18n::msg;
use plx_ui::form::RowKind;
use plx_ui::icons::Icon;
use plx_ui::table::Row;
use plx_ui::underlay::UnderlayField;
use plx_ui::{Painter, Rect};

/// What a press on the sheet did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pressed {
    /// A season was toggled, or the press was too early to count.
    Stay,
    /// Download, with these seasons.
    Request(Vec<u32>),
}

#[derive(Clone, Copy)]
enum Act {
    Toggle(usize),
    Download,
}

pub struct SeasonPick {
    seasons: Vec<u32>,
    on: Vec<bool>,
    pop: ListPop<Act>,
}

impl SeasonPick {
    /// Every season in `seasons` checked, the list hung from `anchor`.
    pub fn new(seasons: Vec<u32>, anchor: Rect, now: u32) -> Self {
        let on = vec![true; seasons.len()];
        let pop = ListPop::new(Self::section(&seasons, &on), anchor, now);
        Self { seasons, on, pop }
    }

    fn section(seasons: &[u32], on: &[bool]) -> PopSection<Act> {
        let mut section = PopSection::new(msg::requests_seasons());
        for (i, (n, on)) in seasons.iter().zip(on).enumerate() {
            section = section.item(PopRow(i as u16), RowKind::Button, Act::Toggle(i), Row::new(season_name(*n)).checked(*on));
        }
        let none = !on.iter().any(|on| *on);
        section.item(PopRow(seasons.len() as u16), RowKind::Button, Act::Download, Row::new(msg::requests_request()).licon(Icon::Bookmark).dim(none))
    }

    pub fn step(&mut self, down: bool) {
        self.pop.step(down);
    }

    pub fn chosen(&self) -> Vec<u32> {
        self.seasons.iter().zip(&self.on).filter(|(_, on)| **on).map(|(n, _)| *n).collect()
    }

    /// OK: toggle the season under focus, or send the request from the Download row. A press this
    /// soon after opening is the opening press still arriving.
    pub fn press(&mut self, now: u32) -> Pressed {
        match self.pop.press(now) {
            Some((_, Act::Toggle(i))) => {
                self.on[i] = !self.on[i];
                self.pop.replace(Self::section(&self.seasons, &self.on));
                Pressed::Stay
            }
            Some((_, Act::Download)) => {
                let chosen = self.chosen();
                if chosen.is_empty() { Pressed::Stay } else { Pressed::Request(chosen) }
            }
            None => Pressed::Stay,
        }
    }

    /// For the screen's change detection: where focus is and what is checked.
    pub fn state(&self) -> (usize, u32) {
        (self.pop.cursor(), self.on.iter().fold(0u32, |bits, on| bits.rotate_left(1) ^ u32::from(*on)))
    }

    /// One frame of the focus pill's and the scroll's motion.
    pub fn step_motion(&mut self, dt: f32, measure: &dyn Measure) {
        self.pop.step_motion(dt, measure);
    }
}

/// Paint the popover: the dim over the page, the panel, the season rows and the Download row.
pub fn draw(p: Painter, pick: &SeasonPick, field: Option<&UnderlayField>, measure: &dyn Measure) {
    pick.pop.draw(p, field, measure);
}

#[cfg(test)]
mod tests {
    use super::*;

    const LATER: u32 = 10_000;

    fn pick(seasons: Vec<u32>, now: u32) -> SeasonPick {
        SeasonPick::new(seasons, Rect::new(100.0, 300.0, 300.0, 56.0), now)
    }

    #[test]
    fn every_season_starts_checked_and_a_press_toggles_it() {
        let mut pick = pick(vec![1, 2, 3], 0);
        assert_eq!(pick.chosen(), [1, 2, 3]);
        assert_eq!(pick.press(LATER), Pressed::Stay);
        assert_eq!(pick.chosen(), [2, 3]);
        pick.step(true);
        pick.press(LATER);
        assert_eq!(pick.chosen(), [3], "each press toggles only the season under focus");
    }

    #[test]
    fn download_sends_the_checked_seasons_and_nothing_when_none_is() {
        let mut pick = pick(vec![1, 2], 0);
        for _ in 0..3 {
            pick.step(true);
        }
        assert_eq!(pick.press(LATER), Pressed::Request(vec![1, 2]), "focus stops on the Download row");
        let mut none = pick_none();
        none.press(LATER);
        none.step(true);
        assert_eq!(none.press(LATER), Pressed::Stay);
    }

    fn pick_none() -> SeasonPick {
        pick(vec![4], 0)
    }

    #[test]
    fn the_press_that_opened_the_sheet_does_not_count() {
        let mut pick = pick(vec![1], 5_000);
        assert_eq!(pick.press(5_100), Pressed::Stay);
        assert_eq!(pick.chosen(), [1]);
    }
}
