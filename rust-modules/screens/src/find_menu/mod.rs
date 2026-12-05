//! The **Refine and Moods panel** — a registered compact surface that morphs out of the glyph in
//! the top-right pill that opened it and back into it. The page behind it (Home, a library tab,
//! Discover) holds the filter and narrows its own list; each choice here reaches it at once as
//! `AppMsg::FindApply`, so the list changes behind the dim while the viewer picks.
//!
//! The rows are the Library menus' own (`Form`/`FormTable`, `Popover::morphing`, the compact dim):
//! one glass panel over the glyph, never a page of its own.
mod panes;
mod value;

use crate::registry::find::{FindFilter, FindMenuArg, FindPane};
use crate::registry::{AppFx, AppMsg, ContentLike, RequestsCmd, RequestsReply};
use panes::{Genres, Pane, ThemeSearch};
use plx_machine::machine::{
    Canon, Cx, Delivery, Edge, Effects, EntryId, FocusKey, Fx, GroupId, Handled, InputKind, InputOwner, InstanceId, Key,
    LogicalState, Machine, MachineId, NavOp, TextEdit,
};
use plx_machine::present::Provenance;
use plx_ui::form::{FormTable, RowKey};
use plx_ui::frame::Budget;
use plx_ui::popover::Popover;
use plx_ui::screen::{
    Activate, At, AxisMask, Dir, DrawFrame, EdgeRule, ElemKind, Focusable, GroupKind, GroupSpec, Hover, Placed,
    RenderStrategy, Screen, ScreenEvent, Scrim, Seat, Step, Stop,
};
use plx_ui::table::TableView;
use plx_ui::text_buffer::TextBuffer;
use plx_ui::Rect;
use std::borrow::Cow;
use std::convert::Infallible;
use std::sync::mpsc::{channel, Receiver, Sender};
use value::Value;

const PANEL_RAD: f32 = 20.0;
const MIN_H: f32 = 120.0;
const MAX_H: f32 = 740.0;
const BLINK_US: u32 = 530_000;
const CARET_W: f32 = 2.0;
/// The raised keyboard's height: a panel typing a theme stays above it.
const KEYBOARD_H: f32 = 330.0;

pub const SHAPE: [&str; 2] = [
    "FindMenu{arg:FindMenuArg,pane:str,rev:u32,editing:bool,keys:[u32],table:TableViewMotion}",
    TableView::MOTION_SHAPE,
];

pub struct FindScreen {
    entry: EntryId,
    instance: InstanceId,
    arg: FindMenuArg,
    /// The filter as the panel holds it; the page behind it has the same.
    filter: FindFilter,
    pane: Pane,
    /// The page the panel opened on: Back closes the panel there instead of stepping to a parent.
    base: Pane,
    /// The years of a custom range, which apply only when asked to.
    draft: panes::Years,
    form: FormTable<Value, Value, Infallible>,
    tx: Sender<RequestsReply>,
    inbox: Receiver<RequestsReply>,
    genres: Genres,
    mdblist: plx_plex::plex::mdblist::Setup,
    keyword_search: Option<ThemeSearch>,
    keyword_gen: u32,
    theme_input: TextBuffer,
    editing: bool,
    blink_us: u32,
    working: bool,
    /// Moves whenever the rows change.
    rev: u32,
    popover: Popover,
}

impl FindScreen {
    pub fn new(entry: EntryId, instance: InstanceId, arg: FindMenuArg) -> Self {
        let (tx, inbox) = channel();
        let pane = match arg.pane {
            FindPane::Refine => Pane::Main,
            FindPane::Moods => Pane::Moods,
        };
        let mut form = FormTable::new(crate::registry::BAND);
        form.table.compact = true;
        form.table.list_focused = true;
        Self {
            entry,
            instance,
            filter: arg.filter.clone(),
            arg,
            pane,
            base: pane,
            draft: (None, None),
            form,
            tx,
            inbox,
            genres: Genres::Unknown,
            mdblist: Default::default(),
            keyword_search: None,
            keyword_gen: 0,
            theme_input: TextBuffer::new(String::new(), 0),
            editing: false,
            blink_us: 0,
            working: false,
            rev: 0,
            popover: Popover::new().morphing().opener_fill(plx_ui::page_header::OPENER_FILL),
        }
    }

