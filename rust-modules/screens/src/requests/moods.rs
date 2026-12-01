//! The moods rail: a mood is a genre and a theme chosen together, one press from a page of films.
use super::layout::{MOOD_GAP, MOOD_H, MOOD_W, HEAD_TO_ROW};
use plx_machine::machine::GroupId;
use plx_platform::i18n::msg;
use plx_ui::consts::{MARGIN_X, SCR_W};
use plx_ui::Rect;
use std::ffi::CStr;

pub(super) const GROUP: GroupId = GroupId(0x5251_0001);
/// The rail's element numbers: a mood is `MOOD_BASE` plus its place. Far above the cards'.
pub(super) const MOOD_BASE: u32 = 0x1000_0000;

pub(super) struct Mood {
    pub(super) title: fn() -> &'static CStr,
    /// Seerr's genre id, or none when the mood is the theme alone.
    pub(super) genre: Option<u32>,
    pub(super) theme: u32,
    pub(super) theme_name: fn() -> &'static str,
}

pub(super) static MOODS: [Mood; 13] = [
    Mood { title: msg::requests_moodcard_caper_c, genre: Some(35), theme: 10051, theme_name: msg::requests_mood_heist },
    Mood { title: msg::requests_moodcard_heist_c, genre: Some(53), theme: 10051, theme_name: msg::requests_mood_heist },
    Mood { title: msg::requests_moodcard_noir_c, genre: None, theme: 207268, theme_name: msg::requests_mood_neo_noir },
    Mood { title: msg::requests_moodcard_whodunit_c, genre: Some(9648), theme: 12570, theme_name: msg::requests_mood_whodunit },
    Mood { title: msg::requests_moodcard_time_c, genre: Some(878), theme: 4379, theme_name: msg::requests_mood_time_travel },
    Mood { title: msg::requests_moodcard_dark_c, genre: None, theme: 10123, theme_name: msg::requests_mood_dark_comedy },
    Mood { title: msg::requests_moodcard_road_c, genre: None, theme: 7312, theme_name: msg::requests_mood_road_trip },
    Mood { title: msg::requests_moodcard_true_c, genre: Some(18), theme: 9672, theme_name: msg::requests_mood_true_story },
    Mood { title: msg::requests_moodcard_coming_c, genre: None, theme: 10683, theme_name: msg::requests_mood_coming_of_age },
    Mood { title: msg::requests_moodcard_survival_c, genre: None, theme: 10349, theme_name: msg::requests_mood_survival },
    Mood { title: msg::requests_moodcard_haunted_c, genre: Some(27), theme: 3358, theme_name: msg::requests_mood_haunted_house },
    Mood { title: msg::requests_moodcard_spy_c, genre: None, theme: 470, theme_name: msg::requests_mood_spy },
    Mood { title: msg::requests_moodcard_xmas_c, genre: None, theme: 207317, theme_name: msg::requests_mood_christmas },
];

/// The pills on the rail: every mood, then the card that opens the whole list of themes.
pub(super) const LEN: usize = MOODS.len() + 1;
/// The last pill's place: "All themes".
pub(super) const ALL_THEMES: usize = MOODS.len();

pub(super) fn elem(n: usize) -> u32 {
    MOOD_BASE + n as u32
}

pub(super) fn place(elem: u32) -> Option<usize> {
    let n = elem.checked_sub(MOOD_BASE)? as usize;
    (n < LEN).then_some(n)
}

/// The pitch of two neighbouring pills.
const PITCH: f32 = MOOD_W + MOOD_GAP;
/// The rail's visible width: the page between its margins.
const ROOM: f32 = SCR_W - 2.0 * MARGIN_X;

/// Where the rail stands so that pill `n` is whole in view, moving it only when it is not.
pub(super) fn scroll_for(n: usize, current: f32) -> f32 {
    let left = n as f32 * PITCH;
    let right = left + MOOD_W;
    let end = (LEN as f32 * PITCH - MOOD_GAP - ROOM).max(0.0);
    let want = if left < current {
        left
    } else if right > current + ROOM {
        right - ROOM
    } else {
        current
    };
    want.clamp(0.0, end)
}

/// Pill `n`'s rectangle, for a rail scrolled by `scroll` whose section starts at `top`.
pub(super) fn rect(n: usize, scroll: f32, top: f32) -> Rect {
    Rect::new(MARGIN_X + n as f32 * PITCH - scroll, top + HEAD_TO_ROW, MOOD_W, MOOD_H)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rail_moves_only_when_the_pill_would_leave_the_view() {
        assert_eq!(scroll_for(0, 0.0), 0.0);
        let visible = (ROOM / PITCH) as usize;
        assert_eq!(scroll_for(visible - 1, 0.0), 0.0, "a pill already in view leaves the rail alone");
        let moved = scroll_for(visible, 0.0);
        assert!(moved > 0.0 && rect(visible, moved, 0.0).x + MOOD_W <= SCR_W - MARGIN_X + 0.5);
        assert_eq!(scroll_for(0, moved), 0.0, "going back to the first pill returns to the start");
        let end = scroll_for(LEN - 1, 0.0);
        assert_eq!(scroll_for(LEN - 1, end), end);
        assert_eq!(rect(LEN - 1, end, 0.0).x + MOOD_W, SCR_W - MARGIN_X);
    }

    #[test]
    fn a_pill_is_found_by_its_element_number_and_nothing_else_is() {
        assert_eq!(place(elem(3)), Some(3));
        assert_eq!(place(elem(LEN)), None);
        assert_eq!(place(10), None);
    }
}
