from __future__ import annotations

import json
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


class ProviderFixtureTests(unittest.TestCase):
    def test_each_provider_fixture_is_an_executable_protocol_case(self):
        providers = json.loads((ROOT / "tests/parity/provider-contracts.json").read_text())["providers"]
        paths = set()
        for provider in providers:
            with self.subTest(provider=provider["id"]):
                fixture = json.loads((ROOT / provider["fixture"]).read_text())
                self.assertEqual(provider["id"], fixture["provider"])
                self.assertNotIn("synthetic", fixture)
                self.assertEqual(provider["public_protocol"], fixture["protocol"])
                self.assertIsInstance(fixture["settings"], dict)
                self.assertEqual({"transport", "method", "path", "query", "headers", "body", "encoding"}, set(fixture["request"]))
                request = fixture["request"]
                if request["transport"].startswith("smtp:"):
                    self.assertEqual(("SMTP", "DATA"), (request["method"], request["path"]))
                elif request["transport"] == "process-script":
                    self.assertEqual("EXEC", request["method"])
                else:
                    self.assertTrue(request["path"].startswith("/"))
                    paths.add(request["path"])
                self.assertEqual({"status", "body", "normalization"}, set(fixture["response"]))
                self.assertEqual(provider["capabilities"], fixture["expected"]["capabilities"])
                self.assertTrue(fixture["faults"])
                self.assertTrue(all({"name", "request", "expected_status"} <= set(fault) for fault in fixture["faults"]))
                self.assertNotIn("fixture-value", json.dumps(fixture))
        self.assertGreaterEqual(len(paths), 50)

    def test_contracts_keep_source_requirements_separate_from_rust_targets(self):
        contracts = json.loads((ROOT / "tests/parity/provider-contracts.json").read_text())
        providers = contracts["providers"]
        modules = [provider["module"] for provider in providers]
        self.assertEqual(len(modules), len(set(modules)))
        roles = {"indexer": "indexers", "download_client": "download_clients", "notification": "notifications", "import_list": "import_lists", "metadata": "metadata"}
        for provider in providers:
            self.assertTrue(provider["source"].startswith("src/") and provider["source"].endswith(".cs"))
            self.assertTrue(provider["module"].startswith(f"src/providers/{roles[provider['family']]}/"))
            self.assertTrue(provider["module"].endswith(".rs"))
        for batch in contracts["batches"]:
            self.assertLessEqual(len(batch["members"]), 5)
            self.assertEqual(len(batch["module_globs"]), len(set(batch["module_globs"])))
            self.assertTrue(all(path.startswith("src/providers/") for path in batch["module_globs"]))

    def test_public_protocol_fixtures_are_specific_not_placeholder_shapes(self):
        fixtures = {item["provider"]: item for item in (json.loads(path.read_text()) for path in (ROOT / "tests/parity/fixtures").glob("provider-*.json"))}
        self.assertEqual(72, len(fixtures))
        serialized = json.dumps(fixtures, sort_keys=True)
        self.assertNotIn("fixture.operation", serialized)
        self.assertNotIn('"SecretToken": "fixture-secret"', serialized)
        self.assertNotIn('"operation": "submit"', serialized)
        self.assertNotIn('"accepted": true, "id": "fixture-id"', serialized)
        self.assertNotIn('"accepted": true, "provider":', serialized)
        self.assertEqual({"text": "fixture-series grabbed"}, fixtures["provider:notification:slack"]["request"]["body"])
        self.assertEqual("ok", fixtures["provider:notification:slack"]["response"]["body"])
        self.assertEqual("GUI.ShowNotification", fixtures["provider:notification:xbmc"]["request"]["body"]["method"])
        self.assertNotIn("provider-", " ".join(fixture["request"]["path"] for fixture in fixtures.values()))
        qbit = fixtures["provider:download-client:qbittorrent"]
        self.assertEqual("/api/v2/torrents/add", qbit["request"]["path"])
        self.assertEqual("https://releases.example.test/fixture.torrent", qbit["request"]["body"]["urls"])
        self.assertEqual("Ok.", qbit["response"]["body"])
        sab = fixtures["provider:download-client:sabnzbd"]
        self.assertEqual("/api", sab["request"]["path"])
        self.assertEqual("addurl", sab["request"]["query"]["mode"])
        self.assertTrue(sab["response"]["body"]["status"])
        hdbits = fixtures["provider:indexer:hdbits"]
        self.assertEqual({"username", "passkey", "search", "category", "codec", "medium", "limit"}, set(hdbits["request"]["body"]))
        self.assertEqual("fixture-series", hdbits["request"]["body"]["search"])
        self.assertTrue(all(isinstance(value, int) for value in hdbits["request"]["body"]["codec"]))
        self.assertTrue(all(isinstance(value, int) for value in hdbits["request"]["body"]["medium"]))
        hadouken = fixtures["provider:download-client:hadouken"]
        self.assertEqual("/api", hadouken["request"]["path"])
        self.assertEqual("webui.addTorrent", hadouken["request"]["body"]["method"])
        flood = fixtures["provider:download-client:flood"]
        self.assertEqual("/torrents/add-urls", flood["request"]["path"])
        self.assertEqual({"urls", "tags", "destination", "start"}, set(flood["request"]["body"]))
        self.assertIn("data", hdbits["response"]["body"])
        hdbits_auth_fault = next(fault for fault in hdbits["faults"] if fault["name"] == "authentication-rejected")
        self.assertEqual("fixture-passkey", hdbits["request"]["body"]["passkey"])
        self.assertEqual("invalid-passkey", hdbits_auth_fault["request"]["body"]["passkey"])
        slack = fixtures["provider:notification:slack"]
        self.assertEqual({"text": "fixture-series grabbed"}, slack["request"]["body"])
        self.assertEqual("ok", slack["response"]["body"])
        for provider in ("provider:indexer:torznab", "provider:indexer:newznab"):
            fixture = fixtures[provider]
            self.assertEqual({"t": "tvsearch", "q": "fixture-series", "apikey": "fixture-api-key"}, fixture["request"]["query"])
            self.assertIn("<rss", fixture["response"]["body"])
            self.assertIn("xmlns:newznab=\"http://www.newznab.com/DTD/2010/feeds/attributes/\"", fixture["response"]["body"])
            self.assertIn("<enclosure url=", fixture["response"]["body"])
            self.assertIn('name=\"size\" value=\"1048576\"', fixture["response"]["body"])
            self.assertIn('name=\"seeders\" value=\"42\"', fixture["response"]["body"])
        for provider in ("provider:indexer:fanzub", "provider:indexer:iptorrents", "provider:indexer:nyaa", "provider:indexer:torrentrssindexer"):
            rss = fixtures[provider]["response"]["body"]
            self.assertNotIn("newznab.com", rss)
            self.assertIn("<enclosure url=", rss)
            self.assertIn("<pubDate>", rss)
            self.assertIn("<category>TV</category>", rss)
            if provider in {"provider:indexer:iptorrents", "provider:indexer:torrentrssindexer"}:
                self.assertEqual({}, fixtures[provider]["request"]["query"])
        nfo = fixtures["provider:metadata:metadata-nfo"]
        self.assertEqual("/media/fixture-series/tvshow.nfo", nfo["request"]["path"])
        self.assertIn("<tvshow>", nfo["request"]["body"])
        self.assertEqual({"permission-denied", "disk-full", "malformed-xml", "network-timeout", "disconnect"}, {fault["name"] for fault in nfo["faults"]})
        self.assertNotEqual(fixtures["provider:metadata:metadata-artwork"]["request"]["path"], fixtures["provider:metadata:extra-tracking"]["request"]["path"])
        extras = fixtures["provider:metadata:extra-tracking"]
        self.assertEqual("SCAN", extras["request"]["method"])
        self.assertEqual(2, len(extras["request"]["body"]["candidate_paths"]))
        self.assertEqual(["/media/fixture-series/fixture-series.en.srt"], extras["expected"]["state"]["imported_paths"])
        self.assertEqual("accepted", qbit["expected"]["state"]["queue_state"])
        self.assertNotIn("remote_id", qbit["expected"]["parsed"])
        self.assertEqual(1048576, fixtures["provider:indexer:torznab"]["expected"]["parsed"]["size_bytes"])
        self.assertEqual("trakt:1", fixtures["provider:import-list:traktlistimport"]["expected"]["parsed"]["external_id"])
        self.assertEqual("accepted", slack["expected"]["state"]["delivery_state"])
        self.assertNotIn("delivery_id", slack["expected"]["parsed"])
        self.assertEqual("fixture-message", fixtures["provider:notification:discord"]["expected"]["parsed"]["delivery_id"])
        self.assertEqual("written", nfo["expected"]["state"]["file_state"])
        for fixture in fixtures.values():
            self.assertIn("parsed", fixture["expected"])
            self.assertIn("state", fixture["expected"])
            self.assertNotEqual({"items": 1, "kind": fixture["response"]["normalization"]["content_type"]}, fixture["expected"]["parsed"])
            self.assertGreaterEqual(len(fixture["faults"]), 2)
            self.assertGreaterEqual(len({fault["name"] for fault in fixture["faults"]}), 2)
            self.assertEqual(len(fixture["faults"]), len({fault["name"] for fault in fixture["faults"]}))
            if fixture["expected"]["auth"] == "none":
                self.assertNotIn("authentication-rejected", {fault["name"] for fault in fixture["faults"]})


if __name__ == "__main__":
    unittest.main()
