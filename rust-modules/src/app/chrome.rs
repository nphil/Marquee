//! Application-owned data for the shared bar. Capture before stepping a frame; paint consumes
//! borrowed strings and never opens the session file or polls the Browse vocabulary.

use plx_ui::containers::tabs::StripMember;
use plx_machine::machine::{FocusKey, Measure};
use plx_ui::icons::Icon;
use plx_ui::widgets::{self, ChromeRead, ProfileChipRead, TabFace, TabLabels, TopFocus};
use plx_data::stores::browse::{DirectoryView, SecKind};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Pill {
    Home,
    Section(SecKind),
    Watchlist,
    Requests,
    Search,
}

/// The strip's destination keys in strip order, and how many of them stand in the MIDDLE pill.
/// The middle pill is Home, one key per type pill and Requests (only while Seerr is set up); the
/// pill at the top right is Search, Refine, Moods, then the Watchlist bookmark, on every page that
/// wears the bar: a page with no list of its own opens the panel for the libraries. An item the profile hides is not
/// published at all (`plex::top_bar`), so no stop, face or width exists for it; Home is never
/// hidden. The one place that order is written; `refresh` publishes it and the pill maps below
/// read it, so no map assumes which index Search holds.
fn strip_keys(directory: DirectoryView<'_>, requests: bool) -> (Vec<u32>, usize) {
    use plx_plex::plex::top_bar::BarItem;
    let hidden = directory.bar_hidden();
    let mut keys = vec![widgets::TAB_KEY_HOME];
    keys.extend((0..directory.tab_count()).filter_map(|i| directory.tab_kind(i)).filter_map(|kind| match kind {
        SecKind::Movie => (!hidden.hides(BarItem::Movies)).then_some(widgets::TAB_KEY_MOVIES),
        SecKind::Show => (!hidden.hides(BarItem::Shows)).then_some(widgets::TAB_KEY_SHOWS),
    }));
    if requests && !hidden.hides(BarItem::Requests) {
        keys.push(widgets::TAB_KEY_REQUESTS);
    }
    let split = keys.len();
    if !hidden.hides(BarItem::Search) {
        keys.push(widgets::TAB_KEY_SEARCH);
    }
    keys.extend([widgets::TAB_KEY_REFINE, widgets::TAB_KEY_MOODS]);
    if !hidden.hides(BarItem::Watchlist) {
        keys.push(widgets::TAB_KEY_WATCHLIST);
    }
    (keys, split)
}

pub(crate) fn pill_at(directory: DirectoryView<'_>, i: usize) -> Pill {
    pill_in(i, &strip_keys(directory, requests_on()).0)
}

/// The destination a strip index names, by the KEY published at that index.
fn pill_in(i: usize, keys: &[u32]) -> Pill {
    match keys.get(i).copied() {
        Some(widgets::TAB_KEY_MOVIES) => Pill::Section(SecKind::Movie),
        Some(widgets::TAB_KEY_SHOWS) => Pill::Section(SecKind::Show),
        Some(widgets::TAB_KEY_WATCHLIST) => Pill::Watchlist,
        Some(widgets::TAB_KEY_REQUESTS) => Pill::Requests,
        Some(widgets::TAB_KEY_SEARCH) => Pill::Search,
        _ => Pill::Home,
    }
}

pub(crate) fn pill_of(directory: DirectoryView<'_>, pill: Pill) -> Option<usize> {
    pill_index(pill, &strip_keys(directory, requests_on()).0)
}

fn pill_index(pill: Pill, keys: &[u32]) -> Option<usize> {
    let key = match pill {
        Pill::Home => widgets::TAB_KEY_HOME,
        Pill::Section(SecKind::Movie) => widgets::TAB_KEY_MOVIES,
        Pill::Section(SecKind::Show) => widgets::TAB_KEY_SHOWS,
        Pill::Watchlist => widgets::TAB_KEY_WATCHLIST,
        Pill::Requests => widgets::TAB_KEY_REQUESTS,
        Pill::Search => widgets::TAB_KEY_SEARCH,
    };
    keys.iter().position(|&k| k == key)
}

