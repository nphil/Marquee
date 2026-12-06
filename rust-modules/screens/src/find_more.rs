//! **"More to download"**: the Seerr titles the library does not hold that match a tab's Refine or
//! Mood, read the way Discover reads them and offered under the library's own results. A page owns
//! one [`FindMore`], feeds it the filter, ticks it and draws its cards as a shelf.
use std::sync::mpsc::{channel, Receiver, Sender};

use crate::registry::find::{FindFilter, FindScope};
use crate::registry::{AppFx, AppLike, ContentArg, ContentReq, RequestsCmd, RequestsReply};
use plx_appkit::progress_words::badge_word;
use plx_machine::machine::{Effects, Fx, Measure};
use plx_plex::plex::seerr::{self, Badge, Browse, Kind, Sort, Title};
use plx_ui::cards::{CardSource, Tile, TileLabel};
use plx_ui::tile::{TileFacts, TileKind};
use plx_ui::widgets::Art;
use plx_ui::Painter;

/// How many cards the section aims to hold, and how many Seerr pages it reads to get them: a page
/// holds twenty titles and a library tab hides the ones it already has.
const WANT: usize = 20;
const PAGES: u32 = 3;

pub struct MoreCard {
    pub kind: Kind,
    pub tmdb: u32,
    name: String,
    year: String,
    thumb: String,
    badge: Option<Badge>,
}

/// One kind of title being read: films or shows.
struct Lane {
    tv: bool,
    read: u32,
    more: bool,
    asked: bool,
    cards: Vec<MoreCard>,
}

pub struct FindMore {
    tx: Sender<RequestsReply>,
    inbox: Receiver<RequestsReply>,
    art: Option<plx_plex::plex::ServerId>,
    art_asked: bool,
    /// What is being read: the Seerr side of the filter, none while no filter is on.
    browse: Option<Browse>,
    /// Or the typed words of a Search page: Seerr's own search, not browse.
    search: Option<String>,
    gen: u32,
    lanes: Vec<Lane>,
    /// Every lane has landed at least once (or failed).
    settled: bool,
    merged: Vec<MoreCard>,
}

impl Default for FindMore {
    fn default() -> Self {
        Self::new()
    }
}

impl FindMore {
    pub fn new() -> Self {
        let (tx, inbox) = channel();
        Self { tx, inbox, art: None, art_asked: false, browse: None, search: None, gen: 0, lanes: Vec::new(), settled: true, merged: Vec::new() }
    }

    /// Start over for `filter` on a page of `scope`: a Home page reads films and shows, a Shows tab
    /// shows, anything else films. An empty filter shows nothing.
    pub fn set<H: AppLike>(&mut self, filter: &FindFilter, scope: FindScope, fx: &mut Effects<'_, H>) {
        self.gen = self.gen.wrapping_add(1);
        self.lanes.clear();
        self.merged.clear();
        // Hiding watched titles is the library's own switch; Seerr cannot narrow by it.
        if filter.browse.is_empty() && filter.genre_name.is_none() {
            self.browse = None;
            self.settled = true;
            return;
        }
        self.browse = Some(filter.browse.clone());
        // A film genre's id and a running time mean nothing to Seerr's show list, so a Home page asks
        // for shows only when the filter has neither: a show outside the genre is not a match.
        let shows_too = filter.browse.genre.is_none() && filter.browse.runtime_min.is_none() && filter.browse.runtime_max.is_none();
        let tvs: &[bool] = match scope {
            FindScope::Home if shows_too => &[false, true],
            FindScope::Home => &[false],
            FindScope::Shows | FindScope::ShowsLibrary => &[true],
            FindScope::Movies | FindScope::MoviesLibrary | FindScope::Discover => &[false],
        };
        self.lanes = tvs.iter().map(|&tv| Lane { tv, read: 0, more: true, asked: false, cards: Vec::new() }).collect();
        self.settled = false;
        if !self.art_asked {
            self.art_asked = true;
            fx.push(Fx::App(AppFx::Requests(RequestsCmd::Art { reply: self.tx.clone() })));
        }
        self.fill(fx);
    }

