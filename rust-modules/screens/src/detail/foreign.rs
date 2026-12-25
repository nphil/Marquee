//! A title the library does not hold, read from Seerr and TMDB, shown on the library's own page.
//!
//! The page asks the app for the title and puts what comes back in the metadata store's current
//! slot as a [`Detail`] with `external` set, so the hero, rows and focus all run on the one code
//! path a library item takes. What a library item has and this lacks (versions, files, audio,
//! watch progress) is left out rather than faked; what this has and a library item lacks is the
//! Download pill, the themes and the details sheet, which live here.
use std::sync::mpsc::Sender;

use plx_appkit::download::{self, Fill, Flight, Sheet};
use plx_appkit::list_pop::{ListPop, PopRow, PopSection};
use plx_appkit::progress_words;
use plx_appkit::season_pick::{Pressed, SeasonPick};
use plx_data::metadata::{Cast, Detail, Episode, EpisodeList, Extra, External, Rating, RatingArt, Season};
use plx_machine::machine::{Effects, EntryId, Fx};
use plx_platform::i18n::msg;
use plx_plex::plex::progress::{self, Snapshot, Tracker};
use plx_plex::plex::seerr::{tmdb_image, Ask, Info, Kind, Role, Scores, SeerrError, Stage, Still, VideoKind};
use plx_plex::plex::ServerId;

use plx_data::stores::metadata::MetadataCmd;
use plx_data::stores::{StoreCmd, StoreId};
use plx_machine::machine::{Canon, Edge, Handled, InputKind};
use plx_machine::present::Provenance;
use plx_plex::plex::discover_titles::Clip;
use plx_ui::form::RowKind;
use plx_ui::screen::ScreenEvent;
use plx_ui::table::Row;
use plx_ui::Rect;

use super::hero::Get;
use super::{DetailScreen, PreviewSource};
use crate::registry::{AppFx, ContentArg, ContentLike, ContentReq, RequestsCmd, RequestsReply, TitlePage, TrailerSource};

/// Rotten Tomatoes' own line: 60% and up is fresh (critics) or upright (audience).
const RT_FRESH_FROM: u8 = 60;
/// Where a popover hangs when the press that opened it carried no control rectangle: the hero's pill row.
const HERO_ANCHOR: Rect = Rect { x: plx_ui::consts::MARGIN_X, y: 600.0, w: 340.0, h: 56.0 };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sent {
    Idle,
    Sending,
    Done,
}

/// The synthetic ratingKey a title the library does not hold goes by on its page.
pub(super) fn rk_of(kind: Kind, tmdb: u32) -> String {
    format!("tmdb:{}:{tmdb}", kind.word())
}

/// The key the preview machine files this title's provider trailer under. A title with no TMDB id
/// (`tmdb` 0: a library title Plex's catalog does not name) goes by its name and year instead, so two
/// such titles never share a key.
pub(super) fn clip_key(kind: Kind, tmdb: u32, name: &str, year: u32) -> String {
    if tmdb == 0 {
        format!("trailer:{}:{name}:{year}", kind as u32)
    } else {
        format!("trailer:{}:{tmdb}", kind as u32)
    }
}

pub(super) struct Foreign {
    kind: Kind,
    tmdb: u32,
    rk: String,
    reply: Sender<RequestsReply>,
    page: Option<TitlePage>,
    failure: Option<SeerrError>,
    sent: Sent,
    scores: Scores,
    stills: Vec<Still>,
    /// The seasons whose stills were asked for, so each is read once.
    stills_asked: Vec<u32>,
    /// The season the strip shows, by position among the announced ones.
    season: usize,
    tracker: Tracker,
    progress_at: u32,
    snapshot: Option<Snapshot>,
    flight: Flight,
    fill: Fill,
    sheet: Sheet,
    /// The season choice a show's Download opens, while it is up.
    picker: Option<SeasonPick>,
    /// The whole list of themes, while the "+N more" chip's panel is up: each row is a theme.
    themes: Option<ListPop<(u32, String)>>,
    visible: bool,
    /// The installed `Detail` is behind what this holds.
    dirty: bool,
    /// The read was asked for.
    asked: bool,
    /// The page went to the library's own page for the title, once.
    routed: bool,
    /// Where the library was seen to hold the title (the server's feed says so before Seerr does),
    /// and the [`owned`](plx_plex::plex::owned) generation that was read at.
    held: Option<(ServerId, String)>,
    held_at: Option<u32>,
    /// A video was asked for and the app has not answered.
    launching: bool,
}

/// The trailers Plex itself streams for a title, then YouTube's through the viewer's Yattee Server,
/// played behind the hero in that order: the next is tried when one fails to load. A title the library
/// holds uses them only when the library's own trailer is absent or has failed.
#[derive(Default)]
pub(super) struct Provider {
    /// The title the trailer belongs to: this page's own, or a library title's kind with no id.
    target: Option<(Kind, u32)>,
    /// A library title's id in the plex.tv catalog, which names it there in place of the TMDB id.
    hex: String,
    /// The title's name and year, which find its trailer when no id does.
    name: String,
    year: u32,
    /// The YouTube videos TMDB lists for the title, for the Yattee search.
    videos: Vec<plx_plex::plex::seerr::Video>,
    /// Plex's trailer has been asked for.
    asked: bool,
    /// The name, year and videos are in: what YouTube's trailer is looked for by.
    described: bool,
    /// Plex has answered, with its trailer or that it has none.
    plex_answered: bool,
    plex: Option<Clip>,
    /// YouTube's is asked for only once Plex's has none or has failed to play, and once per page.
    youtube_asked: bool,
    youtube: Option<Clip>,
}

impl Provider {
    /// The clips found so far, in the order they are tried, each with the key the preview machine
    /// files it under. Each source has its own key, so one failing does not refuse the next.
    pub(super) fn clips(&self) -> impl Iterator<Item = (String, &Clip)> {
        let base = self.target.map(|(kind, tmdb)| clip_key(kind, tmdb, &self.name, self.year)).unwrap_or_default();
        let youtube = self.youtube.as_ref().map(|clip| (format!("{base}:yattee"), clip));
        self.plex.as_ref().map(|clip| (base, clip)).into_iter().chain(youtube)
    }

