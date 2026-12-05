//! What the Requests page does with a press, a key, a wheel turn, a tick or a move of focus.
use super::*;
use crate::registry::{HomeTab, SearchReq};
use plx_machine::machine::{Edge, InputKind, InputOwner, Machine, TextEdit, Tick};
use plx_ui::cards::{CardEvent, StackEvent};
use plx_ui::screen::{At, Focusable};
use taste::History;

impl RequestsScreen {
    /// Raise or lower the keyboard. Lowering it commits the words, unless the viewer backed out.
    pub(super) fn keyboard<H: ContentLike>(&mut self, up: bool, commit: bool, fx: &mut Effects<'_, H>) {
        if self.editing == up {
            return;
        }
        let theme = self.theme_editing();
        if !up && commit {
            if theme {
                self.commit_theme(fx);
            } else {
                self.commit(fx);
            }
        } else if !up && theme {
            // Backing out of a theme search puts back the words that were searched.
            let held = self.keyword_search.as_ref().map_or("", |s| s.query.as_str()).to_owned();
            let end = held.len();
            self.theme_input = TextBuffer::new(held, end);
            self.update_theme_field();
        }
        self.editing = up;
        self.blink_us = 0;
        if up && !theme {
            let text = self.query.text().to_string();
            let end = text.len();
            self.query = TextBuffer::new(text, end);
            self.stack.scroll_to(0.0);
        }
        fx.push(Fx::Deliver(MachineId::Instance(self.instance), Delivery::Keyboard { up }));
        fx.invalidate(Provenance::Input);
    }

    fn edit<H: ContentLike>(&mut self, edit: &TextEdit, fx: &mut Effects<'_, H>) {
        if self.theme_editing() {
            self.theme_input.edit(edit);
            self.update_theme_field();
        } else {
            self.query.edit(edit);
        }
        self.blink_us = 0;
        fx.invalidate(Provenance::Input);
    }

    /// What lies under the search field: where Down from it goes.
    fn below_field(&self) -> Option<GroupId> {
        match self.mode() {
            Mode::Films if self.films.row.cards.is_empty() => Some(NOTE_GROUP),
            Mode::Films => Some(Lane::Films.group()),
            Mode::Landing | Mode::Search => self.shown().next().map(|r| r.lane.group()),
        }
    }

    fn activate<H: ContentLike>(&mut self, elem: u32, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        use plx_ui::widgets::{
            TAB_KEY_CHIP, TAB_KEY_HOME, TAB_KEY_MOVIES, TAB_KEY_REQUESTS, TAB_KEY_SEARCH, TAB_KEY_SHOWS, TAB_KEY_WATCHLIST,
        };
        if elem >= plx_ui::dispatch::STRIP_BASE {
            let request = match elem {
                TAB_KEY_HOME => SearchReq::Tab(HomeTab::Home),
                TAB_KEY_MOVIES => SearchReq::Tab(HomeTab::Movies),
                TAB_KEY_SHOWS => SearchReq::Tab(HomeTab::Shows),
                TAB_KEY_WATCHLIST => SearchReq::Tab(HomeTab::Watchlist),
                TAB_KEY_SEARCH => SearchReq::Tab(HomeTab::Search),
                // The Requests mark is the page the viewer is already on.
                TAB_KEY_REQUESTS => return Handled::Yes,
                TAB_KEY_CHIP => SearchReq::Account,
                _ => return Handled::No,
            };
            self.keyboard(false, true, fx);
            fx.push(Fx::App(AppFx::Search(request)));
            return Handled::Yes;
        }
        if self.layer.is_some() {
            return match (layer::row_of(elem), elem) {
                (Some(row), _) => self.layer_choose(row, fx),
                (None, SCRIM) => {
                    self.close_layer(fx);
                    Handled::Yes
                }
                // The panel under the rows takes a press that misses them, so it never reaches the page.
                _ => Handled::Yes,
            };
        }
        match elem {
            FIELD => {
                self.keyboard(!self.editing, true, fx);
                return Handled::Yes;
            }
            REFINE => {
                let anchor = self.head_rect(cx.measure, REFINE, -self.stack.scroll()).unwrap_or_default();
                self.open_sheet(refine::Pane::Main, REFINE, anchor, fx);
                return Handled::Yes;
            }
            MOODS => {
                let anchor = self.head_rect(cx.measure, MOODS, -self.stack.scroll()).unwrap_or_default();
                self.open_sheet(refine::Pane::Moods, MOODS, anchor, fx);
                return Handled::Yes;
            }
            SORT => {
                let top = -self.stack.scroll();
                let anchor = self.head_rect(cx.measure, SORT, top).unwrap_or_default();
                self.open_sort(anchor, fx);
                return Handled::Yes;
            }
            UNDO => {
                self.undo_last(fx);
                return Handled::Yes;
            }
            RETRY => {
                self.retry_films(fx);
                return Handled::Yes;
            }
            _ => {}
        }
        match self.find_card(elem).map(|c| (c.kind, c.tmdb)) {
            Some((kind, tmdb)) => {
                self.open_title(kind, tmdb, fx);
                Handled::Yes
            }
            None => Handled::No,
        }
    }

