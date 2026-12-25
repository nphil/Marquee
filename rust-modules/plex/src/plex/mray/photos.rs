//! A performer's photos, newest first (`GET /v1/photos`): the portraits TMDB holds, by the day they
//! were added, and dated pictures from Wikimedia Commons the service found the person's face on. It
//! collects a person once and answers `building` with what it has so far.
//!
//! The answer holds addresses and facts. The pictures come through the image cache like any other art.

use super::super::bazarr::enc;
use super::{FaceBox, Mray, MrayError, Transport};
use serde_json::Value;

/// As many as the photo window offers: a few years of a much photographed person.
pub const MAX_PHOTOS: usize = 60;

/// The person asked for: a TMDB id, or the name and the birth date that tells two people of one
/// name apart (a Plex person has no TMDB id).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Who {
    /// 0: not known.
    pub tmdb: u32,
    pub name: String,
    /// `YYYY-MM-DD`, or empty.
    pub born: String,
}

impl Who {
    fn query(&self) -> String {
        match self.tmdb {
            0 => format!("name={}&born={}", enc(&self.name), enc(&self.born)),
            id => format!("person={id}"),
        }
    }
}

/// What a photo's date says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dated {
    /// The day it was taken.
    Taken,
    /// The day the portrait joined TMDB: near the day it was taken, never before it.
    Added,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Photo {
    pub id: String,
    /// `YYYY-MM-DD` and what it says; `None` when nobody knows.
    pub date: Option<(String, Dated)>,
    /// The event or place, empty when the source names none cleanly.
    pub caption: String,
    /// Who took it and under which licence, empty for a portrait.
    pub credit: String,
    /// Width over height of the whole picture.
    pub aspect: f32,
    /// The person's face, where the service looked for it.
    pub face: Option<FaceBox>,
    /// A small version (about 200 px wide) and the one to look at.
    pub thumb: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Photos {
    /// The service is still collecting: ask again.
    pub building: bool,
    pub list: Vec<Photo>,
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).map(str::trim).unwrap_or("").to_string()
}

fn photo(v: &Value) -> Option<Photo> {
    let address = |key: &str| Some(text(v, key)).filter(|s| s.starts_with("https://") || s.starts_with("http://"));
    let side = |key: &str| v.get(key).and_then(Value::as_f64).filter(|n| *n > 0.0);
    let date = text(v, "date");
    let dated = match v.get("dated").and_then(Value::as_str) {
        Some("taken") => Some(Dated::Taken),
        Some("added") => Some(Dated::Added),
        _ => None,
    };
    let face = v.get("face").and_then(Value::as_array).and_then(|b| {
        let n = |i: usize| b.get(i).and_then(Value::as_f64).map(|x| x as f32);
        let face = FaceBox { x: n(0)?, y: n(1)?, w: n(2)?, h: n(3)? };
        let inside = face.w > 0.0 && face.h > 0.0 && face.x >= 0.0 && face.y >= 0.0 && face.x + face.w <= 1.001 && face.y + face.h <= 1.001;
        inside.then_some(face)
    });
    let credit = [text(v, "credit"), text(v, "license")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
    Some(Photo {
        id: Some(text(v, "id")).filter(|s| !s.is_empty())?,
        date: dated.filter(|_| !date.is_empty()).map(|d| (date, d)),
        caption: text(v, "caption"),
        credit,
        aspect: (side("w")? / side("h")?) as f32,
        face,
        thumb: address("thumb")?,
        url: address("url")?,
    })
}

/// The list out of the service's JSON, in its order; a photo without a picture or a shape is dropped.
pub fn parse_photos(body: &[u8]) -> Result<Photos, MrayError> {
    let v: Value = serde_json::from_slice(body).map_err(|_| MrayError::NotMray)?;
    let building = match v.get("status").and_then(Value::as_str).ok_or(MrayError::NotMray)? {
        "building" => true,
        // a person nobody can name has no photos to show
        "ready" | "unknown" => false,
        "failed" => return Err(MrayError::Failed),
        _ => return Err(MrayError::NotMray),
    };
    let list = v.get("photos").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    Ok(Photos { building, list: list.iter().filter_map(photo).take(MAX_PHOTOS).collect() })
}

impl<T: Transport> Mray<'_, T> {
    /// The person's photos as far as the service has them. It holds the request up to `wait_ms`
    /// while it is still collecting.
    pub fn photos(&self, who: &Who, wait_ms: u32) -> Result<Photos, MrayError> {
        parse_photos(&self.call("GET", &format!("/v1/photos?{}&wait={wait_ms}&limit={MAX_PHOTOS}", who.query()), None)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_keeps_what_can_be_shown_in_the_services_order() {
        let got = parse_photos(
            br#"{"status":"building","person":{"tmdb_id":1,"name":"A"},"photos":[
              {"id":"c:9","source":"commons","date":"2026-12-07","dated":"taken","caption":" Fan event in Paris ","credit":"E. B.","license":"CC BY 4.0",
               "w":3000,"h":2000,"face":[0.3,0.1,0.2,0.3],"thumb":"https://t/9","url":"https://u/9"},
              {"id":"t:/a.jpg","source":"tmdb","date":"2026-11-11","dated":"added","caption":"","credit":"","license":"","w":1000,"h":1500,"face":null,
               "thumb":"https://t/a","url":"https://u/a"},
              {"id":"t:/b.jpg","source":"tmdb","date":"","dated":"","w":1000,"h":1500,"face":[0.9,0.1,0.3,0.3],"thumb":"https://t/b","url":"https://u/b"},
              {"id":"no-picture","date":"","dated":"","w":10,"h":10,"thumb":"","url":""},
              {"id":"no-shape","date":"","dated":"","w":10,"h":0,"thumb":"https://t","url":"https://u"}]}"#,
        )
        .unwrap();
        assert!(got.building);
        assert_eq!(got.list.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["c:9", "t:/a.jpg", "t:/b.jpg"]);
        let (event, portrait, undated) = (&got.list[0], &got.list[1], &got.list[2]);
        assert_eq!((event.date.clone(), event.aspect), (Some(("2026-12-07".into(), Dated::Taken)), 1.5));
        assert_eq!((event.caption.as_str(), event.credit.as_str()), ("Fan event in Paris", "E. B. · CC BY 4.0"));
        assert_eq!(event.face, Some(FaceBox { x: 0.3, y: 0.1, w: 0.2, h: 0.3 }));
        assert_eq!((portrait.date.clone().map(|d| d.1), portrait.credit.as_str()), (Some(Dated::Added), ""));
        assert_eq!((undated.date.clone(), undated.face), (None, None), "a box that leaves the picture is no face");
    }

    #[test]
    fn a_person_nobody_knows_has_no_photos_and_a_dead_source_is_a_failure() {
        assert_eq!(parse_photos(br#"{"status":"unknown","photos":[]}"#), Ok(Photos::default()));
        assert_eq!(parse_photos(br#"{"status":"failed","photos":[]}"#), Err(MrayError::Failed));
        assert_eq!(parse_photos(b"<html>"), Err(MrayError::NotMray));
    }

    #[test]
    fn a_person_is_asked_for_by_id_or_by_name_and_birth_date() {
        let by_id = Who { tmdb: 505710, name: "Zoe".into(), born: "1996-09-01".into() };
        assert_eq!(by_id.query(), "person=505710");
        let by_name = Who { tmdb: 0, name: "Zoë Q & A".into(), born: "1996-09-01".into() };
        assert_eq!(by_name.query(), "name=Zo%C3%AB%20Q%20%26%20A&born=1996-09-01");
    }
}