    /// The glyph the panel hangs from.
    fn glyph(&self) -> u32 {
        match self.arg.pane {
            FindPane::Refine => plx_ui::widgets::TAB_KEY_REFINE,
            FindPane::Moods => plx_ui::widgets::TAB_KEY_MOODS,
        }
    }

    /// Where the panel stands: over its glyph, held inside the safe frame and above the keyboard
    /// while a theme is typed.
    fn frame(&self, measure: &dyn plx_machine::machine::Measure) -> Rect {
        self.frame_over(self.popover.opener().unwrap_or_default(), measure)
    }

    /// [`Self::frame`] for a glyph drawn at `glyph`.
    pub fn frame_over(&self, glyph: Rect, measure: &dyn plx_machine::machine::Measure) -> Rect {
        let pill = plx_ui::widgets::focus_pill(glyph);
        let safe = plx_ui::consts::SAFE;
        let bottom = if self.editing { plx_ui::consts::SCR_H - KEYBOARD_H - plx_ui::theme::space::SM } else { safe.y + safe.h };
        let keep = Rect::new(safe.x, safe.y, safe.w, bottom - safe.y);
        let h = self.form.table.measured_height().clamp(MIN_H, MAX_H).min(keep.h);
        plx_ui::popover::cover_opener(pill, (self.form.table.menu_panel_width_from(measure, pill), h), keep)
    }

    /// Lay the current page's rows out. `keep` is a change under the viewer's hands: the list stays
    /// where it is and so does the row they are on.
    fn rebuild(&mut self, prefer: Option<Value>, keep: bool) {
        let built = self.pane_rows(self.pane);
        self.working = built.working;
        let set = if self.pane.opens_on_set() && !keep { built.checked() } else { None };
        let form = built.finish();
        let landing = prefer.filter(|v| form.contains(v)).or(set);
        if keep {
            let was = self.form.selected_id().copied();
            self.form.refresh_with(form, landing.as_ref(), was.as_ref());
        } else {
            self.form.open(form, landing.as_ref());
        }
        self.rev = self.rev.wrapping_add(1);
    }

    /// Show page `pane`, resting on `prefer` (the row set, on a page of single choices).
    fn show_pane<H: ContentLike>(&mut self, pane: Pane, prefer: Option<Value>, fx: &mut Effects<'_, H>) {
        if self.theme_editing() && pane != Pane::Find {
            if self.editing {
                self.keyboard(false, false, fx);
            }
            self.keyword_search = None;
            self.theme_input = TextBuffer::new(String::new(), 0);
        }
        if pane == Pane::Genre && matches!(self.genres, Genres::Unknown) {
            self.want_genres(fx);
        }
        self.pane = pane;
        // A page drilled into names itself over a way back, as the player's menus do; the page the
        // panel opened on has none.
        self.form.table.set_title((pane != self.base).then(|| pane.title().to_owned()));
        self.rebuild(prefer, false);
        if pane == Pane::Find && !self.editing {
            self.keyboard(true, false, fx);
        }
        fx.invalidate(Provenance::Input);
    }

    /// Hold `filter` and tell the page behind the panel. `rest` is the row to stay on.
    fn apply<H: ContentLike>(&mut self, filter: FindFilter, rest: Option<Value>, fx: &mut Effects<'_, H>) {
        if filter == self.filter {
            return;
        }
        self.filter = filter;
        fx.push(Fx::Deliver(
            MachineId::Instance(self.arg.host),
            Delivery::Screen(ScreenEvent::App(AppMsg::FindApply(self.filter.clone()))),
        ));
        self.rebuild(rest, true);
        fx.invalidate(Provenance::Input);
    }

