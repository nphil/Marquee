//! A person on Discover: who they are, what the biography says, and the films and shows they worked
//! on, the ones in the viewer's library first. A library title opens its library page; any other
//! opens its Discover page, where it can be requested. The facts are TMDB's, read through Seerr.
mod model;
mod paint;
mod shelves;

use std::borrow::Cow;
use std::sync::mpsc::{channel, Receiver, Sender};

use super::about;
use crate::registry::{seerr_error_text, AppFx, ContentArg, ContentLike, ContentReq, PageMemory, RequestsCmd, RequestsReply};
use model::{Open, Ready, Shelf};
use plx_machine::machine::{Canon, Cx, Delivery, Edge, Effects, EntryId, Fx, GroupId, Handled, InputKind, Key, LogicalState, Machine, Tick};
use plx_machine::present::Provenance;
use plx_platform::i18n::msg;
use plx_plex::plex::seerr::SeerrError;
use plx_ui::cards::{CardEvent, Kind as Section, RowStyle, SectionSpec, Stack, StackEvent, StackPage};
use plx_ui::consts::{MARGIN_X, SCR_W, UNDER_LABEL_AIR};
use plx_ui::prose_scroll::{self, ProseScroll};
use plx_ui::screen::{AxisMask, Dir, DrawFrame, EdgeRule, ElemKind, Enter, FocusSource, FocusTarget, GroupKind, GroupSpec, HitSource, Link, RenderStrategy, Screen, ScreenEvent, Seat};
use plx_ui::theme;
use plx_ui::widgets::{StatusKind, StatusOverlay};
use plx_ui::{Env, Rect, View};

const ABOUT: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sec {
    Hero,
    About,
    Shelf(Shelf),
}

impl Sec {
    const ALL: [Self; 5] = [Self::Hero, Self::About, Self::Shelf(Shelf::Library), Self::Shelf(Shelf::Films), Self::Shelf(Shelf::Shows)];
    fn group(self) -> GroupId {
        GroupId(0x5250_0000 + match self {
            Self::Hero => 0,
            Self::About => 1,
            Self::Shelf(shelf) => 2 + shelf as u32,
        })
    }
}

enum Load {
    Loading,
    Ready(Box<Ready>),
    Failed(SeerrError),
}

pub struct PersonScreen {
    entry: EntryId,
    tmdb: u32,
    stack: Stack<Sec>,
    revision: u64,
    about_scroll: ProseScroll,
    /// OK has entered the biography: Up and Down page it instead of moving focus.
    reading: bool,
    tx: Sender<RequestsReply>,
    inbox: Receiver<RequestsReply>,
    load: Load,
}

impl PersonScreen {
    pub fn new(entry: EntryId, tmdb: u32) -> Self {
        let (tx, inbox) = channel();
        Self {
            entry, tmdb, stack: Stack::new(entry).reveal_on_move(true), revision: 0, about_scroll: ProseScroll::new(), reading: false,
            tx, inbox, load: Load::Loading,
        }
    }

