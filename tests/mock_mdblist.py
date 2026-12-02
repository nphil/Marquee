"""The MDBList stand-in, for the Discover screenshots and the app's tests.

Answers on the same loopback listener as the mock PMS (`mock_pms.MockPms.handle` asks `MdblistFixture.handle`
after the Seerr stand-in). Wire shapes are the live API's (`tests/fixtures/mdblist/*.json` are captured
answers, identity redacted): a batch `POST /tmdb/movie/` answers the media objects it knows by `ids.tmdb` and
leaves unknown ids out, a bad key is a 403, one call is one of the day's 1,000 whatever its size. The scores
derive from the same pinned vote averages as the Seerr stand-in's titles (synthetic TMDB ids), so a scene
can pick floors that keep some titles and drop others; some titles lack a critic score and one in nine has
none at all.

Everything is pure and pinned: no clock, no randomness. The app is pointed here by the scene's own setup
(the `mdblist` trigger and the key below); nothing in the product knows this module exists.
"""
import json
import pathlib
import re
import urllib.parse

API_KEY = "demo-mdblist-key"
DAILY = 1000
RESET = 1796169600
BATCH_MAX = 200
LIST_KEY, LIST_ID, LIST_NAME = "demo/staff-picks", 9001, "Staff picks"
FIXTURES = pathlib.Path(__file__).resolve().parent / "fixtures" / "mdblist"
# The sources of a media object's `ratings`, in the live API's order.
SOURCES = ("imdb", "metacritic", "metacriticuser", "trakt", "tomatoes", "popcorn", "tmdb", "letterboxd",
           "rogerebert", "myanimelist")


def _json(obj, status=200, headers=None):
    return (status, "application/json", json.dumps(obj).encode(), headers or {})