    /// Start over for the typed `words` of a Search page, listing `tv` shows or films. Empty words
    /// show nothing.
    pub fn set_search<H: AppLike>(&mut self, words: &str, tv: bool, fx: &mut Effects<'_, H>) {
        self.gen = self.gen.wrapping_add(1);
        self.lanes.clear();
        self.merged.clear();
        self.browse = None;
        if words.is_empty() {
            self.search = None;
            self.settled = true;
            return;
        }
        self.search = Some(words.to_owned());
        self.lanes = vec![Lane { tv, read: 0, more: true, asked: false, cards: Vec::new() }];
        self.settled = false;
        if !self.art_asked {
            self.art_asked = true;
            fx.push(Fx::App(AppFx::Requests(RequestsCmd::Art { reply: self.tx.clone() })));
        }
        self.fill(fx);
    }

    pub fn active(&self) -> bool {
        self.browse.is_some() || self.search.is_some()
    }

    /// Nothing is left to read and no card was found (or Seerr was not reachable).
    pub fn empty(&self) -> bool {
        self.settled && self.merged.is_empty()
    }

    pub fn loading(&self) -> bool {
        self.active() && !self.settled
    }

    pub fn cards(&self) -> &[MoreCard] {
        &self.merged
    }

    pub fn len(&self) -> usize {
        self.merged.len()
    }

    /// The press on card `i`: its request page.
    pub fn open(&self, i: usize) -> Option<ContentReq> {
        let card = self.merged.get(i)?;
        Some(ContentReq::Push(ContentArg::RequestTitle { kind: card.kind, tmdb: card.tmdb }))
    }

    fn fill<H: AppLike>(&mut self, fx: &mut Effects<'_, H>) {
        if let Some(words) = self.search.clone() {
            for lane in &mut self.lanes {
                if lane.asked || !lane.more || lane.read >= PAGES || lane.cards.len() >= WANT {
                    continue;
                }
                lane.asked = true;
                fx.push(Fx::App(AppFx::Requests(RequestsCmd::Search { query: words.clone(), page: lane.read + 1, reply: self.tx.clone() })));
            }
            return;
        }
        let Some(base) = self.browse.clone() else { return };
        for lane in &mut self.lanes {
            if lane.asked || !lane.more || lane.read >= PAGES || lane.cards.len() >= WANT {
                continue;
            }
            lane.asked = true;
            let filter = Browse { tv: lane.tv, ..base.clone() };
            // The generation names the lane too, so a film page is never read as a show page.
            let gen = (self.gen << 1) | u32::from(lane.tv);
            fx.push(Fx::App(AppFx::Requests(RequestsCmd::Browse {
                filter, sort: Sort::Popular, page: lane.read + 1, gen, reply: self.tx.clone(),
            })));
        }
    }

    /// Take what has landed. Returns whether the section changed.
    pub fn tick<H: AppLike>(&mut self, fx: &mut Effects<'_, H>) -> bool {
        let mut changed = false;
        while let Ok(reply) = self.inbox.try_recv() {
            match reply {
                RequestsReply::Art(server) => {
                    changed |= self.art != server;
                    self.art = server;
                }
                RequestsReply::Browse { gen, page, result, .. } => changed |= self.land(gen, page, result),
                RequestsReply::Search { query, page, result } => changed |= self.land_search(&query, page, result),
                _ => {}
            }
        }
        if changed {
            self.fill(fx);
            self.settle();
        }
        changed
    }

    fn land(&mut self, gen: u32, page: u32, result: Result<seerr::BrowsePage, seerr::SeerrError>) -> bool {
        let tv = gen & 1 == 1;
        if gen & !1 != self.gen << 1 {
            return false;
        }
        let Some(lane) = self.lanes.iter_mut().find(|lane| lane.tv == tv && lane.asked && page == lane.read + 1) else { return false };
        lane.asked = false;
        match result {
            Ok(found) => {
                lane.read = page;
                lane.more = found.titles.more();
                for title in &found.titles.items {
                    if let Some(card) = card_of(title) {
                        if !lane.cards.iter().any(|held| (held.kind, held.tmdb) == (card.kind, card.tmdb)) {
                            lane.cards.push(card);
                        }
                    }
                }
            }
            Err(_) => lane.more = false,
        }
        true
    }

