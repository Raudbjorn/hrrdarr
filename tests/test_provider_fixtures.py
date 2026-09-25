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
                self.assertEqual({"transport", "method", "path", "query", "body"}, set(fixture["request"]))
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
        self.assertNotIn("fixture-secret", serialized)
        self.assertNotIn("provider-", " ".join(fixture["request"]["path"] for fixture in fixtures.values()))
        qbit = fixtures["provider:download-client:qbittorrent"]
        self.assertEqual("/api/v2/torrents/add", qbit["request"]["path"])
        self.assertEqual("urls", qbit["request"]["body"]["form"])
        self.assertEqual("Ok.", qbit["response"]["body"])
        sab = fixtures["provider:download-client:sabnzbd"]
        self.assertEqual("/api", sab["request"]["path"])
        self.assertEqual("addurl", sab["request"]["query"]["mode"])
        self.assertTrue(sab["response"]["body"]["status"])
        hdbits = fixtures["provider:indexer:hdbits"]
        self.assertEqual("search", hdbits["request"]["body"]["method"])
        self.assertIn("data", hdbits["response"]["body"])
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
        for fixture in fixtures.values():
            self.assertIn("parsed", fixture["expected"])
            self.assertIn("state", fixture["expected"])
            self.assertGreaterEqual(len(fixture["faults"]), 2)
            self.assertGreaterEqual(len({fault["name"] for fault in fixture["faults"]}), 2)
            self.assertEqual(len(fixture["faults"]), len({json.dumps(fault["request"], sort_keys=True) for fault in fixture["faults"]}))
            if fixture["expected"]["auth"] == "none":
                self.assertNotIn("authentication-rejected", {fault["name"] for fault in fixture["faults"]})


if __name__ == "__main__":
    unittest.main()
