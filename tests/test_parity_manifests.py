import copy
import importlib.util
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
            for evidence in row["protocol_evidence"] + row["auth_evidence"]:
                self.assertIn(evidence["symbol"], (SNAPSHOT / evidence["source"]).read_text(errors="ignore"))
            for capability in row["capability_evidence"]:
                for evidence in capability["evidence"]:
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


    def test_contract_validator_rejects_every_parity_corruption_mode(self):
        spec = importlib.util.spec_from_file_location("generate_inventory", ROOT / "tests/parity/generate_inventory.py")
        generator = importlib.util.module_from_spec(spec); spec.loader.exec_module(generator)
        inventory = self.generated("sonarr-inventory.json")["items"]
        mappings = self.generated("ultrasonic-mapping.json")["mappings"]
        contracts = self.generated("provider-contracts.json")
        self.assertEqual([], generator.validate_generated(contracts["providers"], contracts["batches"], inventory, mappings))
        cases = [
            ("missing mapping", lambda items, rows, batches, providers: rows.pop()),
            ("duplicate mapping", lambda items, rows, batches, providers: rows.append(copy.deepcopy(rows[0]))),
            ("stale mapping", lambda items, rows, batches, providers: rows.__setitem__(0, {**rows[0], "inventory_id": "stale"})),
            ("alias mapping", lambda items, rows, batches, providers: rows[0].__setitem__("alias", "legacy")),
            ("unproven mapping", lambda items, rows, batches, providers: rows[0].__setitem__("evidence", {})),
            ("missing fixture", lambda items, rows, batches, providers: providers[0].__setitem__("fixture", "tests/parity/fixtures/missing.json")),
            ("duplicate provider", lambda items, rows, batches, providers: providers.append(copy.deepcopy(providers[0]))),
            ("stale contract", lambda items, rows, batches, providers: providers[0].__setitem__("source", "missing.cs")),
            ("unproven contract", lambda items, rows, batches, providers: providers[0].__setitem__("auth", "invented")),
            ("duplicate batch member", lambda items, rows, batches, providers: batches[0]["members"].append(batches[0]["members"][0])),
            ("batch size", lambda items, rows, batches, providers: batches[0].__setitem__("members", batches[0]["members"] * 6)),
            ("stale batch fixture", lambda items, rows, batches, providers: batches[0].__setitem__("fixture_globs", [])),
        ]
        for name, corrupt in cases:
            with self.subTest(name=name):
                items, rows, batches, providers = copy.deepcopy(inventory), copy.deepcopy(mappings), copy.deepcopy(contracts["batches"]), copy.deepcopy(contracts["providers"])
                corrupt(items, rows, batches, providers)
                self.assertTrue(generator.validate_generated(providers, batches, items, rows), name)

    def test_e2e_compose_validator_rejects_pins_health_ports_volumes_and_services(self):
        spec = importlib.util.spec_from_file_location("validate_compose", ROOT / "tests/e2e/validate_compose.py")
        validator = importlib.util.module_from_spec(spec); spec.loader.exec_module(validator)
        compose = (ROOT / "tests/e2e/docker-compose.yml").read_text(); lock = (ROOT / "tests/e2e/images.lock").read_text()
        self.assertEqual([], validator.validate_compose(compose, lock))
        corruptions = [
            ("image", compose.replace("@sha256:", ":", 1)),
            ("healthcheck", compose.replace("    healthcheck:", "    removed-healthcheck:", 1)),
            ("fixed port", compose.replace("19001:8080", "0:8080", 1)),
            ("named volume", compose.replace("qbittorrent-data:/config", "/tmp:/config", 1)),
            ("service", compose.replace("  sabnzbd:\n", "  unsupported:\n", 1)),
        ]
        for name, corrupted in corruptions:
            with self.subTest(name=name): self.assertTrue(validator.validate_compose(corrupted, lock))


if __name__ == "__main__":
    unittest.main()
