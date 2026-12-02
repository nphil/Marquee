//! **The MDBList lists the viewer added, as extra Discover rows** (Settings > Integrations > MDBList).
//!
//! MDBList names the titles of a list and Seerr describes them: [`page`] reads the next titles of a
//! list from MDBList (a thousand at a time, only when the row has run past what was read) and asks Seerr
//! for each title of the page, a few at a time, like the viewer's own requests row. [`add`] checks a list
//! the viewer typed before it is stored: that it exists, whose it is, and that the plan MDBList gave the
//! key still has room for it. Free plans follow one list of another user and four of the account's own;
//! the numbers are the ones MDBList reports for the key.

use super::mdblist::{Account, Fault, ListItem, ListRef, MdbError, Mdblist, Transport as MdbTransport};
use super::mdblist_scan::PAGE_LEN;
use super::seerr::{Seerr, SeerrError, Title, Transport as SeerrTransport};
use super::session::ListEntry;
use plx_base::task;

/// Titles asked of Seerr at once for one page of a row.
const TITLES_AT_ONCE: usize = 3;

/// The titles of one list as far as MDBList has been read.
pub struct Held {
    items: Vec<ListItem>,
    /// Where the next call goes on from; `None` once the list is read to its end.
    next: Option<u32>,
    born: u64,
}

impl Held {
    pub fn new(now: u64) -> Self {
        Self { items: Vec::new(), next: Some(0), born: now }
    }

    /// When the first call was made, in Unix seconds.
    pub fn born(&self) -> u64 {
        self.born
    }
}

/// Why a page of a list could not be given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListError {
    Seerr(SeerrError),
    Mdblist(MdbError),
}

impl ListError {
    /// What MDBList's refusal means for every MDBList row, when it is not about this list alone: the key, the
    /// day's calls, the service. A list that is gone or private, or a trouble of Seerr's, fails its own row only.
    pub fn fault(self) -> Option<Fault> {
        match self {
            ListError::Seerr(_) | ListError::Mdblist(MdbError::NotFound | MdbError::Forbidden | MdbError::NotMdblist) => None,
            ListError::Mdblist(error) => Some(Fault::of(error)),
        }
    }
}

/// One page of a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListPage {
    pub titles: Vec<Title>,
    /// The entries of the list this page used up, so the next page starts after them. A title Seerr does
    /// not know is among them and not among `titles`.
    pub read: u32,
    /// The list has entries after this page.
    pub more: bool,
}

/// The page of `list` that starts at entry `skip`: [`PAGE_LEN`] entries, read from MDBList when `held` has
/// not got them yet, and described by Seerr.
pub fn page<M, S>(seerr: &Seerr<'_, S>, mdb: &Mdblist<'_, M>, list: &ListRef, held: &mut Held, skip: u32) -> Result<ListPage, ListError>
where
    M: MdbTransport,
    S: SeerrTransport + Sync,
{
    let skip = skip as usize;
    while held.items.len() < skip + PAGE_LEN {
        let Some(from) = held.next else { break };
        let more = mdb.list_items(list, from).map_err(ListError::Mdblist)?;
        held.next = more.next;
        held.items.extend(more.items);
    }
    let entries = held.items.get(skip..).unwrap_or_default();
    let entries = &entries[..entries.len().min(PAGE_LEN)];
    let mut titles: Vec<Option<Title>> = vec![None; entries.len()];
    for (chunk, slots) in entries.chunks(TITLES_AT_ONCE).zip(titles.chunks_mut(TITLES_AT_ONCE)) {
        let reads: Vec<Result<Title, SeerrError>> = std::thread::scope(|scope| {
            let reads: Vec<_> = chunk
                .iter()
                .map(|entry| {
                    let (one, kind, tmdb) = (seerr.sibling(), entry.kind, entry.tmdb);
                    task::beside(scope, "seerr-title", move || one.detail(kind, tmdb).map(|d| d.title))
                })
                .collect();
            reads.into_iter().map(|read| read.finish()).collect()
        });
        for (slot, read) in slots.iter_mut().zip(reads) {
            match read {
                Ok(title) => *slot = Some(title),
                // a title Seerr has no page for is left off the row; any other failure fails the page, so
                // that a title is never skipped for a moment's trouble
                Err(SeerrError::NotFound) => {}
                Err(error) => return Err(ListError::Seerr(error)),
            }
        }
    }
    let read = entries.len();
    Ok(ListPage {
        titles: titles.into_iter().flatten().collect(),
        read: read as u32,
        more: skip + read < held.items.len() || held.next.is_some(),
    })
}

/// Why a list could not be added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddError {
    /// What was typed is neither a list's number nor its address.
    NotAList,
    /// The list is already a row.
    Already,
    /// MDBList has no such list, or it is private.
    Missing,
    /// The plan has no room: `own` says which kind of list is full, and `allowed` how many it may follow.
    Full { own: bool, allowed: u32 },
    Mdblist(Fault),
}