    /// Back out one page: a drilled-in page returns to the one it came from, the page the panel
    /// opened on closes it.
    fn back<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        if self.editing {
            self.keyboard(false, false, fx);
            return;
        }
        match self.pane {
            // The theme list reached from the Moods page goes back to it, not to Refine.
            Pane::Themes if self.base == Pane::Moods => self.show_pane(Pane::Moods, Some(Value::Open(Pane::Themes)), fx),
            pane => match pane.parent().filter(|_| pane != self.base) {
                Some(parent) => self.show_pane(parent, Some(Value::Open(pane)), fx),
                None => fx.push(Fx::Nav(NavOp::Dismiss(self.entry))),
            },
        }
    }

    /// Raise or lower the keyboard. Lowering it commits the words, unless the viewer backed out.
    fn keyboard<H: ContentLike>(&mut self, up: bool, commit: bool, fx: &mut Effects<'_, H>) {
        if self.editing == up {
            return;
        }
        if !up && commit {
            self.commit_theme(fx);
        } else if !up {
            // Backing out of a theme search puts back the words that were searched.
            let held = self.keyword_search.as_ref().map_or("", |s| s.query.as_str()).to_owned();
            let end = held.len();
            self.theme_input = TextBuffer::new(held, end);
            self.rebuild(Some(Value::FindTheme), true);
        }
        self.editing = up;
        self.blink_us = 0;
        fx.push(Fx::Deliver(MachineId::Instance(self.instance), Delivery::Keyboard { up }));
        fx.invalidate(Provenance::Input);
    }

    fn edit(&mut self, edit: &TextEdit) {
        self.theme_input.edit(edit);
        self.blink_us = 0;
        self.rebuild(Some(Value::FindTheme), true);
    }

    fn receive(&mut self, reply: RequestsReply) -> bool {
        match reply {
            RequestsReply::Genres(result) => {
                self.land_genres(result);
                true
            }
            RequestsReply::Mdblist(setup) => {
                self.mdblist = setup;
                self.rebuild(None, true);
                true
            }
            RequestsReply::Keywords { gen, page, result } => self.land_keywords(gen, page, result),
            _ => false,
        }
    }

    fn activate<H: ContentLike>(&mut self, elem: u32, fx: &mut Effects<'_, H>) -> Handled {
        let Some(index) = self.form.index_of_key(RowKey(elem)) else { return Handled::No };
        let Some(&value) = self.form.id_at(index) else { return Handled::Yes };
        self.choose(self.pane, value, fx)
    }

    /// The panel's popover, for the tests that hold it to the scrim's clock.
    pub fn popover(&self) -> &Popover {
        &self.popover
    }
}

