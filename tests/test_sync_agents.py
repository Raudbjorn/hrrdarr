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
PROMPT_SECTIONS = (
    ("Context", "context"),
    ("Responsibilities", "responsibilities"),
    ("Key Files", "key_files"),
    ("Constraints", "constraints"),
    ("Success Criteria", "success_criteria"),
    ("Handoff", "handoff"),
)


def markdown_section(surface: str, heading: str) -> list[str]:
    marker = f"### {heading}\n"
    _, found, remainder = surface.partition(marker)
    assert found, heading
    return [line[2:] for line in remainder.split("\n### ", 1)[0].splitlines() if line.startswith("- ")]


def claude_section(surface: str, heading: str) -> list[str]:
    marker = f"## {heading}\n"
    _, found, remainder = surface.partition(marker)
    assert found, heading
    return [line[2:] for line in remainder.split("\n## ", 1)[0].splitlines() if line.startswith("- ")]


def yaml_list_section(surface: str, heading: str, indent: int) -> list[str]:
    marker = " " * indent + f"{heading}:"
    lines = surface.splitlines()
    if marker not in lines:
        assert marker + " []" in lines, heading
        return []
    index = lines.index(marker)
    item_prefix = " " * (indent + 2) + "- "
    items = []
    for line in lines[index + 1:]:
        if line.startswith(item_prefix):
            items.append(json.loads(line[len(item_prefix):]))
        elif line and len(line) - len(line.lstrip()) <= indent:
            break
    return items