    /// Back closes the innermost thing: the sheet or menu, a shown search, the Films page, then the page.
    fn back<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        if self.layer.is_some() {
            self.layer_back(fx);
        } else if !self.results.is_empty() || !self.query.text().is_empty() {
            self.clear(fx);
        } else if !self.back_in_films(fx) {
            fx.push(Fx::App(AppFx::Search(SearchReq::Back)));
        }
    }

    fn tick<H: ContentLike>(&mut self, tick: Tick, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) {
        self.now_ms = tick.ms;
        self.progress.set_now(tick.ms);
        self.seen_focus = self.focused_elem(cx);
        let mut changed = false;
        while let Ok(reply) = self.inbox.try_recv() {
            changed |= self.receive(reply);
        }
        if self.settle_mdblist(fx) | self.sync_lists(fx) {
            changed = true;
        }
        if self.progress.expire() {
            self.rev = self.rev.wrapping_add(1);
            changed = true;
        }
        changed |= self.release_kept();
        let owned = plx_plex::plex::owned::generation();
        if owned != self.owned_seen {
            self.owned_seen = owned;
            changed |= self.apply_owned();
        }
        if self.undo.as_ref().is_some_and(|u| tick.ms.wrapping_sub(u.since) >= taste::UNDO_MS) {
            self.undo = None;
            self.relabel();
            changed = true;
        }
        self.fill_films(fx);
        self.resolve_seat(fx);
        self.sync_status();
        self.read_ahead(fx);
        self.ask_scores(fx);
        if self.mode() == Mode::Landing {
            let rows = &self.rows;
            if let Some((kind, gen)) = self.progress.advance(|kind| {
                rows.iter().find(|r| r.lane == Lane::Mine).is_some_and(|r| {
                    r.cards.iter().any(|c| c.kind == kind && c.badge.is_some_and(progress::follows))
                })
            }) {
                self.ask(RequestsCmd::ProgressList { gen, kind, reply: self.tx.clone() }, fx);
            }
        }
        let dt = tick.dt();
        let head = self.head(cx.measure);
        head.row().step(self.entry, cx.focus.current, &mut self.capsules, &mut self.pop, dt);
        if self.layer.is_some() || self.leaving.is_some() {
            self.layer_tick(dt, cx);
        }
        if changed {
            fx.invalidate(Provenance::Landing(fx.from()));
        }
        if self.editing {
            let was = self.blink_us < BLINK_US;
            self.blink_us = ((u64::from(self.blink_us) + u64::from(tick.dt_us)) % (2 * u64::from(BLINK_US))) as u32;
            if was != (self.blink_us < BLINK_US) {
                fx.invalidate(Provenance::Input);
            }
        } else {
            self.blink_us = 0;
        }
    }

    /// A row that leaves out what the viewer hides can come up short of a screenful: it reads on
    /// until it has one. (An empty row has no shelf to ask with, so the page asks for it.)
    fn read_ahead<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        if self.mode() != Mode::Landing {
            return;
        }
        let short: Vec<Lane> = self
            .rows
            .iter()
            .filter(|r| r.lane.hides() && r.loaded && r.more && !r.asked && r.cards.len() < layout::SHELF_FILL && r.pages < 6)
            .map(|r| r.lane)
            .collect();
        for lane in short {
            self.want(lane, fx);
        }
    }

    /// Ask for the scores of the poster focus has rested on, once.
    fn ask_scores<H: ContentLike>(&mut self, fx: &mut Effects<'_, H>) {
        let Some((elem, since)) = self.score_wait else { return };
        if self.now_ms.wrapping_sub(since) < SCORES_MS {
            return;
        }
        self.score_wait = None;
        let Some((kind, tmdb)) = self.find_card(elem).map(|c| (c.kind, c.tmdb)) else { return };
        if self.scores.asked(kind, tmdb) {
            return;
        }
        self.scores.begin(kind, tmdb);
        self.ask(RequestsCmd::Scores { kind, tmdb, reply: self.tx.clone() }, fx);
    }

    /// Run `f` on the stack and the page it lays out (the stack is out of the page meanwhile).
    fn with_stack<R>(&mut self, f: impl FnOnce(&mut Stack<Sec>, &Self) -> R) -> R {
        let mut stack = std::mem::replace(&mut self.stack, Stack::new(self.entry));
        let got = f(&mut stack, &*self);
        self.stack = stack;
        got
    }

    fn stack_on<H: ContentLike>(
        &mut self,
        ev: &ScreenEvent<H>,
        cx: &Cx<'_, H>,
        fx: &mut Effects<'_, H>,
    ) -> Option<CardEvent<u32>> {
        match self.with_stack(|stack, page| stack.on(page, ev, cx, fx)) {
            Some(StackEvent::Card(Sec::Row(lane, _), CardEvent::Want(range))) => {
                self.want(lane, fx);
                Some(CardEvent::Want(range))
            }
            Some(StackEvent::Card(Sec::Grid(_), CardEvent::Want(range))) => {
                self.films.want(range.end);
                // The grid repeats an ask nothing answered: after a failed read that is the retry.
                if self.films.failed && !self.films.row.cards.is_empty() {
                    self.retry_films(fx);
                } else {
                    self.fill_films(fx);
                }
                Some(CardEvent::Want(range))
            }
            Some(StackEvent::Card(_, card)) => Some(card),
            _ => None,
        }
    }
}

