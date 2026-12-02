//! The Requests page as the card stack lays it out: its sections, where each element stands, how
//! focus moves between them, and the state the page reports.
use super::*;
use crate::registry::PageMemory;
use plx_platform::i18n::msg;
use plx_ui::cards::{GridSpec, StackPage};
use plx_ui::consts::MARGIN_X;
use plx_ui::frame::Budget;
use plx_ui::screen::{AxisMask, Dir, EdgeRule, ElemKind, GroupKind, GroupSpec, Link, Placed, RenderStrategy, Screen, Seat};
use plx_ui::widgets::{StatusKind, StatusOverlay};
use std::borrow::Cow;

impl RequestsScreen {
    /// How far the header rises on a page pushed over a title, which has no strip above it.
    pub(super) fn lift(&self) -> f32 {
        if self.pushed { layout::PUSHED_LIFT } else { 0.0 }
    }

    /// How tall the header block is, which depends on what stands under it.
    pub(super) fn head_height(&self) -> f32 {
        let height = match self.mode() {
            Mode::Landing => layout::HEAD_H,
            Mode::Films => layout::FILMS_HEAD_H,
            Mode::Search => layout::SEARCH_HEAD_H,
        };
        height - self.lift()
    }

    /// The header's controls, left to right.
    pub(super) fn head_elems(&self) -> ([u32; 4], usize) {
        let mode = self.mode();
        let mut out = [FIELD; 4];
        let mut n = 1;
        if mode != Mode::Search {
            out[n] = REFINE;
            n += 1;
        }
        if self.undo.is_some() {
            out[n] = UNDO;
            n += 1;
        }
        if mode == Mode::Films {
            out[n] = SORT;
            n += 1;
        }
        (out, n)
    }

    pub(super) fn head_has(&self, elem: u32) -> bool {
        let (elems, n) = self.head_elems();
        elems[..n].contains(&elem)
    }

    /// Where the header's pills stand, measured again only when a word or the page's mode changes.
    pub(super) fn head_layout(&self, measure: &dyn Measure) -> layout::Head {
        let mode = self.mode();
        if let Some((stamp, was, head)) = self.head_cache.get() {
            if stamp == self.head_stamp && was == mode {
                return head;
            }
        }
        let head = layout::head(
            measure,
            (mode != Mode::Search).then_some(self.refine_label.as_c_str()),
            self.undo_label.as_deref(),
            (mode == Mode::Films).then_some(self.sort_label.as_c_str()),
        );
        self.head_cache.set(Some((self.head_stamp, mode, head)));
        head
    }

    /// Whether the search field is open: focused, being typed in, or holding a query. Otherwise it
    /// is the round icon button.
    pub(super) fn field_open(&self, focus: Option<u32>) -> bool {
        (self.editing && !self.theme_editing()) || focus == Some(FIELD) || !self.query.text().trim().is_empty()
    }

    /// The element of this page that holds focus.
    pub(super) fn focused_elem<H: ContentLike>(&self, cx: &Cx<'_, H>) -> Option<u32> {
        cx.focus.current.filter(|k| k.entry == self.entry).map(|k| k.elem)
    }

    /// Header control `elem`'s rectangle, for a page whose top stands at `top` on the screen;
    /// `open` is [`field_open`](Self::field_open).
    pub(super) fn head_rect(&self, measure: &dyn Measure, elem: u32, top: f32, open: bool) -> Option<Rect> {
        let at = |r: Rect| Rect::new(r.x, r.y + top - self.lift(), r.w, r.h);
        match elem {
            FIELD => Some(at(if open { layout::FIELD } else { layout::ICON })),
            REFINE => self.head_layout(measure).refine.map(at),
            UNDO => self.head_layout(measure).undo.map(at),
            SORT => self.head_layout(measure).sort.map(at),
            _ => None,
        }
    }

    /// The Films page's note band, for a page whose note section stands at `top` on the screen.
    pub(super) fn note_band(&self, top: f32) -> Rect {
        layout::status_band(top, self.editing)
    }

    /// The Retry action of a failed Films page: drawn and hit-tested from the same rectangle.
    pub(super) fn retry_rect(&self, measure: &dyn Measure, top: f32) -> Rect {
        StatusOverlay::new(self.note_band(top), msg::requests_failed_c(), StatusKind::Failed)
            .action(msg::requests_filter_retry_c())
            .action_frame_measured(measure)
            .unwrap_or_default()
    }