    /// The clip to play now: the first that has not failed, else the last (which the machine then
    /// refuses, so nothing more is tried).
    pub(super) fn current(&self) -> Option<(String, &Clip)> {
        let mut last = None;
        for (key, clip) in self.clips() {
            if !plx_media::player::preview::unusable(ServerId::UNSET, &key) {
                return Some((key, clip));
            }
            last = Some((key, clip));
        }
        last
    }

    /// Whether Plex's clip was found and has failed to play.
    fn plex_failed(&self) -> bool {
        self.plex.is_some()
            && self.clips().next().is_some_and(|(key, _)| plx_media::player::preview::unusable(ServerId::UNSET, &key))
    }

    /// Whether YouTube's trailer is to be asked for now: Plex has none or its own failed to play,
    /// and what YouTube's is looked for by is known.
    fn wants_youtube(&self) -> bool {
        !self.youtube_asked && self.described && self.plex_answered && (self.plex.is_none() || self.plex_failed())
    }

    /// A film whose trailer has been found.
    #[cfg(test)]
    pub(super) fn found(tmdb: u32, clip: Clip) -> Self {
        Self { target: Some((Kind::Movie, tmdb)), plex_answered: true, plex: Some(clip), ..Default::default() }
    }
}

impl Foreign {
    pub(super) fn new(entry: EntryId, kind: Kind, tmdb: u32, reply: Sender<RequestsReply>) -> Self {
        Self {
            kind,
            tmdb,
            rk: rk_of(kind, tmdb),
            reply,
            page: None,
            failure: None,
            sent: Sent::Idle,
            scores: Scores::default(),
            stills: Vec::new(),
            stills_asked: Vec::new(),
            season: 0,
            tracker: Tracker::new(progress::Key { kind, tmdb }, entry.0),
            progress_at: 0,
            snapshot: None,
            flight: Flight::None,
            fill: Fill::default(),
            sheet: Sheet::default(),
            picker: None,
            themes: None,
            visible: true,
            dirty: false,
            asked: false,
            routed: false,
            held: None,
            held_at: None,
            launching: false,
        }
    }

    pub(super) fn kind(&self) -> Kind {
        self.kind
    }
    pub(super) fn tmdb(&self) -> u32 {
        self.tmdb
    }
    pub(super) fn failure(&self) -> Option<SeerrError> {
        self.failure.filter(|_| self.page.is_none())
    }
    pub(super) fn loaded(&self) -> bool {
        self.page.is_some()
    }
    /// The server whose photo proxy fetches this title's pictures.
    pub(super) fn art_sid(&self) -> ServerId {
        self.page.as_ref().and_then(|p| p.art).unwrap_or(ServerId::UNSET)
    }
    /// Where the library holds the title, when it does: the page is then the library's own.
    pub(super) fn owned(&self) -> Option<(ServerId, String)> {
        self.page.as_ref().and_then(|p| p.plex.clone()).or_else(|| self.held.clone().filter(|_| self.visible))
    }

    /// Ask the library's table of imports whether the title has arrived, only when it has changed
    /// since this page last looked, and only while the page is the one on screen: a covered page
    /// is not swapped from under the page above it.
    fn watch_library(&mut self) {
        if !self.visible {
            return;
        }
        let gen = plx_plex::plex::owned::generation();
        if self.held_at != Some(gen) {
            self.held_at = Some(gen);
            self.held = plx_plex::plex::owned::lookup(self.kind, self.tmdb);
        }
    }
    pub(super) fn sheet(&self) -> &Sheet {
        &self.sheet
    }
    pub(super) fn sheet_mut(&mut self) -> &mut Sheet {
        &mut self.sheet
    }
    pub(super) fn fill(&self) -> f32 {
        self.fill.shown()
    }
    pub(super) fn picker(&self) -> Option<&SeasonPick> {
        self.picker.as_ref()
    }
    pub(super) fn themes(&self) -> Option<&ListPop<(u32, String)>> {
        self.themes.as_ref()
    }

    /// The "+N more" chip's list: every theme of the title, hung off the chip at `anchor`.
    pub(super) fn open_themes(&mut self, themes: &[(u32, String)], anchor: Rect, now: u32) {
        let mut section = PopSection::new(plx_platform::i18n::msg::requests_filter_themes());
        for (n, theme) in themes.iter().enumerate() {
            section = section.item(PopRow(n as u16), RowKind::Button, theme.clone(), Row::new(theme.1.clone()));
        }
        self.themes = Some(ListPop::new(section, anchor, now));
    }

    /// One frame of the season choice's motion. Whether it is up.
    pub(super) fn step_picker_motion(&mut self, dt: f32, measure: &dyn plx_machine::machine::Measure) -> bool {
        self.picker.as_mut().map(|p| p.step_motion(dt, measure)).is_some()
    }

    /// One frame of the themes list's motion. Whether it is up.
    pub(super) fn step_themes(&mut self, dt: f32, measure: &dyn plx_machine::machine::Measure) -> bool {
        self.themes.as_mut().map(|list| list.step_motion(dt, measure)).is_some()
    }

    /// The probe fields the screenshot scenes assert on.
    pub(super) fn probe(&self, out: &mut String) {
        use std::fmt::Write;
        let themes = self.page.as_ref().map_or(0, |p| p.detail.keywords.len());
        let percent = self.snapshot.as_ref().and_then(|snap| snap.percent).map_or(-1, i16::from);
        let _ = write!(
            out,
            " tmdb={} ready={} percent={percent} themes={themes} flight={:?} fill={:.3} sheet={} picker={} themes_list={}",
            self.tmdb,
            u8::from(self.page.is_some()),
            self.flight,
            self.fill.shown(),
            u8::from(self.sheet.is_open()),
            u8::from(self.picker.is_some()),
            u8::from(self.themes.is_some()),
        );
    }

    /// What the page decides input on, for the replay hash.
    pub(super) fn write(&self, c: &mut Canon) {
        let (open, scrolled) = self.sheet.state();
        let (cursor, checked) = self.picker.as_ref().map_or((0, 0), SeasonPick::state);
        c.u32(self.kind as u32).u32(self.tmdb).bool(self.page.is_some()).bool(self.failure.is_some());
        c.u32(self.flight as u32).u32((self.fill.shown() * 1000.0) as u32).u32(u32::from(open)).u32(scrolled).u32(self.sent as u32);
        c.bool(self.picker.is_some()).u32(cursor as u32).u32(checked);
        c.bool(self.themes.is_some()).u32(self.themes.as_ref().map_or(0, |list| list.cursor() as u32));
    }

