//! **One-shot import of Bazarr's, Radarr's, Sonarr's, NZBGet's and Yattee's address and key, and MDBList's key, from files.**
//!
//! The links are normally typed on the television (Settings > Integrations). For a set that is
//! being provisioned from another machine, this is the other door: a JSON file
//! `{"url": "https://…", "api_key": "…"}` per app (NZBGet: `{"url": …, "username": …, "password": …}`,
//! the name and password optional), at [`App::file`] in the runtime directory
//! (`tools/import-bazarr-link.sh` writes it from a key file without printing the key) is read ONCE, at
//! start-up, held to exactly the rules the typed values are ([`BazarrLink::normalize_url`],
//! [`BazarrLink::normalize_key`], [`NzbGetLink::normalize_username`]), stored in the same sealed session
//! record, and then deleted.
//!
//! MDBList takes `{"api_key": "…"}` alone, in `marquee-mdblist-import.json`, held to [`MdbListLink::normalize_key`]
//! (the rule the settings page applies to a typed key). Placing the file is the owner's intent to use
//! MDBList, so **an imported key also switches the add-on on**; a typed key does not.
//!
//! Yattee Server (YouTube trailers) takes `{"url": …, "username": …, "password": …}`, all three required, in
//! `marquee-yattee-import.json`. As with MDBList, **an imported link also switches the feature on**.
//!
//! M-Ray takes `{"url": …, "token": …}` in `marquee-mray-import.json`; an imported link also switches it on.
//!
//! The file is read only if it is a regular file (never a link), owned by this process's user, closed to
//! everyone else (`0600`) and small; anything else is refused and removed. It is kept, unread, while
//! nobody is signed in, so the next start finds it. Nothing here logs an address or a key: the event log
//! says only that a link was imported or refused, and why in a word.

use super::{ArrKind, ArrLink, BazarrLink, MdbListChange, MdbListLink, MrayLink, NzbGetLink, Session, YatteeLink};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

/// A link is an address and a key: nothing legitimate is bigger.
const MAX_BYTES: u64 = 2048;

/// The apps a file can link, each with its own file in the runtime directory (`/tmp` on a television).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum App {
    Bazarr,
    Arr(ArrKind),
    NzbGet,
    MdbList,
    Yattee,
    Mray,
}

const APPS: [App; 7] = [App::Bazarr, App::Arr(ArrKind::Radarr), App::Arr(ArrKind::Sonarr), App::NzbGet, App::MdbList, App::Yattee, App::Mray];

/// What a file held, by the kind of app it links.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Link {
    /// An address and an API key: Bazarr, Radarr, Sonarr.
    Keyed(BazarrLink),
    NzbGet(NzbGetLink),
    /// MDBList's API key, already normalized.
    MdbList(String),
    Yattee(YatteeLink),
    Mray(MrayLink),
}

impl App {
    fn name(self) -> &'static str {
        match self {
            App::Bazarr => "bazarr",
            App::Arr(ArrKind::Radarr) => "radarr",
            App::Arr(ArrKind::Sonarr) => "sonarr",
            App::NzbGet => "nzbget",
            App::MdbList => "mdblist",
            App::Yattee => "yattee",
            App::Mray => "mray",
        }
    }

    fn file(self) -> &'static str {
        match self {
            App::Bazarr => "marquee-bazarr-import.json",
            App::Arr(ArrKind::Radarr) => "marquee-radarr-import.json",
            App::Arr(ArrKind::Sonarr) => "marquee-sonarr-import.json",
            App::NzbGet => "marquee-nzbget-import.json",
            App::MdbList => "marquee-mdblist-import.json",
            App::Yattee => "marquee-yattee-import.json",
            App::Mray => "marquee-mray-import.json",
        }
    }

    /// `session` with this app's link replaced; every other field stays.
    fn apply(self, session: &Session, link: Link) -> Session {
        match (self, link) {
            (App::Bazarr, Link::Keyed(link)) => session.with_bazarr(link),
            (App::Arr(kind), Link::Keyed(link)) => session.with_arr(kind, &ArrLink { url: link.url, api_key: link.api_key }),
            (App::NzbGet, Link::NzbGet(link)) => session.with_nzbget(&link),
            // an imported key is the owner's intent to use MDBList, so the add-on is switched on with it
            (App::MdbList, Link::MdbList(key)) => {
                let held = session.mdblist();
                session.with_mdblist(&MdbListChange::Enabled(true).applied(&MdbListChange::Key(key).applied(&held)))
            }
            // an imported link is the owner's intent to use YouTube trailers, so the feature is switched on with it
            (App::Yattee, Link::Yattee(link)) => session.with_yattee(&YatteeLink { enabled: true, ..link }),
            // an imported link is the owner's intent to use M-Ray, so it is switched on with it
            (App::Mray, Link::Mray(link)) => session.with_mray(&MrayLink { enabled: true, ..link }),
            // `parse` yields the kind its app takes, so no other pairing exists
            _ => session.clone(),
        }
    }
}