    /// The poster rows' sections, where the page shows them.
    fn row_section(&self, lane: Lane) -> SectionSpec<Sec> {
        SectionSpec::new(
            self.sec(lane),
            plx_ui::cards::Kind::Shelf { style: &layout::POSTER, heading: layout::HEAD_TO_ROW },
            lane.group(),
        )
        .seated(Seat::Projected)
        .edges([EdgeRule::Geometric, EdgeRule::Geometric, EdgeRule::Stop, EdgeRule::Stop])
        .of_kind(ElemKind::Card)
    }

    /// The poster to land on when focus comes into `cards` from a control: the one the viewer last
    /// had there, else the first.
    fn landing_card<H: ContentLike>(&self, cx: &Cx<'_, H>, lane: Lane, cards: &[Card]) -> Option<u32> {
        let valid = |elem: &u32| cards.iter().any(|c| c.elem == *elem);
        cx.focus.remembered(lane.group()).filter(valid).or(cards.first().map(|c| c.elem))
    }
}

impl<H: ContentLike> StackPage<H> for RequestsScreen {
    type Key = Sec;
    type Cards<'a> = RowCards<'a>;

    fn revision(&self, _cx: &Cx<'_, H>) -> u64 {
        let mix = |h: u64, v: u64| (h ^ v).wrapping_mul(0x0100_0000_01b3);
        let mut h = mix(0xcbf2_9ce4_8422_2325, u64::from(self.rows_gen));
        h = mix(h, self.rev);
        h = mix(h, self.head_stamp);
        h = mix(h, self.mode() as u64);
        h = mix(h, u64::from(self.grid_gen));
        h = mix(h, u64::from(self.editing));
        h = mix(h, u64::from(self.keyboard_up()));
        h = mix(h, self.films.note().map_or(0, |n| n as u64 + 1));
        h = mix(h, self.films.row.cards.len() as u64);
        if let Some(layer) = &self.layer {
            h = mix(mix(h, 1), layer.stamp);
        }
        for row in self.shown() {
            h = mix(mix(h, u64::from(row.lane.ordinal())), row.cards.len() as u64);
        }
        h
    }

    fn pending(&self, _cx: &Cx<'_, H>, want: &u32) -> bool {
        self.layer.is_some() && layer::row_of(*want).is_some()
    }

    fn sections(&self, cx: &Cx<'_, H>, out: &mut Vec<SectionSpec<Sec>>) {
        use plx_ui::cards::Kind as Shape;
        out.push(SectionSpec::new(Sec::Head, Shape::Custom { height: self.head_height(), focusable: true }, FIELD_GROUP));
        match self.mode() {
            Mode::Landing => {
                out.push(SectionSpec::new(Sec::Moods, Shape::Custom { height: layout::MOODS_H, focusable: true }, moods::GROUP));
                out.extend(self.shown().map(|row| self.row_section(row.lane)));
            }
            Mode::Films if self.films.row.cards.is_empty() => {
                let focusable = matches!(self.films.note(), Some(films::Note::Failed));
                out.push(SectionSpec::new(Sec::Note, Shape::Custom { height: layout::NOTE_H, focusable }, NOTE_GROUP));
            }
            Mode::Films => {
                let lift = self.lift();
                let spec = GridSpec::new(layout::GRID_TOP - lift, layout::GRID_TOP - lift).columns(layout::COLS, layout::GRID_STYLE, MARGIN_X);
                out.push(SectionSpec::new(Sec::Grid(self.grid_gen), Shape::Grid { spec }, Lane::Films.group()).of_kind(ElemKind::Card));
            }
            Mode::Search => out.extend(self.shown().map(|row| self.row_section(row.lane))),
        }
        if let Some(layer) = &self.layer {
            let rect = layer.panel(cx.measure, self.keyboard_up());
            out.push(SectionSpec::new(Sec::Layer, Shape::Overlay { rect, focusable: true }, layer::GROUP));
        }
    }

    fn fallback(&self, _cx: &Cx<'_, H>, out: &mut Vec<Sec>) {
        out.push(Sec::Head);
    }

