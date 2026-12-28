"""The M-Ray stand-in, for the pause-screen screenshots and the app's tests.

Answers on the same loopback listener as the mock PMS (`mock_pms.MockPms.handle` asks `MrayFixture.handle`).
Wire shapes follow the service's contract: `GET /v1/scene?item=&t=&wait=` answers `loading` on the first ask
for a (item, time bucket) and `ready` after, `GET /v1/photos?person=|name=&born=` answers a performer's photos
(pictures of the demo catalog), `GET /v1/trivia` answers the lines of a playing title (`POST /v1/trivia/shown`
reports them), `POST /v1/opened` and `GET /v1/person` are the store-and-answer pair for Discover pages,
`GET /v1/status` works while the service is off, and
`POST /v1/enable|disable` answer the status. Everything is pure and pinned: no clock, no randomness. The app
is pointed here by the scene's own setup (the `mray` trigger); nothing in the product knows this module exists.
"""
import json

TOKEN = "demo-mray-token"
BUCKET_MS = 10_000
# Demo cast: (tmdb person id, name, character, people thumb id, face box x, y, w, h).
CAST = [
    (1001, "Halle Okafor", "Sintel", 1, 0.20, 0.26, 0.11, 0.20),
    (1002, "Jonas Weir", "Shaman", 2, 0.62, 0.30, 0.10, 0.18),
    (1003, "Mira Dolan", "Scales", 3, 0.43, 0.46, 0.06, 0.11),
    (1004, "Tomas Brandt", "Guard", 4, 0, 0, 0, 0),
    (1005, "Ines Calder", "Elder", 5, 0, 0, 0, 0),
]
TRIVIA = [
    {"id": 1, "text": "The film was made with open-source tools only and released under a free licence.", "source": "wikipedia",
     "url": "https://en.wikipedia.org/wiki/Sintel"},
    {"id": 2, "text": "Sintel's dragon is named Scales; the voice of the young dragon was never recorded.", "source": "fandom",
     "url": "https://example.fandom.com/wiki/Sintel"},
]

# the lines of `GET /v1/trivia`, for the card shown while the title plays
TITLE_TRIVIA = [
    {"id": 11, "text": "The snow scenes were rebuilt twice: the first drifts looked like spilled sugar next to the characters.",
     "source": "reddit", "url": "https://www.reddit.com/r/example/comments/1", "fresh": True},
    TRIVIA[0] | {"id": 12, "fresh": True},
    {"id": 13, "text": "Watch for the dragon's scale on her belt.", "source": "mine", "url": "", "fresh": True},
    TRIVIA[1] | {"id": 14, "fresh": False},
]


EVENTS = ["Summer premiere in Lisbon", "Film festival, opening night", "", "Studio visit"]


def photos(pictures, host):
    """Newest first: posters stand for portraits, landscape art for dated event photos."""
    out = []
    for i, (path, wide) in enumerate(pictures):
        url = f"http://{host}{path}"
        out.append({"id": f"p{i}", "source": "commons" if wide else "tmdb",
                    "date": f"{2026 - i // 6}-{12 - i % 6:02d}-{20 - i % 9:02d}", "dated": "taken" if wide else "added",
                    "caption": EVENTS[i % len(EVENTS)] if wide else "",
                    "credit": "Demo Photographer" if wide else "", "license": "CC BY 4.0" if wide else "",
                    "w": 1600 if wide else 1000, "h": 900 if wide else 1500,
                    "face": [0.42, 0.2, 0.16, 0.3] if wide else None, "thumb": url, "url": url})
    return out


def _json(obj, status=200):
    return (status, "application/json", json.dumps(obj).encode(), {})


