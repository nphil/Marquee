//! The Tier 2 card-conformance harness for the Requests page (`cards_conformance_tests.rs`): the
//! Trending row, fed the way the driver feeds it. A child module of `requests` so it reads the
//! private rows and `row_frame` the way the page's own tests do.
use super::*;
use crate::registry::PageMemory;
use plx_machine::machine::{
    Edge, FocusRead, Host, InputEvent, InputKind, InputOwner, Machine, PressId, PressRead, Source, Stamped, Tick,
};
use plx_machine::present::Present;
use plx_plex::plex::discover_titles::WatchedSet;
use plx_plex::plex::seerr::{BrowsePage, MediaState, Page};
use plx_plex::plex::session::FeedbackChange;
use plx_ui::cards::conformance::{CardHarness, Landing, Nb};
use plx_ui::fixture::FixtureMeasure;
use plx_ui::screen::{At, By, Focusable, Placed, Screen, Step};
use std::sync::Arc;

/// A host with no stores: the page reads its rows from itself.
pub(crate) struct ReqHost;
impl Host for ReqHost {
    type Arg = crate::registry::SettingsPage;
    type Fx = AppFx;
    type Msg = crate::registry::AppMsg;
    type Elem = u32;
    type Views<'a> = ();
    type Init = crate::registry::NoInit;
    type Memory = PageMemory;
}

pub(crate) const ENTRY: EntryId = EntryId(66);
pub(crate) const INSTANCE: InstanceId = InstanceId(67);

/// A movie Seerr lists, `tmdb` its id.
pub(crate) fn title(tmdb: u32) -> Title {
    Title {
        kind: Kind::Movie,
        tmdb,
        name: format!("Movie {tmdb}"),
        year: "2000".into(),
        poster: String::new(),
        backdrop: String::new(),
        overview: String::new(),
        state: MediaState::default(),
        rating_tenths: 0,
        votes: 0,
        tv_movie: false,
    }
}

/// Page `page` of `pages` of `shelf` as the driver answers it, `ids` its titles.
pub(crate) fn shelf(shelf: Discover, page: u32, pages: u32, ids: &[u32]) -> RequestsReply {
    RequestsReply::Shelf { shelf, page, result: Ok(Page { items: ids.iter().map(|id| title(*id)).collect(), page, pages }) }
}

/// The one page of `Trending`.
pub(crate) fn trending(ids: &[u32]) -> RequestsReply {
    shelf(Discover::Trending, 1, 1, ids)
}

fn input(kind: InputKind<u32>) -> ScreenEvent<ReqHost> {
    ScreenEvent::Input(InputEvent { at: Tick::default(), source: Source::Sdl, kind })
}

/// A key press, as the focus engine hands it to the page.
pub(crate) fn key(key: Key) -> ScreenEvent<ReqHost> {
    input(InputKind::Key { key, sym: 0, wcode: 0, edge: Edge::Down, at_edge: false })
}

