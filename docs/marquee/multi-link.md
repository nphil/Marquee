# Multi Link

A direct-play film can be fetched over more than one of the TV's links to the Plex server's
network: the built-in 100 Mbit/s wired port, Wi-Fi and a USB Ethernet adapter. With the cable in
an adapter, the adapter leads and Wi-Fi is the backup; with it in the built-in port, Wi-Fi leads.
LumaTV's Multi Link plugin prepares the links and says which exist. Marquee's playback engine proves each one
and decides which carry. Plex's other requests (metadata, timeline, subtitles, images) stay on
the default route.

This page describes what the code does under its tests, which run it against a simulated network
(`rust-modules/media/src/multilink/tests.rs`). What the TV has shown, and what it has not, is at
the end.

## When it runs

Only for a direct-play library part of known size, open at the address it was asked for. A
redirected open, a conversion, a segmented stream and a server reached with a pinned key are
read as before.

The helper publishes one state on loopback
(`GET http://127.0.0.1:18731/v1/state/network.multi-link`). A worker beside the demuxer asks for
it every 10 s while there is none, every 2 s while it offers nothing and four times a second
while it offers links. The state
counts only while it is enabled, active, of schema 1 and no older than it vouches for (2 s at
most), and only its IPv4 addresses on the wired link's subnet are links. The wired link is the one
the state names as `controlInterface`, the default route: the built-in port, or the adapter that
has the cable.

With no such state the reader does nothing: no request is made over any link, the default
reader does all the work, and the film starts no later than without the plugin.

## Sockets on one link

The TV's kernel picks the way out by destination alone, so a connection bound to one link's address
can still send over another. Where the active state names the helper's `linkSocket`, each new range
connection's socket is handed to it before it connects (`rust-modules/media/src/multilink/tie.rs`;
the protocol is LumaTV's, in its `docs/plugins/multi-link.md`), and the helper ties it to the
link's device. A refusal, no socket named, or no answer within 500 ms leaves the connection bound
to the source address only, and the 70 Mbit/s wire share applies either way. A helper that does
not answer is not asked again for that link while its ties stand.

## The default reader on a silent link

A direct-play read from a server on the home network (RFC 1918, link-local or unique-local
address, also inside a `plex.direct` name) that brings nothing for 3 s is reopened at the byte
reached, over HTTP or HTTPS, and each such reopen's connect is given up after 3 s. Other servers
keep 15 s over HTTP and libcurl's 30 s low-speed floor over HTTPS. A conversion (`start.mkv`,
which dialogue boost plays) has no length, cannot be reopened at a byte and is read over one link.
Its connections to a server on the home network use TCP keepalive (first probe after 2 s idle,
then every second, three unanswered), so a dead link ends the read in about 5 s while a server
that is only silent is left alone.

## A stream that fails during playback

When a read fails for good after the film has shown a picture, on any server, conversion or file,
there is no error, end of stream, scrobble or Up Next, and playback carries on by itself
(`player/stream_restart.rs`).

**A conversion that copies the video** (progressive, at 1x) is spliced: a new server session with
the same tracks is asked for at once, a few seconds before the queued media ends, and read into the
running queues while the picture keeps playing. Nothing reloads, and position, duration, tracks,
chapters, the timeline report, Up Next, the sleep timer and the statistics do not change
(`player/splice.rs`). Two such sessions of one file carry byte-identical video, so the join is found
by content: the new session is read past what is queued until its last 48 video frames equal the
queued ones by size and hash, their timestamps give the difference between the two sessions' clocks,
and audio already queued is dropped. Audio past the queued end that the new session holds ahead of
the matching picture is kept (its last 3 s) and pushed at the join. A queue that runs dry meanwhile
holds the picture until the join. Subtitle cues keep their store; the new session's attached fonts
are not loaded again.

**Anything else, and a splice that fails** (different codecs or tracks, a re-encoded video, no match
in 2400 frames, another loss), plays out what is queued and reloads where it ends. A conversion
that cannot be spliced opens its new session once less than 8 s is queued and reloads onto it when
the queue runs out; a file is reloaded then. A picture that stops for 3 s with film still queued
restarts where it stopped.

**The way back to Wi-Fi.** A playback that was restarted while its connection was not on Wi-Fi
splices onto Wi-Fi once the route to the server has been Wi-Fi for 30 s and at least 20 s of film is
queued, and only if the film's mean bitrate is above 60 Mbit/s. A lighter film leaves the TV's
100 Mbit/s wired port enough reserve and stays on it until the next seek or episode. A film that
never lost its stream is not touched. With the cable in a USB adapter the route to the server is
the adapter's, so there is no way back to Wi-Fi: a film that went to Wi-Fi when the adapter failed
stays there until the next seek or episode.

