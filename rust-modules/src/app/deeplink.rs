//! **Open a title another app asked for** — a launcher's Continue Watching row, say.
//!
//! The contract, as a caller writes it (`docs/launch-links.md` is the caller's copy):
//!
//! ```text
//! luna://com.webos.applicationManager/launch
//! {"id":"com.beb.plxnative","params":{"plex":{"server":"<machineIdentifier>","ratingKey":"12345","action":"open"}}}
//! ```
//!
//! - `ratingKey` (required): the item to open, exactly as given. A string or a number, digits only.
//! - `server` (optional): the server's `machineIdentifier`. Without it, the signed-in current server.
//! - `action` (optional): `open` (the default) lands on the item's detail page; `play` starts it
//!   where Resume would. Anything else is `open`.
//! - Unknown keys are ignored. No `plex` object at all is an ordinary launch.
//! - A second shape, LumaTV's "Ready to watch" toast (`parse_ready`): `{"open":{"plex":{"ratingKey":"12345"},
//!   "tmdb":603,"kind":"movie","from":"lumatv-ready"}}`. The `ratingKey` is used when known and the TMDB
//!   id is the fallback; a link of this shape refreshes the library first, opens the library item, or
//!   the Discover title page when the library does not hold the title yet, and lands ON TOP of
//!   wherever the app was, so Back returns there (a cold launch has only Home underneath).
//! - A launch while the app runs carries the link too, where LG's SDL lets the app read relaunch
//!   payloads (`app::boot::tap_relaunch_payloads`, webOS 7.4 on); the page then replaces wherever
//!   the app was. Elsewhere (webOS 4.x to 6.x) only a cold launch does, and a caller closes the app first
//!   (`com.webos.applicationManager/closeByAppId`), then launches.
//!
//! The payload arrives raw through `plx_platform::tv::launch` (`argv[1]`, or a relaunch event). This
//! module waits until
//! there is a signed-in profile with Home at the root, makes sure Home is alone on the stack, asks
//! for the item's metadata and hands the landing to the shared menu-play wait
//! (`input::MenuPlayAwait::for_link`), which opens or plays it; a key the server does not know
//! leaves Home in place (and a line in the event log), never a blank page.
//!
//! **When it acts.** The link is a pure step ([`DeepLink::step`]): one event and the read-only
//! facts of the frame in ([`link_inputs`] is the only reader of the outside world; whether a playback
//! session stands is the one fact the caller hands it, read from the player by `run.rs`), effect values
//! out ([`LinkOut`], performed by [`perform`], which decides nothing). Its landing waits, and never
//! interrupts, behind sign-in, the profile picker and onboarding (the root is not Home), behind any
//! surface that is up (the first-run consent question), and while the window is backgrounded.
//! Ending playback waits only for the window (see "Leaving playback" below).
//! A link that names a server survives a sign-in and resolves against the roster of the account
//! that signed in (the wait for the server starts the first frame Home is the root, and ends
//! after `SERVER_WAIT_MS`); a link that names none means "the signed-in server" and, having waited
//! across a sign-in, cannot know which account it was meant for: it is dropped.
//!
//! **Leaving playback.** Once the link resolves (so a link that can never open never stops the
//! viewer's film), a standing session (`LinkEnv::session_stands`: a player page, a parked restore,
//! or a live engine that is not a preview) moves it to `Leaving`: the step emits one
//! `Fx::App(AppFx::Player(PlayerReq::Exit))` and sets `LinkOut::leaves_playback`. The Exit goes
//! through the dispatcher to the player's exit ritual (`Superseded(Exit)` and all), never a nav pop
//! and never a direct call. It waits for the window to be foregrounded (an Exit drained while hidden
//! would tear the session down, with its server writes, before the DID's network and reread resume,
//! and could race the DID's restore) and, once it is, goes ahead over the player's own overlays; the
//! DID steps the link with the window up, so the Exit and the superseding DID land together. `Leaving` emits nothing more; it returns to `Waiting` once the
//! session is gone and the stack has settled, and gives up after `LEAVE_WAIT_MS` (the engine that
//! never dies). A newer link replaces the one on its way out without a second Exit.
//!
//! **How the DID composes it.** The warm launch's DID foreground (`run.rs`,
//! `did_foreground_with_link`) steps the link first with the same inputs and lets its output pick
//! the lifecycle's input: `leaves_playback` makes it `DidForegroundSuperseded` (claims nothing,
//! so the parked film is not restored just to be stopped), otherwise `DidForeground`. The parent
//! reads no child's state. The landing itself plays through the shared play door
//! (`content::clear_engine_for_play`) in `input::menu_play_tick`, bounded by the wait's deadline.
use plx_machine::machine::{Fx, LogLine, MachineId, NavOp};
use plx_plex::plex::seerr::Kind;
use plx_plex::plex::ServerId;
use plx_screens::registry::{AppArg, AppFx, ContentArg, PlayerReq};

use super::bridge::AppHost;

/// What the launch asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action { Open, Play }

/// The title a "ready to watch" link names by its TMDB id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ready {
    pub(crate) kind: Kind,
    pub(crate) tmdb: u32,
}

/// What the launch asked to open: an item by `rk`, a "ready to watch" title (`ready`), or both,
/// the `rk` first. One of the two is always there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Link {
    pub(crate) server: Option<String>,
    pub(crate) rk: Option<String>,
    pub(crate) action: Action,
    pub(crate) ready: Option<Ready>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Parsed {
    /// No `plex` object: an ordinary launch.
    None,
    /// A `plex` object that names nothing openable.
    Bad,
    Link(Link),
}

/// Read a launch payload: SAM puts the caller's params under `parameters` in `argv[1]`.
pub(crate) fn parse(raw: &str) -> Parsed {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) else { return Parsed::None };
    let Some(params) = v.get("parameters") else { return Parsed::None };
    let Some(plex) = params.get("plex") else {
        return params.get("open").map_or(Parsed::None, parse_ready);
    };
    let Some(rk) = rating_key(plex.get("ratingKey")) else { return Parsed::Bad };
    let action = match plex.get("action").and_then(|a| a.as_str()) {
        Some("play") => Action::Play,
        _ => Action::Open,
    };
    Parsed::Link(Link { server: server_of(plex), rk: Some(rk), action, ready: None })
}