/// Whether the Requests pill is on the strip: Seerr is turned on and has an address.
pub(crate) fn requests_on() -> bool {
    plx_plex::plex::session::peek().seerr().is_ready()
}

#[derive(Default)]
pub(crate) struct ChromeSnapshot {
    tabs_generation: Option<u32>,
    /// Whether the strip as captured carries the Requests pill.
    requests: bool,
    /// How the page on top filters its own list (`Screen::find`): whether Refine wears the dot.
    find: Option<usize>,
    /// What the page on top asked for last (`set_find`); the next refresh captures it.
    find_wanted: Option<usize>,
    /// The items the profile hides, as captured: a change re-derives the strip like a new library does.
    hidden: plx_plex::plex::top_bar::BarHidden,
    /// How many of `keys`, `faces` and `widths` stand in the middle pill; the rest are the pill at the top right.
    split: usize,
    profile_generation: Option<u32>,
    session_watch: plx_plex::plex::session::VisibleSessionWatch,
    faces: Vec<TabFace>,
    pub(crate) keys: Vec<u32>,
    widths: Vec<f32>,
    thumb: String,
    /// The profile's full chip label and initial, as captured: the chip's name is ELIDED from
    /// these to the room the strip leaves ([`widgets::chip_name_budget`]), so a change of the
    /// strip's widths re-elides without re-reading the session.
    label: String,
    initial_text: String,
    initial: std::ffi::CString,
    name: std::ffi::CString,
    name_w: f32,
    /// A pulse asked for and not yet handed to the strip's renderer: the destination key.
    pulse: Option<u32>,
}

impl ChromeSnapshot {
    /// **Pulse the strip destination `key`** (~1.35x scale and a glow, decorative): the Watchlist
    /// mark after a title was put on the list. The APPLICATION asks, never a screen; the bridge
    /// hands it to the strip's renderer on its next chrome update. A frame is requested so an
    /// idle app wakes for it.
    pub(crate) fn pulse(&mut self, key: u32) {
        self.pulse = Some(key);
        plx_machine::idle::invalidate();
    }

    /// The pending pulse as the strip index of its destination; `None` when nothing is pending or
    /// the destination is not on the strip (a Home with no Watchlist mark). Consumes it.
    pub(crate) fn take_pulse(&mut self) -> Option<usize> {
        let key = self.pulse.take()?;
        self.keys.iter().position(|k| *k == key)
    }

    /// Forget a pending pulse: the bar is not on screen, so it would play late on the next page.
    pub(crate) fn drop_pulse(&mut self) {
        self.pulse = None;
    }

    /// The page on top's `Screen::find`: taken by the next refresh.
    pub(crate) fn set_find(&mut self, find: Option<usize>) {
        self.find_wanted = find;
    }

    pub(crate) fn refresh(&mut self, measure: &dyn Measure, directory: DirectoryView<'_>) {
        self.refresh_with_profile(measure, directory, None);
    }

