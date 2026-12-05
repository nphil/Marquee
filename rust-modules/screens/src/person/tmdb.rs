//! A person read from TMDB through Seerr, shown on the library's person page: the read, and the
//! store seat built from its answer. Each shelf holds the titles a server has first, then the rest
//! best known first; an owned title opens its library page, any other its Discover page.
use std::sync::mpsc::{channel, Receiver, Sender};

use crate::registry::{PersonPage, RequestsReply};
use plx_data::person::{Shelf, TmdbPerson, Wanted, NSHELF};
use plx_data::pms::PmsMovie;
use plx_platform::i18n::msg;
use plx_plex::plex::seerr::{tmdb_image, Job, Kind, SeerrError};
use plx_plex::plex::ServerId;

/// Past the owned titles, a shelf holds this many of the rest: the page is for browsing, not a
/// complete credits roll.
const SHELF_MAX: usize = 40;

pub(super) struct Source {
    pub id: u32,
    tx: Sender<RequestsReply>,
    inbox: Receiver<RequestsReply>,
    /// The read has been sent; a covered page coming back does not send it again.
    pub asked: bool,
    /// What the store is given on every Enter: the placeholder until the answer arrives.
    pub seat: TmdbPerson,
    pub failed: Option<SeerrError>,
}

impl Source {
    pub fn new(id: u32) -> Self {
        let (tx, inbox) = channel();
        Self { id, tx, inbox, asked: false, seat: TmdbPerson { tmdb: id, ..Default::default() }, failed: None }
    }

    pub fn reply_to(&self) -> Sender<RequestsReply> {
        self.tx.clone()
    }

    /// Takes the answers that arrived; true when the seat changed.
    pub fn receive(&mut self) -> bool {
        let mut changed = false;
        while let Ok(reply) = self.inbox.try_recv() {
            let RequestsReply::Person { tmdb, result } = reply else { continue };
            if tmdb != self.id {
                continue;
            }
            match result {
                Ok(page) => {
                    self.seat = seat(self.id, &page);
                    self.failed = None;
                }
                Err(error) => {
                    self.seat.answered = true;
                    self.failed = Some(error);
                }
            }
            changed = true;
        }
        changed
    }
}

/// TMDB's department word (English only), in the viewer's language where there is one.
fn department(raw: &str) -> String {
    match raw {
        "Acting" => msg::requests_person_acting(),
        "Directing" => msg::requests_person_directing(),
        "Writing" => msg::requests_person_writing(),
        "Production" => msg::requests_person_production(),
        other => other,
    }
    .to_string()
}

/// The part played or the job, at most two: the tile's details line.
fn jobs(jobs: &[Job]) -> String {
    let word = |job: &Job| -> String {
        match job {
            Job::Played(part) => part.clone(),
            Job::Director => msg::requests_director().to_string(),
            Job::Writer => msg::requests_writer().to_string(),
            Job::Creator => msg::requests_creator().to_string(),
        }
    };
    jobs.iter().take(2).map(word).collect::<Vec<_>>().join(", ")
}

pub(super) fn seat(tmdb: u32, page: &PersonPage) -> TmdbPerson {
    let art = page.art.unwrap_or(ServerId::UNSET);
    let mut owned: [Shelf; NSHELF] = Default::default();
    let mut rest: [Shelf; NSHELF] = Default::default();
    let mut total = [0; NSHELF];
    for credit in &page.credits {
        let title = &credit.credit.title;
        let kind = match title.kind {
            Kind::Movie => 0,
            Kind::Tv => 1,
        };
        total[kind] += 1;
        let (shelf, sid, rk, wanted) = match &credit.plex {
            Some((sid, rk)) => (&mut owned[kind], *sid, rk.clone(), None),
            None if rest[kind].items.len() == SHELF_MAX => continue,
            None => {
                let wanted = Wanted { kind: title.kind, tmdb: title.tmdb, state: title.state };
                (&mut rest[kind], art, format!("tmdb/{kind}/{}", title.tmdb), Some(wanted))
            }
        };
        shelf.items.push(PmsMovie {
            sid,
            rk,
            title: title.name.clone(),
            year: title.year.parse().unwrap_or(0),
            thumb: tmdb_image(&title.poster, "w342"),
            kind: kind as std::os::raw::c_int,
            ..Default::default()
        });
        shelf.roles.push(jobs(&credit.credit.jobs));
        shelf.wanted.push(wanted);
    }
    let shelves = std::array::from_fn(|kind| {
        let mut shelf = std::mem::take(&mut owned[kind]);
        let rest = std::mem::take(&mut rest[kind]);
        shelf.items.extend(rest.items);
        shelf.roles.extend(rest.roles);
        shelf.wanted.extend(rest.wanted);
        shelf.total = total[kind];
        shelf
    });
    let bio = &page.bio;
    TmdbPerson {
        tmdb,
        sid: art,
        name: bio.name.clone(),
        photo: bio.photo.clone(),
        bio: bio.biography.clone(),
        roles: (!bio.known_for.is_empty()).then(|| department(&bio.known_for)).into_iter().collect(),
        born: bio.born.clone(),
        died: bio.died.clone(),
        birthplace: bio.birthplace.clone(),
        shelves,
        answered: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::PersonCredit;
    use plx_plex::plex::seerr::{Bio, Credit, Title};

    fn credit(kind: Kind, tmdb: u32, owned: Option<&str>) -> PersonCredit {
        let title = Title {
            kind, tmdb, name: format!("T{tmdb}"), year: "1999".into(), poster: "/p.jpg".into(), backdrop: String::new(),
            overview: String::new(), state: Default::default(), rating_tenths: 0, votes: 0, tv_movie: false,
        };
        PersonCredit {
            credit: Credit { title, jobs: vec![Job::Played("Neo".into()), Job::Director], plex: None },
            plex: owned.map(|rk| (ServerId::UNSET, rk.to_string())),
        }
    }

    #[test]
    fn owned_titles_lead_each_shelf_and_the_rest_open_discover() {
        let page = PersonPage {
            bio: Bio { id: 7, name: "Keanu".into(), known_for: "Acting".into(), ..Default::default() },
            credits: vec![
                credit(Kind::Movie, 1, None),
                credit(Kind::Tv, 2, None),
                credit(Kind::Movie, 3, Some("33")),
                credit(Kind::Tv, 4, Some("44")),
            ],
            art: None,
        };
        let seat = seat(7, &page);
        let films = &seat.shelves[0];
        assert_eq!(films.items.iter().map(|m| m.title.as_str()).collect::<Vec<_>>(), ["T3", "T1"]);
        assert_eq!((films.items[0].rk.as_str(), films.wanted(0)), ("33", None));
        assert_eq!(films.wanted(1).map(|w| (w.kind, w.tmdb)), Some((Kind::Movie, 1)));
        assert_eq!(films.roles[1], format!("Neo, {}", msg::requests_director()));
        let shows = &seat.shelves[1];
        assert_eq!(shows.items.iter().map(|m| m.title.as_str()).collect::<Vec<_>>(), ["T4", "T2"]);
        assert_eq!((films.total, shows.total, seat.answered), (2, 2, true));
    }
}