    fn cards<'a>(&'a self, _cx: &'a Cx<'_, H>, k: Sec) -> Option<RowCards<'a>> {
        self.cards_of(k)
    }

    fn card_has_menu(&self, _cx: &Cx<'_, H>, k: Sec, _elem: &u32) -> bool {
        matches!(k, Sec::Row(..) | Sec::Grid(_))
    }

    fn elem_of(&self, k: Sec) -> Option<u32> {
        (k == Sec::Head).then_some(FIELD)
    }

    fn plain_len(&self, k: Sec) -> usize {
        match k {
            Sec::Head => self.head_elems().1,
            Sec::Moods => moods::LEN,
            Sec::Note => usize::from(matches!(self.films.note(), Some(films::Note::Failed))),
            Sec::Layer => self.layer.as_ref().map_or(0, |l| l.rows.len()),
            Sec::Grid(_) | Sec::Row(..) => 0,
        }
    }

    fn plain_elem(&self, k: Sec, n: usize) -> Option<u32> {
        match k {
            Sec::Head => {
                let (elems, len) = self.head_elems();
                (n < len).then(|| elems[n])
            }
            Sec::Moods => (n < moods::LEN).then(|| moods::elem(n)),
            Sec::Note => (n == 0 && <Self as StackPage<H>>::plain_len(self, k) == 1).then_some(RETRY),
            Sec::Layer => self.layer.as_ref()?.rows.get(n).map(|row| layer::elem(*row)),
            Sec::Grid(_) | Sec::Row(..) => None,
        }
    }

    fn plain_step(&self, k: Sec, at: usize, dir: Dir) -> Option<usize> {
        let len = <Self as StackPage<H>>::plain_len(self, k);
        let (back, forward) = if k == Sec::Layer { (Dir::Up, Dir::Down) } else { (Dir::Left, Dir::Right) };
        if dir == back {
            at.checked_sub(1)
        } else if dir == forward {
            (at + 1 < len).then_some(at + 1)
        } else {
            None
        }
    }

    fn focus_rect(&self, cx: &Cx<'_, H>, k: Sec, section: Rect) -> Rect {
        match k {
            Sec::Head => self.head_rect(cx.measure, FIELD, section.y, self.field_open(self.focused_elem(cx))).unwrap_or_default(),
            Sec::Moods => Rect::new(MARGIN_X, section.y + layout::MOODS_ROW, SCR_W - 2.0 * MARGIN_X, layout::MOOD_H),
            Sec::Note => self.retry_rect(cx.measure, section.y),
            Sec::Layer | Sec::Grid(_) | Sec::Row(..) => section,
        }
    }

    fn element_rect(&self, cx: &Cx<'_, H>, k: Sec, n: usize, section: Rect) -> Rect {
        match k {
            Sec::Head => {
                let elem = <Self as StackPage<H>>::plain_elem(self, k, n).unwrap_or(FIELD);
                self.head_rect(cx.measure, elem, section.y, self.field_open(self.focused_elem(cx))).unwrap_or_default()
            }
            Sec::Moods => moods::rect(n, self.mood_scroll.pos, section.y),
            Sec::Layer => match self.layer.as_ref().and_then(|l| Some((l, *l.rows.get(n)?))) {
                Some((layer, row)) => layer.row_rect(section, row),
                None => section,
            },
            Sec::Note | Sec::Grid(_) | Sec::Row(..) => self.focus_rect(cx, k, section),
        }
    }

    fn plain_group(&self, _cx: &Cx<'_, H>, k: Sec, id: GroupId, extent: Rect) -> GroupSpec {
        let layer = k == Sec::Layer;
        GroupSpec {
            id,
            kind: if layer { GroupKind::Column } else { GroupKind::Row { wrap: false } },
            seat: Seat::First,
            reachable: AxisMask::BOTH,
            edge: if layer {
                [EdgeRule::Stop; 4]
            } else {
                [EdgeRule::Geometric, EdgeRule::Geometric, EdgeRule::Stop, EdgeRule::Stop]
            },
            extent,
            len: <Self as StackPage<H>>::plain_len(self, k),
            elem: ElemKind::Bare,
        }
    }

    fn seat_override(&self, cx: &Cx<'_, H>, k: Sec, _from: Placed) -> Option<u32> {
        let focus = cx.focus.current.map(|key| key.elem);
        // Focus coming down from the header or a mood lands on the poster the viewer last had in
        // the row, not on the one the pill's position projects onto.
        let from_controls = || focus.is_some_and(|e| self.head_has(e) || moods::place(e).is_some() || e == RETRY);
        match k {
            Sec::Head => Some(cx.focus.remembered(FIELD_GROUP).filter(|e| self.head_has(*e)).unwrap_or(FIELD)),
            Sec::Moods => Some(cx.focus.remembered(moods::GROUP).filter(|e| moods::place(*e).is_some()).unwrap_or_else(|| moods::elem(0))),
            Sec::Note => Some(RETRY),
            Sec::Layer => {
                let layer = self.layer.as_ref()?;
                let row = layer.rows.iter().find(|r| **r as i32 == layer.table.sel).or(layer.rows.first())?;
                Some(layer::elem(*row))
            }
            Sec::Grid(_) if from_controls() => self.landing_card(cx, Lane::Films, &self.films.row.cards),
            Sec::Row(lane, _) if from_controls() => {
                let row = self.shown().find(|r| r.lane == lane)?;
                self.landing_card(cx, lane, &row.cards)
            }
            Sec::Grid(_) | Sec::Row(..) => None,
        }
    }

    /// The moods and the note belong to the header block: the search pill stays in view above them.
    fn reveal_with(&self, k: Sec) -> Option<Sec> {
        matches!(k, Sec::Moods | Sec::Note).then_some(Sec::Head)
    }

    fn reveal_margin(&self, _k: Sec) -> f32 {
        match self.mode() {
            Mode::Landing => self.head_height() + layout::MOODS_H,
            Mode::Films | Mode::Search => self.head_height(),
        }
    }

    fn shelf_foot(&self, _cx: &Cx<'_, H>, _k: Sec) -> f32 {
        plx_ui::consts::UNDER_LABEL_AIR
    }

    fn wide_extent(&self, _k: Sec) -> bool {
        false
    }

    /// A poster that went away (a list replaced its row, a mark hid it) is replaced by the first
    /// row of the layer when one is open, else by the header's own control.
    fn recover(&self, _cx: &Cx<'_, H>, _want: &u32) -> Option<u32> {
        match &self.layer {
            Some(layer) => layer.rows.first().map(|row| layer::elem(*row)),
            None => Some(self.home_elem()),
        }
    }
}

