"""The Seerr/Radarr/Sonarr stand-in: filters, session gate, download status.

Run: python3 -I tests/test_mock_seerr.py
"""
import base64
import json
import pathlib
import sys
import unittest
import urllib.parse

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import mock_seerr  # noqa: E402

CATALOG = json.loads((HERE / "demo_library" / "catalog.json").read_text())
COOKIE = {"Cookie": mock_seerr.SESSION_COOKIE}


def get(fx, path, headers=COOKIE):
    u = urllib.parse.urlsplit(path)
    q = {k: v[-1] for k, v in urllib.parse.parse_qs(u.query).items()}
    status, _, data, *_ = fx.handle("GET", u.path, q, headers)
    return status, json.loads(data)


class SeerrMock(unittest.TestCase):
    def setUp(self):
        self.fx = mock_seerr.SeerrFixture(CATALOG)

    def test_session_gate(self):
        self.assertEqual(get(self.fx, "/api/v1/discover/trending", {})[0], 403)
        self.assertEqual(get(self.fx, "/api/v1/status", {})[0], 200)

    def test_genre_decade_tag_filters_combine(self):
        _, page = get(self.fx, "/api/v1/discover/movies?genre=35&primaryReleaseDateGte=1920-01-01"
                               "&primaryReleaseDateLte=1929-12-31&keywords=10051,10123")
        self.assertEqual(sorted(r["title"] for r in page["results"]),
                         ["Sherlock Jr.", "The General", "The Kid"])

    def test_a_pipe_in_keywords_or_genre_matches_any_id_and_a_comma_needs_every_one(self):
        ids = lambda q: {r["id"] for r in get(self.fx, "/api/v1/discover/movies?" + q)[1]["results"]}
        both, heist, true_story = ids("keywords=10051,4379"), ids("keywords=10051"), ids("keywords=4379")
        either = ids("keywords=10051|4379")
        self.assertTrue(heist and true_story and both < heist | true_story)
        self.assertEqual(either, heist | true_story)
        self.assertEqual(both, heist & true_story)
        _, page = get(self.fx, "/api/v1/discover/movies?keywords=10051|4379")
        self.assertEqual(page["keywords"], [], "Seerr names only comma-separated ids")

    def test_the_runtime_and_vote_floors_apply_to_titles_that_carry_them(self):
        first = self.fx.titles[0]
        first["runtime"] = 50
        _, page = get(self.fx, "/api/v1/discover/movies?withRuntimeGte=70&voteCountGte=200")
        titles = {r["title"] for r in page["results"]}
        self.assertNotIn(first["title"], titles)
        self.assertTrue(all(r["voteCount"] >= 200 for r in page["results"]))
        total = lambda floor: get(self.fx, f"/api/v1/discover/movies?voteCountGte={floor}")[1]["totalResults"]
        self.assertEqual(total(100) - total(200), len(mock_seerr.LOW_VOTES), "the movies under 200 votes")

    def test_filtered_paging_reports_the_whole_match_count(self):
        self.fx.browse_page_size = 3
        path = ("/api/v1/discover/movies?genre=35&primaryReleaseDateGte=1920-01-01"
                "&primaryReleaseDateLte=1929-12-31&sortBy=popularity.desc")
        _, first = get(self.fx, path + "&page=1")
        _, second = get(self.fx, path + "&page=2")
        self.assertEqual((first["totalResults"], second["totalResults"]), (4, 4))
        self.assertEqual((first["totalPages"], second["totalPages"]), (2, 2))
        self.assertEqual([r["title"] for r in first["results"]], ["The General", "Sherlock Jr.", "The Kid"])
        self.assertEqual([r["title"] for r in second["results"]], ["Safety Last!"])
        _, shelf = get(self.fx, "/api/v1/discover/movies?page=1")
        self.assertEqual(len(shelf["results"]), mock_seerr.PAGE)

    def test_search_keyword_returns_ids_and_names(self):
        _, page = get(self.fx, "/api/v1/search/keyword?query=HEI&page=1")
        self.assertEqual(page["results"], [{"id": 10051, "name": "heist"}])
        self.assertEqual((page["page"], page["total_pages"], page["total_results"]), (1, 1, 1))

    def test_download_is_matched_by_exact_ids(self):
        movie = next(t for t in self.fx.titles if t["title"] == "Tears of Steel")
        _, detail = get(self.fx, f"/api/v1/movie/{movie['tmdb']}")
        self.assertEqual(detail["mediaInfo"]["downloadStatus"][0]["status"], "downloading")
        radarr = {"X-Api-Key": mock_seerr.RADARR_KEY}
        _, found = get(self.fx, f"/api/v3/movie?tmdbId={movie['tmdb']}", radarr)
        _, queue = get(self.fx, f"/api/v3/queue/details?movieId={found[0]['id']}", radarr)
        self.assertEqual(queue[0]["size"] - queue[0]["sizeleft"], 2_976_000_000)
        self.assertEqual(get(self.fx, "/api/v3/queue", {})[0], 401)

    def _rpc(self, method, headers=None):
        auth = base64.b64encode(f"{mock_seerr.NZBGET_USER}:{mock_seerr.NZBGET_PASS}".encode()).decode()
        headers = {"Authorization": f"Basic {auth}"} if headers is None else headers
        body = json.dumps({"method": method, "params": [], "id": 1}).encode()
        status, _, data, *_ = self.fx.handle("POST", "/jsonrpc", {}, headers, body)
        return status, data

    def test_nzbget_wants_its_login_and_names_downloads_by_the_id_the_arrs_hold(self):
        self.assertEqual(self._rpc("listgroups", {})[0], 401)
        self.assertEqual(self._rpc("listgroups", {"Authorization": "Basic Zm9vOmJhcg=="})[0], 401)
        status, data = self._rpc("listgroups")
        self.assertEqual(status, 200)
        groups = {next(p["Value"] for p in g["Parameters"] if p["Name"] == "drone"): g for g in json.loads(data)["result"]}
        radarr = {"X-Api-Key": mock_seerr.RADARR_KEY}
        movie = next(t for t in self.fx.titles if t["title"] == "Tears of Steel")
        _, found = get(self.fx, f"/api/v3/movie?tmdbId={movie['tmdb']}", radarr)
        _, queue = get(self.fx, f"/api/v3/queue/details?movieId={found[0]['id']}", radarr)
        group = groups[queue[0]["downloadId"]]
        self.assertEqual((group["FileSizeLo"], group["RemainingSizeLo"]), (queue[0]["size"] & 0xFFFFFFFF, queue[0]["sizeleft"] & 0xFFFFFFFF))
        self.assertEqual(group["ActiveDownloads"], 1)
        self.assertEqual({g["ActiveDownloads"] for k, g in groups.items() if k != queue[0]["downloadId"]}, {0})

    def test_nzbget_rate_gives_the_arrs_time_left(self):
        _, data = self._rpc("status")
        rate = json.loads(data)["result"]["DownloadRateLo"]
        left = 1_824_000_000
        self.assertAlmostEqual(left / rate, 17 * 60 + 42, delta=1)
        self.assertEqual(json.loads(self._rpc("version")[1])["result"], "24.4")

    def _id(self, kind, title):
        return next(t["tmdb"] for t in self.fx.titles if t["kind"] == kind and t["title"] == title)

    def test_vote_average_floor_and_vote_count_sort(self):
        _, page = get(self.fx, "/api/v1/discover/movies?voteAverageGte=7.5&sortBy=vote_count.desc")
        rows = page["results"]
        self.assertTrue(rows and all(r["voteAverage"] >= 7.5 for r in rows))
        self.assertEqual([r["voteCount"] for r in rows], sorted((r["voteCount"] for r in rows), reverse=True))
        _, low = get(self.fx, "/api/v1/discover/movies?voteAverageGte=5.5&sortBy=vote_average.asc")
        self.assertEqual(low["totalResults"], 27)

    def test_catalogue_spread_and_second_page(self):
        movies = [t for t in self.fx.titles if t["kind"] == "movie"]
        self.assertEqual(sorted(t["title"] for t in movies if t["vote_count"] < 300), sorted(mock_seerr.LOW_VOTES))
        self.assertEqual((min(t["vote_average"] for t in movies), max(t["vote_average"] for t in movies)), (5.5, 8.5))
        self.assertEqual(len({t["vote_count"] for t in movies}), len(movies))
        self.fx.browse_page_size = 14
        _, page = get(self.fx, "/api/v1/discover/movies?voteCountGte=300&voteAverageGte=7&sortBy=popularity.desc")
        self.assertGreaterEqual(page["totalPages"], 2)
        self.assertEqual(len(page["results"]), 14)
        _, shelf = get(self.fx, "/api/v1/discover/movies?voteCountGte=300")
        self.assertGreaterEqual(len(shelf["results"]), 20)

    def test_ratings_combined_and_gaps(self):
        _, r = get(self.fx, f"/api/v1/movie/{self._id('movie', 'Sintel')}/ratingscombined")
        self.assertEqual((r["rt"]["criticsScore"], r["rt"]["criticsRating"], r["imdb"]["criticsScore"]),
                         (80, "Fresh", 7.1))
        self.assertEqual(get(self.fx, f"/api/v1/movie/{self._id(*mock_seerr.NO_SCORES)}/ratingscombined"), (200, {}))
        self.assertEqual(get(self.fx, f"/api/v1/movie/{self._id(*mock_seerr.NO_SCORES_404)}/ratingscombined")[0], 404)

    def test_tv_ratings_are_rt_only(self):
        _, r = get(self.fx, f"/api/v1/tv/{self._id('tv', 'Hubblecast')}/ratings")
        self.assertEqual(set(r), {"title", "year", "url", "criticsRating", "criticsScore",
                                  "audienceRating", "audienceScore"})

    def test_detail_keywords(self):
        _, d = get(self.fx, f"/api/v1/movie/{self._id('movie', 'Spring')}")
        self.assertEqual([k["id"] for k in d["keywords"]], [10051, 9728])
        _, tv = get(self.fx, f"/api/v1/tv/{self._id('tv', 'Caminandes')}")
        self.assertTrue(2 <= len(tv["keywords"]) <= 5)
        _, none = get(self.fx, f"/api/v1/movie/{self._id(*mock_seerr.NO_KEYWORDS)}")
        self.assertNotIn("keywords", none)


if __name__ == "__main__":
    unittest.main()
