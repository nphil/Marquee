//! The screenshot harness's runtime-only integration links. Each points at the harness's
//! loopback listener, with fixed synthetic identities. No user credential enters this path.

use super::{ArrKind, ArrLink, ListEntry, MdbListLink, MrayLink, NzbGetLink, SeerrLink};

pub const ACCOUNT: &str = "demo-sim-account";
pub const PLEX_TOKEN: &str = "demo-sim-plextv-token";

pub fn base() -> Option<&'static str> {
    static BASE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    BASE.get_or_init(|| {
        let v = plx_base::devtrig::read("reqlink")?;
        let port = v.strip_prefix("http://127.0.0.1:")?;
        (port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|p| p != 0))
            .then_some(v)
    })
    .as_deref()
}

pub(super) fn seerr() -> Option<SeerrLink> {
    Some(SeerrLink { url: base()?.into(), enabled: true, ..Default::default() })
}

/// The mock MDBList's base: the harness's loopback listener, when the scene turns MDBList on.
pub fn mdblist_base() -> Option<&'static str> {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| plx_base::devtrig::read("mdblist").is_some_and(|v| v == "on"));
    (*ON).then(base).flatten()
}

pub(super) fn mdblist() -> Option<MdbListLink> {
    mdblist_base()?;
    Some(MdbListLink { key: "demo-mdblist-key".into(), enabled: true, lists: vec![ListEntry { key: "demo/staff-picks".into(), name: "Staff picks".into(), own: false }] })
}

/// The mock M-Ray service: the harness's loopback listener, when the scene turns M-Ray on.
pub(super) fn mray() -> Option<MrayLink> {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| plx_base::devtrig::read("mray").is_some_and(|v| v == "on"));
    (*ON).then(base).flatten().map(|url| MrayLink { url: url.into(), token: "demo-mray-token".into(), enabled: true, watching_off: false })
}

pub(super) fn arr(kind: ArrKind) -> Option<ArrLink> {
    Some(ArrLink {
        url: base()?.into(),
        api_key: match kind {
            ArrKind::Radarr => "demo-radarr-key",
            ArrKind::Sonarr => "demo-sonarr-key",
        }.into(),
    })
}

pub(super) fn nzbget() -> Option<NzbGetLink> {
    Some(NzbGetLink { url: base()?.into(), username: "demo-nzbget".into(), password: "demo-nzbget-pass".into() })
}