    pub(crate) fn refresh_with_profile(&mut self, measure: &dyn Measure, directory: DirectoryView<'_>,
        captured: Option<(&plx_plex::plex::session::CurrentProfile, &plx_plex::plex::session::Session)>) {
        let generation = directory.tabs_gen();
        let requests = captured.map_or_else(requests_on, |(_, saved)| saved.seerr().is_ready());
        let hidden = directory.bar_hidden();
        let find = self.find_wanted;
        let strip_changed = self.tabs_generation != Some(generation) || self.requests != requests
            || self.hidden != hidden || self.find != find;
        if strip_changed {
            (self.keys, self.split) = strip_keys(directory, requests);
            self.requests = requests;
            self.find = find;
            self.hidden = hidden;
            self.faces = self.keys.iter().map(|&key| match key {
                widgets::TAB_KEY_HOME => TabFace::Label(plx_platform::i18n::msg::browse_chrome_home().into()),
                widgets::TAB_KEY_MOVIES => TabFace::Label(plx_platform::i18n::msg::browse_kind_movies().into()),
                widgets::TAB_KEY_SHOWS => TabFace::Label(plx_platform::i18n::msg::browse_kind_tv_shows().into()),
                widgets::TAB_KEY_WATCHLIST => TabFace::Icon(Icon::Bookmark),
                widgets::TAB_KEY_REQUESTS => TabFace::Label(plx_platform::i18n::msg::requests_tab().into()),
                widgets::TAB_KEY_REFINE if find.is_some_and(|n| n > 0) => TabFace::Marked(Icon::Refine),
                widgets::TAB_KEY_REFINE => TabFace::Icon(Icon::Refine),
                widgets::TAB_KEY_MOODS => TabFace::Icon(Icon::Moods),
                _ => TabFace::Icon(Icon::Search),
            }).collect();
            self.widths = widgets::tab_widths(&self.faces, measure);
            self.tabs_generation = Some(generation);
        }
        let generation = captured.map_or_else(plx_plex::plex::session::current_gen, |(profile, _)| profile.generation);
        let session_changed = captured.is_none() && self.session_watch.changed();
        let mut profile_changed = false;
        if self.profile_generation != Some(generation) || session_changed {
            let current = captured.map_or_else(plx_plex::plex::session::current, |(profile, _)| profile.user.clone());
            let account = if let Some((_, saved)) = captured { saved.account(current.as_ref()) }
                else { plx_plex::plex::session::peek().account(current.as_ref()) };
            self.thumb = current.map(|user| user.thumb).unwrap_or_default();
            self.label = plx_screens::account_menu::chip_label(&account);
            self.initial_text = account.name.as_deref().and_then(|name| name.chars().next())
                .map(|c| c.to_uppercase().to_string()).unwrap_or_default();
            self.profile_generation = Some(generation);
            profile_changed = true;
        }
        if profile_changed || strip_changed {
            self.elide_chip_name(measure);
        }
    }

    /// Elide the chip's name to the room the strip's CURRENT middle widths leave it. Called when the
    /// profile changes and when the strip does (a library kind appearing or leaving changes the
    /// track), because the budget is a function of both and drawing measures nothing.
    fn elide_chip_name(&mut self, measure: &dyn Measure) {
        let budget = widgets::chip_name_budget(widgets::tab_track_w(&self.widths[..self.split.min(self.widths.len())]));
        (self.initial, self.name, self.name_w) =
            widgets::profile_chip_text(&self.label, &self.initial_text, budget, measure);
    }

