//! **What Refine asks of the library.** The Refine panel narrows a Seerr listing by genre, years,
//! score, length and language; the same choices narrow a library listing through the server's own
//! media-query terms, so a filtered tab lists what the library holds and the panel's "More to
//! download" lists what it does not.
//!
//! Measured on PMS 1.43.5 (docs/pms-api.md, "Refine terms"): `year>=`, `year<=`, `audienceRating>=`
//! and `duration<=` are inclusive comparisons (the key carries the operator, the value is plain);
//! `genre` takes the genre's name; `audioLanguage` filters movies and `episode.audioLanguage` filters
//! shows. The server has no theme or keyword term that matches a TMDB keyword, so themes never narrow
//! a library listing.

/// The panel's choices that a library listing can follow.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Refine {
    /// A genre by name; Seerr's and the server's names agree for the genres both list.
    pub genre: Option<String>,
    pub from: Option<u16>,
    pub to: Option<u16>,
    /// The audience rating's floor, tenths of a point (75 is 7.5).
    pub rating_tenths: Option<u8>,
    /// Minutes; films only.
    pub runtime_min: Option<u16>,
    pub runtime_max: Option<u16>,
    /// A two-letter language of the audio.
    pub language: Option<String>,
    /// The panel holds a theme the library cannot match: the listing is empty rather than the whole
    /// library, which would pass for a match.
    pub unmatched: bool,
}

impl Refine {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// How many kinds of narrowing are set: a genre, years, a rating, a length, a language.
    pub fn count(&self) -> usize {
        [
            self.genre.is_some(),
            self.from.is_some() || self.to.is_some(),
            self.rating_tenths.is_some(),
            self.runtime_min.is_some() || self.runtime_max.is_some(),
            self.language.is_some(),
            self.unmatched,
        ]
        .into_iter()
        .filter(|set| *set)
        .count()
    }

    /// The listing's query terms, keys unencoded (the request builder encodes them). `show` for a
    /// show library, whose length the server keeps per episode and so is left out.
    pub fn terms(&self, show: bool) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut put = |key: &str, value: String| out.push((key.to_string(), value));
        if self.unmatched {
            // Added before 1970-01-01 00:00:01: the server's own way to ask for nothing (0 results,
            // measured), since it has no term for a TMDB theme.
            put("addedAt<<", "1".to_string());
        }
        if let Some(name) = &self.genre {
            put("genre", name.clone());
        }
        if let Some(year) = self.from {
            put("year>", year.to_string());
        }
        if let Some(year) = self.to {
            put("year<", year.to_string());
        }
        if let Some(t) = self.rating_tenths {
            put("audienceRating>", format!("{}.{}", t / 10, t % 10));
        }
        if !show {
            if let Some(min) = self.runtime_min {
                put("duration>", (u32::from(min) * 60_000).to_string());
            }
            if let Some(max) = self.runtime_max {
                put("duration<", (u32::from(max) * 60_000).to_string());
            }
        }
        if let Some(code) = &self.language {
            put(if show { "episode.audioLanguage" } else { "audioLanguage" }, code.clone());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_film_filter_becomes_inclusive_media_query_terms() {
        let r = Refine {
            genre: Some("Drama".into()),
            from: Some(2010),
            to: Some(2015),
            rating_tenths: Some(75),
            runtime_min: Some(90),
            runtime_max: Some(120),
            language: Some("ja".into()),
            unmatched: false,
        };
        let t = r.terms(false);
        let keys: Vec<_> = t.iter().map(|(k, v)| format!("{k}={v}")).collect();
        assert_eq!(keys, ["genre=Drama", "year>=2010", "year<=2015", "audienceRating>=7.5", "duration>=5400000", "duration<=7200000", "audioLanguage=ja"]);
        assert_eq!(r.count(), 5);
    }

    #[test]
    fn a_show_filter_leaves_length_out_and_asks_the_episodes_language() {
        let r = Refine { runtime_min: Some(90), language: Some("ja".into()), ..Refine::default() };
        assert_eq!(r.terms(true), [("episode.audioLanguage".to_string(), "ja".to_string())]);
        assert!(Refine::default().terms(true).is_empty());
    }
}
