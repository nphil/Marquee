//! What the Refine and Moods panels edit, shared by the pages that follow a filter and the panel
//! that sets it: the filter itself, the themes it lists without typing, and the ready-made moods.
use crate::registry::{AppFx, ContentLike, ContentReq};
use plx_machine::machine::{Effects, Fx, InstanceId};
use plx_platform::i18n::msg;
use plx_plex::plex::refine::Refine;
use plx_plex::plex::seerr::{Browse, Keyword};

/// Which tab's list a filter narrows; the panel words its genres and moods after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindScope {
    Home,
    Movies,
    Shows,
    Discover,
    /// The Movies or TV Shows library, asked from one of its pages that holds no list of its own
    /// (Collections, Recommended): the panel keeps the choice and, as it closes, the library opens
    /// narrowed by it. Home, Search and the Watchlist do the same with `Home`.
    MoviesLibrary,
    ShowsLibrary,
}

impl FindScope {
    /// Whether the filter's Seerr side lists shows rather than films.
    pub fn tv(self) -> bool {
        matches!(self, FindScope::Shows | FindScope::ShowsLibrary)
    }

    /// The page behind has no list to narrow, so the choice waits for the panel to close and then
    /// opens the library of [`kind`](Self::kind) (either, for `Home`).
    pub fn for_libraries(self) -> bool {
        matches!(self, FindScope::Home | FindScope::MoviesLibrary | FindScope::ShowsLibrary)
    }

    /// The library kind the scope names, `None` for Home and Discover.
    pub fn kind(self) -> Option<plx_data::browse::SecKind> {
        use plx_data::browse::SecKind;
        match self {
            FindScope::Movies | FindScope::MoviesLibrary => Some(SecKind::Movie),
            FindScope::Shows | FindScope::ShowsLibrary => Some(SecKind::Show),
            FindScope::Home | FindScope::Discover => None,
        }
    }
}

/// The page of the panel a glyph opens on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindPane {
    Refine,
    Moods,
}

impl FindPane {
    /// The pill glyph that opens this page.
    pub fn key(self) -> u32 {
        match self {
            FindPane::Refine => plx_ui::widgets::TAB_KEY_REFINE,
            FindPane::Moods => plx_ui::widgets::TAB_KEY_MOODS,
        }
    }

    /// The page a pill key opens, `None` for any other key.
    pub fn of_key(key: u32) -> Option<Self> {
        [FindPane::Refine, FindPane::Moods].into_iter().find(|pane| pane.key() == key)
    }
}

/// What a tab filters by: Seerr's browse filters, the names of the themes in them, and whether
/// watched titles are left out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FindFilter {
    pub browse: Browse,
    /// The picked themes by name, in the order of `browse.keywords`.
    pub themes: Vec<Keyword>,
    /// The picked genre's name, so a page whose own genre ids differ can match it.
    pub genre_name: Option<String>,
    pub hide_watched: bool,
}

impl FindFilter {
    /// How many kinds of filter are set: the dot on the Refine glyph.
    pub fn count(&self) -> usize {
        let b = &self.browse;
        [
            b.genre.is_some() || self.genre_name.is_some(),
            b.from.is_some() || b.to.is_some(),
            !b.keywords.is_empty(),
            b.language.is_some(),
            b.runtime_min.is_some() || b.runtime_max.is_some(),
            b.min_score.is_some(),
            b.floors.imdb.is_some(),
            b.floors.tomatoes.is_some(),
            b.floors.metacritic.is_some(),
            b.all_films,
            self.hide_watched,
        ]
        .into_iter()
        .filter(|set| *set)
        .count()
    }

    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }

    /// The filter a mood sets: its genre (films only: a show's genre ids differ) and its theme.
    pub fn of_mood(n: usize, tv: bool) -> Option<Self> {
        let mood = MOODS.get(n)?;
        let browse = Browse { genre: mood.genre.filter(|_| !tv), keywords: vec![mood.theme], ..Browse::default() };
        let genre_name = mood.genre.and_then(genre_english).map(str::to_owned);
        Some(Self { browse, genre_name, themes: vec![Keyword { id: mood.theme, name: (mood.theme_name)().to_owned() }], ..Self::default() })
    }

    /// What a library listing can follow of this filter: the library matches by genre name, years,
    /// score, length and audio language. A theme matches nothing there, so a filter whose only
    /// subject is a theme lists no owned title (`Refine::unmatched`) instead of every one.
    pub fn refine(&self) -> Refine {
        let b = &self.browse;
        Refine {
            genre: self.genre_name.clone(),
            from: b.from,
            to: b.to,
            rating_tenths: b.min_score,
            runtime_min: b.runtime_min,
            runtime_max: b.runtime_max,
            language: b.language.filter(|code| *code != "all").map(str::to_owned),
            unmatched: !b.keywords.is_empty() && self.genre_name.is_none(),
        }
    }
}

