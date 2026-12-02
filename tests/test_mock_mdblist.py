"""The MDBList stand-in: the live API's shapes, the key gate, call counting, scores, lists.

Run: python3 -I tests/test_mock_mdblist.py
"""
import json
import pathlib
import sys
import unittest
import urllib.parse

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import mock_mdblist  # noqa: E402
import mock_seerr  # noqa: E402

CATALOG = json.loads((HERE / "demo_library" / "catalog.json").read_text())
LIVE_BATCH = json.loads((mock_mdblist.FIXTURES / "batch.json").read_text())


def call(fx, method, path, body=None, key=mock_mdblist.API_KEY):
    u = urllib.parse.urlsplit(path)
    q = {k: v[-1] for k, v in urllib.parse.parse_qs(u.query).items()}
    if key is not None:
        q["apikey"] = key
    status, _, data, headers = fx.handle(method, u.path, q, {}, json.dumps(body).encode() if body is not None else b"")
    return status, json.loads(data), headers


class MdblistMock(unittest.TestCase):
    def setUp(self):
        self.seerr = mock_seerr.SeerrFixture(CATALOG)
        self.fx = mock_mdblist.MdblistFixture(self.seerr.titles)
        self.movies = [t["tmdb"] for t in self.seerr.titles if t["kind"] == "movie"]

    def test_a_bad_key_is_a_403_with_the_live_error_text_and_other_paths_are_not_ours(self):
        self.assertEqual(call(self.fx, "GET", "/user", key="nope")[:2], (403, {"error": "Invalid API key"}))
        self.assertIsNone(self.fx.handle("GET", "/api/v1/status", {}, {}))

    def test_a_batch_answers_what_it_knows_in_the_live_shape(self):
        status, found, _ = call(self.fx, "POST", "/tmdb/movie/", {"ids": self.movies[:3] + [1]})
        self.assertEqual(status, 200)
        self.assertEqual([m["ids"]["tmdb"] for m in found], self.movies[:3], "the unknown id is left out")
        self.assertEqual(set(found[0]), set(LIVE_BATCH[0]))
        self.assertEqual(set(found[0]["ids"]), set(LIVE_BATCH[0]["ids"]))
        self.assertEqual([r["source"] for r in found[0]["ratings"]], [r["source"] for r in LIVE_BATCH[0]["ratings"]])

    def test_one_call_is_one_call_however_many_ids(self):
        call(self.fx, "POST", "/tmdb/movie/", {"ids": self.movies[:40]})
        _, user, headers = call(self.fx, "GET", "/user")
        self.assertEqual((user["api_requests_count"], user["rate_limit_remaining"]), (2, 998))
        self.assertEqual(headers["X-RateLimit-Remaining"], "998")
        self.assertEqual(call(self.fx, "POST", "/tmdb/movie/", {"ids": list(range(1, 202))})[0], 400)
        self.assertEqual(call(self.fx, "POST", "/tmdb/movie/", {"ids": []})[0], 400)

    def test_scores_are_pinned_and_leave_gaps_for_floors_to_act_on(self):
        again = mock_mdblist.MdblistFixture(self.seerr.titles)
        movies = [t for t in self.seerr.titles if t["kind"] == "movie"]
        scored = [self.fx.scores(t) for t in movies]
        self.assertEqual(scored, [again.scores(t) for t in movies])
        self.assertTrue(any(not s for s in scored), "a title with no scores at all")
        self.assertTrue(any(s and "tomatoes" not in s for s in scored), "a title without critics")
        self.assertTrue(any(s and "metacritic" not in s for s in scored), "a title without Metacritic")
        imdb = sorted(s["imdb"][1] for s in scored if s)
        self.assertLess(imdb[0], 70)
        self.assertGreaterEqual(imdb[-1], 75)

    def test_a_list_reads_by_id_or_owner_and_slug_and_pages_by_offset(self):
        for ref in (str(mock_mdblist.LIST_ID), mock_mdblist.LIST_KEY):
            status, info, _ = call(self.fx, "GET", f"/lists/{ref}")
            self.assertEqual((status, info[0]["name"]), (200, mock_mdblist.LIST_NAME))
        got, offset = [], 0
        while True:
            status, page, _ = call(self.fx, "GET", f"/lists/{mock_mdblist.LIST_KEY}/items?limit=5&offset={offset}")
            self.assertEqual(status, 200)
            got += [m["ids"]["tmdb"] for m in page["movies"]]
            if not page["pagination"]["has_more"]:
                break
            offset += len(page["movies"])
        self.assertEqual(got, [t["tmdb"] for t in self.fx.picks])
        self.assertEqual(call(self.fx, "GET", "/lists/nobody/none")[:2], (404, {"error": "List Not found"}))

    def test_the_service_can_be_made_to_fail_like_the_live_one(self):
        self.fx.mode = "limit"
        self.assertEqual(call(self.fx, "GET", "/user")[0], 429)
        self.fx.mode = "down"
        self.assertEqual(call(self.fx, "GET", "/user")[0], 503)


if __name__ == "__main__":
    unittest.main()