/// A `ratingKey`: a string or an unsigned number, digits only.
fn rating_key(v: Option<&serde_json::Value>) -> Option<String> {
    let rk = match v? {
        serde_json::Value::String(s) => s.trim().to_owned(),
        serde_json::Value::Number(n) if n.is_u64() => n.to_string(),
        _ => return None,
    };
    (!rk.is_empty() && rk.len() <= 20 && rk.bytes().all(|b| b.is_ascii_digit())).then_some(rk)
}

fn server_of(plex: &serde_json::Value) -> Option<String> {
    plex.get("server").and_then(|s| s.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// The `from` a "ready to watch" link is stamped with.
const READY_FROM: &str = "lumatv-ready";

/// LumaTV's toast shape, the `open` object of the params. An `open` that is not from LumaTV's toast
/// is somebody else's and not a link (`None`); one that claims to be, with any field of the wrong
/// shape, is `Bad`: nothing opens. The item or the title must be named, the title by both its
/// `tmdb` (a positive integer) and its `kind` (`movie` or `show`).
fn parse_ready(open: &serde_json::Value) -> Parsed {
    if open.get("from").and_then(|f| f.as_str()) != Some(READY_FROM) {
        return Parsed::None;
    }
    let plex = open.get("plex");
    let rk = match plex.and_then(|p| p.get("ratingKey")) {
        None => None,
        Some(v) => match rating_key(Some(v)) {
            Some(rk) => Some(rk),
            None => return Parsed::Bad,
        },
    };
    let kind = match open.get("kind") {
        None => None,
        Some(serde_json::Value::String(k)) if k == "movie" => Some(Kind::Movie),
        Some(serde_json::Value::String(k)) if k == "show" => Some(Kind::Tv),
        Some(_) => return Parsed::Bad,
    };
    let tmdb = match open.get("tmdb") {
        None => None,
        Some(serde_json::Value::Number(n)) => match n.as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0) {
            Some(n) => Some(n),
            None => return Parsed::Bad,
        },
        Some(_) => return Parsed::Bad,
    };
    let ready = match (kind, tmdb) {
        (Some(kind), Some(tmdb)) => Some(Ready { kind, tmdb }),
        (None, None) => None,
        _ => return Parsed::Bad,
    };
    if rk.is_none() && ready.is_none() {
        return Parsed::Bad;
    }
    let server = plex.and_then(server_of);
    Parsed::Link(Link { server, rk, action: Action::Open, ready })
}

/// How long a link waits for its server to appear in the roster once Home is up: shared servers
/// are discovered after Home mounts. The metadata wait after it is `MenuPlayAwait`'s own ceiling.
const SERVER_WAIT_MS: u32 = 15_000;

/// How long a link waits for the playback it asked to end to be gone (the engine released, the
/// player page popped) before it gives up. The ritual finishes within a few frames and the return
/// hold is `CW_RETURN_HOLD_MS` (300 ms); this bounds an engine that never dies.
const LEAVE_WAIT_MS: u32 = 5_000;

/// What one frame brings the link: a payload that arrived (already read by pure [`parse`]), or
/// nothing new.
pub(crate) enum LinkEvent { Arrived(Parsed), Frame }

/// The roster facts [`DeepLink::step`] may ask about: a synchronous read port. Production's
/// [`GlobalRoster`] is the only code that reads the servers registry for the link; tests pass a
/// fixture.
pub(crate) trait LinkRoster {
    /// The server with this `machineIdentifier`, once the roster knows it.
    fn by_machine(&self, machine: &str) -> Option<ServerId>;
    /// The signed-in current server, once there is one.
    fn current(&self) -> Option<ServerId>;
    /// Where the library is known to hold a title, by TMDB id.
    fn held(&self, kind: Kind, tmdb: u32) -> Option<(ServerId, String)>;
}

/// Where the stack's root stands, as the link reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Root {
    /// Sign-in: no account yet. The link waits, and remembers it waited across a sign-in.
    Login,
    /// Home: signed in and settled.
    Home,
    /// Boot, the profile picker, onboarding: nothing to act in yet.
    Other,
}

/// Read-only facts for one step, built by [`link_inputs`] alone.
pub(crate) struct LinkEnv<'a> {
    pub(crate) now: u32,
    /// The window is foregrounded (`WindowActivity::allow_present`).
    pub(crate) foreground: bool,
    pub(crate) root: Root,
    /// A surface (the consent question, a menu) is up over the stack.
    pub(crate) surface_up: bool,
    pub(crate) nav_pending: bool,
    /// Home is the settled top with nothing above it.
    pub(crate) home_settled: bool,
    /// A playback session stands: a player page is up, a parked one awaits its restore, or an
    /// engine is live that is not a preview. See [`session_stands`].
    pub(crate) session_stands: bool,
    /// Requests (Seerr) is on, so a Discover title page can open.
    pub(crate) requests_on: bool,
    pub(crate) roster: &'a dyn LinkRoster,
}

/// What a step asks for: existing effect values, plus the one app-loop write.
#[derive(Default)]
pub(crate) struct LinkOut {
    pub(crate) fx: Vec<Fx<AppHost>>,
    /// The wait that lands the item: `(server, ratingKey, open instead of play)`. `MenuPlayAwait`
    /// is an inline driver with no effect value, so this stays an app-loop write.
    pub(crate) arm: Option<(ServerId, String, bool)>,
    /// The Discover title page the wait opens when the item it waits for is not returned.
    pub(crate) fallback: Option<Ready>,
    /// The server whose library a "ready to watch" link refreshes before it opens anything.
    pub(crate) refresh: Option<ServerId>,
    /// This step emitted `PlayerReq::Exit`: the link is ending playback, so a DID foreground that
    /// is being composed with it must not restore the film (`ForegroundInput::DidForegroundSuperseded`).
    pub(crate) leaves_playback: bool,
}

/// The link not yet handed to the menu-play wait. Owned by `App`; the state is private, so only
/// [`DeepLink::step`] writes it.
#[derive(Default)]
pub(crate) struct DeepLink(LinkState);