/// Why a file was not taken. Worded in one word in the event log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    NotAFile,
    NotOurs,
    Open,
    TooBig,
    NotJson,
    Address,
    Key,
    Credentials,
}

impl Refusal {
    fn word(self) -> &'static str {
        match self {
            Refusal::NotAFile => "not a regular file",
            Refusal::NotOurs => "not owned by this app, or readable by others",
            Refusal::Open => "unreadable",
            Refusal::TooBig => "too big",
            Refusal::NotJson => "not the expected JSON",
            Refusal::Address => "unusable address",
            Refusal::Key => "unusable key",
            Refusal::Credentials => "unusable user name or password",
        }
    }
}

/// The link `app` takes in `bytes`: MDBList `{"api_key": …}`, else `{"url": …, "api_key": …}` (NZBGet: `{"url": …, "username": …,
/// "password": …}`), each normalized as typed values are.
fn parse(app: App, bytes: &[u8]) -> Result<Link, Refusal> {
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| Refusal::NotJson)?;
    let field = |name: &str| value.get(name).and_then(|v| v.as_str()).ok_or(Refusal::NotJson);
    if app == App::MdbList {
        return MdbListLink::normalize_key(field("api_key")?).map(Link::MdbList).ok_or(Refusal::Key);
    }
    if app == App::NzbGet {
        let url = NzbGetLink::normalize_url(field("url")?).map_err(|_| Refusal::Address)?;
        // NZBGet may run without a login, so a missing name or password is empty; a wrong type is not JSON we expect
        let optional = |name: &str| match value.get(name) {
            None | Some(serde_json::Value::Null) => Ok(""),
            Some(v) => v.as_str().ok_or(Refusal::NotJson),
        };
        let username = NzbGetLink::normalize_username(optional("username")?).ok_or(Refusal::Credentials)?;
        let password = NzbGetLink::normalize_password(optional("password")?).ok_or(Refusal::Credentials)?;
        return Ok(Link::NzbGet(NzbGetLink { url, username, password }));
    }
    if app == App::Yattee {
        let url = YatteeLink::normalize_url(field("url")?).map_err(|_| Refusal::Address)?;
        let username = YatteeLink::normalize_username(field("username")?).filter(|u| !u.is_empty()).ok_or(Refusal::Credentials)?;
        let password = YatteeLink::normalize_password(field("password")?).filter(|p| !p.is_empty()).ok_or(Refusal::Credentials)?;
        return Ok(Link::Yattee(YatteeLink { url, username, password, enabled: false }));
    }
    if app == App::Mray {
        let url = MrayLink::normalize_url(field("url")?).map_err(|_| Refusal::Address)?;
        let token = MrayLink::normalize_token(field("token")?).ok_or(Refusal::Key)?;
        return Ok(Link::Mray(MrayLink { url, token, ..Default::default() }));
    }
    let url = BazarrLink::normalize_url(field("url")?).map_err(|_| Refusal::Address)?;
    let api_key = BazarrLink::normalize_key(field("api_key")?).ok_or(Refusal::Key)?;
    Ok(Link::Keyed(BazarrLink { url, api_key }))
}

/// Whether `meta` is a file this process may trust: a regular file, not a link, owned by its user,
/// with no permission bit for group or others.
fn trusted(meta: &std::fs::Metadata, euid: u32) -> Result<(), Refusal> {
    if !meta.file_type().is_file() {
        return Err(Refusal::NotAFile);
    }
    if meta.uid() != euid || meta.mode() & 0o077 != 0 {
        return Err(Refusal::NotOurs);
    }
    if meta.len() > MAX_BYTES {
        return Err(Refusal::TooBig);
    }
    Ok(())
}