    fn ask<H: ContentLike>(&self, cmd: RequestsCmd, fx: &mut Effects<'_, H>) {
        fx.push(Fx::App(AppFx::Requests(cmd)));
    }

    /// Ask for the title once.
    pub(super) fn start<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        if !self.asked {
            self.asked = true;
            self.read(fx);
        }
    }

    /// The library's page for the title, the first time it is asked and only if the library holds it.
    pub(super) fn take_owned(&mut self) -> Option<(ServerId, String)> {
        if self.routed {
            return None;
        }
        let owned = self.owned()?;
        self.routed = true;
        Some(owned)
    }

    fn read<H: ContentLike>(&self, fx: &mut Effects<'_, H>) {
        self.ask(RequestsCmd::Detail { kind: self.kind, tmdb: self.tmdb, reply: self.reply.clone() }, fx);
    }

    /// What the first pill says, from Seerr's request state and the progress stage.
    pub(super) fn get(&self) -> Option<Get> {
        let page = self.page.as_ref()?;
        Some(match page.detail.ask(page.rules) {
            Ask::Movie | Ask::Seasons(_) => {
                if self.sent == Sent::Idle { Get::Download } else { Get::Sending }
            }
            Ask::Requested => match self.flight {
                Flight::Active => Get::Downloading,
                Flight::Waiting => Get::Waiting,
                Flight::Problem => Get::Problem,
                Flight::Asked | Flight::None => Get::Asked,
            },
            Ask::Have => Get::Available,
            Ask::Blocked => Get::Unavailable,
            Ask::NotYet => Get::NotYet,
        })
    }

    /// OK on the first pill: ask for the title, or open the sheet while it is in flight.
    pub(super) fn press_get<H: ContentLike>(&mut self, anchor: Rect, now: u32, fx: &mut Effects<'_, H>) {
        match self.get() {
            Some(Get::Download) => {
                let Some(page) = &self.page else { return };
                let seasons = match page.detail.ask(page.rules) {
                    Ask::Seasons(free) => free,
                    _ => Vec::new(),
                };
                if self.kind == Kind::Tv {
                    if seasons.is_empty() {
                        return;
                    }
                    // A server that takes some seasons and not others lets the viewer pick; with one
                    // season to ask for there is nothing to choose.
                    if page.rules.partial && seasons.len() > 1 {
                        self.picker = Some(SeasonPick::new(seasons, anchor, now));
                        self.dirty = true;
                        return;
                    }
                }
                self.send(seasons, fx);
            }
            Some(get) if get.in_flight() => self.open_sheet(anchor, now),
            _ => {}
        }
    }

    fn send<H: ContentLike>(&mut self, seasons: Vec<u32>, fx: &mut Effects<'_, H>) {
        self.sent = Sent::Sending;
        self.dirty = true;
        self.ask(RequestsCmd::Request { kind: self.kind, tmdb: self.tmdb, seasons, reply: self.reply.clone() }, fx);
    }

    /// OK on the season choice: toggle a season, or send the request for the checked ones.
    pub(super) fn press_picker<H: ContentLike>(&mut self, now: u32, fx: &mut Effects<'_, H>) {
        let Some(picker) = self.picker.as_mut() else { return };
        if let Pressed::Request(seasons) = picker.press(now) {
            self.picker = None;
            self.send(seasons, fx);
        }
    }

    pub(super) fn step_picker(&mut self, down: bool) {
        if let Some(picker) = self.picker.as_mut() {
            picker.step(down);
        }
    }

    /// OK on the themes list: close it and name the theme under focus.
    fn press_themes(&mut self, now: u32) -> Option<(u32, String)> {
        let (_, theme) = self.themes.as_ref()?.press(now)?;
        self.themes = None;
        Some(theme)
    }

    pub(super) fn close_picker(&mut self) {
        self.picker = None;
    }

    pub(super) fn open_sheet(&mut self, anchor: Rect, now: u32) {
        let Some(snapshot) = &self.snapshot else { return };
        self.sheet.open(now, anchor, &download::lines(snapshot, self.kind));
    }

    pub(super) fn close_sheet(&mut self) {
        self.sheet.close();
    }

    /// Open the video `key` in the player, once at a time.
    pub(super) fn launch<H: ContentLike>(&mut self, key: String, fx: &mut Effects<'_, H>) {
        if !self.launching {
            self.launching = true;
            self.ask(RequestsCmd::Trailer { video: key, reply: self.reply.clone() }, fx);
        }
    }

    /// The installed `Detail` was displaced by another page's: put it back.
    pub(super) fn stale(&mut self) {
        self.dirty = true;
    }

    /// The page is covered, suspended or leaving: nothing is asked and nothing stays open over it.
    pub(super) fn hide(&mut self) {
        self.visible = false;
        self.tracker.hide();
        self.close_sheet();
        self.close_picker();
        self.themes = None;
    }

    pub(super) fn show(&mut self, now: u32) {
        self.visible = true;
        self.held_at = None;
        self.tracker.show(now);
    }

    /// The viewer's focus reached the season at `index` of the announced ones: read its stills once.
    pub(super) fn select_season<H: ContentLike>(&mut self, index: usize, fx: &mut Effects<'_, H>) {
        if self.season != index {
            self.season = index;
            self.dirty = true;
        }
        self.want_stills(fx);
    }

    fn want_stills<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        if self.kind != Kind::Tv {
            return;
        }
        let Some(number) = self.page.as_ref().filter(|p| p.art.is_some()).and_then(|p| announced(p).nth(self.season).map(|s| s.number)) else {
            return;
        };
        if self.stills_asked.contains(&number) {
            return;
        }
        self.stills_asked.push(number);
        self.ask(RequestsCmd::Stills { tmdb: self.tmdb, seasons: vec![number], reply: self.reply.clone() }, fx);
    }

    /// One answer from the app. True when the page's `Detail` must be installed again.
    pub(super) fn receive<H: ContentLike>(&mut self, reply: RequestsReply, now: u32, fx: &mut Effects<'_, H>) {
        match reply {
            RequestsReply::Detail { kind, tmdb, result } if kind == self.kind && tmdb == self.tmdb => match result {
                Ok(page) => {
                    let first = self.page.is_none();
                    self.page = Some(page);
                    self.failure = None;
                    self.dirty = true;
                    if first {
                        self.ask(RequestsCmd::Scores { kind: self.kind, tmdb: self.tmdb, reply: self.reply.clone() }, fx);
                        self.want_stills(fx);
                    }
                }
                Err(error) if self.page.is_none() => {
                    self.failure = Some(error);
                    self.dirty = true;
                }
                Err(_) => {}
            },
            RequestsReply::Requested { kind, tmdb, result } if kind == self.kind && tmdb == self.tmdb => {
                self.sent = if result.is_ok() { Sent::Done } else { Sent::Idle };
                if result.is_ok() && self.visible {
                    self.tracker.hide();
                    self.tracker.show(now);
                }
                if matches!(result, Ok(()) | Err(SeerrError::AlreadyRequested)) {
                    self.read(fx);
                }
                self.dirty = true;
            }
            RequestsReply::Stills { tmdb, result: Ok(stills) } if tmdb == self.tmdb => {
                self.stills.extend(stills);
                self.dirty = true;
            }
            RequestsReply::Scores { kind, tmdb, scores } if kind == self.kind && tmdb == self.tmdb => {
                self.scores = scores;
                self.dirty = true;
            }
            RequestsReply::Trailer { .. } => self.launching = false,
            RequestsReply::Progress { gen, step, outcome } => {
                if self.tracker.land(gen, step, outcome) {
                    self.read_progress();
                }
            }
            _ => {}
        }
    }

    /// Frame work: the tracker's calls, the progress readout once a second, the fill and the sheet.
    /// Returns whether the page's `Detail` is stale and whether anything still moves.
    pub(super) fn tick<H: ContentLike>(&mut self, now: u32, dt: f32, fx: &mut Effects<'_, H>) -> (bool, bool) {
        self.watch_library();
        if let Some(order) = self.tracker.advance(now) {
            self.ask(RequestsCmd::Progress { order, reply: self.reply.clone() }, fx);
        }
        if self.visible && now.wrapping_sub(self.progress_at) >= 1_000 {
            self.progress_at = now;
            self.read_progress();
        }
        let moving = self.fill.step(dt) | self.sheet.step(dt);
        (std::mem::take(&mut self.dirty), moving)
    }

    fn read_progress(&mut self) {
        let snapshot = self.tracker.snapshot();
        self.apply(snapshot);
    }

    pub(super) fn apply(&mut self, snapshot: Snapshot) {
        if self.snapshot.as_ref() == Some(&snapshot) {
            return;
        }
        let flight = download::flight(snapshot.stage);
        if flight == Flight::Active {
            self.fill.aim(&snapshot);
        } else {
            self.fill.clear();
        }
        if flight != self.flight {
            self.flight = flight;
        }
        if self.sheet.is_open() {
            self.sheet.set_lines(&download::lines(&snapshot, self.kind));
        }
        self.snapshot = Some(snapshot);
        self.dirty = true;
    }

    /// The title's name, year and the YouTube videos TMDB lists for it, once the page has read them.
    pub(super) fn about(&self) -> Option<(String, u32, Vec<plx_plex::plex::seerr::Video>)> {
        let page = self.page.as_ref()?;
        Some((page.detail.title.name.clone(), page.detail.title.year.parse().unwrap_or(0), page.detail.info.videos.clone()))
    }

    /// The page as a library `Detail`, for the metadata store's current slot.
    pub(super) fn build(&self) -> Option<Detail> {
        let page = self.page.as_ref()?;
        let info = &page.detail.info;
        let title = &page.detail.title;
        let is_show = self.kind == Kind::Tv;
        let seasons: Vec<Season> = if is_show {
            announced(page)
                .map(|s| Season {
                    rk: format!("{}:s{}", self.rk, s.number),
                    index: i64::from(s.number),
                    title: progress_words::season_name(s.number),
                    leaf_count: i64::from(s.episodes),
                    viewed_leaf_count: 0,
                })
                .collect()
        } else {
            Vec::new()
        };
        let season = self.season.min(seasons.len().saturating_sub(1));
        let overview = title.overview.trim();
        let tagline = info.tagline.trim();
        Some(Detail {
            sid: self.art_sid(),
            rk: self.rk.clone(),
            is_show,
            kind: if is_show { "show" } else { "movie" }.into(),
            title: title.name.clone(),
            year: title.year.parse().unwrap_or(0),
            rating: info.certification.clone(),
            summary: overview.to_string(),
            tagline: if tagline.is_empty() || tagline.split_whitespace().eq(overview.split_whitespace()) { String::new() } else { tagline.to_string() },
            dur_ms: i64::from(page.detail.minutes) * 60_000,
            art: tmdb_image(&title.backdrop, "w1280"),
            genres: page.detail.genres.clone(),
            cast: info.people.iter().filter(|p| matches!(p.role, Role::Character(_))).map(cast_of).collect(),
            crew: info.people.iter().filter(|p| !matches!(p.role, Role::Character(_))).map(cast_of).collect(),
            directors: info.people.iter().filter(|p| p.role == Role::Director).map(|p| p.name.clone()).collect(),
            extras: info.videos.iter().map(extra_of).collect(),
            ratings: ratings(&self.scores),
            episodes: self.episodes(seasons.get(season)),
            seasons,
            cur_season: season,
            external: Some(External {
                tmdb: self.tmdb,
                themes: page.detail.keywords.iter().map(|k| (k.id, k.name.clone())).collect(),
                facts: facts(self.kind, info),
            }),
            ..Detail::default()
        })
    }

    fn episodes(&self, season: Option<&Season>) -> EpisodeList {
        let Some(season) = season else { return EpisodeList::with_total(0) };
        let mut rows: Vec<&Still> = self.stills.iter().filter(|s| i64::from(s.season) == season.index).collect();
        rows.sort_by_key(|s| s.episode);
        rows.dedup_by_key(|s| s.episode);
        let mut list = EpisodeList::with_total(rows.len());
        for (page, chunk) in rows.chunks(plx_data::metadata::EPISODE_PAGE).enumerate() {
            list.set_page(
                page,
                chunk
                    .iter()
                    .map(|s| Episode {
                        rk: format!("{}:e{}", season.rk, s.episode),
                        index: i64::from(s.episode),
                        season: season.index,
                        title: s.name.clone(),
                        thumb: s.image.clone(),
                        ..Episode::default()
                    })
                    .collect(),
            );
        }
        list
    }
}