impl<H: ContentLike> Machine<H> for RequestsScreen {
    type Ev = ScreenEvent<H>;
    fn step(&mut self, ev: &Self::Ev, cx: &Cx<'_, H>, fx: &mut Effects<'_, H>) -> Handled {
        let card = self.stack_on(ev, cx, fx);
        // A held poster opens its menu, anchored where the poster comes to rest.
        if let Some(CardEvent::Hold(elem)) = card {
            if self.layer.is_none() {
                let anchor = <Self as Focusable<H>>::place(self, &elem, cx, At::SpringTarget).map(|p| p.rest_rect).unwrap_or_default();
                self.open_hold(elem, anchor, fx);
            }
            return Handled::Yes;
        }
        match ev {
            ScreenEvent::Mount => {
                // No tick has reached the page yet, so its clock is 0 while the app's runs on: the wait for
                // the history is stamped from the step's own tick, or it would count as over on the first frame.
                self.now_ms = cx.tick.ms;
                self.progress.show();
                self.open(fx);
                self.want_genres(fx);
                self.want_mdblist(fx);
                self.ask_history(fx);
                self.reseat(FocusTarget::Elem(self.key(FIELD)), fx);
            }
            // Back from a title: what was asked for shows on its poster.
            ScreenEvent::Uncover => {
                self.progress.show();
                self.refresh(fx);
                self.want_mdblist(fx);
                if matches!(self.taste.history, History::Unavailable) {
                    self.ask_history(fx);
                }
            }
            ScreenEvent::Resume => self.progress.show(),
            ScreenEvent::WillLeave(_) | ScreenEvent::Unmount | ScreenEvent::Cover | ScreenEvent::Suspend => {
                self.progress.hide();
                self.keyboard(false, false, fx);
            }
            ScreenEvent::Activate(elem) => return self.activate(*elem, cx, fx),
            ScreenEvent::PressCommit(_) => {
                if let Some(CardEvent::Activate(elem)) = card {
                    return self.activate(elem, cx, fx);
                }
                if let Some(key) = cx.focus.current {
                    return self.activate(key.elem, cx, fx);
                }
            }
            ScreenEvent::Input(input) => match &input.kind {
                InputKind::SystemKeyboard(up) => {
                    if *up && !self.theme_editing() {
                        self.stack.scroll_to(0.0);
                    }
                    self.editing = *up;
                    self.blink_us = 0;
                }
                InputKind::Text(edit) if self.editing || matches!(cx.owner, InputOwner::System(_)) => self.edit(edit, fx),
                InputKind::Wheel { dy } => {
                    if !dy.is_finite() {
                        return Handled::Yes;
                    }
                    if self.layer.is_some() {
                        self.layer_wheel(*dy, fx);
                    } else if !self.editing {
                        let max = self.stack.max_scroll(&*self, cx);
                        let unit = if dy.fract() == 0.0 { plx_ui::table::ROW_H } else { plx_ui::consts::ROW_PITCH };
                        self.stack.scroll_to((self.stack.target() - dy * unit).clamp(0.0, max));
                        fx.invalidate(Provenance::Input);
                    }
                }
                InputKind::Key { key, sym, edge, .. } if *edge != Edge::Up => {
                    if self.editing {
                        let edit = match (*key, *sym) {
                            (Key::Left, _) => Some(TextEdit::Left),
                            (Key::Right, _) => Some(TextEdit::Right),
                            (_, plx_ui::consts::SDLK_BACKSPACE) => Some(TextEdit::Backspace),
                            (_, plx_ui::consts::SDLK_CLEAR) => Some(TextEdit::Clear),
                            _ => None,
                        };
                        if let Some(edit) = edit {
                            self.edit(&edit, fx);
                            return Handled::Yes;
                        }
                        match *key {
                            Key::Back => self.keyboard(false, false, fx),
                            Key::Ok => self.keyboard(false, true, fx),
                            Key::Down => {
                                let theme = self.theme_editing();
                                self.keyboard(false, true, fx);
                                if !theme {
                                    if let Some(group) = self.below_field() {
                                        self.reseat(FocusTarget::ContainerGroup(group), fx);
                                    }
                                }
                            }
                            _ => {}
                        }
                        return Handled::Yes;
                    }
                    if self.layer.is_some() {
                        return match *key {
                            Key::Back | Key::Left | Key::Right => self.layer_key(*key, fx),
                            _ => Handled::No,
                        };
                    }
                    let focused = cx.focus.current.map(|k| k.elem);
                    if *key == Key::Up && focused == Some(FIELD) && !self.pushed {
                        self.reseat(FocusTarget::Elem(self.key(plx_ui::widgets::TAB_KEY_REQUESTS)), fx);
                        return Handled::Yes;
                    }
                    if *key == Key::Back {
                        self.back(fx);
                        return Handled::Yes;
                    }
                    return Handled::No;
                }
                _ => return Handled::No,
            },
            ScreenEvent::Tick(tick) => self.tick(*tick, cx, fx),
            ScreenEvent::FocusMoved { to, .. } => {
                let elem = to.elem;
                if self.editing {
                    if self.theme_editing() {
                        // Leaving the typing row ends the typing, and a theme search is only made by OK.
                        if layer::row_of(elem) != Some(0) {
                            self.keyboard(false, false, fx);
                        }
                    } else if elem != FIELD {
                        self.keyboard(false, true, fx);
                    }
                }
                if let (Some(layer), Some(row)) = (self.layer.as_mut(), layer::row_of(elem)) {
                    layer.table.sel = row as i32;
                }
                self.score_wait = self.find_card(elem).map(|_| (elem, self.now_ms));
                if self.editing && !self.theme_editing() {
                    self.stack.scroll_to(0.0);
                }
                fx.invalidate(Provenance::Input);
            }
            _ => return Handled::No,
        }
        Handled::Yes
    }
}
