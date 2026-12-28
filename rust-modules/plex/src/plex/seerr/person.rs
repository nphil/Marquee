//! A person as TMDB knows them, read through Seerr: `GET /api/v1/person/{id}` for who they are and
//! `GET /api/v1/person/{id}/combined_credits` for the films and series they worked on. The field
//! names are Seerr's own (`server/models/Person.ts`, `server/routes/person.ts`); each credit is the
//! same row a search result is, plus what the person did on it.
use super::{int, text, InPlex, Kind, Seerr, SeerrError, Title, Transport};
use serde_json::Value;

/// Talk shows and news: a guest spot there says nothing about the person's work.
const TALK: i64 = 10767;
const NEWS: i64 = 10763;

/// Who the person is, as TMDB records it. Every field but `id` and `name` may be empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bio {
    pub id: u32,
    pub name: String,
    /// The headshot's whole address on TMDB.
    pub photo: String,
    /// ISO dates, `1964-09-02`.
    pub born: String,
    pub died: String,
    pub birthplace: String,
    /// TMDB's department word (`Acting`, `Directing`), which is English only.
    pub known_for: String,
    pub also_known_as: Vec<String>,
    pub biography: String,
}

impl Bio {
    fn of(v: &Value) -> Option<Self> {
        let id = u32::try_from(int(v, "id")).ok().filter(|id| *id > 0)?;
        let name = text(v, "name");
        if name.is_empty() {
            return None;
        }
        let photo = text(v, "profilePath");
        let aliases = v.get("alsoKnownAs").and_then(Value::as_array).into_iter().flatten();
        Some(Self {
            id,
            name,
            photo: super::tmdb_image(&photo, "h632"),
            born: text(v, "birthday"),
            died: text(v, "deathday"),
            birthplace: text(v, "placeOfBirth"),
            known_for: text(v, "knownForDepartment"),
            also_known_as: aliases.filter_map(Value::as_str).filter(|a| !a.is_empty()).map(str::to_string).collect(),
            biography: text(v, "biography").trim().to_string(),
        })
    }

    /// Their age when they died, when both dates are whole.
    pub fn age_at_death(&self) -> Option<u32> {
        let ymd = |iso: &str| {
            let mut parts = iso.splitn(3, '-').map(|p| p.parse::<u32>().ok());
            Some((parts.next()??, parts.next()??, parts.next()??))
        };
        let ((by, bm, bd), (dy, dm, dd)) = (ymd(&self.born)?, ymd(&self.died)?);
        let years = dy.checked_sub(by)?;
        Some(if (dm, dd) < (bm, bd) { years.checked_sub(1)? } else { years })
    }
}

/// What the person did on a title.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job {
    /// The part played.
    Played(String),
    Director,
    Writer,
    Creator,
}

impl Job {
    /// The crew jobs worth a line under the poster; the rest of a crew roll is not.
    fn of_crew(job: &str) -> Option<Self> {
        match job {
            "Director" => Some(Self::Director),
            "Writer" | "Screenplay" | "Story" => Some(Self::Writer),
            "Creator" => Some(Self::Creator),
            _ => None,
        }
    }
}

/// One film or series the person worked on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credit {
    pub title: Title,
    /// What they did, once each, cast first.
    pub jobs: Vec<Job>,
    /// Where Seerr says Plex holds it.
    pub plex: Option<InPlex>,
}

/// The credits of a `combined_credits` body, one per title and best known first. A title the person
/// both acted in and directed is one credit with both jobs. Talk and news appearances and titles
/// with no poster (that Plex does not hold) are left out: neither has anything to show.
fn credits_of(body: &Value) -> Vec<Credit> {
    let mut out: Vec<Credit> = Vec::new();
    for (list, crew) in [("cast", false), ("crew", true)] {
        for entry in body.get(list).and_then(Value::as_array).into_iter().flatten() {
            let kind = match entry.get("mediaType").and_then(Value::as_str) {
                Some("movie") => Kind::Movie,
                Some("tv") => Kind::Tv,
                _ => continue,
            };
            let skipped = entry.get("genreIds").and_then(Value::as_array).is_some_and(|g| g.iter().any(|g| matches!(g.as_i64(), Some(TALK | NEWS))));
            let job = if crew { Job::of_crew(&text(entry, "job")) } else { Some(text(entry, "character")).filter(|c| !c.is_empty()).map(Job::Played) };
            if skipped || (crew && job.is_none()) {
                continue;
            }
            let Some(title) = Title::of(entry, kind) else { continue };
            let at = match out.iter().position(|c| c.title.kind == kind && c.title.tmdb == title.tmdb) {
                Some(at) => at,
                None => {
                    let plex = entry.get("mediaInfo").filter(|_| matches!(title.state.have, super::Have::All | super::Have::Partly)).and_then(InPlex::of);
                    out.push(Credit { title, jobs: Vec::new(), plex });
                    out.len() - 1
                }
            };
            if let Some(job) = job.filter(|j| !out[at].jobs.contains(j)) {
                out[at].jobs.push(job);
            }
        }
    }
    out.retain(|c| c.plex.is_some() || !c.title.poster.is_empty());
    out.sort_by(|a, b| b.title.votes.cmp(&a.title.votes).then_with(|| b.title.year.cmp(&a.title.year)).then_with(|| a.title.tmdb.cmp(&b.title.tmdb)));
    out
}

/// The same person as M-Ray stored them: `{"person": .., "credits": ..}`, each as Seerr answers it.
pub fn stored_person(body: &[u8]) -> Option<(Bio, Vec<Credit>)> {
    let v: Value = serde_json::from_slice(body).ok()?;
    Some((Bio::of(v.get("person")?)?, credits_of(v.get("credits")?)))
}