/// The seasons a request could name, as the strip lists them.
pub(super) fn announced(page: &TitlePage) -> impl Iterator<Item = &plx_plex::plex::seerr::Season> {
    let specials = page.rules.specials;
    page.detail.seasons.iter().filter(move |s| (s.number > 0 || specials) && s.episodes > 0)
}

/// An actor (the part played) or a crew credit. The library keeps the two apart: only `Detail::cast`
/// feeds the hero's Starring line, and a crew credit's role is the job key the shelf translates.
fn cast_of(person: &plx_plex::plex::seerr::Person) -> Cast {
    Cast { tag: person.name.clone(), role: role_key(&person.role).to_string(), thumb: person.photo.clone(), id: i64::from(person.id), tag_key: String::new() }
}

fn extra_of(video: &plx_plex::plex::seerr::Video) -> Extra {
    Extra {
        rk: video.key.clone(),
        title: video.name.clone(),
        subtype: match video.kind {
            VideoKind::Trailer => "trailer",
            VideoKind::Teaser => "teaser",
            VideoKind::Clip => "clip",
            VideoKind::Featurette => "featurette",
            VideoKind::Other => "",
        }
        .into(),
        thumb: video.thumb(),
        ..Extra::default()
    }
}

/// The scores a title has, in the order the library page lists them: IMDb, the critics' tomato, the
/// audience, TMDB. A source the title lacks is left out.
fn ratings(scores: &Scores) -> Vec<Rating> {
    let mut out = Vec::with_capacity(5);
    let mut add = |art, value: f64, critic| out.push(Rating { art, value, critic });
    if let Some(imdb) = scores.imdb {
        add(RatingArt::Imdb, f64::from(imdb) / 10.0, true);
    }
    if let Some(critic) = scores.rt_critic {
        add(if critic >= RT_FRESH_FROM { RatingArt::TomatoFresh } else { RatingArt::TomatoRotten }, f64::from(critic) / 10.0, true);
    }
    if let Some(audience) = scores.rt_audience {
        add(if audience >= RT_FRESH_FROM { RatingArt::PopcornUpright } else { RatingArt::PopcornSpilled }, f64::from(audience) / 10.0, false);
    }
    if let Some(tmdb) = scores.tmdb {
        add(RatingArt::Tmdb, f64::from(tmdb) / 10.0, false);
    }
    if let Some(metacritic) = scores.metacritic {
        add(RatingArt::Metacritic, f64::from(metacritic) / 10.0, true);
    }
    out
}

