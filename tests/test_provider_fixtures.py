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
        self.assertEqual(len(providers) - 2, len(paths))


if __name__ == "__main__":
    unittest.main()