/// Whether the plan behind `account` has room for one more list of the kind `own`, given the lists `held`.
pub fn admit(held: &[ListEntry], own: bool, account: &Account) -> Result<(), AddError> {
    let allowed = if own { account.own_lists } else { account.external_lists };
    if held.iter().filter(|list| list.own == own).count() >= allowed as usize {
        return Err(AddError::Full { own, allowed });
    }
    Ok(())
}

/// What the viewer typed, checked against MDBList and the plan: the entry to store. Two calls: the key's
/// own account (whose lists are "own"), and the list.
pub fn add<T: MdbTransport>(typed: &str, held: &[ListEntry], mdb: &Mdblist<'_, T>) -> Result<ListEntry, AddError> {
    let list = ListRef::parse(typed).ok_or(AddError::NotAList)?;
    if held.iter().any(|have| have.key == list.key()) {
        return Err(AddError::Already);
    }
    let account = mdb.account().map_err(|e| AddError::Mdblist(Fault::of(e)))?;
    let info = mdb.list_info(&list).map_err(|error| match error {
        MdbError::NotFound | MdbError::Forbidden | MdbError::NotMdblist => AddError::Missing,
        other => AddError::Mdblist(Fault::of(other)),
    })?;
    let own = info.owner.eq_ignore_ascii_case(&account.name);
    admit(held, own, &account)?;
    Ok(ListEntry { key: list.key().to_string(), name: info.name, own })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plex::mdblist::{Budget, Reply as MdbReply, Request as MdbRequest, TransportError as MdbTransportError};
    use crate::plex::seerr::{Reply as SeerrReply, Request as SeerrRequest, TransportError as SeerrTransportError};
    use serde_json::{json, Value};
    use std::sync::Mutex;

    const NOW: u64 = 1_800_000_000;

    /// A list of `len` films numbered from 1 (MDBList), `missing` of which Seerr has no page for.
    struct Fake {
        len: u32,
        missing: u32,
        unreachable: bool,
        chunk: u32,
        mdb_calls: Mutex<Vec<String>>,
        seerr_calls: Mutex<Vec<String>>,
    }

    impl Fake {
        fn new(len: u32) -> Self {
            Self { len, missing: 0, unreachable: false, chunk: 50, mdb_calls: Mutex::new(Vec::new()), seerr_calls: Mutex::new(Vec::new()) }
        }
    }

    impl MdbTransport for Fake {
        fn send(&self, _key: &str, request: &MdbRequest) -> Result<MdbReply, MdbTransportError> {
            self.mdb_calls.lock().unwrap().push(request.path.clone());
            let json = |status, body: Value| Ok(MdbReply { status, body: body.to_string().into_bytes() });
            if request.path == "/user" {
                return json(200, json!({"username": "Viewer", "api_requests": 1000, "api_requests_count": 1, "limits": {"lists": 2, "external_lists": 1}}));
            }
            if let Some(owner) = request.path.strip_prefix("/lists/") {
                if let Some((_, query)) = owner.split_once("/items?") {
                    let offset: u32 = query.split("offset=").nth(1).and_then(|o| o.split('&').next()).unwrap().parse().unwrap();
                    let end = (offset + self.chunk).min(self.len);
                    let movies: Vec<Value> = (offset + 1..=end).map(|id| json!({"id": id, "rank": id, "mediatype": "movie", "ids": {"tmdb": id}})).collect();
                    return json(200, json!({"movies": movies, "shows": [], "pagination": {"has_more": end < self.len}}));
                }
                return match owner {
                    "mine/picks" => json(200, json!([{"name": "My picks", "user_name": "viewer"}])),
                    "other/best" => json(200, json!([{"name": "Best of", "user_name": "other"}])),
                    "gone/list" => json(404, json!({"error": "List Not found"})),
                    _ => json(404, json!({})),
                };
            }
            json(404, json!({}))
        }
    }

    impl SeerrTransport for Fake {
        fn send(&self, _base: &str, _cookie: &str, request: &SeerrRequest) -> Result<SeerrReply, SeerrTransportError> {
            self.seerr_calls.lock().unwrap().push(request.path.clone());
            if self.unreachable {
                return Err(SeerrTransportError::Unreachable);
            }
            let id: u32 = request.path.rsplit('/').next().unwrap().parse().unwrap();
            if id <= self.missing {
                return Ok(SeerrReply { status: 404, body: b"{}".to_vec(), cookies: vec![] });
            }
            let body = json!({"id": id, "title": format!("Film {id}"), "releaseDate": "2001-05-05"});
            Ok(SeerrReply { status: 200, body: body.to_string().into_bytes(), cookies: vec![] })
        }
    }

    fn run<R>(fake: &Fake, f: impl FnOnce(&Seerr<'_, Fake>, &Mdblist<'_, Fake>) -> R) -> R {
        let (budget, now) = (Budget::new(), || NOW);
        let seerr = Seerr::new("http://seerr.test", "connect.sid=ok", "plex", fake);
        let mdb = Mdblist::new("key", fake, &budget, &now);
        f(&seerr, &mdb)
    }

    fn list() -> ListRef {
        ListRef::parse("7").unwrap()
    }

    #[test]
    fn a_row_pages_through_the_list_and_calls_mdblist_only_when_it_runs_past_what_it_read() {
        let fake = Fake::new(130);
        let mut held = Held::new(NOW);
        let pages = run(&fake, |seerr, mdb| {
            let mut skip = 0;
            let mut out = Vec::new();
            loop {
                let page = page(seerr, mdb, &list(), &mut held, skip).unwrap();
                skip += page.read;
                let more = page.more;
                out.push(page);
                if !more {
                    break;
                }
            }
            out
        });
        assert_eq!(pages.len(), 7, "130 entries are six pages of 20 and one of 10");
        assert_eq!(pages.iter().map(|p| p.titles.len()).sum::<usize>(), 130);
        assert_eq!(pages[0].titles[0].name, "Film 1");
        assert_eq!(pages[6].titles.last().unwrap().name, "Film 130");
        assert!(pages[..6].iter().all(|p| p.more) && !pages[6].more);
        // entries 0..50, 50..100 and 100..130: a page past what was read asks for the next chunk
        assert_eq!(fake.mdb_calls.lock().unwrap().len(), 3, "three calls for 130 entries read in chunks of 50");
    }

    #[test]
    fn a_title_seerr_has_no_page_for_is_left_off_but_still_counts_as_read() {
        let fake = Fake { missing: 3, ..Fake::new(25) };
        let mut held = Held::new(NOW);
        let first = run(&fake, |seerr, mdb| page(seerr, mdb, &list(), &mut held, 0)).unwrap();
        assert_eq!((first.titles.len(), first.read, first.more), (17, 20, true));
        let second = run(&fake, |seerr, mdb| page(seerr, mdb, &list(), &mut held, 20)).unwrap();
        assert_eq!((second.titles.len(), second.read, second.more), (5, 5, false));
    }

    #[test]
    fn a_page_fails_whole_when_seerr_cannot_be_reached_so_no_title_is_skipped_for_a_moment() {
        let fake = Fake { unreachable: true, ..Fake::new(5) };
        let mut held = Held::new(NOW);
        let error = run(&fake, |seerr, mdb| page(seerr, mdb, &list(), &mut held, 0)).unwrap_err();
        assert_eq!(error, ListError::Seerr(SeerrError::Unreachable));
    }

    #[test]
    fn an_empty_list_is_one_empty_page() {
        let fake = Fake::new(0);
        let mut held = Held::new(NOW);
        let page = run(&fake, |seerr, mdb| page(seerr, mdb, &list(), &mut held, 0)).unwrap();
        assert_eq!((page.titles.len(), page.read, page.more), (0, 0, false));
    }

    fn entry(key: &str, own: bool) -> ListEntry {
        ListEntry { key: key.into(), name: key.into(), own }
    }

    #[test]
    fn adding_tells_own_lists_from_other_users_and_stops_at_what_the_plan_allows() {
        let fake = Fake::new(1);
        let added = |typed: &str, held: &[ListEntry]| run(&fake, |_, mdb| add(typed, held, mdb));
        assert_eq!(added("https://mdblist.com/lists/mine/picks", &[]), Ok(ListEntry { key: "mine/picks".into(), name: "My picks".into(), own: true }));
        assert_eq!(added("other/best", &[]), Ok(ListEntry { key: "other/best".into(), name: "Best of".into(), own: false }));
        // the plan of the fake allows 1 list of other users and 2 of the account's own
        assert_eq!(added("other/best", &[entry("x/y", false)]), Err(AddError::Full { own: false, allowed: 1 }));
        assert_eq!(added("mine/picks", &[entry("a/b", true), entry("c/d", true)]), Err(AddError::Full { own: true, allowed: 2 }));
        assert!(added("mine/picks", &[entry("a/b", true), entry("x/y", false)]).is_ok(), "the kinds are counted apart");
    }

    #[test]
    fn adding_refuses_what_is_not_a_list_what_is_there_and_what_does_not_exist_without_a_call_when_it_can() {
        let fake = Fake::new(1);
        let added = |typed: &str, held: &[ListEntry]| run(&fake, |_, mdb| add(typed, held, mdb));
        assert_eq!(added("not a list", &[]), Err(AddError::NotAList));
        assert_eq!(added("mine/picks", &[entry("mine/picks", true)]), Err(AddError::Already));
        assert!(fake.mdb_calls.lock().unwrap().is_empty(), "a typo or a repeat costs none of the day's calls");
        assert_eq!(added("gone/list", &[]), Err(AddError::Missing));
    }
}
