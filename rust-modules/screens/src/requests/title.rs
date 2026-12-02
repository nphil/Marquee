//! One title's artwork, credits, synopsis and actions. Requests and progress never wait on the frame.
mod download;
mod facts;
mod hero_trailer;
mod paint;
mod shelves;
mod themes;

use std::borrow::Cow;
use std::sync::mpsc::{channel, Receiver, Sender};

use super::{about, progress_text};
use crate::registry::{AppFx, ContentArg, ContentLike, ContentReq, PageMemory, RequestsCmd, RequestsReply, TitlePage};
use plx_machine::machine::{Canon, Cx, Delivery, Edge, Effects, EntryId, Fx, GroupId, Handled, InputKind, Key, LogicalState, Machine, Tick};
use plx_machine::present::{PresentEvent, Provenance};
use plx_platform::i18n::msg;
use plx_plex::plex::progress::{self, Snapshot, Tracker};
use plx_plex::plex::seerr::{tmdb_image, Ask, Keyword, Kind, SeerrError};
use plx_ui::cards::{CardEvent, Kind as Section, RowStyle, SectionSpec, Stack, StackEvent, StackPage};
use plx_ui::consts::{MARGIN_X, SCR_W, UNDER_LABEL_AIR};
use plx_ui::prose_scroll::{self, ProseScroll};
use plx_ui::screen::{AxisMask, Dir, DrawFrame, EdgeRule, ElemKind, Enter, FocusSource, FocusTarget, GroupKind, GroupSpec, HitSource, Link, RenderStrategy, Screen, ScreenEvent, Seat};
use plx_ui::theme;
use plx_ui::widgets::{StatusKind, StatusOverlay};
use plx_ui::{Env, Rect, View};

/// A page of the overview is at most this many lines tall.
const ABOUT_LINES: usize = 12;

const PLAY: u32 = 1;
const REQUEST: u32 = 2;
const ABOUT: u32 = 4;
const HERO_READ: u32 = 5;
const DETAILS: u32 = 6;
// Separate the focus identifiers by more entries than a Seerr response can carry.
const SEASON: u32 = 1 << 24;
const CAST: u32 = 2 << 24;
const VIDEO: u32 = 3 << 24;
const STILL: u32 = 4 << 24;
const THEME: u32 = 5 << 24;

/// Is `elem` one of the hero's own (its actions), rather than a row below it?
fn in_hero(elem: u32) -> bool { elem != ABOUT && elem < SEASON }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sec { Hero, Themes, About, Seasons, Cast, Videos, Episodes }

impl Sec {
    const ALL: [Self; 7] = [Self::Hero, Self::Themes, Self::About, Self::Seasons, Self::Cast, Self::Videos, Self::Episodes];
    fn group(self) -> GroupId { GroupId(0x5254_0000 + self as u32) }
    fn style(self) -> &'static RowStyle {
        match self {
            Self::Seasons => &RowStyle::HOME,
            Self::Cast => &RowStyle::CAST,
            _ => &RowStyle::EPISODE,
        }
    }
}