    pub(crate) fn labels(&self) -> TabLabels<'_> {
        TabLabels { generation: self.tabs_generation.unwrap_or(0), faces: &self.faces, split: self.split }
    }

    /// The strip key published at `selected` (an index into [`Self::keys`], as `members` takes it):
    /// the page's own pill, for the landing rule `TabContainer::strip_selected` states. A negative
    /// index is a page whose own pill the profile hides: it has none.
    pub(crate) fn key_at(&self, selected: i32) -> Option<u32> {
        self.keys.get(usize::try_from(selected).ok()?).copied()
    }

    pub(crate) fn profile(&self) -> ProfileChipRead<'_> {
        // The avatar is drawn against the BROWSED server, which is read where the chrome is
        // published: the library does not ask which server is current.
        ProfileChipRead { src: plx_plex::plex::current_server().raw(), thumb: &self.thumb,
            initial: &self.initial, name: &self.name, name_w: self.name_w }
    }

    pub(crate) fn read(&self, chip_expand: f32) -> ChromeRead<'_> {
        ChromeRead { profile: self.profile(), labels: self.labels(), chip_expand }
    }

    pub(crate) fn focus(&self, focus: Option<FocusKey<u32>>) -> TopFocus {
        match focus.map(|focus| focus.elem) {
            Some(key) if key == widgets::TAB_KEY_CHIP => TopFocus::Chip,
            Some(key) => self.keys.iter().position(|&id| id == key).map(TopFocus::Pill).unwrap_or(TopFocus::Away),
            None => TopFocus::Away,
        }
    }

    /// `scroll` is the shared strip's current offset (`StripRender::scroll_pos`, owned by
    /// `app::bridge::Bridge`) — a parameter because this snapshot holds no `StripRender` of its
    /// own; the `Bridge` methods that call this are the one place both live.
    pub(crate) fn members(&self, selected: i32, focus: Option<FocusKey<u32>>, scroll: f32, out: &mut Vec<StripMember<u32>>) {
        out.clear();
        out.push(StripMember::new(widgets::TAB_KEY_CHIP, widgets::CHIP_FRAME));
        widgets::tab_members(&self.widths, &self.keys, self.split, selected, self.focus(focus), scroll, out);
    }

    /// Where the mark `key` of the right pill stands, and its glyph: what a surface that hangs
    /// from it (Refine, Moods) morphs out of and back into. `None` for a key not on the strip.
    pub(crate) fn glyph(&self, key: u32, scroll: f32) -> Option<(plx_ui::Rect, Icon)> {
        let at = self.keys.iter().position(|k| *k == key)?;
        let (TabFace::Icon(icon) | TabFace::Marked(icon)) = self.faces.get(at)? else { return None };
        let mut members = Vec::with_capacity(self.keys.len() + 1);
        self.members(0, None, scroll, &mut members);
        members.iter().find(|m| m.elem == key).map(|m| (m.drawn, *icon))
    }

    #[cfg(test)]
    pub(crate) fn seed_for_test(&mut self, name: &str, initial: &str, labels: &[&str], measure: &dyn Measure) {
        self.tabs_generation = Some(1);
        // An empty label is the Search slot: the production strip ends in the Search icon face.
        self.faces = labels.iter()
            .map(|s| if s.is_empty() { TabFace::Icon(Icon::Search) } else { TabFace::Label((*s).to_owned()) })
            .collect();
        self.keys = (0..self.faces.len()).map(|i| plx_ui::dispatch::STRIP_BASE + i as u32).collect();
        self.widths = widgets::tab_widths(&self.faces, measure);
        // the marks stand in the right pill, as in the real bar
        self.split = self.faces.iter().position(|face| matches!(face, TabFace::Icon(_))).unwrap_or(self.faces.len());
        self.profile_generation = Some(1);
        self.thumb.clear();
        self.label = name.to_owned();
        self.initial_text = initial.to_owned();
        self.elide_chip_name(measure);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plx_data::stores::browse::{DirectorySnapshot, SectionView, SrcRow};
    use plx_machine::machine::EntryId;

    fn directory(kinds: &[SecKind]) -> DirectorySnapshot {
        DirectorySnapshot::fixture(7, 0, kinds.iter().enumerate().map(|(i, &kind)| SectionView {
            sid: Some(plx_plex::plex::ServerId::from_raw((i / 2) as u16)),
            key: i as i64 + 1,
            kind,
            row: SrcRow { section: i, title: format!("Library {i}"), pinned: true,
                ..Default::default() },
        }).collect())
    }

    #[test]
    fn session_refresh_rebuilds_the_profile_chip_without_a_profile_switch() {
        let _serial = plx_base::testlock::serial();
        let _session = plx_plex::plex::session::TempSession::new("chrome-session-refresh");
        let mut snapshot = ChromeSnapshot::default();
        let directory = directory(&[]);
        plx_plex::plex::session::install_transient_for_test(true);
        snapshot.refresh(&plx_ui::fixture::FixtureMeasure, directory.view());
        assert_eq!(snapshot.name.to_str().unwrap(), "Sign in");
        plx_plex::plex::session::save(&plx_plex::plex::session::Session {
            client_id: "synthetic-client".into(), account_token: "synthetic-token".into(),
            home_users: vec![plx_plex::plex::session::HomeUserRef {
                title: "Synthetic owner".into(), admin: true, ..Default::default()
            }], ..Default::default()
        });
        snapshot.refresh(&plx_ui::fixture::FixtureMeasure, directory.view());
        assert_eq!(snapshot.name.to_str().unwrap(), "Synthetic owner");
    }

    /// A font (or a language) that lengthens the pills, standing in for one that fills the bar.
    struct Wide;
    impl Measure for Wide {
        fn width(&self, s: &std::ffi::CStr, sz: i32, _bold: bool) -> f32 {
            s.to_bytes().len() as f32 * sz as f32 * 4.5
        }
        fn cap_h(&self, sz: i32) -> f32 { sz as f32 * 0.7 }
        fn line_h(&self, sz: i32) -> f32 { sz as f32 * 1.2 }
    }

    /// The chip's name is elided to the room the strip leaves it, so a change of the STRIP (a
    /// library kind appearing or leaving) re-elides it with the profile untouched: the owner
    /// holds the full label and re-asks `chip_name_budget` whenever `tabs_generation` moves, and
    /// drawing measures nothing. A bar too wide to leave the name any room shows none.
    #[test]
    fn the_chip_name_is_re_elided_when_only_the_strip_changes() {
        let _serial = plx_base::testlock::serial();
        let directory = directory(&[SecKind::Movie, SecKind::Show]);
        let mut snapshot = ChromeSnapshot::default();
        // the first refresh captures whatever profile is seated; the label is then a long one, as
        // a profile with a long name would have captured, and only the STRIP moves from here on
        snapshot.refresh(&plx_ui::fixture::FixtureMeasure, directory.view());
        snapshot.label = "A profile name long enough to overflow any budget the bar could leave it".into();
        snapshot.tabs_generation = None;
        snapshot.refresh(&plx_ui::fixture::FixtureMeasure, directory.view());
        let roomy = snapshot.name_w;
        let budget = widgets::chip_name_budget(widgets::tab_track_w(&snapshot.widths[..snapshot.split]));
        assert!(budget > 0.0, "the ordinary strip leaves the chip a name");
        assert!(roomy > 0.0 && roomy <= budget, "name {roomy} against a budget of {budget}");
        assert!(snapshot.name.to_str().unwrap().ends_with('\u{2026}'), "a long name is elided");

        // the strip is rebuilt with wider pills; the profile generation does not move
        snapshot.tabs_generation = None;
        snapshot.refresh(&Wide, directory.view());
        assert!(widgets::tab_track_w(&snapshot.widths[..snapshot.split]) > 1300.0, "the fixture strip must fill the bar");
        assert_eq!(widgets::chip_name_budget(widgets::tab_track_w(&snapshot.widths[..snapshot.split])), 0.0);
        assert!(snapshot.name.as_bytes().is_empty() && snapshot.name_w == 0.0,
            "no room, no name: {:?} ({})", snapshot.name, snapshot.name_w);
        assert_eq!(widgets::chip_cap(1.0, snapshot.name_w), widgets::chip_cap(0.0, 0.0),
            "and the capsule stays the closed circle");

        // …and back: the name returns to the full budget of the ordinary strip
        snapshot.tabs_generation = None;
        snapshot.refresh(&plx_ui::fixture::FixtureMeasure, directory.view());
        assert_eq!(snapshot.name_w, roomy);
    }

    #[test]
    fn published_bar_focus_uses_destination_identity_not_position() {
        let snapshot = ChromeSnapshot { faces: vec![TabFace::Label("Home".into()),
                TabFace::Label("TV Shows".into()), TabFace::Icon(Icon::Search)],
            keys: vec![widgets::TAB_KEY_HOME, widgets::TAB_KEY_SHOWS, widgets::TAB_KEY_SEARCH], ..Default::default() };
        let at = |elem| Some(FocusKey { entry: EntryId(1), elem });
        assert_eq!(snapshot.focus(at(widgets::TAB_KEY_SHOWS)), TopFocus::Pill(1));
        assert_eq!(snapshot.focus(at(widgets::TAB_KEY_SEARCH)), TopFocus::Pill(2));
        assert_eq!(snapshot.focus(at(widgets::TAB_KEY_MOVIES)), TopFocus::Away);
        assert_eq!(snapshot.focus(at(widgets::TAB_KEY_CHIP)), TopFocus::Chip);
        for elem in [0, 1] {
            assert_eq!(snapshot.focus(Some(FocusKey { entry: EntryId(1), elem })), TopFocus::Away);
        }
    }

    #[test]
    fn four_libraries_on_two_servers_publish_two_type_destinations() {
        let directory = directory(&[SecKind::Movie, SecKind::Show, SecKind::Movie, SecKind::Show]);
        let mut snapshot = ChromeSnapshot {
            profile_generation: Some(plx_plex::plex::session::current_gen()), ..Default::default()
        };
        snapshot.refresh(&plx_ui::fixture::FixtureMeasure, directory.view());
        assert_eq!(snapshot.keys, vec![widgets::TAB_KEY_HOME, widgets::TAB_KEY_MOVIES,
            widgets::TAB_KEY_SHOWS, widgets::TAB_KEY_SEARCH, widgets::TAB_KEY_REFINE, widgets::TAB_KEY_MOODS,
            widgets::TAB_KEY_WATCHLIST]);
        let words: Vec<&str> = snapshot.faces.iter().filter_map(|face| match face {
            TabFace::Label(word) => Some(word.as_str()),
            TabFace::Icon(_) | TabFace::Marked(_) => None,
        }).collect();
        assert_eq!(&words[..3], &["Home", "Movies", "TV Shows"]);
        assert_eq!(snapshot.faces.last(), Some(&TabFace::Icon(Icon::Bookmark)));
        assert_eq!(snapshot.faces[3], TabFace::Icon(Icon::Search), "Search leads the right pill, the Watchlist bookmark ends it");
        let mut members = Vec::new();
        snapshot.members(0, None, 0.0, &mut members);
        assert_eq!(members.iter().map(|member| member.elem).collect::<Vec<_>>(),
            vec![widgets::TAB_KEY_CHIP, widgets::TAB_KEY_HOME, widgets::TAB_KEY_MOVIES,
                widgets::TAB_KEY_SHOWS, widgets::TAB_KEY_SEARCH, widgets::TAB_KEY_REFINE, widgets::TAB_KEY_MOODS,
                widgets::TAB_KEY_WATCHLIST]);
    }

    #[test]
    fn every_projected_pill_round_trips_by_stable_section_identity() {
        use plx_data::stores::browse::SecKind::{Movie, Show};
        let keys = [widgets::TAB_KEY_HOME, widgets::TAB_KEY_MOVIES, widgets::TAB_KEY_SHOWS,
            widgets::TAB_KEY_WATCHLIST, widgets::TAB_KEY_SEARCH];
        assert_eq!(pill_in(0, &keys), Pill::Home);
        assert_eq!(pill_in(1, &keys), Pill::Section(Movie));
        assert_eq!(pill_in(2, &keys), Pill::Section(Show));
        assert_eq!(pill_in(3, &keys), Pill::Watchlist);
        assert_eq!(pill_in(4, &keys), Pill::Search);
        assert_eq!(pill_in(5, &keys), Pill::Home);
        for i in 0..keys.len() {
            assert_eq!(pill_index(pill_in(i, &keys), &keys), Some(i));
        }
        assert_eq!(pill_index(Pill::Section(Show), &[widgets::TAB_KEY_HOME, widgets::TAB_KEY_SEARCH]), None,
            "a type the captured strip no longer contains borrows no other position");
    }

    #[test]
    fn an_icon_pill_before_search_does_not_shift_the_other_destinations() {
        use plx_data::stores::browse::SecKind::{Movie, Show};
        // A further icon destination (a key none of the maps names) sits before Search.
        let extra = plx_ui::dispatch::STRIP_BASE + 9;
        let keys = [widgets::TAB_KEY_HOME, widgets::TAB_KEY_MOVIES, widgets::TAB_KEY_SHOWS, extra,
            widgets::TAB_KEY_SEARCH];
        assert_eq!(pill_in(3, &keys), Pill::Home, "an unknown key is not Search and not a section");
        assert_eq!(pill_in(4, &keys), Pill::Search);
        assert_eq!(pill_in(2, &keys), Pill::Section(Show));
        assert_eq!(pill_index(Pill::Search, &keys), Some(4));
        assert_eq!(pill_index(Pill::Section(Movie), &keys), Some(1));
    }

    #[test]
    fn pill_maps_follow_the_published_strip_keys() {
        let directory = directory(&[SecKind::Movie, SecKind::Show]);
        let view = directory.view();
        assert_eq!(strip_keys(view, false).0, vec![widgets::TAB_KEY_HOME, widgets::TAB_KEY_MOVIES,
            widgets::TAB_KEY_SHOWS, widgets::TAB_KEY_SEARCH, widgets::TAB_KEY_REFINE, widgets::TAB_KEY_MOODS,
            widgets::TAB_KEY_WATCHLIST]);
        assert_eq!(pill_of(view, Pill::Search), Some(3));
        assert_eq!(pill_of(view, Pill::Watchlist), Some(6));
        assert_eq!(pill_at(view, 3), Pill::Search);
        assert_eq!(pill_at(view, 6), Pill::Watchlist);
    }

    fn hiding(items: &[plx_plex::plex::top_bar::BarItem]) -> plx_plex::plex::top_bar::BarHidden {
        let names = items.iter().fold(Vec::new(), |names, item| plx_plex::plex::top_bar::with_item(&names, *item, true));
        plx_plex::plex::top_bar::BarHidden::from_names(&names)
    }

    /// The middle pill is Home, the types and Requests; the right pill is Search, Refine, Moods and
    /// the Watchlist. A hidden item publishes no stop, and the split is the middle pill's size.
    /// Refine and Moods are never hidden and never depend on the page on top, so the pill is the same
    /// on every tab.
    #[test]
    fn hidden_items_leave_the_strip_and_the_split_follows_the_pills() {
        use plx_plex::plex::top_bar::BarItem::*;
        use widgets::{TAB_KEY_HOME as HOME, TAB_KEY_MOODS as MOODS, TAB_KEY_MOVIES as MOVIES,
            TAB_KEY_REFINE as REFINE, TAB_KEY_REQUESTS as REQUESTS, TAB_KEY_SEARCH as SEARCH,
            TAB_KEY_SHOWS as SHOWS, TAB_KEY_WATCHLIST as WATCHLIST};
        let keys = |hidden| strip_keys(directory(&[SecKind::Movie, SecKind::Show]).with_bar_hidden(hidden).view(), true);
        assert_eq!(keys(hiding(&[])), (vec![HOME, MOVIES, SHOWS, REQUESTS, SEARCH, REFINE, MOODS, WATCHLIST], 4));
        assert_eq!(keys(hiding(&[Movies, Search])), (vec![HOME, SHOWS, REQUESTS, REFINE, MOODS, WATCHLIST], 3));
        assert_eq!(keys(hiding(&[Watchlist, Search])), (vec![HOME, MOVIES, SHOWS, REQUESTS, REFINE, MOODS], 4));
        assert_eq!(keys(hiding(&[Movies, Shows, Requests, Watchlist, Search])), (vec![HOME, REFINE, MOODS], 1),
            "Home is never hidden");
        let without_plugin = strip_keys(directory(&[SecKind::Movie]).view(), false);
        assert_eq!(without_plugin, (vec![HOME, MOVIES, SEARCH, REFINE, MOODS, WATCHLIST], 2),
            "Requests only while the plugin is on");
    }

    /// Nitin's report: the TV Shows tab lost Refine and Moods. The tab reopens the page the profile
    /// last left that library on (Recommended, Collections), and those pages answer `Screen::find`
    /// with `None`, which used to drop the two marks. The strip is now one list for every page.
    #[test]
    fn the_strip_is_the_same_whatever_page_is_on_top() {
        let directory = directory(&[SecKind::Movie, SecKind::Show]);
        let mut snapshot = ChromeSnapshot::default();
        let measure = plx_ui::fixture::FixtureMeasure;
        let mut keys_with = |find: Option<usize>| {
            snapshot.set_find(find);
            snapshot.refresh(&measure, directory.view());
            snapshot.keys.clone()
        };
        let on_a_grid = keys_with(Some(0));
        assert_eq!(keys_with(None), on_a_grid, "a Recommended or Collections page");
        assert_eq!(keys_with(Some(3)), on_a_grid, "a filtered grid");
        assert!(on_a_grid.contains(&widgets::TAB_KEY_REFINE) && on_a_grid.contains(&widgets::TAB_KEY_MOODS));
    }

    /// A changed record re-derives the strip, its faces and the label split with no library change,
    /// and the page's own hidden pill has no index to mark.
    #[test]
    fn a_changed_record_re_derives_the_strip_and_the_label_split() {
        use plx_plex::plex::top_bar::BarItem::*;
        let mut snapshot = ChromeSnapshot {
            profile_generation: Some(plx_plex::plex::session::current_gen()), ..Default::default()
        };
        let measure = plx_ui::fixture::FixtureMeasure;
        snapshot.refresh(&measure, directory(&[SecKind::Movie]).view());
        assert_eq!((snapshot.keys.len(), snapshot.labels().split), (6, 2));
        snapshot.refresh(&measure, directory(&[SecKind::Movie]).with_bar_hidden(hiding(&[Search])).view());
        assert_eq!((snapshot.keys.len(), snapshot.faces.len(), snapshot.labels().split), (5, 5, 2));
        assert_eq!(snapshot.key_at(2), Some(widgets::TAB_KEY_REFINE));
        assert_eq!(snapshot.key_at(-1), None, "a page whose pill is hidden lands on no pill");
        snapshot.refresh(&measure, directory(&[SecKind::Movie]).view());
        assert_eq!(snapshot.keys[2], widgets::TAB_KEY_SEARCH, "showing it again puts it back");
    }

    /// The pill indices the focus, the selection and the pulse share are global, so the Watchlist
    /// mark's pulse index is where the mark stands in the one list, whichever pill holds it.
    #[test]
    fn the_pulse_index_is_the_marks_place_in_the_one_list() {
        use plx_plex::plex::top_bar::BarItem::*;
        let mut snapshot = ChromeSnapshot {
            profile_generation: Some(plx_plex::plex::session::current_gen()), ..Default::default()
        };
        snapshot.refresh(&plx_ui::fixture::FixtureMeasure,
            directory(&[SecKind::Movie, SecKind::Show]).with_bar_hidden(hiding(&[Movies])).view());
        snapshot.pulse(widgets::TAB_KEY_WATCHLIST);
        assert_eq!(snapshot.take_pulse(), Some(snapshot.labels().split + 3), "after Search, Refine and Moods in the right pill");
        snapshot.pulse(widgets::TAB_KEY_MOVIES);
        assert_eq!(snapshot.take_pulse(), None, "a hidden destination has nothing to pulse");
    }

    #[test]
    fn chrome_production_reads_only_its_retained_directory() {
        let src = include_str!("chrome.rs");
        let production = src.split("#[cfg(test)]").next().unwrap();
        assert!(!production.contains("plx_data::browse::"),
            "Chrome must read only its retained Browse directory");
    }

    #[test]
    fn shared_widgets_read_no_live_application_vocabulary() {
        let src = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/src/widgets.rs"),
        ).expect("read widgets.rs");
        let live = src.lines().filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>().join("\n");
        for forbidden in ["plx_data::browse::", "plx_plex::plex::session::", "plx_screens::"] {
            assert!(!live.contains(forbidden),
                "shared widgets must consume captured app projections, found {forbidden}");
        }
    }
}