    fn ready(&self) -> Option<&Ready> {
        match &self.load { Load::Ready(r) => Some(r), _ => None }
    }
    fn cards_of(&self, k: Sec) -> Option<shelves::Cards<'_>> {
        let Sec::Shelf(shelf) = k else { return None };
        let ready = self.ready()?;
        let cards = ready.cards(shelf);
        // The posters travel through the Plex server's photo proxy: with none reachable there is nothing to show.
        (!cards.is_empty() && ready.art.is_some()).then_some(shelves::Cards { sid: ready.art.map(|s| s.raw()), cards })
    }
    fn focus_sections(&self) -> impl Iterator<Item = Sec> + '_ {
        Sec::ALL.into_iter().filter(|k| match k {
            Sec::Hero => false,
            Sec::About => self.ready().is_some_and(Ready::about),
            Sec::Shelf(_) => self.cards_of(*k).is_some(),
        })
    }

    fn receive(&mut self, reply: RequestsReply, cx_measure: &dyn plx_machine::machine::Measure) -> bool {
        let RequestsReply::Person { tmdb, result } = reply else { return false };
        if tmdb != self.tmdb {
            return false;
        }
        self.load = match result {
            Ok(page) => Load::Ready(Box::new(Ready::new(page, cx_measure))),
            Err(error) => Load::Failed(error),
        };
        self.about_scroll = ProseScroll::new();
        self.reading = false;
        self.revision += 1;
        true
    }

    fn tick<H: ContentLike>(&mut self, t: Tick, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> bool {
        let first = self.ready().is_none();
        let mut changed = false;
        while let Ok(reply) = self.inbox.try_recv() { changed |= self.receive(reply, cx.measure); }
        if changed { fx.invalidate(Provenance::Landing(fx.from())); }
        self.tick_about(t);
        first && self.ready().is_some()
    }

    fn tick_about(&mut self, t: Tick) {
        let Some(flow) = self.ready().map(|r| r.about_flow).filter(|f| f.pages > 1) else { return };
        let scroll = &mut self.about_scroll;
        let want = prose_scroll::scroll_at(scroll.page, flow.max_scroll, about::STEP);
        if scroll.scroll.pos != want || scroll.scroll.vel != 0.0 {
            scroll.follow(t.dt(), flow.max_scroll, flow.pages, about::STEP, "request_person.about");
            scroll.scroll.land_if_still(want, t.dt());
        }
    }

    /// The biography is ONE focus stop: Up and Down move past it like any other block. OK enters it
    /// (`reading`), and then they turn its pages, holding at both ends; Back or OK leaves it again.
    fn page_about<H: ContentLike>(&mut self, key: Key, fx: &mut Effects<'_, H>) -> bool {
        if !self.reading {
            return false;
        }
        let Some(pages) = self.ready().map(|r| r.about_flow.pages) else { return false };
        let page = self.about_scroll.page;
        let next = if key == Key::Down { (page + 1).min(pages) } else { page.saturating_sub(1).max(1) };
        if next != page {
            self.about_scroll.page = next;
            fx.invalidate(Provenance::Input);
        }
        true
    }

    fn activate<H: ContentLike>(&mut self, elem: u32, fx: &mut Effects<'_, H>) -> Handled {
        if elem == ABOUT {
            if self.ready().is_some_and(|r| r.about_flow.pages > 1) {
                self.reading = !self.reading;
                fx.invalidate(Provenance::Input);
            }
            return Handled::Yes;
        }
        let Some(card) = self.ready().and_then(|r| r.card(elem)) else { return Handled::Yes };
        let arg = match &card.open {
            Open::Library(sid, rk) => ContentArg::Detail { sid: *sid, rk: rk.clone() },
            Open::Title(kind, tmdb) => ContentArg::RequestTitle { kind: *kind, tmdb: *tmdb },
        };
        fx.push(Fx::App(AppFx::Content(ContentReq::Push(arg))));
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

impl<H: ContentLike> Machine<H> for PersonScreen {
    type Ev = ScreenEvent<H>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        let first = if let ScreenEvent::Tick(t) = ev { self.tick(*t, cx, fx) } else { false };
        let stack = self.stack_on(ev, cx, fx);
        if first {
            if let Some(k) = self.focus_sections().next() {
                fx.push(Fx::Deliver(fx.from(), Delivery::Screen(ScreenEvent::Enter(Enter::Fresh { focus: FocusTarget::FirstInGroup(k.group()) }))));
            }
        }
        match ev {
            ScreenEvent::Mount => fx.push(Fx::App(AppFx::Requests(RequestsCmd::Person { tmdb: self.tmdb, reply: self.tx.clone() }))),
            ScreenEvent::Tick(_) | ScreenEvent::Enter(_) => {}
            ScreenEvent::FocusMoved { to, .. } => self.reading &= to.entry == self.entry && to.elem == ABOUT,
            ScreenEvent::Activate(elem) => return self.activate(*elem, fx),
            ScreenEvent::PressCommit(_) => {
                if let Some(StackEvent::Card(_, CardEvent::Activate(elem))) = stack { return self.activate(elem, fx); }
                if let Some(key) = cx.focus.current { return self.activate(key.elem, fx); }
            }
            ScreenEvent::Input(plx_machine::machine::InputEvent {
                kind: InputKind::Key { key: key @ (Key::Up | Key::Down), edge: Edge::Down | Edge::Repeat, .. }, ..
            }) => {
                if !self.page_about(*key, fx) { return Handled::No; }
            }
            ScreenEvent::Input(input) if self.reading && matches!(input.kind, InputKind::Key { key: Key::Back, edge: Edge::Down, .. }) => {
                self.reading = false;
                fx.invalidate(Provenance::Input);
            }
            ScreenEvent::Input(input) if matches!(input.kind, InputKind::Key { key: Key::Back, edge: Edge::Down, .. }) => {
                fx.push(Fx::App(AppFx::Content(ContentReq::Back)));
            }
            _ => return Handled::No,
        }
        Handled::Yes
    }
}

impl<H: ContentLike> StackPage<H> for PersonScreen {
    type Key = Sec;
    type Cards<'a> = shelves::Cards<'a>;
    fn revision(&self, _: &Cx<'_, H>) -> u64 { self.revision }
    fn sections(&self, _: &Cx<'_, H>, out: &mut Vec<SectionSpec<Sec>>) {
        let Some(ready) = self.ready() else { return };
        let hero = Section::Custom { height: paint::HERO_H, focusable: false };
        out.push(SectionSpec::new(Sec::Hero, hero, Sec::Hero.group()));
        if ready.about() {
            let block = Section::Custom { height: about::height(&ready.about_flow, ready.facts.len()), focusable: true };
            out.push(SectionSpec::new(Sec::About, block, Sec::About.group()));
        }
        for k in Sec::ALL {
            if self.cards_of(k).is_none() { continue; }
            out.push(SectionSpec::new(k, Section::Shelf { style: &RowStyle::HOME, heading: super::layout::HEAD_TO_ROW }, k.group())
                .seated(Seat::Projected).edges([EdgeRule::Geometric, EdgeRule::Geometric, EdgeRule::Stop, EdgeRule::Stop]).of_kind(ElemKind::Card));
        }
    }
    fn fallback(&self, _: &Cx<'_, H>, out: &mut Vec<Sec>) { out.extend(self.focus_sections()); }
    fn cards<'a>(&'a self, _: &'a Cx<'_, H>, k: Sec) -> Option<Self::Cards<'a>> { self.cards_of(k) }
    fn card_has_menu(&self, _: &Cx<'_, H>, _: Sec, _: &u32) -> bool { false }
    fn plain_len(&self, k: Sec) -> usize { usize::from(k == Sec::About) }
    /// The biography is reached from the top of the page: focusing it brings the portrait, name and facts above it into view.
    fn reveal_with(&self, k: Sec) -> Option<Sec> { (k == Sec::About).then_some(Sec::Hero) }
    fn plain_elem(&self, k: Sec, n: usize) -> Option<u32> { (k == Sec::About && n == 0).then_some(ABOUT) }
    fn focus_rect(&self, _: &Cx<'_, H>, k: Sec, section: Rect) -> Rect {
        self.ready().filter(|_| k == Sec::About).map_or(section, |r| about::rect(section, r.facts.len()))
    }
    fn element_rect(&self, cx: &Cx<'_, H>, k: Sec, _: usize, section: Rect) -> Rect { self.focus_rect(cx, k, section) }
    fn plain_group(&self, _: &Cx<'_, H>, k: Sec, id: GroupId, extent: Rect) -> GroupSpec {
        GroupSpec { id, kind: GroupKind::Row { wrap: false }, seat: Seat::First, reachable: AxisMask::BOTH,
            edge: [EdgeRule::Geometric, EdgeRule::Geometric, EdgeRule::Stop, EdgeRule::Stop], extent,
            len: <Self as StackPage<H>>::plain_len(self, k), elem: ElemKind::Bare }
    }
    fn shelf_foot(&self, _: &Cx<'_, H>, _: Sec) -> f32 { UNDER_LABEL_AIR }
    fn wide_extent(&self, _: Sec) -> bool { false }
    fn draw_heading(&self, k: Sec, f: &mut DrawFrame<'_, '_, H>, r: Rect, lift: f32) {
        let word = match k {
            Sec::Shelf(Shelf::Library) => msg::requests_person_library_c(),
            Sec::Shelf(Shelf::Films) => msg::browse_kind_movies_c(),
            Sec::Shelf(Shelf::Shows) => msg::browse_kind_shows_c(),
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
            Sec::Hero => paint::hero(p, r.y, ready, f.cx.measure),
            Sec::About if plx_ui::on_axis(r.y, r.h, plx_ui::consts::SCR_H, 0.0) => about::draw(
                p, r, msg::requests_person_biography_c(), ready.biography(), &ready.facts, &ready.about_flow, hot == Some(ABOUT), self.reading,
                &self.about_scroll, f.cx.measure,
            ),
            _ => {}
        }
    }
}

plx_ui::focusable_via_view!(PersonScreen, H: [ContentLike], view);

impl<H: ContentLike> Screen<H> for PersonScreen {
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
        plx_gfx::gfx::frame_clear(theme::CLEAR_RGB.0, theme::CLEAR_RGB.1, theme::CLEAR_RGB.2);
        let p = f.painter.alpha(f.page_alpha);
        let band = Rect::new(MARGIN_X, theme::space::XL, SCR_W - 2.0 * MARGIN_X, paint::HERO_H);
        match self.load {
            Load::Ready(_) => self.stack.view(self).paint(f),
            Load::Failed(error) => {
                let reason = match error {
                    SeerrError::NotFound => msg::requests_person_not_found(),
                    other => seerr_error_text(other),
                };
                let reason = std::ffi::CString::new(reason).unwrap_or_default();
                StatusOverlay::new(band, msg::requests_failed_c(), StatusKind::Failed).reason(&reason).draw(&Env::inert(), p);
            }
            // placeholder-exempt: counted where drawn (StatusOverlay::draw_geometry, Working)
            Load::Loading => StatusOverlay::new(band, msg::requests_loading_c(), StatusKind::Working).draw(&Env::inert(), p),
        }
    }
}

impl LogicalState for PersonScreen {
    fn write(&self, c: &mut Canon) {
        c.u32(self.entry.0).u32(self.tmdb).u64(self.revision);
        c.u32(match self.load { Load::Loading => 0, Load::Ready(_) => 1, Load::Failed(_) => 2 });
        self.about_scroll.write(c);
        c.u32(u32::from(self.reading));
        self.stack.write_scroll(c);
        for k in Sec::ALL {
            if let Some(shelf) = self.stack.shelf(k) { shelf.write(c); }
        }
    }
    fn probe(&self, out: &mut String) {
        use std::fmt::Write;
        let pages = self.ready().map_or(1, |r| r.about_flow.pages);
        let _ = write!(out, "request-person entry={} tmdb={} sections={} ready={} about_page={}/{pages} library={}",
            self.entry.0, self.tmdb, self.focus_sections().count(), u8::from(self.ready().is_some()), self.about_scroll.page,
            self.ready().map_or(0, |r| r.library.len()));
    }
}

#[cfg(test)]
#[path = "person_tests.rs"]
mod tests;
