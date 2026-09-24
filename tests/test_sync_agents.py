"""Focused coverage for the canonical harness-registry generator."""

from __future__ import annotations

import json
import subprocess
import sys
import unittest
from pathlib import Path
from tools import sync_agents
ROOT = Path(__file__).resolve().parents[1]
SYNC = ROOT / "tools" / "sync_agents.py"
REGISTRY = ROOT / "agents" / "registry.json"
FIXTURE = ROOT / "tests" / "fixtures" / "agents" / "registry.json"
ROLES = {
    "schema-migration",
    "provider-framework",
    "indexer-providers",
    "download-client-providers",
    "command-queue",
    "search-grab-pipeline",
    "import-pipeline",
    "ui-features",
    "notification-providers",
    "metadata-providers",
    "import-list-providers",
    "testing-verification",
}
FIELDS = {
    "name", "description", "dependencies", "owns", "tools", "role", "context",
    "responsibilities", "key_files", "constraints", "success_criteria", "handoff",
}
def canonical_values(entry: dict[str, str | list[str]]) -> list[str]:
    role = entry["role"]
    assert isinstance(role, str)
    values = [role]
    for field in (
        "context", "responsibilities", "key_files", "constraints", "success_criteria", "handoff",
    ):
        value = entry[field]
        assert isinstance(value, list)
        values.extend(value)
    return values
def markdown_role_block(surface: str, role: str) -> str:
    start = f"## {role}\n"
    _, marker, remainder = surface.partition(start)
    assert marker, role
    return marker + remainder.split("\n## ", 1)[0]


def omp_registry_role_block(surface: str, role: str) -> str:
    start = f'  - name: "{role}"\n'
    _, marker, remainder = surface.partition(start)
    assert marker, role
    return marker + remainder.split("\n  - name: ", 1)[0]


