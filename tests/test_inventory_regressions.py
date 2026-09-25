from __future__ import annotations

import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
GENERATOR = ROOT / "tests/parity/generate_inventory.py"


def load_generator():
    spec = importlib.util.spec_from_file_location("generate_inventory", GENERATOR)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


class InventoryRegressionTests(unittest.TestCase):
    def test_table_mapping_accepts_qualified_generic_models(self):
        generator = load_generator()
        source = 'Mapper.Entity<Ultrasonic.Tags.AutoTagging<Rule>>("auto_tagging")'
        self.assertEqual(
            [("Ultrasonic.Tags.AutoTagging<Rule>", "auto_tagging")],
            generator.TABLE.findall(source),
        )

    def test_route_inventory_preserves_head_operations(self):
        generator = load_generator()
        with tempfile.TemporaryDirectory() as directory:
            snapshot = Path(directory)
            for version in ("V3", "V5"):
                authority = snapshot / f"src/Sonarr.Api.{version}/openapi.json"
                authority.parent.mkdir(parents=True, exist_ok=True)
                authority.write_text(json.dumps({"paths": {"/ping": {"head": {"operationId": "Ping"}}}}))
            controller = snapshot / "src/Sonarr.Http/PingController.cs"
            controller.parent.mkdir(parents=True, exist_ok=True)
            controller.write_text('[HttpHead("/ping")] public class PingController {}')
            original = generator.SNAPSHOT
            generator.SNAPSHOT = snapshot
            try:
                routes = generator.route_items()
            finally:
                generator.SNAPSHOT = original
        self.assertEqual(["head"], routes[0]["methods"])
        self.assertEqual("route:api:/ping", routes[0]["id"])
        self.assertTrue(any(route["id"] == "route:http:head:/ping" for route in routes))

    def test_check_uses_committed_artifacts_when_source_is_unavailable(self):
        result = subprocess.run(
            [sys.executable, str(GENERATOR), "--check"],
            cwd=ROOT,
            env=os.environ | {"SONARR_SNAPSHOT": str(ROOT / "missing-snapshot")},
            capture_output=True,
            text=True,
        )
        self.assertEqual(0, result.returncode, result.stderr)

    def test_mapping_validator_rejects_unknown_owners_statuses_symbols_and_tests(self):
        generator = load_generator()
        item = {"id": "table:auto-tagging", "kind": "table", "source": "src/TableMapping.cs", "symbol": "AutoTagging"}
        mapping = {
            "inventory_id": item["id"],
            "owner": "unknown-owner",
            "status": "invented",
            "ultrasonic_symbol": "",
            "test": "missing::test",
        }
        errors = generator.validate_mappings([item], [mapping])
        self.assertIn("invalid mapping owner", errors)
        self.assertFalse(generator.named_test_exists("parity_surface::manifest"))
        self.assertIn("invalid mapping status", errors)
        self.assertIn("empty ultrasonic symbol", errors)
        self.assertIn("unresolved mapping test", errors)


if __name__ == "__main__":
    unittest.main()