class MrayFixture:
    def __init__(self, item="102"):
        self.item = item
        self.enabled = True
        self.mode = "ok"  # "faces": no faces; "loading": never ready; "down": 503
        self.asked = set()
        self.scene = None  # a service answer to give instead of the demo's (tools/mray_real.py)
        self.calls = []  # (path, query) of every call, for the harness

    headshots = []  # people thumb paths on the demo PMS, set by mock_pms before each call
    pictures = []  # (path, landscape?) of the demo PMS's pictures, set by mock_pms too

    def _person(self, c, host):
        shots = self.headshots
        path = shots[(c[3] - 1) % len(shots)] if shots else f"/library/metadata/people/{c[3]}/thumb/1"
        return {"tmdb_person_id": c[0], "name": c[1], "character": c[2],
                "headshot_url": f"http://{host}{path}"}

    def status(self):
        return {"ok": True, "version": "0.1.0", "enabled": self.enabled, "scan": {"state": "idle"},
                "amazon": {"configured": True, "enabled": True, "used": 1240, "limit": 5000, "spend_usd": 1.24,
                           "resets": "2026-12-01", "stopped": False},
                "plex": {"ok": True}, "tmdb": {"ok": True}}

    def handle(self, method, p, q, headers, body=b""):
        """`(status, content type, bytes, extra headers)` or None when `p` is not M-Ray's."""
        if not p.startswith("/v1/"):
            return None
        self.calls.append((p, dict(q)))
        if headers.get("Authorization") != f"Bearer {TOKEN}":
            return _json({"error": "unauthorized"}, 401)
        if self.mode == "down":
            return _json({"error": "unavailable"}, 503)
        if p == "/v1/status":
            return _json(self.status())
        if p in ("/v1/enable", "/v1/disable") and method == "POST":
            self.enabled = p == "/v1/enable"
            return _json(self.status())
        # a video-copying conversion also names its first keyframe: `kf` (ms) and `kfsize` (bytes), both or neither
        if ("kf" in q) != ("kfsize" in q):
            return _json({"error": "bad_request"}, 400)
        if p == "/v1/prepare" and method == "POST":
            return _json({"status": "ok"})
        host = headers.get("Host", "127.0.0.1")
        if p == "/v1/photos":
            shown = self.pictures[:2] if self.mode == "faces" else self.pictures
            return _json({"status": "building" if self.mode == "loading" else "ready",
                          "person": {"tmdb_id": int(q.get("person", "0")), "name": q.get("name", "")},
                          "photos": photos(shown, host)})
        if p == "/v1/trivia":
            if not self.enabled or q.get("item") != self.item:
                return _json({"status": "none", "trivia": []})
            if self.mode == "loading":
                return _json({"status": "checking", "trivia": []})
            return _json({"status": "ready", "trivia": TITLE_TRIVIA[: int(q.get("limit", "12"))]})
        if p == "/v1/trivia/shown" and method == "POST":
            ids = json.loads(body or b"{}").get("ids")
            return _json({"ok": True}) if isinstance(ids, list) else _json({"error": "bad_request"}, 400)
        if p == "/v1/opened" and method == "POST":
            return _json({"status": "queued"}, 202)
        if p == "/v1/person":
            if q.get("id") != str(CAST[0][0]):
                return _json({"error": "unknown"}, 404)
            return _json({"person": {"id": CAST[0][0], "name": CAST[0][1], "biography": "An actor of the demo catalog.",
                                     "knownForDepartment": "Acting"},
                          "credits": {"cast": [{"id": 45745, "mediaType": "movie", "title": "Sintel",
                                                "releaseDate": "2010-09-27", "character": CAST[0][2], "voteCount": 500}],
                                      "crew": []}})
        if p != "/v1/scene":
            return None
        if self.scene is not None and self.mode == "ok":
            answer = json.loads(json.dumps(self.scene))
            for person in answer.get("faces", []) + answer.get("cast", []):
                if person["headshot_url"].startswith("/"):
                    person["headshot_url"] = f"http://{host}{person['headshot_url']}"
            return _json(answer)
        if not self.enabled or q.get("item") != self.item:
            return _json({"item": q.get("item"), "status": "unavailable", "reason": "disabled" if not self.enabled else "unknown_item"})
        key = (q.get("item"), int(q.get("t", "0")) // BUCKET_MS)
        if self.mode == "loading" or key not in self.asked:
            self.asked.add(key)
            return _json({"item": key[0], "status": "loading"})
        # the subtitles name one person, who stands as a pill where no face has a tag
        cast = [self._person(c, host) | {"order": i, "mentioned": i == 0} for i, c in enumerate(CAST)]
        faces = [] if self.mode == "faces" else [
            self._person(c, host) | {"confidence": 0.93 - 0.02 * i, "voice": False,
                                      "box": {"x": c[4], "y": c[5], "w": c[6], "h": c[7]}}
            for i, c in enumerate(CAST) if c[6]]
        faces.sort(key=lambda f: -(f["box"]["w"] * f["box"]["h"]))
        return _json({"item": key[0], "status": "ready" if faces else "no_faces", "frame": {"t": int(q.get("t", "0"))},
                      "faces": faces, "cast": cast, "trivia": TRIVIA})