#[derive(Default)]
enum LinkState {
    #[default]
    Idle,
    /// Parsed, waiting to act. `server_deadline` is set the first frame Home is the root and
    /// bounds the wait for the link's server; `crossed_sign_in` is set when the root was the
    /// sign-in screen while the link waited.
    Waiting { link: Link, server_deadline: Option<u32>, crossed_sign_in: bool },
    /// The link asked playback to end (one `Exit`, emitted on entering this state) and waits for
    /// the session to be gone. `leave_deadline` bounds an engine that never dies.
    Leaving { link: Link, crossed_sign_in: bool, leave_deadline: u32 },
}

fn expired(now: u32, deadline: u32) -> bool { now.wrapping_sub(deadline) < u32::MAX / 2 }

fn log_line(line: impl Into<String>) -> Fx<AppHost> { Fx::Log(LogLine(line.into())) }

#[cfg(test)]
impl Link {
    pub(crate) fn item(server: Option<&str>, rk: &str, action: Action) -> Self {
        Self { server: server.map(str::to_owned), rk: Some(rk.to_owned()), action, ready: None }
    }
}

impl DeepLink {
    /// One frame of the link. Pure: no IO, no globals; every line and request is returned.
    pub(crate) fn step(&mut self, event: LinkEvent, env: &LinkEnv) -> LinkOut {
        let mut out = LinkOut::default();
        if let LinkEvent::Arrived(parsed) = event {
            match parsed {
                // A launch without a link (the launcher's own icon) leaves one still waiting alone.
                Parsed::None => {}
                Parsed::Bad => out.fx.push(log_line("deeplink: not opened (bad ratingKey)")),
                Parsed::Link(link) => {
                    let server = if link.server.is_some() { "named" } else { "current" };
                    out.fx.push(log_line(match link.ready {
                        None => format!("deeplink: {:?} rk={} server={server}", link.action, link.rk.as_deref().unwrap_or("-")),
                        Some(r) => format!(
                            "deeplink: ready rk={} {}={} server={server}", link.rk.as_deref().unwrap_or("-"), r.kind.word(), r.tmdb),
                    }));
                    self.0 = match std::mem::take(&mut self.0) {
                        // A newer link replaces the one on its way out; the Exit is not sent twice.
                        LinkState::Leaving { crossed_sign_in, leave_deadline, .. } =>
                            LinkState::Leaving { link, crossed_sign_in, leave_deadline },
                        _ => LinkState::Waiting { link, server_deadline: None, crossed_sign_in: false },
                    };
                }
            }
        }
        if matches!(self.0, LinkState::Leaving { .. }) {
            return self.leaving(env, out);
        }
        let LinkState::Waiting { link, server_deadline, crossed_sign_in } = &mut self.0 else { return out };
        match env.root {
            Root::Login => {
                *crossed_sign_in = true;
                *server_deadline = None;
                return out;
            }
            Root::Other => {
                *server_deadline = None;
                return out;
            }
            Root::Home => {}
        }
        if link.server.is_none() && *crossed_sign_in {
            self.0 = LinkState::Idle;
            out.fx.push(log_line("deeplink: dropped (signed in after the link arrived; it names no server)"));
            return out;
        }
        let deadline = *server_deadline.get_or_insert(env.now.wrapping_add(SERVER_WAIT_MS));
        let sid = match link.server.as_deref() {
            Some(machine) => env.roster.by_machine(machine),
            None => env.roster.current(),
        };
        let Some(sid) = sid else {
            if expired(env.now, deadline) {
                self.0 = LinkState::Idle;
                out.fx.push(log_line("deeplink: not opened (server not available)"));
            }
            return out;
        };
        // The window comes first: an Exit drained while hidden would tear the session down (the
        // scrobble, the transcode stop, the hub refetch) before the DID's `network_changed` and
        // reread resume, and a 0x106 right behind it would find the link already leaving and
        // restore the film just to be stopped. The DID steps the link with the window up
        // (`did_foreground_with_link`), so the Exit and the superseding DID land together there.
        if !env.foreground {
            return out;
        }
        // The resolve above came first, so a link that can never open never stops the viewer's
        // film. Leaving early is good, even over the player's own overlays: the ritual closes them.
        if env.session_stands {
            let LinkState::Waiting { link, crossed_sign_in, .. } = std::mem::take(&mut self.0) else { return out };
            self.0 = LinkState::Leaving {
                link, crossed_sign_in, leave_deadline: env.now.wrapping_add(LEAVE_WAIT_MS) };
            out.fx.push(Fx::App(AppFx::Player(PlayerReq::Exit)));
            out.leaves_playback = true;
            return out;
        }
        if env.surface_up {
            return out;
        }
        // A launch from a toast lands over wherever the viewer was, so BACK returns there; only a
        // pending navigation is waited out. Any other link has Home alone underneath, so BACK off
        // the page lands there: unwind whatever stands above it and wait for that to settle.
        if link.ready.is_some() {
            if env.nav_pending {
                return out;
            }
        } else if !env.home_settled {
            if !env.nav_pending {
                out.fx.push(Fx::Nav(NavOp::SelectTab(AppArg::Home)));
            }
            return out;
        }
        let LinkState::Waiting { link, .. } = std::mem::take(&mut self.0) else { return out };
        let open = link.action == Action::Open;
        let held = link.ready.and_then(|r| env.roster.held(r.kind, r.tmdb));
        if link.ready.is_some() {
            out.refresh = Some(sid);
        }
        let item = match (link.rk, held) {
            (Some(rk), _) => Some((sid, rk)),
            (None, held) => held,
        };
        match (item, link.ready) {
            (Some((sid, rk)), ready) => {
                out.fx.push(Fx::App(AppFx::Store(
                    plx_data::stores::StoreId::Metadata,
                    plx_data::stores::StoreCmd::Metadata(plx_data::stores::metadata::MetadataCmd::RequestDetail {
                        sid, rk: rk.clone() }),
                )));
                out.arm = Some((sid, rk, open));
                out.fallback = ready.filter(|_| env.requests_on);
            }
            (None, Some(ready)) if env.requests_on => {
                out.fx.push(Fx::Nav(NavOp::Push(AppArg::Content(ContentArg::RequestTitle {
                    kind: ready.kind, tmdb: ready.tmdb }))));
            }
            _ => out.fx.push(log_line("deeplink: not opened (the title is not in the library and Requests is off)")),
        }
        out
    }