class SyncAgentsTests(unittest.TestCase):
    def test_canonical_registry_round_trips_and_generated_outputs_are_current(self) -> None:
        result = subprocess.run(
            [sys.executable, str(SYNC), "--check"],
            cwd=ROOT,
            text=True,
            capture_output=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)

        registry = json.loads(REGISTRY.read_text(encoding="utf-8"))
        fixture = json.loads(FIXTURE.read_text(encoding="utf-8"))
        self.assertEqual(registry, fixture)
        self.assertEqual({entry["name"] for entry in registry["agents"]}, ROLES)
        for entry in registry["agents"]:
            self.assertEqual(set(entry), FIELDS)
            self.assertTrue(all(entry[field] for field in FIELDS - {"dependencies"}))
        outputs = sync_agents.expected_outputs(sync_agents.validate_registry(registry))
        self.assertIn(FIXTURE, outputs)
        self.assertEqual(outputs[FIXTURE], FIXTURE.read_text(encoding="utf-8"))

        by_name = {entry["name"]: entry for entry in registry["agents"]}
        omp_registry = (ROOT / ".omp" / "agents" / "registry.yaml").read_text(encoding="utf-8")
        for role in ROLES:
            entry = by_name[role]
            definition = (ROOT / ".claude" / "agents" / f"{role}.md").read_text(encoding="utf-8")
            self.assertTrue(definition.startswith(f"---\nname: {role}\n"))
            self.assertIn("## Dependencies", definition)
            self.assertIn("## Owns", definition)
            self.assertIn("## Handoff", definition)
            self.assertIn("Sonarr source is requirements and behavior reference only", definition)

            omp_path = ROOT / ".omp" / "agents" / f"{role}.yaml"
            self.assertTrue(omp_path.is_file())
            omp_definition = omp_path.read_text(encoding="utf-8")
            self.assertIn(f'name: "{role}"', omp_definition)
            self.assertIn('version: "1.0"', omp_definition)
            self.assertIn('author: "ultrasonic-team"', omp_definition)
            self.assertIn("success_criteria:", omp_definition)
            self.assertIn("handoff:", omp_definition)
            if entry["dependencies"]:
                self.assertIn(f'- "{entry["dependencies"][0]}"', omp_definition)
            else:
                self.assertIn("dependencies: []", omp_definition)
            self.assertIn(f'file: "{role}.yaml"', omp_registry)
            if not entry["dependencies"]:
                self.assertIn(f'file: "{role}.yaml"\n    dependencies:\n      []', omp_registry)
    def test_every_canonical_value_is_rendered_on_every_applicable_surface(self) -> None:
        registry = json.loads(REGISTRY.read_text(encoding="utf-8"))
        root_agents = (ROOT / "AGENTS.md").read_text(encoding="utf-8")
        claude_agents = (ROOT / ".claude" / "AGENTS.md").read_text(encoding="utf-8")
        omp_registry = (ROOT / ".omp" / "agents" / "registry.yaml").read_text(encoding="utf-8")
        for entry in registry["agents"]:
            role = entry["name"]
            role_surfaces = [
                markdown_role_block(root_agents, role),
                markdown_role_block(claude_agents, role),
                omp_registry_role_block(omp_registry, role),
                (ROOT / ".claude" / "agents" / f"{role}.md").read_text(encoding="utf-8"),
                (ROOT / ".omp" / "agents" / f"{role}.yaml").read_text(encoding="utf-8"),
            ]
            for surface in role_surfaces:
                for value in canonical_values(entry):
                    self.assertIn(value, surface, (role, value))

    def test_validation_rejects_missing_fields_aliases_dependencies_cycles_and_overlap(self) -> None:
        registry = json.loads(REGISTRY.read_text(encoding="utf-8"))

        missing_field = json.loads(json.dumps(registry))
        del missing_field["agents"][0]["handoff"]
        with self.assertRaisesRegex(sync_agents.RegistryError, "fields must be exact"):
            sync_agents.validate_registry(missing_field)

        alias = json.loads(json.dumps(registry))
        alias["agents"][0]["name"] = "schema-migrator"
        with self.assertRaisesRegex(sync_agents.RegistryError, "canonical roles"):
            sync_agents.validate_registry(alias)

        unknown_dependency = json.loads(json.dumps(registry))
        unknown_dependency["agents"][0]["dependencies"] = ["missing-role"]
        with self.assertRaisesRegex(sync_agents.RegistryError, "unknown dependencies"):
            sync_agents.validate_registry(unknown_dependency)

        cycle = json.loads(json.dumps(registry))
        cycle["agents"][0]["dependencies"] = ["provider-framework"]
        with self.assertRaisesRegex(sync_agents.RegistryError, "dependency cycle"):
            sync_agents.validate_registry(cycle)

        overlapping_ownership = json.loads(json.dumps(registry))
        overlapping_ownership["agents"][1]["owns"] = ["src/db/models/**"]
        with self.assertRaisesRegex(sync_agents.RegistryError, "ownership overlap"):
            sync_agents.validate_registry(overlapping_ownership)
        for parent_path in (
            "tests/**",
            "tests/fixtures/agents/**",
            "agents/templates/**",
            "tests/manifests/**",
            "src/app.rs/**",
            "src/api/mod.rs/**",
            "src/providers/registry.rs/**",
            "src/main.rs/**",
            "src/lib.rs/**",
            "src/providers/mod.rs/**",
            "migrations/**",
        ):
            with self.subTest(parent_path=parent_path):
                reserved_parent_path = json.loads(json.dumps(registry))
                testing_entry = next(
                    entry for entry in reserved_parent_path["agents"]
                    if entry["name"] == "testing-verification"
                )
                testing_entry["owns"] = [parent_path]
                with self.assertRaisesRegex(sync_agents.RegistryError, "parent-owned path"):
                    sync_agents.validate_registry(reserved_parent_path)
if __name__ == "__main__":
    unittest.main()
