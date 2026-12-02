//! The moods: a mood is a genre and a theme chosen together, one press from a page of films. The
//! Moods sheet lists them under the families the Themes page uses.
use super::refine::Family;
use plx_platform::i18n::msg;

pub(super) struct Mood {
    pub(super) title: fn() -> &'static str,
    /// Seerr's genre id, or none when the mood is the theme alone.
    pub(super) genre: Option<u32>,
    pub(super) theme: u32,
    pub(super) theme_name: fn() -> &'static str,
}

pub(super) static MOODS: [Mood; 13] = [
    Mood { title: msg::requests_moodcard_caper, genre: Some(35), theme: 10051, theme_name: msg::requests_mood_heist },
    Mood { title: msg::requests_moodcard_heist, genre: Some(53), theme: 10051, theme_name: msg::requests_mood_heist },
    Mood { title: msg::requests_moodcard_noir, genre: None, theme: 207268, theme_name: msg::requests_mood_neo_noir },
    Mood { title: msg::requests_moodcard_whodunit, genre: Some(9648), theme: 12570, theme_name: msg::requests_mood_whodunit },
    Mood { title: msg::requests_moodcard_time, genre: Some(878), theme: 4379, theme_name: msg::requests_mood_time_travel },
    Mood { title: msg::requests_moodcard_dark, genre: None, theme: 10123, theme_name: msg::requests_mood_dark_comedy },
    Mood { title: msg::requests_moodcard_road, genre: None, theme: 7312, theme_name: msg::requests_mood_road_trip },
    Mood { title: msg::requests_moodcard_true, genre: Some(18), theme: 9672, theme_name: msg::requests_mood_true_story },
    Mood { title: msg::requests_moodcard_coming, genre: None, theme: 10683, theme_name: msg::requests_mood_coming_of_age },
    Mood { title: msg::requests_moodcard_survival, genre: None, theme: 10349, theme_name: msg::requests_mood_survival },
    Mood { title: msg::requests_moodcard_haunted, genre: Some(27), theme: 3358, theme_name: msg::requests_mood_haunted_house },
    Mood { title: msg::requests_moodcard_spy, genre: None, theme: 470, theme_name: msg::requests_mood_spy },
    Mood { title: msg::requests_moodcard_xmas, genre: None, theme: 207317, theme_name: msg::requests_mood_christmas },
];

/// The moods that belong to `family`, by their place in [`MOODS`]: the family a mood stands under is
/// the one that lists its theme.
pub(super) fn of_family(family: &Family) -> impl Iterator<Item = usize> + '_ {
    MOODS.iter().enumerate().filter(|(_, mood)| family.themes.iter().any(|(id, _)| *id == mood.theme)).map(|(n, _)| n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::requests::refine::FAMILIES;

    #[test]
    fn every_mood_stands_under_exactly_one_family() {
        let mut seen = vec![0; MOODS.len()];
        for family in &FAMILIES {
            for n in of_family(family) {
                seen[n] += 1;
            }
        }
        assert!(seen.iter().all(|n| *n == 1), "{seen:?}");
    }
}