    /// A frame in `Leaving`: back to `Waiting` once the session is gone and the stack has
    /// settled, or give up past the deadline. Emits nothing else, so there is never a second Exit.
    fn leaving(&mut self, env: &LinkEnv, mut out: LinkOut) -> LinkOut {
        let LinkState::Leaving { link, crossed_sign_in, leave_deadline } = std::mem::take(&mut self.0) else {
            return out;
        };
        if !env.session_stands && !env.nav_pending {
            self.0 = LinkState::Waiting { link, server_deadline: None, crossed_sign_in };
        } else if expired(env.now, leave_deadline) {
            out.fx.push(log_line("deeplink: not opened (playback did not end)"));
        } else {
            self.0 = LinkState::Leaving { link, crossed_sign_in, leave_deadline };
        }
        out
    }

    #[cfg(test)]
    pub(crate) fn leaving_for_test(link: Link, leave_deadline: u32) -> Self {
        DeepLink(LinkState::Leaving { link, crossed_sign_in: false, leave_deadline })
    }

    #[cfg(test)]
    pub(crate) fn waiting_for_test(link: Link, server_deadline: Option<u32>, crossed_sign_in: bool) -> Self {
        DeepLink(LinkState::Waiting { link, server_deadline, crossed_sign_in })
    }

    /// The route rig's "settled" check.
    #[cfg(test)]
    pub(crate) fn is_idle(&self) -> bool { matches!(self.0, LinkState::Idle) }

    #[cfg(test)]
    pub(crate) fn is_leaving(&self) -> bool { matches!(self.0, LinkState::Leaving { .. }) }

    #[cfg(test)]
    fn leaving_rk(&self) -> Option<&str> {
        match &self.0 { LinkState::Leaving { link, .. } => link.rk.as_deref(), _ => None }
    }

    #[cfg(test)]
    fn is_crossed(&self) -> bool {
        matches!(self.0, LinkState::Waiting { crossed_sign_in: true, .. })
    }

    #[cfg(test)]
    fn server_deadline(&self) -> Option<u32> {
        match self.0 { LinkState::Waiting { server_deadline, .. } => server_deadline, _ => None }
    }
}

/// Production's roster: the one place the link reads the servers registry.
pub(crate) struct GlobalRoster;

impl LinkRoster for GlobalRoster {
    fn by_machine(&self, machine: &str) -> Option<ServerId> { plx_plex::plex::id_of_machine(machine) }
    fn current(&self) -> Option<ServerId> {
        plx_plex::plex::client_opt().map(|_| plx_plex::plex::current_server())
    }
    fn held(&self, kind: Kind, tmdb: u32) -> Option<(ServerId, String)> {
        plx_plex::plex::owned::lookup(kind, tmdb)
    }
}

/// Does a playback session stand: a player page mounted, a parked one awaiting its restore, or a
/// live engine that is not a preview? Pure over the facts `run.rs` reads.
pub(crate) fn session_stands(player_mounted: bool, awaiting_load: bool, engine_live: bool, preview: bool) -> bool {
    player_mounted || awaiting_load || (engine_live && !preview)
}

/// The payloads that arrived since the last frame, as the one event the step takes: the LAST real
/// link wins, and a payload without a `plex` object (a second tile press, the launcher sending
/// `launch` twice) does not displace one that came before it. With no link, a bad one is reported,
/// else a link-less launch is `Arrived(None)`; no payload at all is a plain frame.
fn fold_arrivals(raws: &[String]) -> LinkEvent {
    let mut folded: Option<Parsed> = None;
    for raw in raws {
        let parsed = parse(raw);
        folded = match (folded, parsed) {
            (_, link @ Parsed::Link(_)) => Some(link),
            (Some(link @ Parsed::Link(_)), _) => Some(link),
            (_, other) => Some(other),
        };
    }
    folded.map_or(LinkEvent::Frame, LinkEvent::Arrived)
}

/// **The one function that reads the outside world for the link:** the launch slot (a payload that
/// arrived, read by pure [`parse`]), the window, the nav stack and the roster port.
pub(crate) fn link_inputs(
    pages: &plx_ui::dispatch::Dispatcher<AppHost>,
    foreground: bool,
    session_stands: bool,
    now: u32,
) -> (LinkEvent, LinkEnv<'static>) {
    let event = fold_arrivals(&plx_platform::tv::launch::take_all());
    let root = match pages.nav.tabs.stack.entries.first().map(|e| &e.arg) {
        Some(AppArg::Login) => Root::Login,
        Some(AppArg::Home) => Root::Home,
        _ => Root::Other,
    };
    (event, LinkEnv {
        now,
        foreground,
        root,
        surface_up: pages.surface_up(),
        nav_pending: pages.has_pending_navigation(),
        home_settled: super::bridge::top_settled_on(pages, &AppArg::Home),
        session_stands,
        requests_on: super::chrome::requests_on(),
        roster: &GlobalRoster,
    })
}

/// Hand a step's output to the executors that already exist. It makes no decisions: a structural
/// op goes through `Dispatcher::request`, any other effect through `Dispatcher::emit`, and the
/// wait is the one app-loop write.
pub(crate) fn perform(
    out: LinkOut,
    pages: &mut plx_ui::dispatch::Dispatcher<AppHost>,
    bridge: &mut super::bridge::Bridge,
    menu_play_await: &mut Option<super::input::MenuPlayAwait>,
    now: u32,
) {
    if let Some(sid) = out.refresh {
        bridge.refresh_library(sid);
    }
    for fx in out.fx {
        match fx {
            Fx::Nav(op) => pages.request(MachineId::Nav, op),
            other => pages.emit(MachineId::Nav, other),
        }
    }
    if let Some((sid, rk, open)) = out.arm {
        *menu_play_await = Some(super::input::MenuPlayAwait::for_link(
            sid, rk, open, out.fallback.map(|r| (r.kind, r.tmdb)), now));
    }
}