plx_ui::focusable_via_view!(RequestsScreen, H: [ContentLike], view);

impl RequestsScreen {
    fn view<H: ContentLike>(&self) -> impl plx_ui::screen::Focusable<H> + '_ {
        self.stack.view(self)
    }
}

impl<H: ContentLike> Screen<H> for RequestsScreen {
    fn glides(&self) -> bool {
        true
    }
    fn name(&self) -> &'static str {
        "requests"
    }
    fn state(&self) -> &dyn LogicalState {
        self
    }
    fn crumb(&self, _: &Cx<'_, H>) -> Option<Cow<'_, str>> {
        None
    }
    fn prepare(&mut self, _: &mut Budget, cx: &Cx<'_, H>) {
        self.render.prepare(self.query.text(), self.query.caret(), cx);
    }
    fn draw(&mut self, f: &mut DrawFrame<'_, '_, H>) {
        render::draw(self, f);
    }
    fn render(&self) -> RenderStrategy {
        RenderStrategy::Page
    }
    /// The strip, the header, then what stands under it, each linked to its neighbours. The layer
    /// has none: it is entered by the move that opens it and left by closing it. A page pushed over a
    /// title has no strip to link to.
    fn links(&self, out: &mut Vec<Link>) {
        if !self.pushed {
            out.push(Link { from: STRIP, dir: Dir::Down, to: FIELD_GROUP });
            out.push(Link { from: FIELD_GROUP, dir: Dir::Up, to: STRIP });
        }
        let mut link = |above, below| {
            out.push(Link { from: above, dir: Dir::Down, to: below });
            out.push(Link { from: below, dir: Dir::Up, to: above });
        };
        let mut above = FIELD_GROUP;
        match self.mode() {
            Mode::Landing => {
                link(above, moods::GROUP);
                above = moods::GROUP;
            }
            Mode::Films if self.films.row.cards.is_empty() => {
                if matches!(self.films.note(), Some(films::Note::Failed)) {
                    link(above, NOTE_GROUP);
                }
                return;
            }
            Mode::Films => {
                link(above, Lane::Films.group());
                return;
            }
            Mode::Search => {}
        }
        for row in self.shown() {
            let below = row.lane.group();
            link(above, below);
            above = below;
        }
    }
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
    fn memory(&self) -> PageMemory {
        PageMemory::None
    }
}