def yaml_scalar(surface: str, key: str, indent: int = 0) -> str:
    prefixes = (" " * indent + f"{key}: ", " " * indent + f"- {key}: ")
    line = next(line for line in surface.splitlines() if line.startswith(prefixes))
    prefix = next(prefix for prefix in prefixes if line.startswith(prefix))
    return json.loads(line[len(prefix):])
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
    def test_every_canonical_field_is_rendered_in_its_own_section(self) -> None:
        registry = json.loads(REGISTRY.read_text(encoding="utf-8"))
        root_agents = (ROOT / "AGENTS.md").read_text(encoding="utf-8")
        claude_agents = (ROOT / ".claude" / "AGENTS.md").read_text(encoding="utf-8")
        omp_registry = (ROOT / ".omp" / "agents" / "registry.yaml").read_text(encoding="utf-8")
        for entry in registry["agents"]:
            role = entry["name"]
            root_block = markdown_role_block(root_agents, role)
            claude_block = markdown_role_block(claude_agents, role)
            claude_definition = (ROOT / ".claude" / "agents" / f"{role}.md").read_text(encoding="utf-8")
            omp_definition = (ROOT / ".omp" / "agents" / f"{role}.yaml").read_text(encoding="utf-8")
            omp_registry_block = omp_registry_role_block(omp_registry, role)

            dependencies = entry["dependencies"] or ["none"]
            self.assertTrue(root_block.startswith(
                f"## {role}\n\n**Description:** {entry['description']}\n\n**Dependencies:** {', '.join(dependencies)}\n\n### Owns\n"
            ))
            self.assertTrue(claude_block.startswith(
                f"## {role}\n\n**Description:** {entry['description']}\n\n**Dependencies:** {', '.join(dependencies)}\n\n### Owns\n"
            ))
            self.assertTrue(claude_definition.startswith(
                f"---\nname: {role}\ndescription: {entry['description']}\ntools: {', '.join(entry['tools'])}\n---\n"
            ))
            self.assertEqual(yaml_scalar(omp_definition, "name"), role)
            self.assertEqual(yaml_scalar(omp_definition, "description"), entry["description"])
            self.assertEqual(yaml_scalar(omp_registry_block, "name", 2), role)
            self.assertEqual(yaml_scalar(omp_registry_block, "description", 4), entry["description"])

            expected_dependencies = entry["dependencies"]
            expected_owns = entry["owns"]
            expected_tools = entry["tools"]
            for surface, section in ((root_block, markdown_section), (claude_block, markdown_section)):
                dependencies = entry["dependencies"] or ["none"]
                self.assertEqual(section(surface, "Owns"), expected_owns, (role, "owns"))
                self.assertEqual(section(surface, "Tools"), expected_tools, (role, "tools"))
                self.assertIn(f"**Dependencies:** {', '.join(dependencies)}", surface, (role, "dependencies"))
            self.assertEqual(claude_section(claude_definition, "Dependencies"), expected_dependencies or ["none"])
            self.assertEqual(claude_section(claude_definition, "Owns"), expected_owns)
            self.assertEqual(yaml_list_section(omp_definition, "dependencies", 0), expected_dependencies)
            self.assertEqual(yaml_list_section(omp_definition, "owns", 0), expected_owns)
            self.assertEqual(yaml_list_section(omp_definition, "tools", 0), expected_tools)
            self.assertEqual(yaml_list_section(omp_registry_block, "dependencies", 4), expected_dependencies)
            self.assertEqual(yaml_list_section(omp_registry_block, "owns", 4), expected_owns)
            self.assertEqual(yaml_list_section(omp_registry_block, "tools", 4), expected_tools)

            for heading, field in PROMPT_SECTIONS:
                expected = entry[field]
                for surface, section in ((root_block, markdown_section), (claude_block, markdown_section), (claude_definition, claude_section)):
                    self.assertEqual(section(surface, heading), expected, (role, heading))
                self.assertEqual(yaml_list_section(omp_definition, field, 2), expected, (role, field))
                self.assertEqual(yaml_list_section(omp_registry_block, field, 6), expected, (role, field))
            self.assertIn(f"### Role\n{entry['role']}\n", root_block)
            self.assertIn(f"### Role\n{entry['role']}\n", claude_block)
            self.assertEqual(claude_definition.split("\n# ", 1)[1].split("\n## ", 1)[0].strip(), entry["role"])
            self.assertEqual(yaml_scalar(omp_definition, "role", 2), entry["role"])
            self.assertEqual(yaml_scalar(omp_registry_block, "role", 6), entry["role"])

    def test_testing_verification_owns_plan_test_targets_without_shared_manifests(self) -> None:
        registry = json.loads(REGISTRY.read_text(encoding="utf-8"))
        testing_entry = next(entry for entry in registry["agents"] if entry["name"] == "testing-verification")
        self.assertEqual(
            testing_entry["owns"],
            [
                "tests/contracts/**",
                "tests/fixtures/providers/**",
                "tests/fixtures/commands/**",
                "tests/fixtures/domain/**",
                "tests/*.rs",
                "tests/e2e/**",
            ],
        )
        self.assertEqual(testing_entry["key_files"][-2:], ["tests/*.rs", "tests/e2e/**"])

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
        for pattern in ("scratch/bar*", "scratch/*baz", "scratch/file?", "scratch/file[ab]"):
            with self.subTest(pattern=pattern):
                unsupported_glob = json.loads(json.dumps(registry))
                unsupported_glob["agents"][0]["owns"] = [pattern]
                with self.assertRaisesRegex(sync_agents.RegistryError, "unsupported owns glob"):
                    sync_agents.validate_registry(unsupported_glob)

        for parent_path in (
            "AGENTS.md",
            "agents/registry.json",
            "agents/templates/**",
            ".claude/AGENTS.md",
            ".claude/agents/**",
            ".omp/agents/**",
            "tools/sync_agents.py",
            "tests/test_sync_agents.py",
            "tests/fixtures/agents/**",
            "tests/parity/**",
            "src/app.rs",
            "src/api/mod.rs",
            "src/providers/registry.rs",
            "src/main.rs",
            "src/lib.rs",
            "src/providers/mod.rs",
            "src/db/migrations.rs",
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
