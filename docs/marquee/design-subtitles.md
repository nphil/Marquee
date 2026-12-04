# Subtitles: styling, text handling, "Wrong subtitles?"

Mocks: `docs/marquee/mocks/07-subtitle-style.html`, `08-fix-subtitles.html`, `09-integrations.html`
(renders in `mocks/shots-subs/`, rebuilt with `node render-subs.mjs`). Same tokens and checks as the rest
of the Marquee design.

## The look

One stored setting per profile, `subtitle_look` (`plx_plex::plex::session::SubtitleLook`): preset, font,
bold, size, colour, opacity, edge and its width, background (none, line box, window) with colour, opacity,
corner radius and padding, anchor (bottom or top) and nudge, line spacing, Blend with video, Reveal as
spoken, and whether authored ASS keeps its own styling (`keep_file_style`). The Size, Position and Color ladders of the player's Style pages
stay and win: a ladder pick clears the matching field of the look and the preset reads Custom.

Built: Preset, Font, Edge, Background, Reveal as spoken and Blend with video on the player's Style pages,
all live, and Settings > Subtitles (`screens/src/settings_subtitles.rs`): every field as a row, with a live
preview. Rows step with LEFT and RIGHT (OK steps forward and wraps) and a pick goes through the same write door
as the Style pages. The mock's sliders and colour swatches are value read-outs in the shared table (`30%`,
`Yellow`, `4 px`): no shared row has a slider, and a page does not draw its own. The Preset row steps through
the presets instead of opening a list. The preview is the real renderer: the sample lines go through
`text_ass`'s converter and header, libass renders the whole 1920 by 1080 frame, and `AssSubtitles::draw_look`
scales it into the picture with the page's own look (a pick shows in the frame it is made), so size, line pitch,
placement, edge, box and the Blend tone are the player's arithmetic. The picture is a gradient (daylight,
night, snow) whose luma the Blend tone follows; a sixth sample is a script with a look of its own, which shows
what keeping the file's styling does.

Two kinds of effect, by where they happen:

- **Restyle (libass, `text_ass::header`)**: font, weight, size, line pitch, hard edge styles, reveal tags.
  A change re-derives the events of the playing cue set.
- **Paint (`player::paint`)**: colour, opacity, the Blend tone, the soft diffuse shadow, the rounded
  box and window (measured from the ink of each line), anchor and nudge. Instant, no libass pass.

### Presets

| Preset | Modelled on |
|---|---|
| Blend with video (recommended) | Apple TV's default subtitles with the softened HDR white Infuse added after HDR glare complaints; level capped per ITU-R BT.2408 |
| Apple TV | tvOS Classic / Outline text styles |
| Classic | Broadcast closed captions (CEA-708 default: white on a black box) |
| Netflix | Netflix's Drop shadow edge |
| Outline | VLC's outline and tvOS Outline Text |
| Large print | tvOS Large Text |
| High contrast | Yellow on black, the long-standing low-vision caption choice |
| Marquee | The app's own Inter Bold with a thin outline (today's look) |