impl<H: ContentLike> Machine<H> for FindScreen {
    type Ev = ScreenEvent<H>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        match ev {
            ScreenEvent::Mount => {
                // the origin is the glyph's LIVE drawn rect, handed in before every draw (`opener_rect`)
                self.popover.open_from(None);
                fx.push(Fx::App(AppFx::Requests(RequestsCmd::Mdblist { reply: self.tx.clone() })));
                if self.pane == Pane::Genre {
                    self.want_genres(fx);
                }
                self.rebuild(None, false);
            }
            // However the surface was dismissed (BACK, a pick, the host's own press), the panel
            // runs the morph back into its glyph.
            ScreenEvent::Closing => {
                if self.editing {
                    self.keyboard(false, false, fx);
                }
                self.popover.dismiss();
            }
            ScreenEvent::Tick(tick) => {
                self.popover.update(tick.dt());
                let mut changed = false;
                while let Ok(reply) = self.inbox.try_recv() {
                    changed |= self.receive(reply);
                }
                self.form.table.sel = cx
                    .focus
                    .current
                    .filter(|key| key.entry == self.entry)
                    .and_then(|key| self.form.index_of_key(RowKey(key.elem)).map(|row| row as i32))
                    .unwrap_or(self.form.table.sel);
                self.form.table.update(tick.dt(), self.frame(cx.measure).h);
                if self.editing {
                    let was = self.blink_us < BLINK_US;
                    self.blink_us = ((u64::from(self.blink_us) + u64::from(tick.dt_us)) % (2 * u64::from(BLINK_US))) as u32;
                    changed |= was != (self.blink_us < BLINK_US);
                }
                if changed {
                    fx.invalidate(Provenance::Input);
                }
            }
            ScreenEvent::FocusMoved { to, .. } => {
                if let Some(row) = self.form.index_of_key(RowKey(to.elem)) {
                    self.form.table.sel = row as i32;
                    // Leaving the typing row ends the typing; a theme search is only made by OK.
                    if self.editing && row != 0 {
                        self.keyboard(false, false, fx);
                    }
                }
            }
            ScreenEvent::Activate(elem) => return self.activate(*elem, fx),
            ScreenEvent::PressCommit(_) => {
                if let Some(key) = cx.focus.current {
                    return self.activate(key.elem, fx);
                }
            }
            ScreenEvent::Input(input) => match &input.kind {
                InputKind::SystemKeyboard(up) => {
                    self.editing = *up;
                    self.blink_us = 0;
                    fx.invalidate(Provenance::Input);
                }
                InputKind::Text(edit) if self.editing || matches!(cx.owner, InputOwner::System(_)) => self.edit(edit),
                InputKind::Key { key, sym, edge, .. } if *edge == Edge::Down => {
                    if self.editing {
                        let edit = match (*key, *sym) {
                            (Key::Left, _) => Some(TextEdit::Left),
                            (Key::Right, _) => Some(TextEdit::Right),
                            (_, plx_ui::consts::SDLK_BACKSPACE) => Some(TextEdit::Backspace),
                            (_, plx_ui::consts::SDLK_CLEAR) => Some(TextEdit::Clear),
                            _ => None,
                        };
                        if let Some(edit) = edit {
                            self.edit(&edit);
                            return Handled::Yes;
                        }
                        match *key {
                            Key::Back => self.keyboard(false, false, fx),
                            Key::Ok | Key::Down => self.keyboard(false, true, fx),
                            _ => {}
                        }
                        return Handled::Yes;
                    }
                    match *key {
                        Key::Back | Key::Left => self.back(fx),
                        Key::Right => {
                            let sel = self.form.table.sel;
                            if self.form.table.row_opens(sel) {
                                if let Some(&value) = usize::try_from(sel).ok().and_then(|i| self.form.id_at(i)) {
                                    self.choose(self.pane, value, fx);
                                }
                            }
                        }
                        _ => return Handled::No,
                    }
                    return Handled::Yes;
                }
                _ => {}
            },
            _ => {}
        }
        Handled::No
    }
}

impl<H: ContentLike> Focusable<H> for FindScreen {
    fn groups(&self, cx: &Cx<'_, H>, out: &mut Vec<GroupSpec>) {
        out.push(GroupSpec {
            id: GroupId(0),
            kind: GroupKind::Column,
            seat: Seat::Remembered,
            reachable: AxisMask::BOTH,
            edge: [EdgeRule::Stop; 4],
            extent: self.frame(cx.measure),
            len: self.form.focusable_len(),
            elem: ElemKind::Bare,
        });
    }
    fn group_of(&self, elem: &u32, _: &Cx<'_, H>) -> Option<GroupId> {
        self.form.index_of_key(RowKey(*elem)).map(|_| GroupId(0))
    }
    fn neighbour(&self, key: FocusKey<u32>, dir: Dir, _: &Cx<'_, H>) -> Step<u32> {
        let delta = match dir {
            Dir::Up => -1,
            Dir::Down => 1,
            _ => return Step::Edge,
        };
        match self.form.step_key(RowKey(key.elem), delta) {
            Some(next) => Step::Move(FocusKey { entry: self.entry, elem: next.0 }),
            None => Step::Edge,
        }
    }
    fn place(&self, elem: &u32, cx: &Cx<'_, H>, _: At) -> Option<Placed> {
        let row = self.form.index_of_key(RowKey(*elem))?;
        let rect = self.form.table.row_frame(self.frame(cx.measure), row as i32)?;
        Some(Placed { rect, rest_rect: rect, clip: self.frame(cx.measure), index: Some(row as u32) })
    }
    fn reconcile(&self, want: FocusKey<u32>, cx: &Cx<'_, H>) -> FocusKey<u32> {
        if self.group_of(&want.elem, cx).is_some() {
            want
        } else {
            FocusKey { entry: self.entry, elem: self.form.opening_key().map_or(0, |k| k.0) }
        }
    }
    fn seat(&self, _: GroupId, _: Placed, _: &Cx<'_, H>) -> FocusKey<u32> {
        FocusKey { entry: self.entry, elem: self.form.selected_key().map_or(0, |k| k.0) }
    }
}

