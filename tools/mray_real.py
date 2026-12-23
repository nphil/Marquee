#!/usr/bin/env python3
"""M-Ray's pause screen over real film frames, on the simulator.

`--stills DIR` holds `<name>.jpg` (a frame, at the film's own size) and `<name>.json` (the service's answer for
it), plus optionally `heads/<basename of headshot_url>` for the faces' real photos. Each scene plays the frame
as a short film in place of demo item 102, pauses it and writes `<out>/<name>[-<keys>].jpg`. Film stills are
not the project's to publish: they stay outside the repository.

    python3 tools/mray_real.py --bin <plxnative-sim> --stills <dir> --out <dir> \
        four-faces-group four-faces-group:up,up,down,ok wide-very-large-face:up,up+captions two-faces-dark+finding

A scene is `name[:keys][+captions|+finding|+chip]`: `keys` is the `mraykeys` walk, `captions` adds a two-line
subtitle, `finding` answers as the service does while it still works on the frame, `chip` captures while the
key hint is still up (it leaves six seconds after the last key).
"""
import argparse
import json
import pathlib
import subprocess
import sys
import tempfile
import urllib.parse

ROOT = pathlib.Path(__file__).resolve().parent.parent
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "tests")]
import screenshots  # noqa: E402

ITEM = 102
CAPTION = "I didn't say we should stop looking.\nI said we should look somewhere else."


def film(still, path):
    """A minute of `still` with silent sound: what the player direct-plays."""
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-loop", "1", "-framerate", "24", "-i", str(still),
                    "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo", "-t", "60",
                    "-c:v", "libx264", "-preset", "veryfast", "-tune", "stillimage", "-crf", "16",
                    "-pix_fmt", "yuv420p", "-g", "24", "-bf", "0", "-c:a", "aac", "-b:a", "32k", str(path)],
                   check=True)


def prepare(pms, work, stills, name, captions, finding):
    answer = json.loads((stills / f"{name}.json").read_text())
    video = work / f"{name}.mp4"
    if not video.exists():
        film(stills / f"{name}.jpg", video)
    lib = pms.lib
    item = lib.items[ITEM]
    part_id = item["Media"][0]["Part"][0]["id"]
    media, duration = lib._verified_media(video, ITEM, part_id)
    if captions:
        srt = work / "two-lines.srt"
        srt.write_text(f"1\n00:00:00,000 --> 00:00:59,000\n{CAPTION}\n")
        streams = media["Part"][0]["Stream"]
        sid = part_id * 100 + 1
        streams.append({"id": sid, "streamType": 3, "codec": "srt", "index": len(streams), "external": True,
                        "selected": True, "language": "English", "languageCode": "eng",
                        "key": f"/library/streams/{sid}", "displayTitle": "English (external SRT)"})
        lib.sidecars[sid] = srt
    item.update(Media=[media], duration=duration, Chapter=[], Marker=[],
                title=(answer.get("item") or {}).get("title") or item["title"])
    item.pop("viewOffset", None)

    # the answer's photos, served by the mock like any library portrait
    portraits = [p["thumb"] for p in lib.people.values() if p.get("thumb")]
    people = answer.get("faces", []) + answer.get("cast", [])
    for n, person in enumerate(people):
        local = stills / "heads" / pathlib.PurePosixPath(urllib.parse.urlsplit(person["headshot_url"]).path).name
        if local.is_file():
            rk = 990_000 + n
            lib.images[rk] = {"thumb": local}
            person["headshot_url"] = f"/library/metadata/{rk}/thumb/1"
        else:
            person["headshot_url"] = portraits[person["tmdb_person_id"] % len(portraits)]
    if finding:
        answer.update(status="loading", faces=[])
    pms.mray.scene = answer


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--bin", required=True, type=pathlib.Path)
    ap.add_argument("--stills", required=True, type=pathlib.Path)
    ap.add_argument("--out", required=True, type=pathlib.Path)
    ap.add_argument("scenes", nargs="+", metavar="name[:keys][+captions|+finding|+chip]")
    a = ap.parse_args()
    manifest = json.loads(screenshots.SCENES.read_text())
    defaults = dict(manifest["defaults"], canvas=manifest["canvas"])
    a.out.mkdir(parents=True, exist_ok=True)
    failed = []
    with tempfile.TemporaryDirectory(prefix="mray-real-") as tmp:
        for spec in a.scenes:
            spec_name, _, extra = spec.partition("+")
            name, _, keys = spec_name.partition(":")
            label = "-".join(filter(None, [name, keys.replace(",", "-"), extra]))
            triggers = {"play": str(ITEM), "clocksink": "", "simvideo": "", "autopause": "at=3000"}
            if keys:
                triggers["mraykeys"] = keys
            # capture only after the pause (armed 6 s in), at rest. A settled screen still presents every 2 s, so the
            # quiet asked for has to stay under that (and over the 1.5 s before the first scripted key); while the
            # service is asked every second it has to fit between two asks. The chip is gone by 14 s.
            settle = 1700 if keys else 700 if extra == "finding" else 1500
            after = 7000 if extra == "chip" else 14000
            scene = {"name": label, "mray_link": True, "triggers": triggers, "after_ms": after, "settle_ms": settle,
                     "timeout_s": 240,
                     "expect": ["simvideo: first picture decoded", "autopause: Pause accepted"]}
            try:
                png = screenshots.capture(
                    a.bin, scene, defaults, None, False,
                    prepare=lambda pms, _rt: prepare(pms, pathlib.Path(tmp), a.stills, name, extra == "captions", extra == "finding"))[0]
            except RuntimeError as e:
                print(f"  {label}: {e}", file=sys.stderr)
                failed.append(label)
                continue
            subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", "pipe:0", "-q:v", "2",
                            str(a.out / f"{label}.jpg")], input=png, check=True)
    if failed:
        sys.exit(f"mray_real: {len(failed)} scene(s) failed: {', '.join(failed)}")


if __name__ == "__main__":
    main()
