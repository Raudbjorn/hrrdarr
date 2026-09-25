import json
import os
import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SNAPSHOT = Path(os.environ.get("SONARR_SNAPSHOT", ROOT.parent.parent / ".do-no-commit/Sonarr"))


class ParityManifests(unittest.TestCase):
    def generated(self, name):
        return json.loads((ROOT / "tests/parity" / name).read_text())

    def test_generated_manifests_are_fresh_and_exhaustive(self):
        self.assertEqual(0, subprocess.run([sys.executable, "tests/parity/generate_inventory.py", "--check"], cwd=ROOT).returncode)
        providers = self.generated("provider-contracts.json")["providers"]
        counts = {family: sum(row["family"] == family for row in providers) for family in ("indexer", "download_client", "notification", "import_list")}
        self.assertEqual(counts, {"indexer": 10, "download_client": 20, "notification": 25, "import_list": 10})
        self.assertIn("provider:import-list:anilistimport", {row["id"] for row in providers})
        self.assertNotIn("provider:import-list:rssimportbase", {row["id"] for row in providers})

    def test_provider_contracts_are_specific_and_proven(self):
        contracts = self.generated("provider-contracts.json")
        seen_sources = set()
        for row in contracts["providers"]:
            self.assertNotIn(row["public_protocol"], {"http", "event-transport", "settings-defined"})
            self.assertNotEqual(row["auth"], "settings-defined")
            self.assertTrue(row["protocol_evidence"])
            self.assertTrue(row["auth_evidence"])
            self.assertTrue(row["capability_evidence"])
            self.assertTrue(row["capabilities"])
            self.assertTrue(all(not capability.startswith("implementation:") for capability in row["capabilities"]))
            self.assertEqual(len(row["config_fields"]), len({field["name"] for field in row["config_fields"]}))
            self.assertTrue((SNAPSHOT / row["source"]).is_file())
            for evidence in row["protocol_evidence"] + row["auth_evidence"] + row["capability_evidence"]:
                self.assertIn(evidence["symbol"], (SNAPSHOT / evidence["source"]).read_text(errors="ignore"))
            self.assertTrue((ROOT / row["fixture"]).is_file())
            self.assertNotIn(row["source"], seen_sources)
            seen_sources.add(row["source"])
        rows_by_id = {row["id"]: row for row in contracts["providers"]}
        self.assertIn("AccessToken", {field["name"] for field in rows_by_id["provider:import-list:traktlistimport"]["config_fields"]})
        self.assertIn("BaseUrl", {field["name"] for field in rows_by_id["provider:import-list:customimport"]["config_fields"]})
        for batch in contracts["batches"]:
            members = [row for row in contracts["providers"] if row["id"] in batch["members"]]
            self.assertLessEqual(len(members), 5)
            self.assertEqual({row["public_protocol"] for row in members}, {batch["protocol"]})
            self.assertEqual({row["auth"] for row in members}, {batch["auth"]})
            self.assertEqual(len(batch["module_globs"]), len(set(batch["module_globs"])))
            self.assertEqual(len(batch["fixture_globs"]), len(set(batch["fixture_globs"])))

    def test_every_inventory_item_has_exactly_one_named_mapping_evidence(self):
        inventory = self.generated("sonarr-inventory.json")["items"]
        mappings = self.generated("ultrasonic-mapping.json")["mappings"]
        self.assertEqual(len(inventory), len(mappings))
        self.assertEqual({item["id"] for item in inventory}, {row["inventory_id"] for row in mappings})
        for row in mappings:
            self.assertTrue(row["ultrasonic_symbol"].startswith("Ultrasonic::"))
            self.assertNotEqual(row["owner"], "testing-verification")
            self.assertTrue(row["test"].startswith("parity_surface::"))
            self.assertTrue(row["evidence"]["source"])
            self.assertTrue(row["evidence"]["symbol"])
            self.assertTrue((ROOT / row["fixture"]).is_file())


if __name__ == "__main__":
    unittest.main()