fn stage_word(stage: Stage) -> &'static str {
    match stage {
        Stage::Released => msg::requests_life_released(),
        Stage::Returning => msg::requests_life_returning(),
        Stage::Ended => msg::requests_life_ended(),
        Stage::Canceled => msg::requests_life_canceled(),
        Stage::InProduction => msg::requests_life_in_production(),
        Stage::Planned => msg::requests_life_planned(),
    }
}

/// What a person did on the title: the part played, or the library's job key for a crew credit
/// (`Detail::credit_role` translates it; a show's creator is its "Writer", which is what the
/// hero's Created by line reads).
fn role_key(role: &Role) -> &str {
    match role {
        Role::Director => "Director",
        Role::Creator => "Writer",
        Role::Character(part) => part,
    }
}

/// A sum of dollars in the short form a facts grid wants: `$63M`, `$1.2B`.
fn money(dollars: u64) -> String {
    const K: u64 = 1_000;
    const M: u64 = 1_000_000;
    const B: u64 = 1_000_000_000;
    let tenths = |n: u64, unit: u64| {
        let t = n * 10 / unit;
        if t % 10 == 0 { format!("{}", t / 10) } else { format!("{}.{}", t / 10, t % 10) }
    };
    match dollars {
        d if d >= B => format!("${}B", tenths(d, B)),
        d if d >= M => format!("${}M", tenths(d, M)),
        d if d >= K => format!("${}K", tenths(d, K)),
        d => format!("${d}"),
    }
}

/// The Information column's rows past release, runtime and rating: a film's credits and money, a
/// series' makers and run.
fn facts(kind: Kind, info: &Info) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    let mut add = |label: &str, value: String| {
        if !value.is_empty() {
            rows.push((label.to_string(), value));
        }
    };
    let joined = |names: &[String]| names.join(", ");
    match kind {
        Kind::Movie => {
            add(msg::requests_director(), joined(&info.directors));
            add(msg::requests_writer(), joined(&info.writers));
            add(msg::requests_studio(), joined(&info.studios));
            add(msg::requests_budget(), if info.budget > 0 { money(info.budget) } else { String::new() });
            add(msg::requests_revenue(), if info.revenue > 0 { money(info.revenue) } else { String::new() });
        }
        Kind::Tv => {
            add(msg::requests_creator(), joined(&info.creators));
            add(msg::requests_network(), joined(&info.networks));
            add(msg::requests_studio(), joined(&info.studios));
        }
    }
    add(msg::requests_status(), info.stage.map_or(String::new(), |s| stage_word(s).to_string()));
    add(msg::sort_facts_audience_rating(), if info.score > 0 { format!("{}%", info.score) } else { String::new() });
    rows
}


impl DetailScreen {
    fn ask_app<H: ContentLike>(&self, cmd: RequestsCmd, fx: &mut Effects<'_, H>) {
        fx.push(Fx::App(AppFx::Requests(cmd)));
    }