/// TMDB's film genre names, which the library's own genres share (the server's metadata agent
/// takes them from TMDB), for the genre of a mood.
pub fn genre_english(id: u32) -> Option<&'static str> {
    Some(match id {
        28 => "Action",
        12 => "Adventure",
        16 => "Animation",
        35 => "Comedy",
        80 => "Crime",
        99 => "Documentary",
        18 => "Drama",
        10751 => "Family",
        14 => "Fantasy",
        36 => "History",
        27 => "Horror",
        10402 => "Music",
        9648 => "Mystery",
        10749 => "Romance",
        878 => "Science Fiction",
        53 => "Thriller",
        10752 => "War",
        37 => "Western",
        _ => return None,
    })
}

/// What opens the panel: the page it filters, which glyph, what is set now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindMenuArg {
    pub host: InstanceId,
    pub scope: FindScope,
    pub pane: FindPane,
    pub filter: FindFilter,
    /// plex.tv's watch history cannot be read, so "Hide watched" only knows what was marked here.
    pub history_unavailable: bool,
}

impl plx_machine::machine::LogicalState for FindMenuArg {
    fn write(&self, c: &mut plx_machine::machine::Canon) {
        c.u32(self.host.0).u8(self.scope as u8).u8(self.pane as u8);
        let b = &self.filter.browse;
        c.u32(b.genre.unwrap_or(0)).seq(b.keywords.len());
        for id in &b.keywords {
            c.u32(*id);
        }
        c.u32(u32::from(b.from.unwrap_or(0))).u32(u32::from(b.to.unwrap_or(0)))
            .u32(u32::from(b.runtime_min.unwrap_or(0))).u32(u32::from(b.runtime_max.unwrap_or(0)))
            .u32(u32::from(b.min_score.unwrap_or(0))).bool(b.all_films).bool(b.tv)
            .u32(u32::from(b.floors.imdb.unwrap_or(0))).u32(u32::from(b.floors.tomatoes.unwrap_or(0)))
            .u32(u32::from(b.floors.metacritic.unwrap_or(0)))
            .str(b.language.unwrap_or("")).str(self.filter.genre_name.as_deref().unwrap_or(""))
            .bool(self.filter.hide_watched).bool(self.history_unavailable);
    }
    fn probe(&self, out: &mut String) {
        out.push_str("find_menu_arg");
    }
}

pub struct Family {
    pub name: ThemeName,
    pub themes: &'static [(u32, ThemeName)],
}

pub type ThemeName = fn() -> &'static str;


/// Every theme the sheet lists without typing, grouped by what they feel like.
pub static FAMILIES: [Family; 8] = [
    Family {
        name: msg::requests_family_capers,
        themes: &[
            (10051, msg::requests_mood_heist),
            (9728, msg::requests_theme_caper),
            (10453, msg::requests_theme_con_artist),
            (3149, msg::requests_theme_gangster),
            (207268, msg::requests_mood_neo_noir),
            (9807, msg::requests_mood_film_noir),
            (12570, msg::requests_mood_whodunit),
            (470, msg::requests_mood_spy),
            (33519, msg::requests_mood_courtroom),
        ],
    },
    Family {
        name: msg::requests_family_laughs,
        themes: &[
            (10123, msg::requests_mood_dark_comedy),
            (8201, msg::requests_mood_satire),
            (167541, msg::requests_mood_buddy_comedy),
            (7312, msg::requests_mood_road_trip),
            (9755, msg::requests_theme_parody),
            (9799, msg::requests_theme_rom_com),
        ],
    },
    Family {
        name: msg::requests_family_mind,
        themes: &[
            (4379, msg::requests_mood_time_travel),
            (10854, msg::requests_theme_time_loop),
            (4565, msg::requests_mood_dystopia),
            (12190, msg::requests_mood_cyberpunk),
            (14544, msg::requests_theme_robots),
            (14909, msg::requests_mood_alien_invasion),
        ],
    },
    Family {
        name: msg::requests_family_thrills,
        themes: &[
            (10349, msg::requests_mood_survival),
            (10617, msg::requests_theme_disaster),
            (4458, msg::requests_mood_post_apocalyptic),
            (779, msg::requests_mood_martial_arts),
            (9715, msg::requests_mood_superhero),
            (292185, msg::requests_theme_hostage),
            (6956, msg::requests_theme_treasure_hunt),
            (9748, msg::requests_mood_revenge),
        ],
    },
    Family {
        name: msg::requests_family_scares,
        themes: &[
            (12339, msg::requests_mood_slasher),
            (3358, msg::requests_mood_haunted_house),
            (163053, msg::requests_mood_found_footage),
            (12377, msg::requests_mood_zombie),
            (3133, msg::requests_theme_vampire),
            (161261, msg::requests_theme_possession),
            (209568, msg::requests_theme_folk_horror),
            (12565, msg::requests_mood_psychological_thriller),
        ],
    },
    Family {
        name: msg::requests_family_real,
        themes: &[
            (9672, msg::requests_mood_true_story),
            (5565, msg::requests_theme_biography),
            (10683, msg::requests_mood_coming_of_age),
            (6270, msg::requests_theme_high_school),
        ],
    },
    Family {
        name: msg::requests_family_places,
        themes: &[
            (9882, msg::requests_theme_space),
            (1415, msg::requests_theme_small_town),
            (2041, msg::requests_theme_island),
            (155573, msg::requests_theme_wild_west),
        ],
    },
    Family {
        name: msg::requests_family_times,
        themes: &[
            (207317, msg::requests_mood_christmas),
            (3335, msg::requests_theme_halloween),
            (1956, msg::requests_theme_world_war_ii),
            (2106, msg::requests_theme_cold_war),
        ],
    },
];