impl LogicalState for RequestsScreen {
    fn write(&self, c: &mut Canon) {
        c.u32(self.entry.0).u32(self.instance.0).bool(self.pushed);
        c.u32(self.phase as u32).u32(self.mode() as u32).bool(self.editing).u32(self.blink_us).bool(self.searching);
        c.str(self.query.text()).u64(self.query.caret() as u64).str(&self.searched);
        self.stack.write_scroll(c);
        c.u32(self.next_elem).u32(self.rows_gen).u32(self.grid_gen).u32(self.browse_gen).u32(self.keyword_gen);
        c.u64(self.head_stamp).u64(self.rev);
        let b = &self.browse;
        c.u32(b.genre.unwrap_or(0)).u32(u32::from(b.from.unwrap_or(0))).u32(u32::from(b.to.unwrap_or(0)));
        c.str(b.language.unwrap_or("")).u32(u32::from(b.runtime_min.unwrap_or(0))).u32(u32::from(b.runtime_max.unwrap_or(0)));
        c.u32(u32::from(b.min_score.unwrap_or(0))).bool(b.few_votes);
        c.seq(b.keywords.len());
        for id in &b.keywords {
            c.u32(*id);
        }
        c.str(self.theme_input.text()).u64(self.theme_input.caret() as u64);
        if let Some(search) = &self.keyword_search {
            c.str(&search.query).u32(search.page).bool(search.waiting).bool(search.failed);
            if let Some(page) = &search.found {
                c.u32(page.pages).seq(page.items.len());
                for word in &page.items {
                    c.u32(word.id).str(&word.name);
                }
            } else {
                c.u32(0).seq(0);
            }
        } else {
            c.str("");
        }
        match &self.layer {
            None => {
                c.u32(0);
            }
            Some(layer) => {
                match &layer.kind {
                    LayerKind::Sheet(pane) => c.u32(1).str(pane.word()),
                    LayerKind::Sort => c.u32(2),
                    LayerKind::Hold(elem) => c.u32(3).u32(*elem),
                };
                c.u32(layer.table.sel as u32).u64(layer.stamp).bool(layer.working);
                c.u32(layer.draft.0.map_or(0, u32::from)).u32(layer.draft.1.map_or(0, u32::from));
                layer.table.write_motion(c);
            }
        }
        let f = &self.films;
        c.bool(f.open).u32(f.sort as u32).u32(f.page as u32).u32(f.read).u32(f.total).bool(f.capped);
        c.bool(f.pending.is_some()).u32(f.scanned).bool(f.failed).bool(f.done).u32(f.shown.len() as u32).u32(f.opener);
        c.u32(f.seat.map_or(u32::MAX, |(row, col)| (row * 100 + col) as u32));
        c.u32(match self.taste.history {
            taste::History::Idle => 0,
            taste::History::Loading => 1,
            taste::History::Ready(_) => 2,
            taste::History::Unavailable => 3,
        });
        c.bool(self.taste.feedback.show_watched).u32(self.taste.feedback.signals.len() as u32).bool(self.undo.is_some());
        c.f32(self.mood_scroll.pos).f32(self.mood_scroll.vel).f32(self.mood_target);
        let rows = self.rows.iter().chain(self.results.iter()).chain([&self.films.row]);
        c.seq(rows.clone().count());
        for row in rows {
            c.u32(row.lane.ordinal()).bool(row.loaded).bool(row.failed).bool(row.more).bool(row.asked);
            c.u32(row.pages).u32(row.skip).u32(row.epoch).u32(row.held.len() as u32);
            c.seq(row.cards.len());
            for card in &row.cards {
                c.u32(card.elem).bool(card.watched).bool(card.rejected);
            }
            if let Some(shelf) = self.stack.shelf(self.sec(row.lane)) {
                shelf.write(c);
            }
        }
        if let Some(grid) = self.stack.grid(Sec::Grid(self.grid_gen)) {
            grid.write_bands(c);
            grid.write_pop(c);
        }
    }
    fn probe(&self, out: &mut String) {
        out.push_str(&self.probe_line());
    }
}