impl<H: ContentLike> Screen<H> for FindScreen {
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
    fn name(&self) -> &'static str {
        "find"
    }
    fn state(&self) -> &dyn LogicalState {
        self
    }
    fn crumb(&self, _: &Cx<'_, H>) -> Option<Cow<'_, str>> {
        None
    }
    /// The glyph in the top-right pill is this panel's opener: the dispatcher's lift pass draws it
    /// lit above the dim and the panel at the morph's `opener_alpha`, gone while the panel stands
    /// and back as the droplet drains into it.
    fn bar_opener(&self) -> Option<u32> {
        Some(self.glyph())
    }
    /// The glyph's LIVE drawn rect, re-read every frame so a glyph that moves while the panel opens
    /// or closes (the bar's tuck) is followed.
    fn opener_rect(&mut self, drawn: Rect) {
        self.popover.track_opener(drawn);
    }
    fn opener_alpha(&self) -> f32 {
        self.popover.opener_alpha()
    }
    /// The COMPACT dim, as every menu hung off a control.
    fn scrim(&self) -> Scrim {
        self.popover.dim(plx_ui::theme::underlay::DIM_COMPACT)
    }
    fn prepare(&mut self, _: &mut Budget, _: &Cx<'_, H>) {}
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, H>) {
        let p = f.painter.alpha(f.page_alpha);
        let measure = f.measure;
        let frame = self.frame(measure);
        let m = self.popover.content_painter_on(f.painter, 0.0);
        plx_ui::profile::phase("find.panel", || {
            self.popover.panel(m, frame, PANEL_RAD, f.underlay, plx_ui::widgets::Ground::Menu);
            self.popover.morph_rows(m, frame, PANEL_RAD, |m| self.form.table.draw(m, frame, measure));
        });
        if self.working {
            plx_ui::placeholder::note(p, plx_ui::placeholder::Reason::WorkingReadout, "find-working");
        }
        if self.editing && self.pane == Pane::Find && self.blink_us < BLINK_US {
            if let Some(row) = self.form.table.row_frame(frame, 0) {
                let text = self.theme_input.text();
                let head = measure.width_str(text.get(..self.theme_input.caret()).unwrap_or(text), plx_ui::theme::size::BODY, false);
                let x = row.x - plx_ui::table::SIDE + plx_ui::table::LABEL_X + head;
                let (cap_top, cap_base) = plx_gfx::text::text_cap_band(plx_ui::theme::size::BODY, 1);
                let y = plx_gfx::text::text_vcenter_y(plx_ui::theme::size::BODY, 1, row.cy());
                let ink = plx_ui::theme::TEXT_PRIMARY;
                p.rect(Rect::new(x, y + cap_top, CARET_W, cap_base - cap_top), 0.0, ink, ink, 0.0);
            }
        }
        for index in 0..self.form.table.n_rows() as usize {
            let Some(key) = self.form.key_at(index) else { continue };
            if let Some(placed) = <Self as Focusable<H>>::place(self, &key.0, f.cx, At::Drawn) {
                f.stop(
                    p,
                    Stop {
                        key: FocusKey { entry: self.entry, elem: key.0 },
                        rect: placed.rect,
                        rest_rect: placed.rest_rect,
                        clip: placed.clip,
                        hover: Hover::Focus,
                        activate: Activate::Immediate,
                    },
                );
            }
        }
    }
    fn render(&self) -> RenderStrategy {
        RenderStrategy::Page
    }
}

impl LogicalState for FindScreen {
    fn write(&self, c: &mut Canon) {
        self.arg.write(c);
        c.str(self.pane.word()).u32(self.rev).bool(self.editing);
        c.seq(self.form.focusable_len());
        for i in 0..self.form.table.n_rows() as usize {
            if let Some(key) = self.form.key_at(i) {
                c.u32(key.0);
            }
        }
        self.form.table.write_motion(c);
    }
    fn probe(&self, out: &mut String) {
        out.push_str("find:");
        out.push_str(self.pane.word());
    }
}