/// Run `f` on the page with an effects queue of its own: what it queued.
pub(crate) fn with_fx(h: &mut Harness, f: impl FnOnce(&mut RequestsScreen, &mut Effects<'_, ReqHost>)) -> Vec<Stamped<ReqHost>> {
    let mut out = Vec::new();
    let mut present = Present::new();
    let mut fx = Effects::<ReqHost>::new(&mut out, MachineId::Instance(INSTANCE), &mut present);
    f(&mut h.screen, &mut fx);
    out
}

/// What the page asked of the driver and the app.
pub(crate) fn app(out: &[Stamped<ReqHost>]) -> Vec<&AppFx> {
    out.iter().filter_map(|e| if let Fx::App(a) = &e.fx { Some(a) } else { None }).collect()
}

/// The profile changes the page sent to the driver, in order. Every test reads them here, so the
/// shape of the command is known to this one function.
pub(crate) fn feedback(out: &[Stamped<ReqHost>]) -> Vec<FeedbackChange> {
    app(out).into_iter().filter_map(|a| if let AppFx::Requests(RequestsCmd::Feedback(c)) = a { Some(*c) } else { None }).collect()
}

/// What the page asked of the driver and the app besides profile records.
pub(crate) fn sent(out: &[Stamped<ReqHost>]) -> Vec<&AppFx> {
    app(out).into_iter().filter(|a| !matches!(a, AppFx::Requests(RequestsCmd::Feedback(_)))).collect()
}

/// Whether the page sent focus to element `elem`.
pub(crate) fn seats(out: &[Stamped<ReqHost>], elem: u32) -> bool {
    out.iter().any(|e| {
        matches!(&e.fx, Fx::Deliver(_, Delivery::Screen(ScreenEvent::Enter(Enter::Fresh {
            focus: FocusTarget::Elem(key)
        }))) if key.elem == elem)
    })
}

/// The reads of the Films list in `out`: filter, order, page and generation.
pub(crate) fn browses(out: &[Stamped<ReqHost>]) -> Vec<(Browse, Sort, u32, u32)> {
    app(out)
        .into_iter()
        .filter_map(|a| match a {
            AppFx::Requests(RequestsCmd::Browse { filter, sort, page, gen, .. }) => Some((filter.clone(), *sort, *page, *gen)),
            _ => None,
        })
        .collect()
}

/// Seerr's answer to a Films read: page `page` of `pages`, `ids` its titles, `total` its count of matches.
pub(crate) fn browse_reply(gen: u32, sort: Sort, page: u32, pages: u32, total: u32, ids: &[u32]) -> RequestsReply {
    RequestsReply::Browse {
        gen,
        sort,
        page,
        result: Ok(BrowsePage {
            titles: Page { items: ids.iter().map(|id| title(*id)).collect(), page, pages },
            total,
            capped: false,
        }),
    }
}

/// The answer to this account's watch history: it has watched the movies named `Movie n` for each `n` given.
pub(crate) fn watched(ids: impl IntoIterator<Item = u32>) -> RequestsReply {
    let mut set = WatchedSet::new();
    for id in ids {
        set.insert(&title(id).name, 2000);
    }
    RequestsReply::Watched(Some(Arc::new(set)))
}

/// The twenty films of Seerr page `page` of the lists `Harness::serve` answers from, numbered from 1.
pub(crate) fn films_page(page: u32) -> Vec<u32> {
    (20 * (page - 1) + 1..=20 * page).collect()
}

pub(crate) struct Harness {
    pub(crate) screen: RequestsScreen,
    ids: Vec<u32>,
    pub(crate) focus: Option<FocusKey<u32>>,
    press: f32,
    pub(crate) ms: u32,
}

pub(crate) fn mount(n: usize) -> Box<dyn CardHarness> {
    Box::new(Harness::new((0..n as u32).map(|i| 100 + i).collect()))
}

impl Harness {
    /// The page built and not yet mounted.
    pub(crate) fn bare() -> Self {
        Self::on(RequestsScreen::new(ENTRY, INSTANCE), Vec::new())
    }

    /// The page mounted, the account known to have watched nothing, and `Trending` landed with `ids`.
    pub(crate) fn new(ids: Vec<u32>) -> Self {
        let mut h = Self::on(RequestsScreen::new(ENTRY, INSTANCE), ids);
        h.settle();
        h
    }

    /// The Films page of `theme`, pushed over a title's page, mounted with the watch history in.
    pub(crate) fn themed(theme: Keyword) -> Self {
        let mut h = Self::on(RequestsScreen::themed(ENTRY, INSTANCE, theme), Vec::new());
        h.settle();
        h
    }

    fn on(screen: RequestsScreen, ids: Vec<u32>) -> Self {
        Self { screen, ids, focus: None, press: 1.0, ms: 0 }
    }

    fn settle(&mut self) {
        self.step(ScreenEvent::Mount);
        self.screen.receive(RequestsReply::Watched(Some(Arc::new(WatchedSet::new()))));
        self.screen.receive(trending(&self.ids));
    }

    pub(crate) fn cx(&self) -> Cx<'_, ReqHost> {
        Cx {
            views: (),
            tick: Tick { ms: self.ms, dt_us: 16_667 },
            measure: &FixtureMeasure,
            press: PressRead { scale: self.press, ..Default::default() },
            focus: FocusRead { current: self.focus, ..Default::default() },
            owner: InputOwner::Entry(ENTRY),
        }
    }

    /// Step one event: whether the page took it, the effects it queued and whether the step reported page motion.
    pub(crate) fn step_all(&mut self, ev: ScreenEvent<ReqHost>) -> (Handled, Vec<Stamped<ReqHost>>, bool) {
        let mut present = Present::new();
        let mut out = Vec::new();
        let (taken, moving) = plx_machine::idle::scoped_motion(|| {
            let cx = Cx {
                views: (),
                tick: Tick { ms: self.ms, dt_us: 16_667 },
                measure: &FixtureMeasure,
                press: PressRead { scale: self.press, ..Default::default() },
                focus: FocusRead { current: self.focus, ..Default::default() },
                owner: InputOwner::Entry(ENTRY),
            };
            let mut fx = Effects::new(&mut out, MachineId::Instance(INSTANCE), &mut present);
            Machine::<ReqHost>::step(&mut self.screen, &ev, &cx, &mut fx)
        });
        (taken, out, moving || present.page_moving())
    }

    /// Step one event; the effects it queued and whether the step reported page motion.
    pub(crate) fn step_fx(&mut self, ev: ScreenEvent<ReqHost>) -> (Vec<Stamped<ReqHost>>, bool) {
        let (_, out, moving) = self.step_all(ev);
        (out, moving)
    }

    pub(crate) fn step(&mut self, ev: ScreenEvent<ReqHost>) -> bool {
        self.step_fx(ev).1
    }

    /// Step one frame with the clock at `ms`.
    pub(crate) fn tick_at(&mut self, ms: u32) -> Vec<Stamped<ReqHost>> {
        self.ms = ms;
        self.step_fx(ScreenEvent::Tick(Tick { ms, dt_us: 16_667 })).0
    }

    /// Press `k` with focus where the harness holds it: whether the page took the key, what it queued.
    pub(crate) fn press_key(&mut self, k: Key) -> (Handled, Vec<Stamped<ReqHost>>) {
        let (taken, out, _) = self.step_all(key(k));
        (taken, out)
    }

    /// Rest on the poster `elem`.
    pub(crate) fn rest_on(&mut self, elem: u32) {
        self.focus_elem(elem, By::Dir);
    }

    /// Rest on the poster `elem` and press `k`: whether the page took the key, what it queued.
    pub(crate) fn press_on(&mut self, elem: u32, k: Key) -> (Handled, Vec<Stamped<ReqHost>>) {
        self.rest_on(elem);
        self.press_key(k)
    }

    /// Rest on the poster `elem` and hold OK there.
    pub(crate) fn hold_on(&mut self, elem: u32) -> Vec<Stamped<ReqHost>> {
        self.rest_on(elem);
        self.step_fx(ScreenEvent::PressHold(PressId(1))).0
    }

    /// The element of poster `idx` of the Films page shown.
    pub(crate) fn film(&self, idx: usize) -> u32 {
        self.screen.films.row.cards[idx].elem
    }

    /// Press the row of the open layer that does `value`.
    pub(super) fn choose(&mut self, value: layer::Value) -> Vec<Stamped<ReqHost>> {
        let row = self.screen.layer.as_ref().and_then(|l| l.acts.iter().position(|a| *a == value));
        let row = row.unwrap_or_else(|| panic!("the open layer has no {value:?} row"));
        self.step_fx(ScreenEvent::Activate(layer::elem(row))).0
    }

    /// Pick mood `n` from the Moods panel: the page behind it is handed the mood's filter.
    pub(super) fn pick_mood(&mut self, n: usize) -> Vec<Stamped<ReqHost>> {
        let mut filter = crate::registry::find::FindFilter::of_mood(n, false).expect("a listed mood");
        filter.hide_watched = self.screen.taste.hiding();
        let out = self.step_fx(ScreenEvent::App(crate::registry::AppMsg::FindApply(filter))).0;
        // The panel closing hands focus back to the page, which rests on its first poster.
        self.screen.films.seat = Some((0, 0));
        out
    }

    /// Answer the Films reads in `out`, and the ones that follow, from a list of `pages` Seerr pages
    /// of twenty films numbered from 1: how many reads were answered.
    pub(crate) fn serve(&mut self, mut out: Vec<Stamped<ReqHost>>, pages: u32) -> u32 {
        let mut served = 0;
        while let Some((_, sort, page, gen)) = browses(&out).into_iter().next() {
            served += 1;
            assert!(served <= pages + 5, "the page keeps asking for more");
            let ids = films_page(page);
            self.screen.receive(browse_reply(gen, sort, page, pages, 20 * pages, &ids));
            out = self.tick_at(0);
        }
        served
    }

    /// The Films page of the noir mood (a theme and no genre), read to the end: `pages` Seerr pages of
    /// twenty films numbered from 1.
    pub(crate) fn films_read(pages: u32) -> Self {
        let mut h = Self::new(Vec::new());
        let out = h.pick_mood(2);
        // The grid has asked for every film the pages hold.
        h.screen.films.want(20 * pages as usize);
        h.serve(out, pages);
        h
    }

    pub(crate) fn key(&self, elem: u32) -> FocusKey<u32> {
        FocusKey { entry: ENTRY, elem }
    }

    pub(crate) fn focus_elem(&mut self, elem: u32, by: By) {
        let from = self.focus;
        self.focus = Some(self.key(elem));
        self.step(ScreenEvent::FocusMoved { from, to: self.key(elem), by });
    }

    fn lane_cards(&self) -> Vec<&Card> {
        self.screen.shown().flat_map(|r| r.cards.iter()).collect()
    }

    fn republish(&mut self) {
        self.screen.receive(trending(&self.ids));
        self.step(ScreenEvent::Tick(Tick { ms: self.ms, dt_us: 16_667 }));
    }
}