/// How many themes the sheet lists without typing.
pub fn theme_count() -> usize {
    FAMILIES.iter().map(|f| f.themes.len()).sum()
}

/// A listed theme's name in the viewer's language.
pub fn theme_name(id: u32) -> Option<&'static str> {
    FAMILIES.iter().flat_map(|f| f.themes.iter()).find(|(theme, _)| *theme == id).map(|(_, name)| name())
}

pub struct Mood {
    pub title: fn() -> &'static str,
    /// Seerr's genre id, or none when the mood is the theme alone.
    pub genre: Option<u32>,
    pub theme: u32,
    pub theme_name: fn() -> &'static str,
}

pub static MOODS: [Mood; 13] = [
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
pub fn of_family(family: &Family) -> impl Iterator<Item = usize> + '_ {
    MOODS.iter().enumerate().filter(|(_, mood)| family.themes.iter().any(|(id, _)| *id == mood.theme)).map(|(n, _)| n)
}

/// The moods that belong to `family`, by their place in [`MOODS`]: the family a mood stands under is
/// the one that lists its theme.
pub fn mood_of_family(family: &Family) -> impl Iterator<Item = usize> + '_ {
    MOODS.iter().enumerate().filter(|(_, mood)| family.themes.iter().any(|(id, _)| *id == mood.theme)).map(|(n, _)| n)
}

/// Refine or Moods pressed on a page with no list of its own to narrow (Home, Search, the
/// Watchlist, a library's Collections and Recommended pages): the panel opens in `scope`, so the pill
/// is the same on every page, and its choice opens the library narrowed by it when it closes.
/// `false` when `elem` is not one of the two glyphs.
pub fn open_from_bar<H: ContentLike>(host: InstanceId, scope: FindScope, elem: u32, fx: &mut Effects<'_, H>) -> bool {
    let Some(pane) = FindPane::of_key(elem) else { return false };
    let arg = FindMenuArg { host, scope, pane, filter: FindFilter::default(), history_unavailable: false };
    fx.push(Fx::App(AppFx::Content(ContentReq::Find(arg))));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mood_stands_under_exactly_one_family() {
        let mut seen = vec![0; MOODS.len()];
        for family in &FAMILIES {
            for n in mood_of_family(family) {
                seen[n] += 1;
            }
        }
        assert!(seen.iter().all(|n| *n == 1), "{seen:?}");
    }

    #[test]
    fn the_listed_themes_are_unique_and_the_moods_use_them() {
        let mut ids: Vec<u32> = FAMILIES.iter().flat_map(|f| f.themes.iter().map(|t| t.0)).collect();
        assert_eq!(ids.len(), 49);
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 49, "a theme is listed once");
        assert_eq!(theme_count(), 49);
        for mood in &MOODS {
            assert!(theme_name(mood.theme).is_some(), "mood theme {} is listed", mood.theme);
        }
    }

    #[test]
    fn a_mood_on_shows_drops_its_film_genre() {
        let film = FindFilter::of_mood(1, false).unwrap();
        let show = FindFilter::of_mood(1, true).unwrap();
        assert_eq!(film.browse.genre, Some(53));
        assert_eq!(show.browse.genre, None);
        assert_eq!(show.browse.keywords, film.browse.keywords);
    }

    #[test]
    fn hiding_watched_counts_as_a_filter() {
        assert!(FindFilter::default().is_empty());
        assert_eq!(FindFilter { hide_watched: true, ..Default::default() }.count(), 1);
    }
}