/// Read the link out of the file at `path`, with every check above.
fn read(app: App, path: &Path) -> Result<Link, Refusal> {
    let meta = std::fs::symlink_metadata(path).map_err(|_| Refusal::Open)?;
    trusted(&meta, unsafe { libc::geteuid() })?;
    let bytes = std::fs::read(path).map_err(|_| Refusal::Open)?;
    parse(app, &bytes)
}

const KEEP: u8 = 0;
const APPLIED: u8 = 1;
const REFUSED: u8 = 2;

/// Import each app's file, if there is one. Cheap when there is none (one `stat` each). Called once,
/// at start-up, off the frame loop's hot path; every read and write happens on the storage worker,
/// one app's edit after another's.
pub fn import_once() {
    for app in APPS {
        import_from(app, plx_base::paths::in_runtime_dir(app.file()));
    }
}

fn import_from(app: App, path: PathBuf) {
    if std::fs::symlink_metadata(&path).is_err() {
        return;
    }
    let outcome = Arc::new(AtomicU8::new(KEEP));
    let (seen, settled) = (Arc::clone(&outcome), Arc::clone(&outcome));
    let removal = path.clone();
    super::queue_update_settled(
        move |current| match read(app, &path) {
            Ok(link) => {
                // nobody is signed in: the link has no record to live in. Keep the file for the next start.
                if current.account_token.is_empty() {
                    return None;
                }
                seen.store(APPLIED, Ordering::Release);
                Some(app.apply(current, link))
            }
            Err(refusal) => {
                plx_base::eventlog::log(&format!("{}: import file refused ({})", app.name(), refusal.word()));
                seen.store(REFUSED, Ordering::Release);
                None
            }
        },
        move |persisted| {
            let outcome = settled.load(Ordering::Acquire);
            if outcome == REFUSED || (outcome == APPLIED && persisted) {
                let _ = std::fs::remove_file(&removal);
                if outcome == APPLIED {
                    plx_base::eventlog::log(&format!("{}: link imported from file", app.name()));
                }
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const NZBGET_GOOD: &str = r#"{"url":"http://192.168.1.5:6789/","username":" nzbget ","password":"pass word"}"#;
    const GOOD: &str = r#"{"url":"https://bazarr.example.net/","api_key":"0123456789abcdef0123456789abcdef"}"#;

    /// One directory per test, removed when the test process exits (`plx_base::testscratch`).
    fn scratch(name: &str) -> PathBuf {
        plx_base::testscratch::process_dir(&format!("link-import-{name}"))
    }

    fn write(dir: &Path, mode: u32, body: &str) -> PathBuf {
        write_for(App::Bazarr, dir, mode, body)
    }

    fn write_for(app: App, dir: &Path, mode: u32, body: &str) -> PathBuf {
        let path = dir.join(app.file());
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[test]
    fn a_private_file_with_a_good_link_is_taken_as_typed_values_are() {
        let dir = scratch("good");
        let Ok(Link::Keyed(link)) = read(App::Bazarr, &write(&dir, 0o600, GOOD)) else { panic!("a good file") };
        assert_eq!(link.url, "https://bazarr.example.net");
        assert_eq!(link.api_key, "0123456789abcdef0123456789abcdef");
        assert!(link.is_complete());
    }

    #[test]
    fn a_file_others_can_read_or_write_is_refused() {
        let dir = scratch("open");
        for mode in [0o644, 0o640, 0o604, 0o666] {
            assert_eq!(read(App::Bazarr, &write(&dir, mode, GOOD)).unwrap_err(), Refusal::NotOurs, "mode {mode:o}");
        }
    }

    #[test]
    fn a_link_to_a_file_is_not_a_file() {
        let dir = scratch("link");
        let real = write(&dir, 0o600, GOOD);
        let link = dir.join("link.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert_eq!(read(App::Bazarr, &link).unwrap_err(), Refusal::NotAFile);
    }

    #[test]
    fn an_oversized_file_is_refused_unread() {
        let dir = scratch("big");
        let path = write(&dir, 0o600, &format!("{GOOD}{}", " ".repeat(4096)));
        assert_eq!(read(App::Bazarr, &path).unwrap_err(), Refusal::TooBig);
    }

    #[test]
    fn values_are_held_to_the_rules_typed_ones_are() {
        assert_eq!(parse(App::Bazarr, b"not json").unwrap_err(), Refusal::NotJson);
        assert_eq!(parse(App::Bazarr, br#"{"url":"https://b.example.net"}"#).unwrap_err(), Refusal::NotJson);
        assert_eq!(parse(App::Bazarr, br#"{"url":"ftp://b.example.net","api_key":"0123456789abcdef"}"#).unwrap_err(), Refusal::Address);
        // plain http is for the home network only
        assert_eq!(parse(App::Bazarr, br#"{"url":"http://bazarr.example.net","api_key":"0123456789abcdef"}"#).unwrap_err(), Refusal::Address);
        assert_eq!(parse(App::Bazarr, br#"{"url":"https://b.example.net","api_key":"has\u0007a bell"}"#).unwrap_err(), Refusal::Key);
        assert_eq!(parse(App::Bazarr, br#"{"url":"https://b.example.net","api_key":""}"#).unwrap_err(), Refusal::Key);
    }

    #[test]
    fn each_app_has_its_own_file_and_edits_only_its_own_link() {
        let names: std::collections::HashSet<_> = APPS.iter().map(|app| app.file()).collect();
        assert_eq!(names.len(), APPS.len());
        let link = || Link::Keyed(BazarrLink { url: "https://radarr.example.net".into(), api_key: "0123456789abcdef".into() });
        let session = App::Arr(ArrKind::Radarr).apply(&Session::default(), link());
        assert_eq!(session.arr(ArrKind::Radarr), ArrLink { url: "https://radarr.example.net".into(), api_key: "0123456789abcdef".into() });
        assert!(session.arr(ArrKind::Sonarr).is_empty() && session.bazarr().is_empty() && session.nzbget().is_empty());
        assert!(App::Bazarr.apply(&session, link()).bazarr().is_complete());
    }

    #[test]
    fn an_nzbget_file_is_normalized_like_typed_values_and_its_login_is_optional() {
        let dir = scratch("nzbget");
        let Ok(Link::NzbGet(link)) = read(App::NzbGet, &write_for(App::NzbGet, &dir, 0o600, NZBGET_GOOD)) else { panic!("a good file") };
        assert_eq!(link, NzbGetLink { url: "http://192.168.1.5:6789".into(), username: "nzbget".into(), password: "pass word".into() });
        let Ok(Link::NzbGet(open)) = parse(App::NzbGet, br#"{"url":"https://n.example.net"}"#) else { panic!("an address alone") };
        assert!(open.is_complete() && open.username.is_empty() && open.password.is_empty());
        let session = App::NzbGet.apply(&Session::default(), Link::NzbGet(link.clone()));
        assert_eq!(session.nzbget(), link);
        assert!(session.arr(ArrKind::Radarr).is_empty() && session.bazarr().is_empty());
    }

    #[test]
    fn an_nzbget_file_is_refused_for_what_typed_values_are_refused() {
        let nz = |body: &[u8]| parse(App::NzbGet, body).unwrap_err();
        assert_eq!(nz(br#"{"username":"u"}"#), Refusal::NotJson);
        assert_eq!(nz(br#"{"url":"http://nzbget.example.net"}"#), Refusal::Address);
        assert_eq!(nz(br#"{"url":"http://a.local","username":"a:b"}"#), Refusal::Credentials);
        assert_eq!(nz(br#"{"url":"http://a.local","password":"bell\u0007"}"#), Refusal::Credentials);
        assert_eq!(nz(br#"{"url":"http://a.local","password":5}"#), Refusal::NotJson);
    }

    #[test]
    fn an_mdblist_file_is_taken_like_a_typed_key_and_switches_the_add_on_on() {
        let dir = scratch("mdblist");
        let path = write_for(App::MdbList, &dir, 0o600, r#"{"api_key":" AbC123xyz9 "}"#);
        let Ok(Link::MdbList(key)) = read(App::MdbList, &path) else { panic!("a good file") };
        assert_eq!(key, "AbC123xyz9");
        let session = App::MdbList.apply(&Session::default(), Link::MdbList(key));
        assert!(session.mdblist().is_ready());
        assert!(session.bazarr().is_empty() && session.nzbget().is_empty());
    }

    #[test]
    fn a_yattee_file_needs_all_three_fields_and_switches_the_feature_on() {
        let dir = scratch("yattee");
        let path = write_for(App::Yattee, &dir, 0o600, r#"{"url":"https://yattee.example.net/","username":" marquee ","password":"pass word"}"#);
        let Ok(Link::Yattee(link)) = read(App::Yattee, &path) else { panic!("a good file") };
        assert_eq!(link, YatteeLink { url: "https://yattee.example.net".into(), username: "marquee".into(), password: "pass word".into(), enabled: false });
        let session = App::Yattee.apply(&Session::default(), Link::Yattee(link));
        assert!(session.yattee().is_ready());
        assert!(session.bazarr().is_empty() && session.nzbget().is_empty() && !session.mdblist().is_ready());
        let ya = |body: &[u8]| parse(App::Yattee, body).unwrap_err();
        assert_eq!(ya(br#"{"url":"https://y.example.net","username":"u"}"#), Refusal::NotJson);
        assert_eq!(ya(br#"{"url":"https://y.example.net","username":"","password":"p"}"#), Refusal::Credentials);
        assert_eq!(ya(br#"{"url":"https://y.example.net","username":"a:b","password":"p"}"#), Refusal::Credentials);
        assert_eq!(ya(br#"{"url":"http://y.example.net","username":"u","password":"p"}"#), Refusal::Address);
    }

    #[test]
    fn an_mray_file_takes_an_address_and_token_and_switches_the_feature_on() {
        let dir = scratch("mray");
        let path = write_for(App::Mray, &dir, 0o600, r#"{"url":"https://mray.example.net/","token":" tok-123 "}"#);
        let Ok(Link::Mray(link)) = read(App::Mray, &path) else { panic!("a good file") };
        assert_eq!(link, MrayLink { url: "https://mray.example.net".into(), token: "tok-123".into(), ..Default::default() });
        assert!(App::Mray.apply(&Session::default(), Link::Mray(link)).mray().is_ready());
        assert_eq!(parse(App::Mray, br#"{"url":"https://m.example.net"}"#).unwrap_err(), Refusal::NotJson);
        assert_eq!(parse(App::Mray, br#"{"url":"https://m.example.net","token":"a b"}"#).unwrap_err(), Refusal::Key);
    }

    #[test]
    fn an_mdblist_import_keeps_the_lists_already_added() {
        let held = MdbListLink { key: "old".into(), enabled: false, lists: vec![super::super::ListEntry { key: "14".into(), name: "Top".into(), own: false }] };
        let session = Session::default().with_mdblist(&held);
        let next = App::MdbList.apply(&session, Link::MdbList("NewKey1".into())).mdblist();
        assert!(next.is_ready() && next.key == "NewKey1" && next.lists.len() == 1);
    }

    #[test]
    fn an_mdblist_file_is_refused_for_what_a_typed_key_is_refused() {
        let ml = |body: &[u8]| parse(App::MdbList, body).unwrap_err();
        assert_eq!(ml(b"nope"), Refusal::NotJson);
        assert_eq!(ml(br#"{"url":"https://x.example.net"}"#), Refusal::NotJson);
        assert_eq!(ml(br#"{"api_key":""}"#), Refusal::Key);
        assert_eq!(ml(br#"{"api_key":"has space"}"#), Refusal::Key);
        assert_eq!(ml(br#"{"api_key":"bell\u0007"}"#), Refusal::Key);
        assert_eq!(ml(format!(r#"{{"api_key":"{}"}}"#, "a".repeat(65)).as_bytes()), Refusal::Key);
    }

    #[test]
    fn no_refusal_says_what_the_file_held() {
        for refusal in [Refusal::NotAFile, Refusal::NotOurs, Refusal::Open, Refusal::TooBig, Refusal::NotJson, Refusal::Address, Refusal::Key, Refusal::Credentials] {
            let word = refusal.word();
            assert!(!word.contains("0123") && !word.contains("example"), "{word}");
        }
    }
}