impl CardHarness for Harness {
    fn cards(&self) -> Vec<u32> {
        self.lane_cards().iter().map(|c| c.elem).collect()
    }
    fn focused(&self) -> Option<u32> {
        self.focus.map(|k| k.elem)
    }
    fn focus(&mut self, elem: u32, by: By) {
        self.focus_elem(elem, by);
    }
    fn tick(&mut self, frames: u32) -> bool {
        let mut moved = false;
        for _ in 0..frames {
            self.ms += 16;
            moved |= self.step(ScreenEvent::Tick(Tick { ms: self.ms, dt_us: 16_667 }));
        }
        moved
    }
    fn cover(&mut self) {
        self.step(ScreenEvent::Cover);
    }
    fn uncover(&mut self) {
        self.step(ScreenEvent::Uncover);
    }
    fn set_press(&mut self, scale: f32) {
        self.press = scale;
    }
    fn neighbour(&self, elem: u32, dir: plx_ui::screen::Dir) -> Nb {
        match Focusable::<ReqHost>::neighbour(&self.screen, self.key(elem), dir, &self.cx()) {
            Step::Move(k) => Nb::To(k.elem),
            Step::Edge => Nb::Edge,
        }
    }
    fn place(&self, elem: u32, at: At) -> Option<Placed> {
        Focusable::<ReqHost>::place(&self.screen, &elem, &self.cx(), at)
    }
    /// The rect the page registers as the stop of `elem`: the shelf's draw registers the rect it
    /// paints.
    fn drawn_rect(&self, elem: u32, _press: f32) -> Option<Rect> {
        let cx = self.cx();
        let mut frame = DrawFrame::new(&cx, plx_ui::Painter::root());
        let src = self.screen.cards_of(Sec::Row(Lane::Trending, self.screen.rows_gen))?;
        let root = frame.painter;
        if let Some((at, shelf)) = self.screen.row_frame(&cx, Lane::Trending) {
            shelf.record_stops(&mut frame, root, &src, at);
        }
        frame.stops().iter().find(|s| s.key.elem == elem).map(|s| s.rect)
    }
    fn scale(&self, elem: u32) -> Option<f32> {
        let cx = self.cx();
        let src = self.screen.cards_of(Sec::Row(Lane::Trending, self.screen.rows_gen))?;
        self.screen.row_frame(&cx, Lane::Trending)?.1.scale_of(&cx, &src, &elem)
    }
    fn focus_scale(&self) -> f32 {
        layout::POSTER.focus_scale
    }
    fn canon(&self) -> u64 {
        LogicalState::hash(&self.screen)
    }
    fn identity(&self, elem: u32) -> String {
        self.lane_cards().iter().find(|c| c.elem == elem).map(|c| c.tmdb.to_string()).unwrap_or_default()
    }
    fn scroll(&self) -> Option<f32> {
        self.screen.row_frame(&self.cx(), Lane::Trending).map(|(_, shelf)| shelf.scroll())
    }
    fn scroll_max(&self) -> Option<f32> {
        self.screen
            .row_frame(&self.cx(), Lane::Trending)
            .map(|(_, shelf)| shelf.style().max_scroll(self.ids.len()))
    }
    fn landing(&mut self, l: Landing) -> Result<(), &'static str> {
        let focused = self.focus.ok_or("nothing focused")?.elem;
        let col = self.lane_cards().iter().position(|c| c.elem == focused).ok_or("nothing focused")?;
        match l {
            Landing::Reorder => self.ids.swap(0, 2),
            Landing::InsertAbove => self.ids.insert(0, 9_000),
            Landing::RemoveFocused => {
                self.ids.remove(col);
            }
        }
        self.republish();
        let want = self.focus.unwrap();
        let now = Focusable::<ReqHost>::reconcile(&self.screen, want, &self.cx());
        if now != want {
            self.focus_elem(now.elem, By::Reconcile);
        }
        Ok(())
    }
    fn shift(&mut self, by: usize) -> Result<(), &'static str> {
        for k in 0..by as u32 {
            self.ids.insert(0, 9_100 + k);
        }
        self.republish();
        Ok(())
    }
    fn memory_roundtrip(&mut self) -> Result<Box<dyn CardHarness>, &'static str> {
        let mem = Screen::<ReqHost>::memory_at(&self.screen, self.focus);
        let mut fresh = Harness::new(self.ids.clone());
        fresh.step(ScreenEvent::RestoreMemory(mem));
        let want = self.focus.ok_or("nothing focused")?;
        let now = Focusable::<ReqHost>::reconcile(&fresh.screen, want, &fresh.cx());
        fresh.focus_elem(now.elem, By::Restore);
        Ok(Box::new(fresh))
    }
}