/// One frame of the link, run just before `menu_play_tick`: read, step, perform.
pub(crate) fn frame(
    pages: &mut plx_ui::dispatch::Dispatcher<AppHost>,
    bridge: &mut super::bridge::Bridge,
    link: &mut DeepLink,
    menu_play_await: &mut Option<super::input::MenuPlayAwait>,
    foreground: bool,
    session_stands: bool,
    now: u32,
) {
    let (event, env) = link_inputs(pages, foreground, session_stands, now);
    let out = link.step(event, &env);
    perform(out, pages, bridge, menu_play_await, now);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(server: Option<&str>, rk: &str, action: Action) -> Parsed {
        Parsed::Link(Link::item(server, rk, action))
    }

    /// The cold-launch argument exactly as SAM wrote it on the television (webOS 9.2.2).
    #[test]
    fn reads_sams_cold_launch_argument() {
        let raw = r#"{"event":"launch","reason":"undefined","appId":"com.beb.plxnative","parameters":{"plex":{"server":"abc123","ratingKey":"12345","action":"open"}},"interfaceVersion":2,"interfaceMethod":"registerApp","@system_native_app":true}"#;
        assert_eq!(parse(raw), link(Some("abc123"), "12345", Action::Open));
    }

    #[test]
    fn reads_play() {
        let raw = r#"{"event":"launch","parameters":{"plex":{"ratingKey":"77","action":"play"}}}"#;
        assert_eq!(parse(raw), link(None, "77", Action::Play));
    }

    #[test]
    fn server_is_optional_and_unknown_keys_are_ignored() {
        let p = |plex: &str| parse(&format!(r#"{{"parameters":{{"plex":{plex}}}}}"#));
        assert_eq!(p(r#"{"ratingKey":42,"future":true}"#), link(None, "42", Action::Open));
        assert_eq!(p(r#"{"ratingKey":"9","server":""}"#), link(None, "9", Action::Open));
        assert_eq!(p(r#"{"ratingKey":"9","action":"rewind"}"#), link(None, "9", Action::Open));
        // The params object itself, outside `parameters`, is not where SAM puts it.
        assert_eq!(parse(r#"{"plex":{"ratingKey":"9"}}"#), Parsed::None);
    }

    #[test]
    fn junk_is_bad_and_no_plex_object_is_an_ordinary_launch() {
        assert_eq!(parse("not json"), Parsed::None);
        assert_eq!(parse(r#"{"event":"launch","parameters":{}}"#), Parsed::None);
        assert_eq!(parse(r#"{"event":"launch","parameters":{"other":1}}"#), Parsed::None);
        for bad in [
            r#"{}"#,
            r#""12345""#,
            r#"{"ratingKey":""}"#,
            r#"{"ratingKey":"12a"}"#,
            r#"{"ratingKey":"../library"}"#,
            r#"{"ratingKey":-3}"#,
            r#"{"ratingKey":1.5}"#,
        ] {
            assert_eq!(parse(&format!(r#"{{"parameters":{{"plex":{bad}}}}}"#)), Parsed::Bad, "{bad}");
        }
    }

    fn ready(raw_open: &str) -> Parsed {
        parse(&format!(r#"{{"event":"launch","parameters":{{"open":{raw_open}}}}}"#))
    }

    fn ready_link(rk: Option<&str>, title: Option<(Kind, u32)>) -> Parsed {
        Parsed::Link(Link {
            server: None,
            rk: rk.map(str::to_owned),
            action: Action::Open,
            ready: title.map(|(kind, tmdb)| Ready { kind, tmdb }),
        })
    }

    /// LumaTV's "Ready to watch" toast, exactly as its params are specified.
    #[test]
    fn reads_the_ready_to_watch_shape() {
        let full = r#"{"plex":{"ratingKey":"4321"},"tmdb":603,"kind":"movie","from":"lumatv-ready"}"#;
        assert_eq!(ready(full), ready_link(Some("4321"), Some((Kind::Movie, 603))));
        assert_eq!(
            ready(r#"{"plex":{"ratingKey":88},"tmdb":1399,"kind":"show","from":"lumatv-ready","more":[1]}"#),
            ready_link(Some("88"), Some((Kind::Tv, 1399))),
            "a numeric key reads the same, unknown keys are ignored");
        assert_eq!(ready(r#"{"tmdb":603,"kind":"movie","from":"lumatv-ready"}"#), ready_link(None, Some((Kind::Movie, 603))), "tmdb alone");
        assert_eq!(ready(r#"{"plex":{"ratingKey":"7"},"from":"lumatv-ready"}"#), ready_link(Some("7"), None), "the key alone");
    }

    #[test]
    fn the_ready_shape_is_read_strictly() {
        for bad in [
            r#"{"from":"lumatv-ready"}"#,
            r#"{"plex":{},"from":"lumatv-ready"}"#,
            r#"{"plex":{"ratingKey":"../x"},"tmdb":603,"kind":"movie","from":"lumatv-ready"}"#,
            r#"{"plex":{"ratingKey":""},"from":"lumatv-ready"}"#,
            r#"{"tmdb":0,"kind":"movie","from":"lumatv-ready"}"#,
            r#"{"tmdb":-5,"kind":"movie","from":"lumatv-ready"}"#,
            r#"{"tmdb":"603","kind":"movie","from":"lumatv-ready"}"#,
            r#"{"tmdb":6.5,"kind":"movie","from":"lumatv-ready"}"#,
            r#"{"tmdb":4294967296,"kind":"movie","from":"lumatv-ready"}"#,
            r#"{"tmdb":603,"from":"lumatv-ready"}"#,
            r#"{"kind":"movie","from":"lumatv-ready"}"#,
            r#"{"tmdb":603,"kind":"tv","from":"lumatv-ready"}"#,
            r#"{"plex":{"ratingKey":"7"},"tmdb":603,"kind":5,"from":"lumatv-ready"}"#,
        ] {
            assert_eq!(ready(bad), Parsed::Bad, "{bad}");
        }
        for foreign in [
            r#"{"plex":{"ratingKey":"7"},"tmdb":603,"kind":"movie"}"#,
            r#"{"plex":{"ratingKey":"7"},"tmdb":603,"kind":"movie","from":"someone-else"}"#,
            r#"{"plex":{"ratingKey":"7"},"from":1}"#,
            r#""lumatv-ready""#,
            r#"[]"#,
        ] {
            assert_eq!(ready(foreign), Parsed::None, "{foreign}");
        }
        let legacy = r#"{"parameters":{"plex":{"ratingKey":"5"},"open":{"from":"lumatv-ready"}}}"#;
        assert_eq!(parse(legacy), link(None, "5", Action::Open), "a `plex` object keeps its old meaning");
    }

    fn ready_waiting(rk: Option<&str>, title: Option<(Kind, u32)>) -> DeepLink {
        let Parsed::Link(link) = ready_link(rk, title) else { unreachable!() };
        DeepLink::waiting_for_test(link, None, false)
    }

    /// Back returns to wherever the viewer was: nothing unwinds the stack to Home first.
    #[test]
    fn a_ready_link_lands_over_the_current_page_and_refreshes_the_library_first() {
        let mut link = ready_waiting(Some("7"), Some((Kind::Movie, 603)));
        let mut e = env(&KNOWN);
        e.home_settled = false;
        e.nav_pending = true;
        let out = link.step(LinkEvent::Frame, &e);
        assert!(fx_names(&out.fx).is_empty() && out.arm.is_none() && !link.is_idle(), "a navigation in flight is waited out");
        e.nav_pending = false;
        let out = link.step(LinkEvent::Frame, &e);
        assert_eq!(fx_names(&out.fx), ["request-detail:7"], "no select-home: the page the viewer is on stays under it");
        assert_eq!(out.refresh, Some(ServerId::UNSET));
        assert!(matches!(out.arm, Some((_, ref rk, true)) if rk == "7"));
        assert_eq!(out.fallback, Some(Ready { kind: Kind::Movie, tmdb: 603 }), "the title page is the fallback when the key is not returned");
        assert!(link.is_idle());
    }

    #[test]
    fn a_ready_link_without_a_key_opens_what_the_library_holds_or_the_title_page() {
        let held = FixedRoster { named: None, current: Some(ServerId::UNSET), held: Some((Kind::Tv, 1399, "55")) };
        let mut link = ready_waiting(None, Some((Kind::Tv, 1399)));
        let out = link.step(LinkEvent::Frame, &env(&held));
        assert_eq!(fx_names(&out.fx), ["request-detail:55"], "the title the library was seen to take opens as its own page");
        assert!(out.refresh.is_some() && matches!(out.arm, Some((_, ref rk, true)) if rk == "55"));

        let mut link = ready_waiting(None, Some((Kind::Movie, 603)));
        let out = link.step(LinkEvent::Frame, &env(&KNOWN));
        assert_eq!(fx_names(&out.fx), ["title-page:movie:603"], "not in the library yet: the Discover page");
        assert!(out.arm.is_none() && out.refresh.is_some(), "and the library is refreshed so the page can flip to Play");

        let mut link = ready_waiting(None, Some((Kind::Movie, 603)));
        let mut e = env(&KNOWN);
        e.requests_on = false;
        let out = link.step(LinkEvent::Frame, &e);
        assert_eq!(fx_names(&out.fx), ["log:deeplink: not opened (the title is not in the library and Requests is off)"]);
    }

    #[test]
    fn a_ready_link_over_playback_ends_it_first_and_a_legacy_link_still_unwinds_home() {
        let mut link = ready_waiting(Some("7"), None);
        let out = link.step(LinkEvent::Frame, &standing(&KNOWN));
        assert_eq!(fx_names(&out.fx), ["exit"]);
        assert!(out.leaves_playback && out.refresh.is_none());

        let mut legacy = waiting(None, false);
        let mut e = env(&KNOWN);
        e.home_settled = false;
        assert_eq!(fx_names(&legacy.step(LinkEvent::Frame, &e).fx), ["select-home"]);
    }

    #[test]
    fn a_ready_link_arrival_is_logged_without_naming_more_than_the_key_and_title() {
        let mut link = DeepLink::default();
        let mut e = env(&KNOWN);
        e.root = Root::Other;
        let Parsed::Link(l) = ready_link(Some("7"), Some((Kind::Tv, 1399))) else { unreachable!() };
        let out = link.step(LinkEvent::Arrived(Parsed::Link(l)), &e);
        assert_eq!(fx_names(&out.fx), ["log:deeplink: ready rk=7 tv=1399 server=current"]);
    }

    /// A Sentry crash envelope path (`main.c` hands that to the spooler first) is not a launch.
    #[test]
    fn a_sentry_envelope_path_is_not_a_link() {
        assert_eq!(parse("/tmp/plxnative/.sentry-native/abc.envelope"), Parsed::None);
    }

    // The link's pure step: a fixture roster and env, one event in, the exact state and effects out.

    struct FixedRoster {
        named: Option<(&'static str, ServerId)>,
        current: Option<ServerId>,
        held: Option<(Kind, u32, &'static str)>,
    }

    impl LinkRoster for FixedRoster {
        fn by_machine(&self, machine: &str) -> Option<ServerId> {
            self.named.filter(|(m, _)| *m == machine).map(|(_, sid)| sid)
        }
        fn current(&self) -> Option<ServerId> { self.current }
        fn held(&self, kind: Kind, tmdb: u32) -> Option<(ServerId, String)> {
            self.held.filter(|(k, t, _)| (*k, *t) == (kind, tmdb)).map(|(_, _, rk)| (ServerId::UNSET, rk.to_owned()))
        }
    }

    const KNOWN: FixedRoster = FixedRoster { named: Some(("abc", ServerId::UNSET)), current: Some(ServerId::UNSET), held: None };
    const EMPTY: FixedRoster = FixedRoster { named: None, current: None, held: None };

    fn env(roster: &FixedRoster) -> LinkEnv<'_> {
        LinkEnv {
            now: 1_000,
            foreground: true,
            root: Root::Home,
            surface_up: false,
            nav_pending: false,
            home_settled: true,
            session_stands: false,
            requests_on: true,
            roster,
        }
    }

    fn fx_names(fx: &[Fx<AppHost>]) -> Vec<String> {
        fx.iter().map(|f| match f {
            Fx::Log(LogLine(line)) => format!("log:{line}"),
            Fx::Nav(NavOp::SelectTab(AppArg::Home)) => "select-home".to_owned(),
            Fx::App(AppFx::Player(PlayerReq::Exit)) => "exit".to_owned(),
            Fx::App(AppFx::Store(
                plx_data::stores::StoreId::Metadata,
                plx_data::stores::StoreCmd::Metadata(plx_data::stores::metadata::MetadataCmd::RequestDetail { rk, .. }),
            )) => format!("request-detail:{rk}"),
            Fx::Nav(NavOp::Push(AppArg::Content(ContentArg::RequestTitle { kind, tmdb }))) => format!("title-page:{}:{tmdb}", kind.word()),
            _ => panic!("the link emitted an effect it must not"),
        }).collect()
    }

    fn waiting(server: Option<&str>, crossed: bool) -> DeepLink {
        DeepLink::waiting_for_test(
            Link::item(server, "7", Action::Open), None, crossed)
    }

    #[test]
    fn link_step_login_waits_and_marks_the_sign_in() {
        let mut link = waiting(None, false);
        let mut e = env(&EMPTY);
        e.root = Root::Login;
        let out = link.step(LinkEvent::Frame, &e);
        assert!(fx_names(&out.fx).is_empty() && out.arm.is_none());
        assert!(link.is_crossed() && !link.is_idle());
    }

    #[test]
    fn link_step_the_picker_and_onboarding_wait_without_marking_a_sign_in() {
        let mut link = waiting(None, false);
        let mut e = env(&KNOWN);
        e.root = Root::Other;
        let out = link.step(LinkEvent::Frame, &e);
        assert!(fx_names(&out.fx).is_empty() && out.arm.is_none());
        assert!(!link.is_crossed() && !link.is_idle() && link.server_deadline().is_none());
    }

    #[test]
    fn link_step_a_serverless_link_that_crossed_a_sign_in_is_dropped() {
        let mut link = waiting(None, true);
        let out = link.step(LinkEvent::Frame, &env(&KNOWN));
        assert_eq!(fx_names(&out.fx),
            ["log:deeplink: dropped (signed in after the link arrived; it names no server)"]);
        assert!(out.arm.is_none() && link.is_idle());
    }

    #[test]
    fn link_step_a_named_link_that_crossed_a_sign_in_lands() {
        let mut link = waiting(Some("abc"), true);
        let out = link.step(LinkEvent::Frame, &env(&KNOWN));
        assert_eq!(fx_names(&out.fx), ["request-detail:7"]);
        assert!(matches!(out.arm, Some((_, ref rk, true)) if rk == "7") && link.is_idle());
    }

    #[test]
    fn link_step_the_server_wait_starts_at_home_and_expires() {
        let mut link = waiting(Some("zzz"), false);
        let mut e = env(&KNOWN);
        let out = link.step(LinkEvent::Frame, &e);
        assert!(fx_names(&out.fx).is_empty() && !link.is_idle());
        assert_eq!(link.server_deadline(), Some(1_000 + SERVER_WAIT_MS));
        e.now = 1_000 + SERVER_WAIT_MS;
        let out = link.step(LinkEvent::Frame, &e);
        assert_eq!(fx_names(&out.fx), ["log:deeplink: not opened (server not available)"]);
        assert!(link.is_idle());
    }

    #[test]
    fn link_step_the_server_wait_runs_under_a_surface() {
        let mut link = waiting(Some("zzz"), false);
        let mut e = env(&KNOWN);
        e.surface_up = true;
        link.step(LinkEvent::Frame, &e);
        assert_eq!(link.server_deadline(), Some(1_000 + SERVER_WAIT_MS));
    }

    #[test]
    fn link_step_waits_under_a_surface_and_while_backgrounded() {
        for (surface_up, foreground) in [(true, true), (false, false), (true, false)] {
            let mut link = waiting(None, false);
            let mut e = env(&KNOWN);
            e.surface_up = surface_up;
            e.foreground = foreground;
            e.home_settled = false;
            let out = link.step(LinkEvent::Frame, &e);
            assert!(fx_names(&out.fx).is_empty() && out.arm.is_none() && !link.is_idle(),
                "surface_up={surface_up} foreground={foreground}");
        }
    }

    #[test]
    fn link_step_unwinds_to_home_once_and_waits_for_the_commit() {
        let mut link = waiting(None, false);
        let mut e = env(&KNOWN);
        e.home_settled = false;
        assert_eq!(fx_names(&link.step(LinkEvent::Frame, &e).fx), ["select-home"]);
        e.nav_pending = true;
        assert!(fx_names(&link.step(LinkEvent::Frame, &e).fx).is_empty());
        assert!(!link.is_idle());
    }

    #[test]
    fn link_step_the_landing_requests_the_item_and_arms_the_wait() {
        let mut link = waiting(None, false);
        let out = link.step(LinkEvent::Frame, &env(&KNOWN));
        assert_eq!(fx_names(&out.fx), ["request-detail:7"]);
        assert!(matches!(out.arm, Some((_, ref rk, true)) if rk == "7") && link.is_idle());
    }

    #[test]
    fn link_step_an_arrival_logs_and_a_bad_key_changes_nothing() {
        let mut link = DeepLink::default();
        let mut e = env(&KNOWN);
        e.root = Root::Other;
        let arrived = LinkEvent::Arrived(Parsed::Link(Link::item(None, "9", Action::Play)));
        let out = link.step(arrived, &e);
        assert_eq!(fx_names(&out.fx), ["log:deeplink: Play rk=9 server=current"]);
        assert!(!link.is_idle());
        let out = link.step(LinkEvent::Arrived(Parsed::Bad), &e);
        assert_eq!(fx_names(&out.fx), ["log:deeplink: not opened (bad ratingKey)"]);
        let out = link.step(LinkEvent::Arrived(Parsed::None), &e);
        assert!(fx_names(&out.fx).is_empty() && !link.is_idle());
    }

    #[test]
    fn deadlines_wrap() {
        assert!(!expired(100, 200));
        assert!(expired(200, 200));
        assert!(expired(5, u32::MAX - 5));
    }

    fn standing(roster: &FixedRoster) -> LinkEnv<'_> {
        let mut e = env(roster);
        e.session_stands = true;
        e
    }

    #[test]
    fn link_step_a_standing_session_is_left_with_one_exit() {
        let mut link = waiting(None, false);
        let out = link.step(LinkEvent::Frame, &standing(&KNOWN));
        assert_eq!(fx_names(&out.fx), ["exit"]);
        assert!(out.leaves_playback && out.arm.is_none() && link.is_leaving());
        // Every later frame while it stands emits nothing, and the link stays.
        let out = link.step(LinkEvent::Frame, &standing(&KNOWN));
        assert!(fx_names(&out.fx).is_empty() && !out.leaves_playback && link.is_leaving());
    }

    #[test]
    fn link_step_an_arrival_while_leaving_replaces_the_link_without_a_second_exit() {
        let mut link = DeepLink::leaving_for_test(
            Link::item(None, "7", Action::Open), 1_000 + LEAVE_WAIT_MS);
        let arrived = LinkEvent::Arrived(Parsed::Link(Link::item(None, "9", Action::Play)));
        let out = link.step(arrived, &standing(&KNOWN));
        assert_eq!(fx_names(&out.fx), ["log:deeplink: Play rk=9 server=current"]);
        assert!(!out.leaves_playback && link.is_leaving() && link.leaving_rk() == Some("9"));
    }

    #[test]
    fn link_step_leaving_waits_while_the_session_or_the_stack_moves() {
        let mut link = DeepLink::leaving_for_test(
            Link::item(None, "7", Action::Open), 1_000 + LEAVE_WAIT_MS);
        let mut e = env(&KNOWN);
        e.nav_pending = true;
        assert!(fx_names(&link.step(LinkEvent::Frame, &e).fx).is_empty() && link.is_leaving());
        e.nav_pending = false;
        e.session_stands = true;
        assert!(fx_names(&link.step(LinkEvent::Frame, &e).fx).is_empty() && link.is_leaving());
    }

    #[test]
    fn link_step_leaving_returns_to_waiting_once_the_session_is_gone() {
        let mut link = DeepLink::leaving_for_test(
            Link::item(None, "7", Action::Open), 1_000 + LEAVE_WAIT_MS);
        let out = link.step(LinkEvent::Frame, &env(&KNOWN));
        assert!(fx_names(&out.fx).is_empty() && out.arm.is_none() && !out.leaves_playback);
        assert!(!link.is_leaving() && !link.is_idle());
        // …and the next frame lands it, in the usual order.
        let out = link.step(LinkEvent::Frame, &env(&KNOWN));
        assert_eq!(fx_names(&out.fx), ["request-detail:7"]);
        assert!(out.arm.is_some() && link.is_idle());
    }

    #[test]
    fn link_step_a_playback_that_never_ends_gives_up_at_the_leave_deadline() {
        let mut link = waiting(None, false);
        link.step(LinkEvent::Frame, &standing(&KNOWN));
        let mut e = standing(&KNOWN);
        e.now = 1_000 + LEAVE_WAIT_MS - 1;
        assert!(fx_names(&link.step(LinkEvent::Frame, &e).fx).is_empty() && link.is_leaving());
        e.now = 1_000 + LEAVE_WAIT_MS;
        let out = link.step(LinkEvent::Frame, &e);
        assert_eq!(fx_names(&out.fx), ["log:deeplink: not opened (playback did not end)"]);
        assert!(link.is_idle() && !out.leaves_playback);
    }

    #[test]
    fn link_step_an_unresolvable_server_never_stops_the_film() {
        let mut link = waiting(Some("zzz"), false);
        let out = link.step(LinkEvent::Frame, &standing(&KNOWN));
        assert!(fx_names(&out.fx).is_empty() && !out.leaves_playback && !link.is_leaving());
    }

    #[test]
    fn link_step_backgrounded_it_does_nothing_until_the_window_is_up() {
        let mut link = waiting(None, false);
        let mut e = standing(&KNOWN);
        e.foreground = false;
        e.home_settled = false;
        // A standing session is not exited while hidden, and nothing else moves either.
        let out = link.step(LinkEvent::Frame, &e);
        assert!(fx_names(&out.fx).is_empty() && out.arm.is_none() && !out.leaves_playback);
        assert!(!link.is_leaving() && !link.is_idle());
        // The DID's step has the window up: the Exit goes out then.
        e.foreground = true;
        let out = link.step(LinkEvent::Frame, &e);
        assert_eq!(fx_names(&out.fx), ["exit"]);
        assert!(out.arm.is_none() && out.leaves_playback && link.is_leaving());
    }

    #[test]
    fn fold_arrivals_keeps_the_last_real_link_and_a_linkless_launch_displaces_nothing() {
        let l = |rk: &str| format!(r#"{{"parameters":{{"plex":{{"ratingKey":"{rk}"}}}}}}"#);
        let plain = r#"{"event":"relaunch","parameters":{}}"#.to_owned();
        let bad = r#"{"parameters":{"plex":{}}}"#.to_owned();
        let rk_of = |e: LinkEvent| match e {
            LinkEvent::Arrived(Parsed::Link(link)) => link.rk.unwrap_or_default(),
            LinkEvent::Arrived(Parsed::Bad) => "bad".into(),
            LinkEvent::Arrived(Parsed::None) => "none".into(),
            LinkEvent::Frame => "frame".into(),
        };
        assert_eq!(rk_of(fold_arrivals(&[])), "frame");
        assert_eq!(rk_of(fold_arrivals(&[plain.clone()])), "none");
        assert_eq!(rk_of(fold_arrivals(&[l("1"), plain.clone()])), "1");
        assert_eq!(rk_of(fold_arrivals(&[l("1"), bad.clone(), plain.clone()])), "1");
        assert_eq!(rk_of(fold_arrivals(&[l("1"), plain.clone(), l("2")])), "2");
        assert_eq!(rk_of(fold_arrivals(&[plain, bad])), "bad");
    }

    #[test]
    fn link_step_session_stands_reads_the_player_the_park_and_a_non_preview_engine() {
        assert!(session_stands(true, false, false, false));
        assert!(session_stands(false, true, false, false));
        assert!(session_stands(false, false, true, false));
        assert!(!session_stands(false, false, true, true), "a preview is not a session");
        assert!(!session_stands(false, false, false, false));
    }
}