    /// The app's answers to this page's asks, then the Discover side's frame work.
    pub(super) fn pump_replies<H: ContentLike>(
        &mut self,
        now: u32,
        dt: f32,
        meta: plx_data::metadata::MetadataView<'_>,
        fx: &mut Effects<'_, H>,
    ) {
        while let Ok(reply) = self.replies.try_recv() {
            match reply {
                RequestsReply::TrailerClip { source, kind, tmdb, clip } if self.provider.target == Some((kind, tmdb)) => match source {
                    TrailerSource::Plex => {
                        self.provider.plex = clip;
                        self.provider.plex_answered = true;
                    }
                    TrailerSource::Yattee => self.provider.youtube = clip,
                },
                other => {
                    if let Some(f) = self.foreign.as_mut() {
                        f.receive(other, now, fx);
                    }
                }
            }
        }
        let Some(f) = self.foreign.as_mut() else {
            self.ask_provider_for_owned(meta, fx);
            return;
        };
        let (dirty, moving) = f.tick(now, dt, fx);
        if moving {
            fx.note(plx_machine::present::PresentEvent::Motion);
        }
        if let Some((sid, rk)) = f.take_owned() {
            self.content(fx, ContentReq::Replace(ContentArg::Detail { sid, rk }));
            return;
        }
        let (kind, tmdb, loaded) = (f.kind(), f.tmdb(), f.loaded());
        if dirty {
            self.install_foreign(fx);
            fx.invalidate(Provenance::Landing(fx.from()));
        }
        // The id alone finds Plex's trailer, so it is looked for while the page's own details are
        // still on their way.
        if !self.provider.asked && plx_media::player::preview::enabled() {
            self.provider.asked = true;
            self.provider.target = Some((kind, tmdb));
            self.ask_clip(TrailerSource::Plex, fx);
        }
        if loaded && !self.provider.described {
            self.provider.described = true;
            let (name, year, videos) = self.foreign.as_ref().and_then(|f| f.about()).unwrap_or_default();
            self.provider.name = name;
            self.provider.year = year;
            self.provider.videos = videos;
        }
    }

    fn ask_clip<H: ContentLike>(&self, source: TrailerSource, fx: &mut Effects<'_, H>) {
        let Some((kind, tmdb)) = self.provider.target else { return };
        let cmd = RequestsCmd::TrailerClip {
            source,
            kind,
            tmdb,
            hex: self.provider.hex.clone(),
            title: self.provider.name.clone(),
            year: self.provider.year,
            videos: self.provider.videos.clone(),
            reply: self.reply_tx.clone(),
        };
        self.ask_app(cmd, fx);
    }

