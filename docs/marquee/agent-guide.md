# Marquee: guide for agents

Marquee is a native Plex client for rooted LG
webOS TVs, maintained for one household. `AGENTS.md` and `docs/agent-reference.md` remain the
architecture, build and verification reference; this file covers what the fork adds or does
differently, the machine it is developed on and the services it talks to. Where the two disagree on
workflow (pull requests, releases, the TV), this file wins.

## Repository and workflow

- Remotes: `origin` is `nphil/Marquee` on GitHub; `upstream` is the project Marquee began from. Marquee is
  GitHub-only: there is no forge mirror and its CI does not run on the Proxmox runner (owner
  decision, 2026-11-03).
- No pull requests. A change goes on a short-lived branch, `gh workflow run ci.yml` and
  `gh workflow run simulators.yml` are dispatched on it, and when both are green on the same SHA
  `main` is fast-forwarded to it and the branch deleted. Pushes to `main` run CI again. The macOS
  simulator jobs are opt-in (`-f macos=true`) and not part of the gate: the fork ships only to the
  LG TV (owner decision, 2026-11-23).
- The full test suite is too heavy for the shared build host (below), so GitHub CI is the gate;
  locally only the tests a change touches are run.
- Author-only workflows are disabled in the repository settings: Build bench, CI metrics, Issue
  labels, Nightly, Deploy landing page, Release candidate, Site video. After the CI gate and review
  on `main`, `gh workflow run release.yml -R nphil/Marquee --ref main -f version=X.Y.0` bumps the
  version, tags it, builds the package, and publishes it. The versioned note and authored audit
  must already be on `main`. The fork builds without telemetry and skips the upstream site and
  HUD registry jobs; it does not need upstream credentials.
- Upstream changes are merged by hand after the owner reviews them; there is no automatic sync.
  Merge in a separate worktree and keep every fork behaviour.
- User-visible changes get a line under "Unreleased" in `docs/marquee/changelog.md`.
- Commit messages are short and third person: what changed and why.

## Name and identity

The display name comes from one place: `"title"` in `pkg/appinfo.json`. `rust-modules/platform/
build.rs` exports it as `PLX_DISPLAY_NAME`, which becomes `plx_platform::i18n::APP_NAME`
(`@APP_NAME@` in locale strings) and `plx_plex::identity::PRODUCT` (`X-Plex-Product`). Renaming
the app is that field plus new artwork from `tools/mkicons.py`. The webOS app id stays
`com.beb.plxnative`: it keys the install directory, storage and the TV's launch points, so changing
it would orphan the installed app's data.

## Fork documents

- `docs/marquee/changelog.md`: fork changes.
- `docs/marquee/design-subtitles.md`: subtitle look, text handling, "Wrong subtitles?".
- `docs/marquee/subtitles-ui-status.md`: TV acceptance history and proof limits.
- `docs/marquee/multi-link.md`: fetching a direct-play film over several links, its rules and log.
- `docs/marquee/ports.md`: Android TV, Android tablet and iPhone requirements. The iPhone app is a
  separate clean-room repository (`nphil/marquee-ios`) with its own owner session.
- Outside the repository: `/data/home/Marquee-BUILD-NOTES.md` (what is installed on the TV, the
  build lane, hashes) and `/data/home/Marquee-release/` (IPKs, including a rollback).

## Build host

Development happens on a shared Unraid container (16 cores, often at load 25 to 50, `/data` around
90 % full) used by many agent sessions at once.

- Run only the affected tests: `nice -n 19 cargo test -j4 -p <crate> <filter>`, with output
  redirected to a file in `$CODY_SCRATCH`. Engine restarts kill piped output and background jobs, so
  a log file is the only reliable result.
- Reuse `rust-modules/target` in `/data/home/Marquee`; never create a target directory per attempt.
  Delete scratch builds when done.
- Container packages can disappear after a host restart. The ARM build needs `build-essential
  cmake pkg-config file bzip2 qemu-user-static libc6-arm64-cross`. The NDK's `ld.bfd` is an x86
  shim that runs the real aarch64 linker through `qemu-aarch64-static` with
  `/usr/aarch64-linux-gnu`, so a missing package fails the link with "exec qemu: No such file or
  directory".
- Some tests cannot run as root; `plx_base::skip_as_root!` skips them with a reason.

## TV lane

The TV is `192.168.1.242`. `/data/home/Marquee-subs` is the build worktree: detached, and it keeps
the warm `target-release` caches, so never build in the source checkout or share its target
directory.

