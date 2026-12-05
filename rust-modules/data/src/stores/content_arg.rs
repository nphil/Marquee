//! The identity of a content page (a detail, a person, a filmography, a collection), as the
//! navigation entry carries it. It is defined here, in the data layer, because a search hit names
//! the page it opens (`search::CollectionHit::route`); `screens::registry` re-exports it for the
//! screens and the app, which spell it `registry::ContentArg`.

/// An item's or person's identity travels with the navigation entry, never in a screen global.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContentArg {
    Detail { sid: plx_plex::plex::ServerId, rk: String },
    Person { sid: plx_plex::plex::ServerId, key: String, guid: String, name: String, thumb: String },
    Filmography { sid: plx_plex::plex::ServerId, key: String },
    Collection(plx_plex::plex::collections::CollectionRef),
    /// The catalog page of a title no server holds (plex.tv discover, `/library/metadata/<hex>`):
    /// the 12 bytes of the catalog id (`watchlist::decode_hex` / `encode_hex`). Appended last so the
    /// recorded tags of every earlier variant stand.
    Catalog { hex: [u8; 12] },
    /// A Seerr title's page (`screens::requests`): what it is, whether it is asked for, and the
    /// buttons to ask or to play it. Identified by its kind and TMDB id.
    RequestTitle { kind: plx_plex::plex::seerr::Kind, tmdb: u32 },
    /// The Films page of a Seerr theme (TMDB keyword), pushed over the title whose theme chip
    /// asked for it. Identified by the keyword; `name` is only what the page calls it.
    RequestTheme { id: u32, name: String },
    /// A person's page on Seerr's data (`screens::person`, seated from TMDB), pushed over the title whose
    /// cast bubble asked for it, or over a Discover title's page. Identified by the TMDB id.
    RequestPerson { tmdb: u32 },
}

impl plx_machine::machine::LogicalState for ContentArg {
    fn write(&self, c: &mut plx_machine::machine::Canon) {
        match self {
            Self::Detail { sid, rk } => { c.u32(0).u32(u32::from(sid.raw())).str(rk); }
            Self::Person { sid, key, guid, name, thumb } => { c.u32(1).u32(u32::from(sid.raw())).str(key).str(guid).str(name).str(thumb); }
            Self::Filmography { sid, key } => { c.u32(2).u32(u32::from(sid.raw())).str(key); }
            Self::Collection(id) => {
                c.u32(3).u32(u32::from(id.sid.raw())).str(&id.rk).u64(id.sec as u64).u64(id.tag as u64).str(&id.name);
            }
            Self::Catalog { hex } => { c.u32(4).str(&crate::watchlist::encode_hex(hex)); }
            Self::RequestTitle { kind, tmdb } => { c.u32(5).u32(*kind as u32).u32(*tmdb); }
            Self::RequestTheme { id, name } => { c.u32(6).u32(*id).str(name); }
            Self::RequestPerson { tmdb } => { c.u32(7).u32(*tmdb); }
        }
    }
    fn probe(&self, out: &mut String) { out.push_str("content_arg"); }
}

impl ContentArg {
    pub fn same_item(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Detail { sid: a, rk: x }, Self::Detail { sid: b, rk: y }) =>
                a == b && x == y,
            (Self::Person { sid: a, key: x, guid: g, .. },
             Self::Person { sid: b, key: y, guid: h, .. }) =>
                if !g.is_empty() && !h.is_empty() { g == h } else { a == b && x == y },
            (Self::Filmography { sid: a, key: x }, Self::Filmography { sid: b, key: y }) =>
                a == b && x == y,
            (Self::Collection(a), Self::Collection(b)) => a.same_collection(b),
            (Self::Catalog { hex: a }, Self::Catalog { hex: b }) => a == b,
            (Self::RequestTitle { kind: a, tmdb: x }, Self::RequestTitle { kind: b, tmdb: y }) => a == b && x == y,
            (Self::RequestTheme { id: a, .. }, Self::RequestTheme { id: b, .. }) => a == b,
            (Self::RequestPerson { tmdb: a }, Self::RequestPerson { tmdb: b }) => a == b,
            _ => false,
        }
    }
}