    fn land_search(&mut self, query: &str, page: u32, result: Result<seerr::Page<Title>, seerr::SeerrError>) -> bool {
        if self.search.as_deref() != Some(query) {
            return false;
        }
        let Some(lane) = self.lanes.iter_mut().find(|lane| lane.asked && page == lane.read + 1) else { return false };
        lane.asked = false;
        match result {
            Ok(found) => {
                lane.read = page;
                lane.more = found.more();
                for title in found.items.iter().filter(|title| (title.kind == Kind::Tv) == lane.tv) {
                    if let Some(card) = card_of(title) {
                        if !lane.cards.iter().any(|held| (held.kind, held.tmdb) == (card.kind, card.tmdb)) {
                            lane.cards.push(card);
                        }
                    }
                }
            }
            Err(_) => lane.more = false,
        }
        true
    }

    /// The section is settled when no lane is still reading or about to read; its cards are the
    /// lanes' interleaved, so a Home page alternates films and shows.
    fn settle(&mut self) {
        self.settled = self.lanes.iter().all(|lane| !lane.asked && (!lane.more || lane.read >= PAGES || lane.cards.len() >= WANT));
        let mut merged = Vec::new();
        let longest = self.lanes.iter().map(|lane| lane.cards.len()).max().unwrap_or(0);
        for i in 0..longest {
            for lane in &self.lanes {
                if let Some(card) = lane.cards.get(i) {
                    merged.push(MoreCard { kind: card.kind, tmdb: card.tmdb, name: card.name.clone(), year: card.year.clone(), thumb: card.thumb.clone(), badge: card.badge });
                }
            }
        }
        self.merged = merged;
    }

    /// The cards as a shelf's source, their elements numbered from `base`.
    pub fn source(&self, base: u32) -> MoreSource<'_> {
        MoreSource { more: self, base }
    }
}

/// A title the library does not hold, or none: Discover's own rule for what to offer.
fn card_of(title: &Title) -> Option<MoreCard> {
    let badge = plx_plex::plex::owned::lift(title.kind, title.tmdb, title.state.badge());
    if badge == Some(Badge::Available) || title.tv_movie {
        return None;
    }
    Some(MoreCard {
        kind: title.kind,
        tmdb: title.tmdb,
        name: title.name.clone(),
        year: title.year.clone(),
        thumb: seerr::tmdb_image(&title.poster, "w342"),
        badge,
    })
}

pub struct MoreSource<'a> {
    more: &'a FindMore,
    base: u32,
}

impl MoreSource<'_> {
    pub fn base(&self) -> u32 {
        self.base
    }
}

impl<H: plx_machine::machine::Host<Elem = u32>> CardSource<H> for MoreSource<'_> {
    fn len(&self) -> usize {
        self.more.merged.len()
    }
    fn elem(&self, i: usize) -> u32 {
        self.base + i as u32
    }
    fn index_of(&self, e: &u32) -> Option<usize> {
        e.checked_sub(self.base).map(|i| i as usize).filter(|i| *i < self.more.merged.len())
    }
    fn art(&self, i: usize) -> Art<'_> {
        let (Some(card), Some(server)) = (self.more.merged.get(i), self.more.art) else { return Art::Poster(None) };
        if card.thumb.is_empty() {
            return Art::Poster(None);
        }
        Art::Poster(Some(TileFacts {
            owner: (self.base as usize) + i,
            src: server.raw(),
            kind: match card.kind {
                Kind::Movie => TileKind::Movie,
                Kind::Tv => TileKind::Show,
            },
            title: &card.name,
            thumb: &card.thumb,
            year: card.year.parse().unwrap_or(0),
            ..Default::default()
        }))
    }
    fn label(&self, i: usize) -> TileLabel {
        match self.more.merged.get(i) {
            Some(card) => TileLabel::scored(&card.name, &card.year, Default::default()),
            None => TileLabel::default(),
        }
    }
    fn overlay(&self, p: Painter, i: usize, tile: &Tile, measure: &dyn Measure) {
        let Some(word) = self.more.merged.get(i).and_then(|card| card.badge).map(badge_word) else { return };
        let inset = plx_ui::theme::space::SM;
        let room = (tile.rect.w - 2.0 * inset - 24.0).max(0.0);
        let fit = measure.fit_line(word, room, plx_ui::theme::size::CAPTION, true);
        let word = fit.to_str().unwrap_or_default();
        let cy = tile.rect.y + inset + plx_ui::widgets::BADGE_H * 0.5;
        plx_ui::widgets::badge(p, tile.rect.x + inset, cy, word, None, plx_ui::widgets::BadgeStyle::OverArt, measure);
    }
}