It is tried once per loss. If the server refuses the new session, playback carries on over the old
connection. Once the old read has stopped, a failed join gets one more splice; if that fails too,
the queued film plays out and reloads where it ends, on Wi-Fi. The connection's two ends are read
from the connection itself (no name lookup); without them there is no way back.

Nothing opens while the viewer is paused. Attempts wait as reconnects do, and after 30 s of stopped
picture the usual error screen shows. A seek, track or quality change, stop, app switch or new title
takes over from a pending restart or splice, and the session it asked for is stopped. A read that
fails before the first picture goes through the failed-open recovery, and a queue that already
reaches the end of the film ends normally. The event log has one line each for the loss, the splice
or restart, a cancellation and giving up.

## Proof

A link carries nothing until 64 KiB fetched over a connection bound to its address equals, byte
for byte, what the default reader delivered for the same range, under an answer that names the
same file: a `206` for the range asked, the size the default reader opened, and an unchanged
strong `ETag` (else `Last-Modified`). The wired link is always proven, as the place a failed
range goes. Of the other links the most promising is proven, and a further one only when the
proven ones do not cover the film. Redirects are never followed. An answer that is not the file
ends Multi Link for that film.

## Which link carries

The stream moves from the default reader to the links once a link beside the wired one is proven. The file ahead of the demuxer is cut into ranges of about 150 ms at the fetching link's
rate (128 KiB to 1 MiB), each fetched over one link and read out in file order.

A link that has not carried yet shows its rate over its first eight ranges. A link covers the
film when it brings 115% of the film's mean bitrate. The first of these that covers it leads and
carries alone:

1. a USB adapter, however fast Wi-Fi is: on the TV it brings 331 Mbit/s, Wi-Fi 148 to 185
   (measured 2026-11-21 to 2026-12-23), and it has no radio to lose;
2. Wi-Fi;
3. the built-in port, which is otherwise left to game streaming and the remotes, even where it is
   faster than Wi-Fi.

The others join a lead that does not cover the film. They also join, the built-in port included,
while less than 8 s of film is queued, until 16 s are, unless the lead alone brings four times the
film's bitrate.

While the queues are full the demuxer reads at the film's own pace, so a rate seen then can only
raise a link's rate, never lower it.

While another link carries too, the built-in port is given ranges at no more than 70 Mbit/s, so
the TV's own traffic and its remote controls keep the rest. Where it alone at its full rate
carries more than the others beside that share, it carries alone. An adapter has no such limit.

Every turn reads each connection until it is empty, so while the queues fill the wired port
brings its share and every other link what it carries. libcurl 7.53 hands over one TLS record
(16 KiB) of a connection a call, and one call a turn held a link to what the turns brought.

## Memory

What the links have fetched or asked for ahead of the demuxer is part of the read-ahead reserve,
not beside it: 8 MiB of the reserve's allowance, given up by the video queue. The allowance
(half of the available memory above 224 MiB, 192 MiB at most) stays the one limit on what a film
holds beyond its queues' base sizes. When memory is short there is no allowance and no room, and
the default reader takes the stream back. A film that Auto quality supervises takes no
read-ahead for its queues, and its links keep their 8 MiB.

## When a link fails

A request unanswered after 1 s, an answer that stalls for 500 ms or is cut short, and a link
that changes address or leaves the helper's state each cost the link its ranges. Another link
finishes them from the byte they reached, within a second. The failed link is proven again after
2 s, doubling to 30 s.

Only what a link's connections bring while they are read counts against it. A range is held
against its plan from its first byte, not from when it was asked: a connection made anew spends
that wait on its handshake. A range that falls behind while its link still brings bytes moves to
another link, and the link is planned at the slower rate. A range whose link has gone quiet
moves too when the demuxer would wait for it, but its request stays out: the link fails if
500 ms pass without a byte and carries on if one comes. Time the demuxer spends away from the
connections is held against no link, and neither is a link that nothing is asked of.

With no proven link left, or a helper state that stops vouching for itself, the default reader
reopens at the read position and the film goes on over the route to the server. A helper that withdraws
every link, or restarts, leaves the bytes already in hand: they are read out first, and the
default reader is opened where they end.

## Log

Lines in `/tmp/plxnative-events.log`:

| Line | Meaning |
| --- | --- |
| `multilink: helper state usable\|missing\|stale\|disabled\|inactive\|malformed\|unknown schema` | The helper's state changed. `missing` is the plugin not installed or not running. |
| `multilink: not used for this file: <why>` | The film is not eligible. |
| `multilink: <link> socket tied` / `not tied (<why>)` | The helper's answer for the link's connections. One line until it changes. |
| `multilink: <link> proven` | The link's proof matched. |
| `multilink: <link> rejected: <why>` | The link's proof did not match: it carries nothing for this film. |
| `multilink: <link> not proven (<why>), again in N s` | The proof did not finish. |
| `multilink: carrying from byte N` | The links took the stream from the default reader. |
| `multilink: using <link> N Mbit/s (held to 70), <link> N Mbit/s; failovers N` | The links that carry now, at their measured rates. |
| `multilink: fill N Mbit/s (<link> N, <link> N) reserve N→N ms in N ms` | The queues were filled, after a start, a seek or a stretch that ran them down: what the links brought together and each alone, the least and the last media queued, and how long it took. A fill under a second has no line. |
| `multilink: <link> failed (<why>), failovers N` | A carrying link lost its ranges. |
| `multilink: <link> is slow, its range goes to another link` | A range was moved before its link failed. The link is planned slower, or heard for 500 ms if it has gone quiet. |
| `multilink: <link> set aside at N Mbit/s` | The built-in port carries alone at its full rate. |
| `multilink: <link> may carry again` | A link proven again after a failure is trusted again. |
| `multilink: <link> is no longer offered` | The helper dropped the link. |
| `multilink: handing back at byte N: <why>` | The default reader takes the stream back. |
| `multilink: off for this file: <why>` | An answer was not the file. |
| `feed: read-ahead allowance video=NMiB audio=NMiB ranges=NMiB span=Ns` | The reserve's allowance. `ranges=0MiB` leaves the links no room. |

## On the TV

In a run at `ca33f3bdf`, Wi-Fi and the wired port carried an 89 Mbit/s film over TLS for seven
minutes and two seeks, with no answer
refused and no hand-back. The answers to the Wi-Fi-bound connections arrived, their return
traffic leaving over the wired port. The links brought 145 Mbit/s together at best over 10 s,
and failed over nine times in four and a half minutes, each link proven again within seconds.

With the cable in a USB Ethernet adapter, 0.22.0 was tried on 2026-12-23 with the adapter's traffic
dropped for 38 s and its cable left in. No picture update came more than 203 ms after the last (200
is the normal step).

- An original file of 21 Mbit/s: the adapter carried alone at 243 Mbit/s and Wi-Fi stood by. Wi-Fi
  carried within 2 s of the loss, without a hand-back. The adapter led again 38 s after its traffic
  returned, because a link that keeps failing its proof is tried only every 30 s.
- A 65 Mbit/s film with dialogue boost, which is one stream over the route to the server: lost with
  13 s queued and joined over Wi-Fi 2.1 s later. It then stayed on Wi-Fi.

The sound was lost in those runs: LumaTV's receiver plugin could not reach the receiver over the
silent cable and moved the TV's sound to its own speakers and back, after which the receiver had no
signal until the TV was turned off and on. LumaTV fixed that, and both films were repeated on
2026-12-24 with its helper `befa69bc`: the receiver held its Dolby signal throughout, as Home
Assistant's history of it shows. The original file behaved as before. The film with dialogue boost
was lost with 2 s queued and joined 2.7 s later, and the picture stopped for 190 ms. Its reserve
was smaller because the read-ahead allowance follows the TV's free memory: 42 to 77 MiB for video
before that loss, 140 to 161 MiB before the first run's.

The helper has to keep a route to the server over every link it offers. In a first run it had none
over Wi-Fi while the adapter led: Wi-Fi was never proven, the default reader played the film until
the loss, and the links handed back when the adapter returned. A hand-back reopens the default
reader in 117 to 141 ms (three cases) and stopped no picture.

Not tried there:

- What changed after the run at `ca33f3bdf`: a late answer, a pause and the demuxer's absence
  costing no link, and each connection read until it is empty.
- A fill at 200 Mbit/s and more. One thread decrypts every connection beside the demuxer's own
  work.
- The server keeping its connections over many range requests, and what a connection made anew
  costs after a seek.
- The wired port's 70 Mbit/s share against the remote controls' response time while another link
  carries at its whole rate.
- An adapter whose cable is pulled during a film, and a film above 65 Mbit/s over an adapter.