**Blend with video** follows scene brightness. The video sits on a hardware plane that GL cannot read,
so a frosted backing sampled from the picture is not possible; the tone follows a luma estimate (the
preview supplies the sample frame's, playback the HDR cap and the overlay gain) through an eased follower
with a dead band, so it never flickers.

### Reveal as spoken

Off, Word by word, Line by line. Per-word timing is estimated from the cue: syllable and character weights,
pauses at punctuation, about 10 % of the cue left as a tail, a soft fade per word. No audio is inspected.
Karaoke (`\k`) in an authored file is used exactly as authored.

Exact word timing is not implemented. The proposed server path is offline alignment of the selected
subtitle text against its matching audio (for example WhisperX on the NAS GPU), with transcription only
when a usable transcript is absent. Results must identify the media version, audio stream and subtitle
source/version; a different cut or subtitle file cannot share the same word timings. Cached word spans
would feed the existing TV renderer against media time, including after a seek; inference stays off the TV.

Bazarr finds and downloads subtitle files; the current integration has no alignment job or timing-result
endpoint. Cue synchronization with tools such as ffsubsync fixes offsets/drift, not word-level timing.
Translated or paraphrased subtitles cannot assume a one-to-one correspondence with spoken words;
missing or mismatched alignment must retain estimated reveal rather than apply another track’s timings.

## Text handling

- **Fonts**: Inter (Default), Atkinson Hyperlegible (Easy to read), Nunito (Rounded), IBM Plex Sans Condensed
  (Narrow), Noto Serif and Noto Sans Mono (Regular and Bold each; Rounded and Narrow add 0.37 MB),
  all SIL OFL 1.1 (`THIRD-PARTY-NOTICES.md`), cut by `tools/cut-sub-families.py` into `pkg/fonts/subs/`.
  Every family falls back to the default family, which has the Noto script faces, the CJK face and the
  emoji fallback: no family draws a box where Default would draw a glyph.
- **Encodings**: BOM, UTF-8, UTF-16 and legacy code pages by detection (`sub_charset`).
- **Which subtitle**: automatic and pure (`data::metadata::auto_tracks`; cases in `track-selection-cases.json`). A matching external English `.srt` first, an embedded English text track only when there is no sidecar, never a picture track, a forced or signs-only track beside a full one, or a server burn for text. Anime (Plex genre Anime, or Animation with country Japan) takes the English dub with the dub-matched `.en.cc.srt`, and the original audio with `.en.srt`; every other title keeps the original audio and an English subtitle that is on by default. A viewer's own choice wins and is remembered; Off is remembered per title. The one exception is an anime's remembered `.srt` sidecar: it names the language, and the variant (dub-matched or original-matched) stays the audio's, on landing and on every audio switch.
- **Signs-and-songs lines** merged into a sidecar start with `{\anN}` (`N` 1-9, normally `{\an8}`). The cue is placed at that position in the viewer's style and the tag is never drawn (`track-selection-cases.json` `cue_tags`, test `an_alignment_tag_in_an_srt_cue_places_it_and_is_never_drawn`).
- **Sidecar readiness**: native ABI 6 requires at least one authored cue with positive duration. An empty
  render window before or between cues is valid. Renderer publication carries an epoch so an older load
  cannot report readiness for a newer selection.
- **Authored ASS** follows the look whenever the look is custom (any preset but Marquee), unless Settings >
  Subtitles > "Keep the file's styling" is on: libass (`ass_set_selective_style_override`,
  `plx_ass_set_style_override`) then replaces the font, size, weight and edge of every event that is not
  explicitly placed with the header's own, in white letters (the look's colour and opacity are painted over
  the frame as for a text subtitle), and inline `\fn \fs \c` tags are ignored on those events. A positioned
  event (a sign) keeps the file's look. A karaoke line keeps its timing and loses its two colours. Picture
  subtitles (PGS, VobSub) are bitmaps and always keep their own look.

### Saved presets

A profile keeps up to ten named looks (`ProfilePrefs.subtitle_presets`, `UserPreset`; erased with the
account's settings). They store the styling only, never the "keep the file's styling" switch. Settings >
Subtitles > Preset opens the list (built-ins, then "Yours"); RIGHT on a saved one opens Rename / Update to the
current look / Delete, and a delete, update or rename can be undone from the list's Undo row. The player's
Style > Preset picker lists and applies them but does not manage them.

## Wrong subtitles?

Player > Subtitles > Wrong subtitles?:

1. **Remove this subtitle**: only for an external file (a sidecar). A first OK arms the row, a second
   sends `DELETE /library/streams/{id}`. An embedded track says it cannot be removed.
2. **Find another with Bazarr**: Bazarr finds the item (title, year, season and episode, file name), asks
   its providers (`/api/providers/movies|episodes`), and lists score, language, provider and the
   hearing-impaired and forced flags. Stock Bazarr 1.6.2 searches synchronously without provider counts
   or byte progress; its queued download response has no job ID. The sheet reports confirmed queued,
   Plex track found, actual loading, then Active or a typed error, without guessed percentages. It remains
   open through activation. **Check Plex again** refreshes metadata only and never downloads twice; reopening
   an already installed result does not select it automatically. Search and connection failures have their
   own states, including not set up, no results, unreachable, key refused and not in Bazarr.

Bazarr's address and API key live in the protected half of the session record, like the Plex tokens, and
reach only the one kind of request that needs them. `http://` is accepted only for home-network hosts.
They are loaded once from a file with `tools/import-bazarr-link.sh` (`plex::session::link_import`: a
`0600` file in the runtime directory, read once at start, then deleted). The typed entry is Settings > Integrations > Bazarr (mock `09-integrations.html`;
`screens/src/settings_bazarr.rs`): the television's own keyboard (the one Search raises), the address in the
clear and the key as dots, Test connection, Forget. The page never reads the stored key: the app answers
`PreferenceCmd::BazarrRead` with the address and whether a key is set, and Test connection reads the stored
pair on the app's side.

## Extension points

`plex::bazarr` takes a `Transport`, so a Sonarr or Radarr client ("get another version of this file") is a
second client over the same transport and the same link type, with its own job kind beside
`Work::Bazarr*` in `data::subsearch`. Nothing of it is built.

## Sources

- 9to5Mac, tvOS 26.4 subtitle styles: <https://9to5mac.com/> (Classic, Large Text, Outline Text, Transparent Background)
- Firecore forum, Infuse HDR subtitle brightness
- How-To Geek, 2026-10-28, HDR subtitle glare
- ITU-R BT.2408, reference white for HDR graphics
- CEA-708 caption defaults; Netflix timed-text style guide (drop shadow); VLC outline
- Bazarr source, `bazarr/api/` (read 2026-10-30)