impl facts::Act {
    fn elem(self) -> Option<u32> {
        match self {
            Self::Play => Some(PLAY),
            Self::Request => Some(REQUEST),
            Self::Status | Self::Flight => None,
            Self::Details => Some(DETAILS),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sent { Idle, Sending, Done, Failed(SeerrError) }

enum Load { Loading, Ready(Box<Ready>), Failed(SeerrError) }

struct Ready {
    page: TitlePage,
    ask: Ask,
    actions: Vec<facts::Action>,
    backdrop: String,
    length: String,
    stage: &'static str,
    facts: Vec<facts::Fact>,
    show_tagline: bool,
    about_flow: about::AboutFlow,
    seasons: Vec<shelves::Card>,
    cast: Vec<shelves::Card>,
    videos: Vec<shelves::Card>,
    /// The keywords that fit the Themes row, first to last.
    themes: Vec<themes::Chip>,
    /// The scores with their marks, once they are known.
    scores: Vec<plx_ui::widgets::ScoreChip>,
}

impl Ready {
    fn new(page: TitlePage, ask: Ask, picked: &[u32], sending: bool, flight: download::Flight, measure: &dyn plx_machine::machine::Measure) -> Self {
        let poster = tmdb_image(&page.detail.title.poster, "w342");
        let backdrop = tmdb_image(&page.detail.title.backdrop, "w1280");
        let seasons = facts::announced(&page).enumerate()
            .map(|(i, s)| shelves::season(s, &page, &poster, i)).collect();
        let overview = page.detail.title.overview.trim();
        let tagline = page.detail.info.tagline.trim();
        let show_tagline = !tagline.is_empty() && !tagline.split_whitespace().eq(overview.split_whitespace());
        let about_flow = about::AboutFlow::new(overview, ABOUT_LINES, measure);
        Self {
            actions: facts::actions(&page, picked, sending, flight),
            length: facts::length(&page),
            stage: page.detail.info.stage.map_or("", facts::stage_word),
            facts: facts::about_facts(&page),
            cast: shelves::cast(&page), videos: shelves::videos(&page),
            themes: themes::chips(&page.detail.keywords, measure),
            show_tagline, about_flow,
            scores: Vec::new(), page, ask, backdrop, seasons,
        }
    }

    fn about(&self) -> bool { !self.facts.is_empty() || self.about_overview().is_some() }

    fn about_overview(&self) -> Option<&str> {
        let text = self.page.detail.title.overview.trim();
        (!text.is_empty()).then_some(text)
    }

    /// The keyword behind chip `n`: the chips are the leading keywords of the title.
    fn theme(&self, n: usize) -> Option<&Keyword> {
        self.page.detail.keywords.get(..self.themes.len())?.get(n)
    }
}

pub struct TitleScreen {
    entry: EntryId,
    kind: Kind,
    tmdb: u32,
    stack: Stack<Sec>,
    revision: u64,
    about_scroll: ProseScroll,
    tx: Sender<RequestsReply>,
    inbox: Receiver<RequestsReply>,
    load: Load,
    sent: Sent,
    picked: Vec<u32>,
    stills: Vec<shelves::Card>,
    /// The YouTube launch of a Videos tile, which Plex's own trailer does not replace.
    trailer_pending: bool,
    trailer_failed: bool,
    trailer: hero_trailer::HeroTrailer,
    tracker: Tracker,
    progress_at: u32,
    snapshot: Option<Snapshot>,
    progress: Option<progress_text::Lines>,
    season_progress: Vec<(u32, shelves::SeasonProgress)>,
    /// What the Download button says, from the progress stage.
    flight: download::Flight,
    /// How far the button is filled.
    fill: download::Fill,
    /// The details sheet and the rows it shows while open; nothing is built for it while closed.
    sheet: download::Sheet,
    sheet_lines: Vec<download::Line>,
    visible: bool,
    scores: Vec<plx_ui::widgets::ScoreChip>,
}

impl TitleScreen {
    pub fn new(entry: EntryId, kind: Kind, tmdb: u32) -> Self {
        let (tx, inbox) = channel();
        Self {
            entry, kind, tmdb, stack: Stack::new(entry).reveal_on_move(true), revision: 0, tx, inbox,
            about_scroll: ProseScroll::new(),
            load: Load::Loading, sent: Sent::Idle, picked: Vec::new(), stills: Vec::new(),
            trailer_pending: false, trailer_failed: false, trailer: hero_trailer::HeroTrailer::new(),
            tracker: Tracker::new(progress::Key { kind, tmdb }, entry.0), progress_at: 0,
            snapshot: None, progress: None, season_progress: Vec::new(),
            flight: download::Flight::None, fill: download::Fill::default(), sheet: download::Sheet::default(), sheet_lines: Vec::new(),
            visible: true, scores: Vec::new(),
        }
    }

    fn ready(&self) -> Option<&Ready> {
        match &self.load { Load::Ready(r) => Some(r), _ => None }
    }
    fn picker(&self) -> bool {
        self.ready().is_some_and(|r| r.page.rules.partial && matches!(r.ask, Ask::Seasons(_)))
    }
    fn actions(&self) -> &[facts::Action] { self.ready().map_or(&[], |r| &r.actions) }
    fn themes(&self) -> &[themes::Chip] { self.ready().map_or(&[], |r| &r.themes) }
    fn cards_of(&self, k: Sec) -> Option<shelves::Cards<'_>> {
        let ready = self.ready()?;
        let art = ready.page.art;
        let cards = match k {
            Sec::Seasons if self.picker() || !self.season_progress.is_empty() => &ready.seasons,
            Sec::Cast if art.is_some() => &ready.cast,
            Sec::Videos if art.is_some() => &ready.videos,
            Sec::Episodes if art.is_some() => &self.stills,
            _ => return None,
        };
        (!cards.is_empty()).then_some(shelves::Cards { screen: self, sid: art.map(|s| s.raw()), cards, which: k })
    }
    fn focus_sections(&self) -> impl Iterator<Item = Sec> + '_ {
        Sec::ALL.into_iter().filter(|k| match k {
            Sec::Hero => self.ready().is_some(),
            Sec::Themes => !self.themes().is_empty(),
            Sec::About => self.ready().is_some_and(Ready::about),
            _ => self.cards_of(*k).is_some(),
        })
    }
    fn ask<H: ContentLike>(&self, cmd: RequestsCmd, fx: &mut Effects<'_, H>) { fx.push(Fx::App(AppFx::Requests(cmd))); }
    fn read<H: ContentLike>(&self, fx: &mut Effects<'_, H>) {
        self.ask(RequestsCmd::Detail { kind: self.kind, tmdb: self.tmdb, reply: self.tx.clone() }, fx);
    }

    fn relabel_actions(&mut self) {
        if let Load::Ready(ready) = &mut self.load {
            if let Some(action) = ready.actions.iter_mut().find(|a| a.act == facts::Act::Request) {
                let empty_picker = ready.page.rules.partial && matches!(ready.ask, Ask::Seasons(_)) && self.picked.is_empty();
                action.enabled = !matches!(self.sent, Sent::Sending | Sent::Done) && !empty_picker;
            }
        }
    }
    fn read_stills<H: ContentLike>(&self, page: &TitlePage, fx: &mut Effects<'_, H>) {
        if self.kind != Kind::Tv || page.art.is_none() { return; }
        let aired = page.detail.seasons.iter().filter(|s| s.number > 0 && s.episodes > 0).map(|s| s.number);
        if let Some(first) = aired.clone().min() {
            let mut seasons = vec![first];
            if let Some(last) = aired.max().filter(|n| *n != first) { seasons.push(last); }
            self.ask(RequestsCmd::Stills { tmdb: self.tmdb, seasons, reply: self.tx.clone() }, fx);
        }
    }
    fn progress_readout(&mut self) -> bool {
        let snapshot = self.tracker.snapshot();
        self.apply(snapshot)
    }
    /// Take what the sources now say: the headline, the seasons, the button's label and fill, and the
    /// sheet's rows while it is open. True when anything on screen may differ.
    fn apply(&mut self, snapshot: Snapshot) -> bool {
        if self.snapshot.as_ref() == Some(&snapshot) { return false; }
        let was_empty = self.season_progress.is_empty();
        self.progress = progress_text::lines(&snapshot, self.kind);
        self.season_progress = snapshot.seasons.iter().map(|row| (row.number, shelves::SeasonProgress::new(row))).collect();
        if was_empty != self.season_progress.is_empty() { self.revision += 1; }
        let flight = download::flight(snapshot.stage);
        if flight == download::Flight::Active { self.fill.aim(&snapshot); } else { self.fill.clear(); }
        if flight != self.flight {
            self.flight = flight;
            self.rebuild_actions();
        }
        if self.sheet.is_open() { self.sheet_lines = download::lines(&snapshot, self.kind); }
        self.snapshot = Some(snapshot);
        true
    }
    /// The hero's actions again, for a new flight state: the focus order may change with them.
    fn rebuild_actions(&mut self) {
        let (flight, disabled) = (self.flight, matches!(self.sent, Sent::Sending | Sent::Done));
        if let Load::Ready(ready) = &mut self.load {
            ready.actions = facts::actions(&ready.page, &self.picked, disabled, flight);
            self.revision += 1;
        }
    }
    /// The page is covered, suspended or leaving: nothing is asked and nothing stays open over it.
    fn hide(&mut self) {
        self.visible = false;
        self.tracker.hide();
        self.close_sheet();
    }
    fn open_sheet(&mut self, now: u32) {
        let Some(snapshot) = &self.snapshot else { return };
        self.sheet_lines = download::lines(snapshot, self.kind);
        self.sheet.open(now);
    }
    fn close_sheet(&mut self) {
        self.sheet.close();
        self.sheet_lines = Vec::new();
    }
    fn receive<H: ContentLike>(&mut self, reply: RequestsReply, now: u32, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> bool {
        match reply {
            RequestsReply::Detail { kind, tmdb, result } if kind == self.kind && tmdb == self.tmdb => {
                match result {
                    Ok(page) => {
                        let first = self.ready().is_none();
                        let ask = page.detail.ask(page.rules);
                        match &ask {
                            Ask::Seasons(free) if first => self.picked.clone_from(free),
                            Ask::Seasons(free) => self.picked.retain(|n| free.contains(n)),
                            _ => self.picked.clear(),
                        }
                        self.picked.sort_unstable();
                        if first {
                            self.read_stills(&page, fx);
                            self.ask(RequestsCmd::Scores { kind: self.kind, tmdb: self.tmdb, reply: self.tx.clone() }, fx);
                            if plx_media::player::preview::enabled() && self.trailer.wants_clip() {
                                self.ask(RequestsCmd::TrailerClip { kind: self.kind, tmdb: self.tmdb, reply: self.tx.clone() }, fx);
                            }
                        }
                        let disabled = matches!(self.sent, Sent::Sending | Sent::Done);
                        let mut ready = Ready::new(page, ask, &self.picked, disabled, self.flight, cx.measure);
                        ready.scores.clone_from(&self.scores);
                        if ready.about_flow.pages == 1 {
                            self.about_scroll = ProseScroll::new();
                        } else {
                            self.about_scroll.page = self.about_scroll.page.min(ready.about_flow.pages);
                        }
                        self.load = Load::Ready(Box::new(ready));
                        self.revision += 1;
                    }
                    Err(error) if self.ready().is_none() => self.load = Load::Failed(error),
                    Err(_) => return false,
                }
                true
            }
            RequestsReply::Requested { kind, tmdb, result } if kind == self.kind && tmdb == self.tmdb => {
                self.sent = match result { Ok(()) => Sent::Done, Err(e) => Sent::Failed(e) };
                self.relabel_actions();
                if result.is_ok() && self.visible {
                    self.tracker.hide();
                    self.tracker.show(now);
                }
                if matches!(result, Ok(()) | Err(SeerrError::AlreadyRequested)) { self.read(fx); }
                true
            }
            RequestsReply::Stills { tmdb, result: Ok(stills) } if tmdb == self.tmdb => {
                self.stills = shelves::stills(stills);
                self.revision += 1;
                true
            }
            RequestsReply::Scores { kind, tmdb, scores } if kind == self.kind && tmdb == self.tmdb => {
                self.scores = super::taste::chips(&scores);
                if let Load::Ready(ready) = &mut self.load {
                    ready.scores.clone_from(&self.scores);
                }
                self.revision += 1;
                true
            }
            RequestsReply::TrailerClip { kind, tmdb, clip } if kind == self.kind && tmdb == self.tmdb => {
                self.trailer.found(clip);
                false
            }
            RequestsReply::Trailer { opened } => {
                self.trailer_pending = false;
                self.trailer_failed = !opened;
                true
            }
            RequestsReply::Progress { gen, step, outcome } => {
                self.tracker.land(gen, step, outcome) && self.progress_readout()
            }
            _ => false,
        }
    }
    fn scroll_about<H: ContentLike>(&mut self, key: Key, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> bool {
        if !cx.focus.current.is_some_and(|k| k.entry == self.entry && k.elem == ABOUT) {
            return false;
        }
        let Some(ready) = self.ready() else { return false };
        let page = self.about_scroll.page;
        self.about_scroll.page = match key {
            Key::Down if page < ready.about_flow.pages => page + 1,
            Key::Up if page > 1 => page - 1,
            // At either end the same direction continues through the title's normal focus order.
            _ => return false,
        };
        fx.invalidate(Provenance::Input);
        true
    }

    fn tick_about(&mut self, t: Tick) {
        let Some(flow) = self.ready().map(|r| r.about_flow).filter(|f| f.pages > 1) else { return };
        let scroll = &mut self.about_scroll;
        let want = prose_scroll::scroll_at(scroll.page, flow.max_scroll, about::STEP);
        if scroll.scroll.pos != want || scroll.scroll.vel != 0.0 {
            scroll.follow(t.dt(), flow.max_scroll, flow.pages, about::STEP, "request_title.about");
            scroll.scroll.land_if_still(want, t.dt());
        }
    }
    fn tick<H: ContentLike>(&mut self, t: Tick, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> bool {
        let first = self.ready().is_none();
        let mut changed = false;
        while let Ok(reply) = self.inbox.try_recv() { changed |= self.receive(reply, t.ms, cx, fx); }
        if let Some(order) = self.tracker.advance(t.ms) {
            self.ask(RequestsCmd::Progress { order, reply: self.tx.clone() }, fx);
        }
        if self.visible && t.ms.wrapping_sub(self.progress_at) >= 1_000 {
            self.progress_at = t.ms;
            changed |= self.progress_readout();
        }
        if changed { fx.invalidate(Provenance::Landing(fx.from())); }
        // The fill and the sheet's rows ask for frames only while they are moving.
        let filled = self.fill.step(t.dt());
        let scrolled = self.sheet.step(t.dt(), &self.sheet_lines);
        if filled || scrolled { fx.note(PresentEvent::Motion); }
        first && self.ready().is_some()
    }
    fn trailer_key(&self) -> String { format!("trailer:{}:{}", self.kind as u32, self.tmdb) }

    /// Focus is on the hero: its actions, not a row below it.
    fn on_hero<H: ContentLike>(&self, cx: &Cx<'_, H>) -> bool {
        cx.focus.current.is_some_and(|key| key.entry == self.entry && in_hero(key.elem))
    }

    fn content<H: ContentLike>(&self, req: ContentReq, fx: &mut Effects<'_, H>) { fx.push(Fx::App(AppFx::Content(req))); }

    /// Ask the preview machine to play or stop the hero trailer, as the page's own state calls for.
    fn tick_trailer<H: ContentLike>(&mut self, t: Tick, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) {
        if self.ready().is_none() { return; }
        let key = self.trailer_key();
        let active = self.visible && self.on_hero(cx);
        let frame = hero_trailer::Frame {
            dt: t.dt(),
            active,
            view: plx_media::player::preview::view(),
            occupies: plx_media::player::preview::occupies(),
            blocked: active && plx_media::player::preview::blocked(plx_plex::plex::ServerId::UNSET, &key),
        };
        let out = self.trailer.step(&frame);
        match out.act {
            hero_trailer::Act::Start(clip) => self.content(ContentReq::PreviewClip { key, master: clip.master, title: clip.title }, fx),
            hero_trailer::Act::Stop => self.content(ContentReq::PreviewStop, fx),
            hero_trailer::Act::None => {}
        }
        if out.motion { fx.note(PresentEvent::Motion); }
    }

    /// Back to the blended trailer; a trailer paused in full screen resumes, as nothing else on the
    /// page could start it again.
    fn collapse_trailer<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        if self.trailer.collapse() {
            self.content(ContentReq::PreviewTransport(Some(true)), fx);
            fx.invalidate(Provenance::Input);
        }
    }

    /// Input while the trailer is full screen: only the trailer's own keys do anything, and nothing
    /// reaches the controls underneath. `None` for what the page should still see (EXIT).
    fn full_screen_input<H: ContentLike>(&mut self, ev: &ScreenEvent<H>, fx: &mut Effects<'_, H>) -> Option<Handled> {
        use plx_ui::consts::{classify_input, Key as K};
        match ev {
            ScreenEvent::Input(input) => match &input.kind {
                InputKind::Key { key, sym, wcode, edge, .. } => {
                    let key = classify_input(*key, *sym, *wcode);
                    // EXIT, STOP and pointer notices are not the trailer's to swallow.
                    if !matches!(key, K::Play | K::Pause | K::PlayPause | K::Ok | K::Up | K::Left { .. } | K::Right { .. } | K::Down | K::Back) {
                        return None;
                    }
                    if *edge == Edge::Down {
                        match key {
                            K::Play => self.content(ContentReq::PreviewTransport(Some(true)), fx),
                            K::Pause => self.content(ContentReq::PreviewTransport(Some(false)), fx),
                            K::PlayPause | K::Ok => self.content(ContentReq::PreviewTransport(None), fx),
                            K::Down | K::Back => self.collapse_trailer(fx),
                            // A clip from Plex's CDN has no position to scrub, and no transport
                            // is drawn: the rest only keeps focus off the controls underneath.
                            _ => {}
                        }
                    }
                    Some(Handled::Yes)
                }
                _ => Some(Handled::Yes),
            },
            ScreenEvent::Activate(_) | ScreenEvent::PressCommit(_) => Some(Handled::Yes),
            _ => None,
        }
    }

    /// Input while the details sheet is open: UP and DOWN scroll its rows, OK and BACK close it, and
    /// nothing reaches the page underneath. `None` for what the page should still see (EXIT).
    fn sheet_input<H: ContentLike>(&mut self, ev: &ScreenEvent<H>, now: u32, fx: &mut Effects<'_, H>) -> Option<Handled> {
        use plx_ui::consts::{classify_input, Key as K};
        match ev {
            ScreenEvent::Input(input) => match &input.kind {
                InputKind::Key { key, sym, wcode, edge, .. } => {
                    let key = classify_input(*key, *sym, *wcode);
                    if !matches!(key, K::Ok | K::Up | K::Down | K::Left { .. } | K::Right { .. } | K::Back) { return None; }
                    match (key, *edge) {
                        (K::Up, Edge::Down | Edge::Repeat) => self.sheet.scroll(false, &self.sheet_lines),
                        (K::Down, Edge::Down | Edge::Repeat) => self.sheet.scroll(true, &self.sheet_lines),
                        (K::Back, Edge::Down) => self.close_sheet(),
                        (K::Ok, Edge::Down) if self.sheet.press_closes(now) => self.close_sheet(),
                        _ => {}
                    }
                    fx.invalidate(Provenance::Input);
                    Some(Handled::Yes)
                }
                _ => Some(Handled::Yes),
            },
            ScreenEvent::Activate(_) | ScreenEvent::PressCommit(_) => {
                if self.sheet.press_closes(now) { self.close_sheet(); fx.invalidate(Provenance::Input); }
                Some(Handled::Yes)
            }
            _ => None,
        }
    }

    fn launch<H: ContentLike>(&mut self, key: String, fx: &mut Effects<'_, H>) {
        if !self.trailer_pending {
            self.trailer_pending = true;
            self.trailer_failed = false;
            self.ask(RequestsCmd::Trailer { video: key, reply: self.tx.clone() }, fx);
            fx.invalidate(Provenance::Input);
        }
    }
    fn activate<H: ContentLike>(&mut self, elem: u32, now: u32, fx: &mut Effects<'_, H>) -> Handled {
        let Some(ready) = self.ready() else { return Handled::Yes };
        match elem {
            PLAY => {
                if let Some((sid, rk)) = &ready.page.plex {
                    fx.push(Fx::App(AppFx::Content(ContentReq::Push(ContentArg::Detail { sid: *sid, rk: rk.clone() }))));
                }
            }
            REQUEST if !matches!(self.sent, Sent::Sending | Sent::Done) => {
                let seasons = match &ready.ask {
                    Ask::Movie => Vec::new(),
                    Ask::Seasons(_) if self.picker() => self.picked.clone(),
                    Ask::Seasons(free) => free.clone(),
                    _ => return Handled::Yes,
                };
                if self.kind == Kind::Tv && seasons.is_empty() { return Handled::Yes; }
                self.sent = Sent::Sending;
                self.relabel_actions();
                self.ask(RequestsCmd::Request { kind: self.kind, tmdb: self.tmdb, seasons, reply: self.tx.clone() }, fx);
                fx.invalidate(Provenance::Input);
            }
            SEASON..CAST if self.picker() && !matches!(self.sent, Sent::Sending | Sent::Done) => {
                let Some(season) = facts::announced(&ready.page).nth((elem - SEASON) as usize) else { return Handled::Yes };
                let n = season.number;
                if !matches!(&ready.ask, Ask::Seasons(free) if free.contains(&n)) { return Handled::Yes; }
                match self.picked.binary_search(&n) {
                    Ok(i) => { self.picked.remove(i); }
                    Err(i) => self.picked.insert(i, n),
                }
                self.relabel_actions();
                fx.invalidate(Provenance::Input);
            }
            DETAILS => {
                self.open_sheet(now);
                fx.invalidate(Provenance::Input);
            }
            VIDEO..STILL if ready.page.art.is_some() => {
                if let Some(video) = ready.page.detail.info.videos.get((elem - VIDEO) as usize) { self.launch(video.key.clone(), fx); }
            }
            CAST..VIDEO if ready.page.art.is_some() => {
                // A cast bubble with no TMDB id has no page to open.
                let person = ready.page.detail.info.people.get((elem - CAST) as usize).filter(|p| p.id != 0);
                if let Some(person) = person {
                    fx.push(Fx::App(AppFx::Content(ContentReq::Push(ContentArg::RequestPerson { tmdb: person.id }))));
                }
            }
            THEME.. => {
                if let Some(keyword) = ready.theme((elem - THEME) as usize) {
                    fx.push(Fx::App(AppFx::Content(ContentReq::Push(ContentArg::RequestTheme { id: keyword.id, name: keyword.name.clone() }))));
                }
            }
            _ => {}
        }
        Handled::Yes
    }

    fn stack_on<H: ContentLike>(&mut self, ev: &ScreenEvent<H>, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Option<StackEvent<Sec, u32>> {
        let mut stack = std::mem::replace(&mut self.stack, Stack::new(self.entry));
        let result = stack.on(self, ev, cx, fx);
        self.stack = stack;
        result
    }
    fn view<H: ContentLike>(&self) -> impl plx_ui::screen::Focusable<H> + '_ { self.stack.view(self) }
}

impl<H: ContentLike> Machine<H> for TitleScreen {
    type Ev = ScreenEvent<H>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        let first = if let ScreenEvent::Tick(t) = ev {
            let first = self.tick(*t, cx, fx);
            self.tick_about(*t);
            self.tick_trailer(*t, cx, fx);
            first
        } else { false };
        if self.trailer.promoted() {
            if let Some(handled) = self.full_screen_input(ev, fx) { return handled; }
        }
        if self.sheet.is_open() {
            if let Some(handled) = self.sheet_input(ev, cx.tick.ms, fx) { return handled; }
        }
        let stack = self.stack_on(ev, cx, fx);
        if first {
            if let Some(k) = self.focus_sections().next() {
                fx.push(Fx::Deliver(fx.from(), Delivery::Screen(ScreenEvent::Enter(Enter::Fresh { focus: FocusTarget::FirstInGroup(k.group()) }))));
            }
        }
        match ev {
            ScreenEvent::Mount => self.read(fx),
            ScreenEvent::Cover | ScreenEvent::Suspend | ScreenEvent::WillLeave(_) | ScreenEvent::Unmount => {
                self.hide();
                if self.trailer.hidden() { self.content(ContentReq::PreviewStop, fx); }
            }
            ScreenEvent::Uncover | ScreenEvent::Resume => {
                self.visible = true;
                self.tracker.show(cx.tick.ms);
            }
            ScreenEvent::Tick(_) | ScreenEvent::Enter(_) | ScreenEvent::FocusMoved { .. } => {}
            ScreenEvent::Activate(elem) => return self.activate(*elem, cx.tick.ms, fx),
            ScreenEvent::PressCommit(_) => {
                if let Some(StackEvent::Card(_, CardEvent::Activate(elem))) = stack { return self.activate(elem, cx.tick.ms, fx); }
                if let Some(key) = cx.focus.current { return self.activate(key.elem, cx.tick.ms, fx); }
            }
            ScreenEvent::Input(plx_machine::machine::InputEvent {
                kind: InputKind::Key { key: key @ (Key::Up | Key::Down), edge: Edge::Down | Edge::Repeat, .. }, ..
            }) => {
                if *key == Key::Up && self.trailer.can_promote() && self.on_hero(cx) {
                    // Nothing sits above the hero but the page's own header: UP with a trailer
                    // playing takes it full screen instead.
                    self.trailer.promote();
                    fx.invalidate(Provenance::Input);
                } else if !self.scroll_about(*key, cx, fx) {
                    return Handled::No;
                }
            }
            ScreenEvent::Input(input) if matches!(input.kind, InputKind::Key { key: Key::Back, edge: Edge::Down, .. }) => {
                self.hide();
                if self.trailer.hidden() { self.content(ContentReq::PreviewStop, fx); }
                fx.push(Fx::App(AppFx::Content(ContentReq::Back)));
            }
            _ => return Handled::No,
        }
        Handled::Yes
    }
}

impl<H: ContentLike> StackPage<H> for TitleScreen {
    type Key = Sec;
    type Cards<'a> = shelves::Cards<'a>;
    fn revision(&self, _: &Cx<'_, H>) -> u64 { self.revision }
    fn sections(&self, _: &Cx<'_, H>, out: &mut Vec<SectionSpec<Sec>>) {
        let Some(ready) = self.ready() else { return };
        let hero = Section::Custom { height: paint::HERO_H, focusable: true };
        out.push(SectionSpec::new(Sec::Hero, hero, Sec::Hero.group()));
        if !ready.themes.is_empty() {
            let row = Section::Custom { height: themes::ROW_H, focusable: true };
            out.push(SectionSpec::new(Sec::Themes, row, Sec::Themes.group()));
        }
        if ready.about() {
            let about = Section::Custom { height: about::height(&ready.about_flow, ready.facts.len()), focusable: true };
            out.push(SectionSpec::new(Sec::About, about, Sec::About.group()));
        }
        for k in [Sec::Seasons, Sec::Cast, Sec::Videos, Sec::Episodes] {
            if self.cards_of(k).is_none() { continue; }
            out.push(SectionSpec::new(k, Section::Shelf { style: k.style(), heading: super::layout::HEAD_TO_ROW }, k.group())
                .seated(Seat::Projected).edges([EdgeRule::Geometric, EdgeRule::Geometric, EdgeRule::Stop, EdgeRule::Stop]).of_kind(ElemKind::Card));
        }
    }
    fn fallback(&self, _: &Cx<'_, H>, out: &mut Vec<Sec>) { out.extend(self.focus_sections()); }
    fn cards<'a>(&'a self, _: &'a Cx<'_, H>, k: Sec) -> Option<Self::Cards<'a>> { self.cards_of(k) }
    fn card_has_menu(&self, _: &Cx<'_, H>, _: Sec, _: &u32) -> bool { false }
    fn plain_len(&self, k: Sec) -> usize {
        match k {
            Sec::Hero => self.actions().iter().filter(|a| a.focusable()).count().max(1),
            Sec::Themes => self.themes().len(),
            Sec::About => 1,
            _ => 0,
        }
    }
    fn plain_elem(&self, k: Sec, n: usize) -> Option<u32> {
        match k {
            Sec::Hero if n == 0 && !self.actions().iter().any(facts::Action::focusable) => Some(HERO_READ),
            Sec::Hero => self.actions().iter().filter_map(|a| a.act.elem()).nth(n),
            Sec::About if n == 0 => Some(ABOUT),
            Sec::Themes if n < self.themes().len() => Some(THEME + n as u32),
            _ => None,
        }
    }
    fn plain_step(&self, k: Sec, at: usize, dir: Dir) -> Option<usize> {
        if !matches!(k, Sec::Hero | Sec::Themes) { return None; }
        match dir {
            Dir::Left => at.checked_sub(1),
            Dir::Right if at + 1 < <Self as StackPage<H>>::plain_len(self, k) => Some(at + 1),
            _ => None,
        }
    }
    fn focus_rect(&self, _: &Cx<'_, H>, k: Sec, section: Rect) -> Rect {
        self.ready().filter(|_| k == Sec::About).map_or(section, |r| about::rect(section, r.facts.len()))
    }
    fn element_rect(&self, cx: &Cx<'_, H>, k: Sec, n: usize, section: Rect) -> Rect {
        if k == Sec::Hero {
            return paint::pills(self.actions(), section.y, cx.measure).filter(|(a, _)| a.focusable()).nth(n)
                .or_else(|| paint::pills(self.actions(), section.y, cx.measure).next()).map_or(section, |(_, r)| r);
        }
        if k == Sec::Themes {
            return themes::rects(self.themes(), section.y).nth(n).unwrap_or(section);
        }
        self.focus_rect(cx, k, section)
    }
    fn plain_group(&self, _: &Cx<'_, H>, k: Sec, id: GroupId, extent: Rect) -> GroupSpec {
        GroupSpec { id, kind: GroupKind::Row { wrap: false }, seat: Seat::First, reachable: AxisMask::BOTH,
            edge: [EdgeRule::Geometric, EdgeRule::Geometric, EdgeRule::Stop, EdgeRule::Stop], extent,
            len: <Self as StackPage<H>>::plain_len(self, k),
            elem: if k == Sec::Themes || (k == Sec::Hero && self.actions().iter().any(facts::Action::focusable)) { ElemKind::Control } else { ElemKind::Bare } }
    }
    fn shelf_foot(&self, _: &Cx<'_, H>, _: Sec) -> f32 { UNDER_LABEL_AIR }
    fn wide_extent(&self, _: Sec) -> bool { false }
    fn draw_heading(&self, k: Sec, f: &mut DrawFrame<'_, '_, H>, r: Rect, lift: f32) {
        let word = match k {
            Sec::Seasons => msg::requests_seasons_c(),
            Sec::Cast => msg::browse_detail_cast_c(),
            Sec::Videos => msg::requests_videos_c(),
            Sec::Episodes => msg::requests_episodes_c(),
            _ => return,
        };
        let p = f.painter.alpha(f.page_alpha).translate(0.0, r.y);
        plx_ui::cards::draw_heading_c(p, word, c"", c"", MARGIN_X, -lift, 1.0, f.cx.measure);
    }
    fn custom_draw(&self, k: Sec, f: &mut DrawFrame<'_, '_, H>, r: Rect, _: f32) {
        let Some(ready) = self.ready() else { return };
        let p = f.painter.alpha(f.page_alpha);
        let hot = f.cx.focus.current.filter(|key| key.entry == self.entry).map(|key| key.elem);
        match k {
            Sec::Hero => {
                let look = self.trailer.look();
                paint::hero(p, r.y, ready, hot, self.sent, self.trailer_failed, look, self.fill.shown(), self.progress.as_ref(), f.cx.measure);
                // The video plane fills the screen behind a transparent page; below the hero the
                // page's own ground has to cover it.
                let below = (r.y + paint::HERO_H).max(0.0);
                if look.picture && below < plx_ui::consts::SCR_H {
                    let ground = theme::SURFACE_APP;
                    p.rect(Rect::new(0.0, below, SCR_W, plx_ui::consts::SCR_H - below), 0.0, ground, ground, 0.0);
                }
            }
            Sec::About if plx_ui::on_axis(r.y, r.h, plx_ui::consts::SCR_H, 0.0) =>
                about::draw(p, r, msg::browse_detail_about_c(), ready.about_overview(), &ready.facts, &ready.about_flow, hot == Some(ABOUT), &self.about_scroll, f.cx.measure),
            Sec::Themes if plx_ui::on_axis(r.y, r.h, plx_ui::consts::SCR_H, 0.0) =>
                themes::paint(p, r.y, &ready.themes, hot, f.cx.measure),
            _ => {}
        }
    }
}

plx_ui::focusable_via_view!(TitleScreen, H: [ContentLike], view);

impl<H: ContentLike> Screen<H> for TitleScreen {
    fn glides(&self) -> bool { true }
    fn name(&self) -> &'static str { "request_title" }
    fn state(&self) -> &dyn LogicalState { self }
    fn crumb(&self, _: &Cx<'_, H>) -> Option<Cow<'_, str>> { Some(Cow::Borrowed(msg::requests_title())) }
    fn render(&self) -> RenderStrategy { RenderStrategy::Page }
    fn focus_source(&self) -> FocusSource { FocusSource::Engine }
    fn hit_source(&self) -> HitSource { HitSource::Engine }
    fn memory(&self) -> PageMemory { PageMemory::None }
    fn links(&self, out: &mut Vec<Link>) {
        let mut previous = None;
        for group in self.focus_sections().map(Sec::group) {
            if let Some(from) = previous {
                out.push(Link { from, dir: Dir::Down, to: group });
                out.push(Link { from: group, dir: Dir::Up, to: from });
            }
            previous = Some(group);
        }
    }
    fn prepare(&mut self, _: &mut plx_ui::frame::Budget, _: &Cx<'_, H>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, H>) {
        // A trailer's picture is on the plane behind the page: the framebuffer must stay clear of it.
        let look = self.trailer.look();
        if look.picture {
            plx_gfx::gfx::frame_clear_through();
        } else {
            plx_gfx::gfx::frame_clear(theme::CLEAR_RGB.0, theme::CLEAR_RGB.1, theme::CLEAR_RGB.2);
        }
        let p = f.painter.alpha(f.page_alpha);
        let band = Rect::new(MARGIN_X, theme::space::XL, SCR_W - 2.0 * MARGIN_X, paint::HERO_H);
        match self.load {
            Load::Ready(_) => {
                // Full screen takes the whole page off the picture, the rows below the hero included.
                let page_alpha = f.page_alpha;
                f.page_alpha = page_alpha * look.chrome;
                self.stack.view(self).paint(f);
                f.page_alpha = page_alpha;
                if self.sheet.is_open() {
                    download::draw(f.painter.alpha(page_alpha), &self.sheet, &self.sheet_lines, f.underlay, f.cx.measure);
                }
            }
            Load::Failed(error) => {
                let reason = std::ffi::CString::new(crate::registry::seerr_error_text(error)).unwrap_or_default();
                StatusOverlay::new(band, msg::requests_failed_c(), StatusKind::Failed).reason(&reason).draw(&Env::inert(), p);
            }
            // placeholder-exempt: counted where drawn (StatusOverlay::draw_geometry, Working)
            Load::Loading => StatusOverlay::new(band, msg::requests_loading_c(), StatusKind::Working).draw(&Env::inert(), p),
        }
    }
}

impl LogicalState for TitleScreen {
    fn write(&self, c: &mut Canon) {
        c.u32(self.entry.0).u32(self.kind as u32).u32(self.tmdb).u64(self.revision);
        c.u32(match self.load { Load::Loading => 0, Load::Ready(_) => 1, Load::Failed(_) => 2 });
        c.u32(match self.sent { Sent::Idle => 0, Sent::Sending => 1, Sent::Done => 2, Sent::Failed(_) => 3 });
        let (open, scrolled) = self.sheet.state();
        c.u32(self.flight as u32).u32((self.fill.shown() * 1000.0) as u32).u32(u32::from(open)).u32(scrolled);
        c.seq(self.picked.len());
        for n in &self.picked { c.u32(*n); }
        self.about_scroll.write(c);
        self.stack.write_scroll(c);
        for k in Sec::ALL {
            if let Some(shelf) = self.stack.shelf(k) { shelf.write(c); }
        }
    }
    fn probe(&self, out: &mut String) {
        use std::fmt::Write;
        let percent = self.snapshot.as_ref().and_then(|snap| snap.percent).map_or(-1, i16::from);
        let pages = self.ready().map_or(1, |r| r.about_flow.pages);
        let _ = write!(out, "request-title entry={} tmdb={} sections={} ready={} percent={percent} about_page={}/{pages} themes={} flight={:?} fill={:.3} sheet={}",
            self.entry.0, self.tmdb, self.focus_sections().count(), u8::from(self.ready().is_some()), self.about_scroll.page,
            self.themes().len(), self.flight, self.fill.shown(), u8::from(self.sheet.is_open()));
    }
}

#[cfg(test)]
#[path = "title_tests.rs"]
mod tests;