    /// Plex has no trailer for the title, or its own failed to play: ask for YouTube's through the
    /// viewer's Yattee Server.
    pub(super) fn ask_next_trailer_source<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        if self.provider.wants_youtube() {
            self.provider.youtube_asked = true;
            self.ask_clip(TrailerSource::Yattee, fx);
        }
    }

    /// A title the library holds, asked for Plex's trailer by its id in the plex.tv catalog and then
    /// YouTube's by its name: when it has no trailer of its own, or that one failed to play. Asked
    /// once, and only while the autoplay setting is on.
    fn ask_provider_for_owned<H: ContentLike>(&mut self, meta: plx_data::metadata::MetadataView<'_>, fx: &mut Effects<'_, H>) {
        if self.provider.asked {
            return;
        }
        let Some(d) = self.detail(meta) else { return };
        // a library trailer sharp enough to play, and not failed, is the one shown: the providers are
        // asked when it is too soft (below 720p), when the library has none, or once it has failed
        if let Some(own) = d.preview_trailer() {
            if !plx_media::player::preview::unusable(plx_media::route::item_sid(self.sid), &own.rk) {
                return;
            }
        }
        self.provider.asked = true;
        // a film or a show: an episode or a season has no trailer of its own to look for
        if !plx_media::player::preview::enabled() || !matches!(d.kind.as_str(), "movie" | "show") {
            return;
        }
        let kind = if d.is_show { Kind::Tv } else { Kind::Movie };
        self.provider.target = Some((kind, 0));
        self.provider.name = d.title.clone();
        self.provider.year = u32::try_from(d.year).unwrap_or(0);
        self.provider.described = true;
        if plx_plex::plex::catalog_hex_of_guid(&d.guid).is_none() {
            // Plex's catalog does not name the title, so it has no trailer to ask for.
            self.provider.plex_answered = true;
            return;
        }
        self.provider.hex = d.guid.rsplit('/').next().unwrap_or_default().to_string();
        self.ask_clip(TrailerSource::Plex, fx);
    }

    /// Put the page's `Detail` in the metadata store's current slot, where every library reader looks.
    fn install_foreign<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        let Some(d) = self.foreign.as_ref().and_then(|f| f.build()) else { return };
        self.sid = d.sid;
        fx.push(Fx::App(AppFx::Store(StoreId::Metadata, StoreCmd::Metadata(MetadataCmd::InstallExternal(Box::new(d))))));
    }

    /// Enter on a Discover title's page: it reads the title itself and never asks the library.
    pub(super) fn foreign_enter<H: ContentLike>(&mut self, meta: plx_data::metadata::MetadataView<'_>, fx: &mut Effects<'_, H>) -> bool {
        let missing = self.detail(meta).is_none();
        let Some(f) = self.foreign.as_mut() else { return false };
        f.start(fx);
        // Another page's item took the slot while this one was covered.
        if missing && f.loaded() {
            f.stale();
        }
        true
    }

    /// The viewer asked for season `index`: the library reads it from the server, a Discover title
    /// reads its stills.
    pub(super) fn load_season<H: ContentLike>(&mut self, index: usize, fx: &mut Effects<'_, H>) {
        match self.foreign.as_mut() {
            Some(f) => f.select_season(index, fx),
            None => fx.push(Fx::App(AppFx::Store(StoreId::Metadata, StoreCmd::Metadata(MetadataCmd::LoadSeason(index))))),
        }
    }

    /// Cover, suspend, leave and their returns.
    pub(super) fn foreign_visibility(&mut self, ev: &ScreenEvent<impl ContentLike>, now: u32) {
        let Some(f) = self.foreign.as_mut() else { return };
        match ev {
            ScreenEvent::Cover | ScreenEvent::Suspend | ScreenEvent::WillLeave(_) | ScreenEvent::Unmount => f.hide(),
            ScreenEvent::Uncover | ScreenEvent::Resume => f.show(now),
            _ => {}
        }
    }

    /// Input while the details sheet is open: UP and DOWN scroll its rows, OK and BACK close it, and
    /// nothing reaches the page underneath. `None` for what the page should still see (EXIT).
    pub(super) fn sheet_input<H: ContentLike>(&mut self, ev: &ScreenEvent<H>, now: u32, fx: &mut Effects<'_, H>) -> Option<Handled> {
        use plx_ui::consts::{classify_input, Key as K};
        let f = self.foreign.as_mut().filter(|f| f.sheet().is_open() || f.picker().is_some() || f.themes().is_some())?;
        let choosing = f.picker().is_some();
        let listing = f.themes().is_some();
        let mut picked = None;
        let handled = match ev {
            ScreenEvent::Input(input) => match &input.kind {
                InputKind::Key { key, sym, wcode, edge, .. } => {
                    let key = classify_input(*key, *sym, *wcode);
                    if !matches!(key, K::Ok | K::Up | K::Down | K::Left { .. } | K::Right { .. } | K::Back) {
                        return None;
                    }
                    match (key, *edge) {
                        (K::Up, Edge::Down | Edge::Repeat) if listing => f.themes.as_mut().map_or((), |list| list.step(false)),
                        (K::Down, Edge::Down | Edge::Repeat) if listing => f.themes.as_mut().map_or((), |list| list.step(true)),
                        (K::Back, Edge::Down) if listing => f.themes = None,
                        (K::Ok, Edge::Down) if listing => picked = f.press_themes(now),
                        (K::Up, Edge::Down | Edge::Repeat) if choosing => f.step_picker(false),
                        (K::Down, Edge::Down | Edge::Repeat) if choosing => f.step_picker(true),
                        (K::Back, Edge::Down) if choosing => f.close_picker(),
                        (K::Ok, Edge::Down) if choosing => f.press_picker(now, fx),
                        (K::Up, Edge::Down | Edge::Repeat) => {
                            f.sheet_mut().scroll(false);
                        }
                        (K::Down, Edge::Down | Edge::Repeat) => {
                            f.sheet_mut().scroll(true);
                        }
                        (K::Back, Edge::Down) => f.close_sheet(),
                        (K::Ok, Edge::Down) if f.sheet().press_closes(now) => f.close_sheet(),
                        _ => {}
                    }
                    fx.invalidate(Provenance::Input);
                    Some(Handled::Yes)
                }
                _ => Some(Handled::Yes),
            },
            ScreenEvent::Activate(_) | ScreenEvent::PressCommit(_) => {
                if listing {
                    picked = f.press_themes(now);
                    fx.invalidate(Provenance::Input);
                } else if choosing {
                    f.press_picker(now, fx);
                    fx.invalidate(Provenance::Input);
                } else if f.sheet().press_closes(now) {
                    f.close_sheet();
                    fx.invalidate(Provenance::Input);
                }
                Some(Handled::Yes)
            }
            _ => None,
        };
        if let Some((id, name)) = picked {
            self.content(fx, ContentReq::Push(ContentArg::RequestTheme { id, name }));
        }
        handled
    }

    /// OK on a control of a Discover title's page. True when the page answered it; what the library
    /// does with a file, a version or a watched mark does not apply to a title it does not hold.
    pub(super) fn activate_foreign<H: ContentLike>(
        &mut self,
        located: Option<super::Located>,
        anchor: Option<Rect>,
        now: u32,
        meta: plx_data::metadata::MetadataView<'_>,
        fx: &mut Effects<'_, H>,
    ) -> bool {
        use super::Located;
        if self.foreign.is_none() {
            return false;
        }
        match located {
            Some(Located::Hero(super::hero::HeroCtl::Info)) => {
                if let Some(f) = self.foreign.as_mut() {
                    f.open_sheet(anchor.unwrap_or(HERO_ANCHOR), now);
                }
                true
            }
            Some(Located::Hero(_)) => {
                if let Some(f) = self.foreign.as_mut() {
                    f.press_get(anchor.unwrap_or(HERO_ANCHOR), now, fx);
                }
                true
            }
            Some(Located::Extras(i)) => {
                let key = self.detail(meta).and_then(|d| d.extras.get(i)).map(|e| e.rk.clone());
                if let (Some(key), Some(f)) = (key, self.foreign.as_mut()) {
                    f.launch(key, fx);
                }
                true
            }
            Some(Located::Cast(i)) => {
                let person = self.detail(meta).and_then(|d| d.credit(i)).map(|c| c.id).filter(|&id| id > 0);
                if let Some(id) = person.and_then(|id| u32::try_from(id).ok()) {
                    self.content(fx, ContentReq::Push(ContentArg::RequestPerson { tmdb: id }));
                }
                true
            }
            Some(Located::About(n)) if n >= 2 => {
                let themes = self.detail(meta).and_then(|d| d.external.as_ref()).map(|e| e.themes.as_slice()).unwrap_or_default();
                if n - 2 < self.about_rows.theme_shown() {
                    if let Some((id, name)) = themes.get(n - 2).cloned() {
                        self.content(fx, ContentReq::Push(ContentArg::RequestTheme { id, name }));
                    }
                } else if let (Some(anchor), Some(f)) = (anchor, self.foreign.as_mut()) {
                    f.open_themes(themes, anchor, now);
                }
                true
            }
            // Episodes of a title that is not in the library cannot be played or opened.
            Some(Located::Episode(..)) => true,
            _ => false,
        }
    }

    /// The `(sid, rk)` `player::preview` keys this page's trailer facts on: the source being played,
    /// the first of the library's own trailer, Plex's clip and YouTube's that has not failed — the
    /// library trailer's rk (matching `note_refused_direct`, set from that same extra once the Load
    /// starts), a clip's own key — else the item (matching `note_no_extra`, which fires before any
    /// extra-specific session exists). The dwell gate checks `blocked` against this, or a refused
    /// trailer's cache entry is written under a key nothing ever looks up again.
    pub(super) fn preview_target(&self, meta: plx_data::metadata::MetadataView<'_>) -> (ServerId, String) {
        match self.preview_source(meta) {
            Some(PreviewSource::Local(extra)) => (self.sid, extra.rk.clone()),
            Some(PreviewSource::Clip(key, _)) => (ServerId::UNSET, key),
            None => (self.sid, self.rk.clone()),
        }
    }

    /// The failed band, over a page that has nothing to show.
    pub(super) fn foreign_failure(&self) -> Option<SeerrError> {
        self.foreign.as_ref().and_then(|f| f.failure())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_reads_short() {
        assert_eq!(money(63_000_000), "$63M");
        assert_eq!(money(463_517_383), "$463.5M");
        assert_eq!(money(1_200_000_000), "$1.2B");
        assert_eq!(money(950), "$950");
        assert_eq!(money(12_000), "$12K");
    }

    #[test]
    fn scores_keep_the_libraries_order_and_marks() {
        let r = ratings(&Scores { imdb: Some(78), rt_critic: Some(59), rt_audience: Some(91), tmdb: Some(74), metacritic: Some(73) });
        let arts: Vec<_> = r.iter().map(|r| r.art).collect();
        assert_eq!(arts, [RatingArt::Imdb, RatingArt::TomatoRotten, RatingArt::PopcornUpright, RatingArt::Tmdb, RatingArt::Metacritic]);
        assert!((r[0].value - 7.8).abs() < 1e-9 && (r[1].value - 5.9).abs() < 1e-9);
        assert!(ratings(&Scores::default()).is_empty());
    }

    #[test]
    fn a_title_with_an_id_is_filed_by_it_and_one_without_by_its_name_and_year() {
        assert_eq!(clip_key(Kind::Movie, 603, "The Matrix", 1999), clip_key(Kind::Movie, 603, "Other", 0));
        assert_ne!(clip_key(Kind::Movie, 0, "Heat", 1995), clip_key(Kind::Movie, 0, "Heat", 2013));
        assert_ne!(clip_key(Kind::Movie, 0, "Heat", 1995), clip_key(Kind::Tv, 0, "Heat", 1995));
    }

    #[test]
    fn a_source_that_fails_to_load_hands_over_to_the_next_and_only_it_is_skipped() {
        use plx_media::player::preview as pv;
        let _serial = plx_base::testlock::serial();
        pv::reset_for_test();
        let clip = |master: &str| Clip { title: "Stigmata".into(), master: master.into(), split: None };
        let mut p = Provider { described: true, ..Provider::found(10307, clip("https://plex/master.m3u8")) };
        let plex_key = clip_key(Kind::Movie, 10307, "", 0);
        let yattee_key = format!("{plex_key}:yattee");
        // Plex's is first; with YouTube's found as well it is still the one played
        p.youtube = Some(clip("https://yattee/stream.mp4"));
        assert_eq!(p.current().map(|(k, _)| k), Some(plex_key.clone()));
        assert!(!p.plex_failed() && !p.wants_youtube());

        // its Load fails: only its own key is refused, the page moves to YouTube's
        assert_eq!(pv::request_start(ServerId::UNSET, &plex_key, 0), pv::Start::Accepted);
        pv::note_admitted();
        pv::note_failed(601);
        assert!(pv::blocked(ServerId::UNSET, &plex_key) && p.plex_failed());
        assert!(p.wants_youtube(), "Plex's failed: YouTube's is asked for");
        assert!(!pv::blocked(ServerId::UNSET, &yattee_key));
        assert_eq!(p.current().map(|(k, _)| k), Some(yattee_key.clone()));

        // once that fails too nothing is left: the last stays and is refused, so nothing more starts
        assert_eq!(pv::request_start(ServerId::UNSET, &yattee_key, 0), pv::Start::Accepted);
        pv::note_admitted();
        pv::note_failed(601);
        assert_eq!(p.current().map(|(k, _)| k), Some(yattee_key.clone()));
        assert!(pv::blocked(ServerId::UNSET, &yattee_key));

        // a title Plex has no trailer for goes straight to YouTube's
        p.plex = None;
        assert_eq!(p.clips().map(|(k, _)| k).collect::<Vec<_>>(), [yattee_key]);
        pv::reset_for_test();
    }

    /// Plex's trailer is asked for before the title's own details are in, so its answer can come first.
    #[test]
    fn youtube_is_asked_once_when_plex_has_none_and_the_title_is_known() {
        let mut p = Provider { target: Some((Kind::Movie, 7)), asked: true, ..Default::default() };
        assert!(!p.wants_youtube(), "Plex has not answered");
        p.plex_answered = true;
        assert!(!p.wants_youtube(), "there is no name to look for yet");
        p.described = true;
        assert!(p.wants_youtube());
        p.youtube_asked = true;
        assert!(!p.wants_youtube());
    }

    #[test]
    fn a_soft_library_trailer_gives_way_to_the_sharp_youtube_pair_and_all_soft_means_no_trailer() {
        use super::super::choose_source;
        use plx_data::metadata::{Detail, Extra};
        let iva = |rk: &str, width, height| Extra {
            rk: rk.into(),
            subtype: "trailer".into(),
            part: "/services/iva/assets/1/video.mp4?fmt=4&bitrate=2500".into(),
            width,
            height,
            ..Default::default()
        };
        let clip = Clip { title: "Lake Mungo".into(), master: "http://127.0.0.1:9/pair".into(), split: None };
        let yattee = || Some(("trailer:0:1:yattee".to_string(), &clip));
        let key_of = |s: Option<PreviewSource<'_>>| match s {
            Some(PreviewSource::Clip(key, _)) => key,
            Some(PreviewSource::Local(e)) => format!("local {}", e.rk),
            None => "none".into(),
        };

        let soft = Detail { extras: vec![iva("23373", 640, 360)], ..Default::default() };
        fn local(d: &Detail) -> Option<(&Extra, bool)> {
            d.preview_trailer().map(|e| (e, false))
        }
        assert_eq!(key_of(choose_source(local(&soft), yattee())), "trailer:0:1:yattee", "360p library trailer, 1080p pair available");
        assert_eq!(key_of(choose_source(local(&soft), None)), "none", "nothing sharp at all: the art stays");

        let sharp = Detail { extras: vec![iva("23373", 1920, 1080)], ..Default::default() };
        assert_eq!(key_of(choose_source(local(&sharp), yattee())), "local 23373");
        let failed = sharp.preview_trailer().map(|e| (e, true));
        assert_eq!(key_of(choose_source(failed, yattee())), "trailer:0:1:yattee", "a library trailer that failed hands over");
        assert_eq!(key_of(choose_source(failed, None)), "local 23373", "with nothing else, the machine refuses it");
    }
}