impl<T: Transport> Seerr<'_, T> {
    /// The person and their credits. A person TMDB has no record of is `NotFound`.
    pub fn person(&self, id: u32) -> Result<(Bio, Vec<Credit>), SeerrError> {
        let bio = Bio::of(&self.get(format!("/api/v1/person/{id}"))?).ok_or(SeerrError::NotFound)?;
        let credits = credits_of(&self.get(format!("/api/v1/person/{id}/combined_credits"))?);
        Ok((bio, credits))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bio(v: Value) -> Option<Bio> {
        Bio::of(&v)
    }

    #[test]
    fn a_person_reads_from_seerrs_own_fields() {
        let got = bio(json!({
            "id": 6384, "name": "Keanu Reeves", "birthday": "1964-09-02", "deathday": null,
            "placeOfBirth": "Beirut, Lebanon", "knownForDepartment": "Acting", "profilePath": "/abc.jpg",
            "alsoKnownAs": ["", "キアヌ・リーブス"], "biography": "  Keanu Charles Reeves is a Canadian actor.\n"
        })).unwrap();
        assert_eq!((got.id, got.name.as_str(), got.born.as_str(), got.died.as_str()), (6384, "Keanu Reeves", "1964-09-02", ""));
        assert_eq!(got.photo, "https://image.tmdb.org/t/p/h632/abc.jpg");
        assert_eq!(got.also_known_as, ["キアヌ・リーブス"]);
        assert_eq!(got.biography, "Keanu Charles Reeves is a Canadian actor.");
        assert_eq!(got.age_at_death(), None);
        assert!(bio(json!({"id": 0, "name": "x"})).is_none());
        assert!(bio(json!({"id": 5, "name": ""})).is_none(), "an empty profile is an unknown person");
    }

    #[test]
    fn a_stored_person_reads_as_seerrs_answers_do() {
        let body = json!({
            "person": {"id": 6384, "name": "Keanu Reeves", "biography": "An actor."},
            "credits": {"cast": [credit("movie", 1, 50, json!({"character": "Neo"}))], "crew": []},
        });
        let (bio, credits) = stored_person(body.to_string().as_bytes()).unwrap();
        assert_eq!((bio.name.as_str(), bio.biography.as_str(), credits.len()), ("Keanu Reeves", "An actor.", 1));
        assert_eq!((credits[0].jobs.as_slice(), credits[0].plex.clone()), (&[Job::Played("Neo".into())][..], None));
        assert!(stored_person(br#"{"error":"unknown"}"#).is_none());
    }

    #[test]
    fn age_at_death_counts_whole_years() {
        let died = |born: &str, died: &str| Bio { born: born.into(), died: died.into(), ..Default::default() }.age_at_death();
        assert_eq!(died("1930-05-31", "2022-05-30"), Some(91));
        assert_eq!(died("1930-05-31", "2022-05-31"), Some(92));
        assert_eq!(died("1930-05", "2022-05-31"), None);
        assert_eq!(died("2022-05-31", "1930-05-31"), None);
    }

    fn credit(kind: &str, id: u32, votes: u32, extra: Value) -> Value {
        let mut v = json!({"id": id, "mediaType": kind, "voteCount": votes, "posterPath": "/p.jpg",
            "title": format!("Movie {id}"), "name": format!("Show {id}"), "releaseDate": "2001-03-01", "firstAirDate": "2011-01-01"});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        v
    }

    #[test]
    fn credits_merge_per_title_and_list_the_best_known_first() {
        let held = json!({"status": 5, "ratingKey": "22192", "mediaUrl": "https://app.plex.tv/desktop#!/server/abc123/details?key=%2Flibrary%2Fmetadata%2F22192"});
        let body = json!({
            "cast": [
                credit("movie", 1, 50, json!({"character": "Neo", "mediaInfo": held})),
                credit("tv", 2, 900, json!({"character": ""})),
                credit("movie", 3, 5, json!({"character": "Self", "genreIds": [10767]})),
                credit("movie", 4, 700, json!({"character": "Host", "posterPath": null})),
                credit("movie", 5, 700, json!({"character": "Duke"})),
            ],
            "crew": [
                credit("movie", 1, 50, json!({"job": "Director"})),
                credit("movie", 1, 50, json!({"job": "Screenplay"})),
                credit("movie", 1, 50, json!({"job": "Story"})),
                credit("movie", 6, 60, json!({"job": "Gaffer"})),
                credit("tv", 7, 60, json!({"job": "Creator"})),
            ],
        });
        let got = credits_of(&body);
        let ids: Vec<_> = got.iter().map(|c| (c.title.kind, c.title.tmdb)).collect();
        assert_eq!(ids, [(Kind::Tv, 2), (Kind::Movie, 5), (Kind::Tv, 7), (Kind::Movie, 1)]);
        let matrix = &got[3];
        assert_eq!(matrix.jobs, [Job::Played("Neo".into()), Job::Director, Job::Writer], "a title is listed once with every job");
        assert_eq!(matrix.plex, Some(InPlex { machine: "abc123".into(), rating_key: "22192".into() }));
        assert_eq!(got[0].jobs, [], "no character, no job");
        assert_eq!(got[2].jobs, [Job::Creator]);
        assert_eq!(got[2].title.year, "2011", "a series is dated by its first air date");
    }

    #[test]
    fn a_title_plex_holds_stays_without_a_poster() {
        let held = json!({"status": 4, "ratingKey": "9", "mediaUrl": "https://app.plex.tv/desktop#!/server/abc/details"});
        let body = json!({"cast": [credit("movie", 1, 0, json!({"posterPath": null, "mediaInfo": held}))], "crew": []});
        assert_eq!(credits_of(&body).len(), 1);
    }
}