class MdblistFixture:
    def __init__(self, titles):
        """`titles` is `SeerrFixture.titles`: the demo titles with synthetic TMDB ids and vote averages."""
        self.by_key = {(t["kind"], t["tmdb"]): t for t in titles}
        movies = [t for t in titles if t["kind"] == "movie"]
        self.picks = sorted(movies, key=lambda t: (-t["vote_average"], t["order"]))[:12]
        self.calls = 0
        self.mode = "ok"  # "down" answers 503, "limit" answers 429 (the wording is the docs', unverified live)
        self.batches = []  # the ids of every batch call, for the harness

    # ---- shapes --------------------------------------------------------------------------------------
    @staticmethod
    def scores(t):
        """`{source: (value, score)}` for the sources MDBList has something for."""
        n, avg = t["order"], t["vote_average"]
        if n % 9 == 8:
            return {}
        imdb = max(30, min(95, int(avg * 10) + n * 3 % 7 - 3))
        found = {"imdb": (imdb / 10, imdb), "trakt": (imdb - 2, imdb - 2), "tmdb": (int(avg * 10), int(avg * 10)),
                 "letterboxd": (round((imdb - 4 + n % 5) / 10, 1), imdb - 4 + n % 5)}
        critics = max(10, min(99, int(avg * 10) + 8 + n % 5 - n * 7 % 9))
        if n % 4 != 3:
            found["tomatoes"] = (critics, critics)
            found["popcorn"] = (max(10, critics - 12 + n % 3),) * 2
        if n % 6 != 5:
            found["metacritic"] = (max(20, min(98, critics - 6 + n * 5 % 11)),) * 2
        return found

    def media(self, t):
        found = self.scores(t)
        n = t["order"]
        ratings = []
        for source in SOURCES:
            value, score = found.get(source, (None, None))
            ratings.append({"source": source, "value": value, "score": score,
                            "votes": 1000 + n * 731 if score is not None else None, "url": None})
        return {"title": t["title"], "year": t["year"], "type": "movie" if t["kind"] == "movie" else "show",
                "ids": {"imdb": f"tt{9_000_000 + t['tmdb'] % 100_000:07d}", "trakt": None, "tmdb": t["tmdb"],
                        "tvdb": t.get("tvdb"), "mal": None, "mdblist": f"mock{t['tmdb']}"},
                "ratings": ratings}

    def _user(self):
        user = json.loads((FIXTURES / "user.json").read_text())
        user.update(api_requests_count=self.calls, rate_limit_remaining=max(0, DAILY - self.calls),
                    rate_limit_reset=RESET)
        return user

    def _list(self, rest):
        """The list `rest` names (`9001` or `demo/staff-picks`) and what follows it, or None."""
        m = re.fullmatch(rf"({LIST_ID}|{re.escape(LIST_KEY)})(/items)?", rest)
        return (m.group(1), bool(m.group(2))) if m else None

    def _list_info(self):
        info = json.loads((FIXTURES / "list_info.json").read_text())[0]
        info.update(id=LIST_ID, name=LIST_NAME, slug=LIST_KEY.split("/")[1], user_name=LIST_KEY.split("/")[0],
                    items=len(self.picks), movies=len(self.picks), shows=0, mediatype="movie", dynamic=False)
        return [info]

    def _list_items(self, q):
        limit = max(1, min(1000, int(q.get("limit", "1000") or 1000)))
        offset = max(0, int(q.get("offset", "0") or 0))
        page = self.picks[offset:offset + limit]
        movies = [{"id": t["tmdb"], "rank": offset + n + 1, "title": t["title"], "release_year": t["year"],
                   "mediatype": "movie", "ids": {"mdblist": f"mock{t['tmdb']}", "tmdb": t["tmdb"]},
                   "language": "en"} for n, t in enumerate(page)]
        more = offset + len(page) < len(self.picks)
        return {"movies": movies, "shows": [],
                "pagination": {"limit": limit, "offset": offset, "total": len(self.picks), "has_more": more,
                               "next_cursor": "bW9jaw==" if more else None}}

    # ---- the wire ------------------------------------------------------------------------------------
    def handle(self, method, p, q, headers, body=b""):
        """`(status, content type, bytes, extra headers)` or None when `p` is not MDBList's."""
        batch = re.fullmatch(r"/tmdb/(movie|show|any)/", p) if method == "POST" else None
        if p != "/user" and not batch and not p.startswith("/lists/"):
            return None
        self.calls += 1
        if self.mode == "down":
            return _json({"error": "Service Unavailable"}, 503)
        if q.get("apikey") != API_KEY:
            return _json({"error": "Invalid API key"}, 403)
        if self.mode == "limit" or self.calls > DAILY:
            return _json({"error": "Daily API limit exceeded!"}, 429)
        counted = {"X-RateLimit-Limit": str(DAILY), "X-RateLimit-Remaining": str(max(0, DAILY - self.calls)),
                   "X-RateLimit-Reset": str(RESET)}
        if p == "/user":
            return _json(self._user(), headers=counted)
        if batch:
            try:
                ids = json.loads(body or b"{}").get("ids")
            except json.JSONDecodeError:
                ids = None
            if not isinstance(ids, list) or not ids or len(ids) > BATCH_MAX or not all(isinstance(i, int) for i in ids):
                return _json({"error": f"ids must be 1 to {BATCH_MAX} integers"}, 400)
            self.batches.append(list(ids))
            kind = {"movie": "movie", "show": "tv"}.get(batch.group(1))
            found = [self.by_key.get((kind, i)) for i in ids] if kind else \
                [self.by_key.get(("movie", i)) or self.by_key.get(("tv", i)) for i in ids]
            return _json([self.media(t) for t in found if t], headers=counted)
        listed = self._list(urllib.parse.unquote(p[len("/lists/"):]))
        if listed is None:
            return _json({"error": "List Not found"}, 404)
        return _json(self._list_items(q) if listed[1] else self._list_info(), headers=counted)