```sh
cd /data/home/Marquee-subs && git fetch -q && git checkout -q --detach <main sha>
export WEBOS_SDK=/tmp/webos-ndk/arm-webos-linux-gnueabi_sdk-buildroot TV=192.168.1.242
export PLX_TV_LOCK_AGENT=<name unique to this agent>
R="--remap-path-prefix=$HOME=/build --remap-path-prefix=$HOME/.cargo=/cargo \
--remap-path-prefix=$HOME/.rustup=/rustup -C link-arg=-fuse-ld=bfd"
make -j16 FLAVOR=stable RELEASE=1 RUST_REMAP="$R"
make ipk FLAVOR=stable RELEASE=1 RUST_REMAP="$R"
./ci/check-elf.sh && python3 ci/check-package.py       # both must pass
tools/tv-lock.sh require --as <who> --why "<reason>"
make FLAVOR=stable RELEASE=1 RUST_REMAP="$R" deploy     # ends "verify-deploy: N files match"
tools/tv-lock.sh release
```

- `make ipk` has a disk preflight. On a nearly full disk `PLX_MIN_FREE_MB=0` skips it; the package
  needs about 0.4 GB.
- `deploy` copies files only. Use `make install` (a real IPK install) when `pkg/appinfo.json` or
  the icons change, because webOS reads them only at install. Its `luna-send` subscription can hang
  after the install finishes; check the installed `appinfo.json`, then run `deploy`, since an IPK
  install leaves the packaged binary in place.
- A running Marquee keeps the old binary after a deploy (`/proc/<pid>/exe` shows "(deleted)").
  Restart it with the Makefile's `CLOSE_SH`/`BOOT_SH` pattern (`luna-send -i … closeByAppId`,
  `fuser -k`, `luna-send -i … launch`; plain `luna-send -n` does not take effect), then check the
  new pid's executable hash.
- Record each install in `/data/home/Marquee-BUILD-NOTES.md`: main SHA, executable SHA-256, file
  count and what was checked on screen. Only code on `origin/main` goes on the TV.

### Sharing the TV

The LumaTV OS session (same Cody install, folder `/data/home/lgtv`) builds the TV's shell and uses
the same screen. Before anything visible (launching apps, playback, IPK installs), check both
`tools/tv-lock.sh status` and that session's current status, and do not start while it is measuring.
Tell it when the TV is released. Never change boot-direct, OLED care, picture settings, compositor
retime or receiver settings. When the owner is watching something, a file-only `deploy` with
Marquee closed is fine; launching or closing apps is not.

Playback checks mute the receiver first (Home Assistant `media_player.living_room_avr`) and restore
its state afterwards. Leave the TV in the state the owner asked for, usually on at LumaTV Home on
his profile.

## Home services

- **Plex Media Server** runs in the `plex` container on Unraid (`ssh unraid`), port 32400. The
  container has its own network address, so the host's port 32400 refuses; call
  `http://127.0.0.1:32400` through `docker exec plex`. Its token is in `Preferences.xml`; read it into a variable and never print it. `allowMediaDeletion` is on and
  the TV signs in as the owner account.
- **Plex-Auto-Languages** runs beside it and rewrites stream selections. A subtitle the server has
  selected is therefore not the viewer's choice.
- **Bazarr** at `https://bazarr.nateshome.net` downloads `<base>.en.srt` translations. The TV gets
  its link through `tools/import-bazarr-link.sh SSH_HOST KEY_FILE URL` with the address above.
  The tool writes a 0600 file owned by the app's jail uid; the key never enters the repository or logs.
- **SpeechDock** (owned by the "Speech 2 Text Stuff" session) writes `<base>.en.cc.srt` transcripts
  of English dubs. Plex lists them as hearing-impaired English. Its word-alignment endpoint
  `POST /api/alignment/windows` accepts them like any English sidecar.

## Fork behaviour worth knowing before editing

- **M-Ray** (pause-screen cast and trivia; plugin, off by default; never called anything else). Service
  client `plex/src/plex/mray.rs` (scene and status JSON, `MIN_CONFIDENCE` 0.80, `mentioned` cast), link
  `session/mray_link.rs` (import door `marquee-mray-import.json` `{url, token}` switches it on), page
  `screens/src/settings_mray.rs`. Pure model, placement and spring motion: `appkit/src/mray.rs`; the
  layer inside `PlayerScreen`: `screens/src/player/mray.rs` (hides with the HUD, so the panel dim covers
  it). The page's requests go only through `PreferenceCmd::Mray*`, which the app drops unless the plugin
  is ready; `prepare` is sent once per title, 5 s in, and again when a video-copying conversion starts over. Reduced motion reads
  `PLX_REDUCED_MOTION` (no app setting exists yet).
  - **The frame.** An answer belongs to one frame: the ask, the cache and the running pause are keyed by
    title and playhead, 120 ms apart at most. A conversion that copies the video is labelled from its
    first keyframe, so `scene` and `prepare` then also carry `kf` (that keyframe's time as the playhead
    labels it, ms) and `kfsize` (its bytes), read from the subtitle side reader's anchor
    (`plx_media::player::conversion_keyframe`); direct play and re-encodes send neither. Face boxes are
    fractions of the film's picture, mapped through `video_viewport`.
  - **Asking.** 250 ms into the pause, shown at 1 s, re-asked every second while `loading`, up to 45 s.
    An error sets `wants_fallback`: the cast comes from the loaded `Detail.cast` (no request).
  - **Layout.** `place_tags` places all faces at once (at most five; branch and bound over every
    combination), computed once a scene and kept (`Placed`). Without tags, only people the subtitles
    name (`mentioned`) get a pill, never while the service is still finding; `name_pills` fits them
    between the Cast dock and the trivia pill. The dock's photos and "+N" count only people not already
    on screen as a tag or pill; the row of circles opens only from the dock and lists everyone. The
    trivia pill is the bulb, the text, a source line under it (the site's mark and name; none for the
    owner's own lines, source `mine`) and the pager's dots. The fill is `theme::MRAY_GLASS`.
  - **Focus.** It stays on the transport (OK resumes) until Up from the transport's top row, and while
    M-Ray holds it no transport control keeps its focused look. Down leaves; Back hides M-Ray and lands
    on the progress bar; Play/Pause resumes from anywhere. The key chip shows Up twice from the progress
    bar or below and once from the buttons row.
  - **Frames at rest.** Nothing in M-Ray asks for a frame once its springs have landed and the key chip
    has faded; only the app-wide 2 s keepalive presents (`machine/src/present.rs`).
  - **Playback card.** One trivia line in the top left while a film or episode plays (bottom holds
    the transport, Skip and Up Next; bottom centre captions; top right clock and notices). Schedule and
    motion are pure (`appkit/src/mray_card.rs`: gaps, limits and timings are its constants), the page's
    "is the picture clear" and the drawing are `screens/src/player/mray_card.rs`. It is off while paused,
    any HUD, panel, stats read-out, busy or stall read-out, seek, Skip / Up Next, a marker (from one
    card's length before it) or a sign subtitle in that corner; anything of these, or a playhead jump,
    sends a card that is up away. Lines come from `GET /v1/trivia` (`PreferenceCmd::MrayTrivia`, dropped
    unless ready and "Trivia while watching" is on: `MrayLink::watching_off`); only `fresh` ones with an
    `id`, two text lines at most, a longer one passed over. Frames are asked for only while it moves.
  - **Shown lines.** A line 3 s on screen, on the card or on the pause pill (once a pause), is reported
    with `POST /v1/trivia/shown`. A service without `/v1/trivia` is not asked again for that title.
  - **Stored pages.** Opening a Discover title or performer page sends `POST /v1/opened` once a run
    (`src/app/requests.rs`). When Seerr cannot be reached, times out or fails (never on a refusal or
    unknown person) the performer page reads `GET /v1/person` with Seerr's own parsers.
  - **Person page.** The Requests page when Seerr is set up, else Plex's own person page for someone the
    title credits, else the press does nothing.
  - **Simulator.** `mray_link` / `mray_mode` scene keys, `tests/mock_mray.py`; `mraycard` (a presence
    0..1) draws the card at once, held there (scene `mray-card`); `mraykeys` (default
    `up,up,down,ok`) sends keys once M-Ray is up and still. `mray-loading` settles in 700 ms (the reply
    poll never lets it rest longer). `tools/mray_real.py` renders the same page over a given still and
    reply json (`+chip` captures while the key chip is up); film stills are never committed.

- **Person page windows.** The header has two focus stops, the portrait and (only while there is more
  of it than three lines) the biography. Both open a `Style::Alert` surface that grows out of the
  portrait (`ui/src/grown.rs`; the portrait's drawn rect travels in the argument as bits).
  - **Photos** (`screens/src/person_photos.rs`): one spring walks the large strip and the small one
    (`ui/src/photo_strip.rs`); the window hugs what it holds, so the small strip shows only when the
    large pictures do not all fit. The list comes from M-Ray (`GET /v1/photos`, client
    `plex/src/plex/mray/photos.rs`, asked through `PreferenceCmd::MrayPhotos`), by TMDB id for a
    Discover person and by name and birth date for a Plex person. The page asks too, once the facts
    are in, so the service has collected by the time the window opens and the portrait can wear its
    mark. Of a list still being collected only the first answer and the finished one are shown. No
    M-Ray, no answer or nobody known: the portrait alone.
  - **Biography** (`screens/src/person_bio.rs`): as tall as its text between two limits, then it scrolls.
  - Wikimedia addresses are long: `PT_KEYLEN` in `src/app/adapters/poster.rs` holds 511 bytes, and the
    service sends no address over 380 bytes encoded.
- **Trailers behind the details** (`screens/src/detail/foreign.rs`, `media/src/player/preview.rs`).
  Plex's own trailers stream from `vod-content.plexvideos.com` on port 443; an address with no port is
  read as a web address there (`Origin::parse_web`), never with the media server's 32400. The lookup
  starts when the page opens, YouTube (through Yattee) only when Plex has none, and answers are held
  (`held_clip` in `src/app/requests.rs`: Plex 24 h, YouTube 5 h, a miss 10 min, a failure not at all).
  Behind the details the picture is cropped to cover the screen (`preview::fills`), in full screen it
  shows whole. The log says `trailer: <source> <kind>/<id> found|none`. Only the memory guard limits how many play.

- **The exit leaves the window to the OS** (`src/app/run.rs` `shutdown`). `SDL_Quit` is never called:
  LG's SDL aborts or reads freed memory in it after a background visit. `SDL_Quit` is declared for
  tests only, so production code cannot call it.
- **Subtitles follow the audio** (`media/src/route/plan.rs` `follow_audio`,
  `decision_memory.rs` `follow_audio_with_auto_subtitle`). English audio picks the dub transcript
  (hearing-impaired flag, `.cc`/`.sdh` sidecar, or a title naming SDH, CC, Dub or Dubtitle); other
  audio picks the full translation, a downloaded one over a built-in one. An audio switch re-picks.
  Only a remembered subtitle that actually decided the pick, or the viewer's own pick this playback,
  stops the follow; remembered audio never does. Off and "On-screen text only" are respected.
- **Duplicate subtitles are hidden** (`data/src/metadata/sub_layout.rs` `downloaded_twin`). A
  built-in track is hidden when a drawable downloaded sidecar has the same language, region and
  kind. Any pick that lands on a hidden track moves to its twin, so the tick is always on a visible
  row.
- **Plain words in the UI.** Menus, badges and settings never show SDH, CC, Forced, codec, format
  or release names. Labels read "English", "English (dub)", "English (on-screen text)", "Subtitles",
  "Captions", "Audio description". Only the Tracks info panel keeps technical names. Every string
  goes through `locales/` in all 11 languages, and the text-fit tests catch long translations.
- **Deletion** (`plex/src/plex/delete_media.rs`). Delete is offered only on an owned server with
  `allowMediaDeletion` (`serverinfo::delete_offered`, cached and re-read in the background by
  `refresh_deletion_if_due`). 404 counts as deleted; 401/403 means not allowed; a server error or
  timeout re-checks the item three times before reporting a problem. A delete removes the item from
  every list at once through the view-state ledger, and a covered page whose item (or show or
  season) was deleted leaves when it is uncovered. The same contract as the phone apps follows the
  Plex delete (`plex/delete_media/cleanup.rs`, `plex/arr.rs`, `seerr.rs`): with Radarr, Sonarr or
  Seerr connected, the ids are read first (`includeGuids=1`, twice), the Watchlist entry is removed
  (3 tries), and a whole movie or show is deleted from Radarr/Sonarr with its files and an
  import-list exclusion (or only the exclusion when the app does not hold it) and its Seerr media
  record cleared. No release is blocklisted, so a deliberate re-add or request still works. Each step
  reports alone; only `failed` is retryable, through Settings > Integrations > Finish clean-up, which
  never repeats the Plex delete. A partial episode or season delete leaves the apps alone.
- **Request progress** (`plex/src/plex/progress.rs`). Discover reads Seerr and, when linked in
  Settings > Integrations, the Radarr or Sonarr queue using exact TMDB or TVDB IDs. The My requests
  strip reads the first 100 queue records; on Sonarr it needs v4 to match TMDB IDs. Download clients
  such as NZBGet are reported through those queues, not contacted directly. A download shared by
  several seasons has one combined percentage, never a separate estimate per season.
- **A finished request becomes the library's page** (`plex/src/plex/owned.rs`, `app/requests.rs`).
  Three sources, in the order they usually speak: the server's notification feed, Seerr's
  `ratingKey` (or `ratingKey4k` for a title held only in 4K), and, when Radarr or Seerr say the title
  is there but not where, a read of the server's 40 newest additions (`seek_arrival`, at most every
  20 s while the page is open). A film whose record has no external ids is placed by the
  `{tmdb-…}` tag in its folder's name, and on a server the account owns Marquee has Plex finish the
  record once (`Client::mend`; `docs/pms-api.md` §2e). Without the tag such a film waits for Plex's
  nightly maintenance, so Radarr's folder format needs `{tmdb-{TmdbId}}`.
