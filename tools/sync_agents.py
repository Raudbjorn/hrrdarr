#!/usr/bin/env python3
"""Render and validate Ultrasonic's canonical harness-agent registry."""

from __future__ import annotations

import argparse
from fnmatch import fnmatchcase
import json
import sys
from pathlib import Path
from string import Template
from typing import Any

ROOT = Path(__file__).resolve().parents[1]
REGISTRY_PATH = ROOT / "agents" / "registry.json"
TEMPLATE_DIR = ROOT / "agents" / "templates"
FIXTURE_PATH = ROOT / "tests" / "fixtures" / "agents" / "registry.json"
PARENT_OWNED_PATHS = (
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
)
CANONICAL_ROLES = (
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
)
ENTRY_FIELDS = frozenset((
    "name", "description", "dependencies", "owns", "tools", "role", "context",
    "responsibilities", "key_files", "constraints", "success_criteria", "handoff",
))
TEXT_FIELDS = frozenset(("name", "description", "role"))
LIST_FIELDS = ENTRY_FIELDS - TEXT_FIELDS
CLEAN_ROOM_CONSTRAINT = (
    "Sonarr source is requirements and behavior reference only; never port C# logic directly."
)


class RegistryError(ValueError):
    """A canonical registry invariant was violated."""


def load_registry(path: Path = REGISTRY_PATH) -> dict[str, Any]:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError as error:
        raise RegistryError(f"missing canonical registry: {path.relative_to(ROOT)}") from error
    except json.JSONDecodeError as error:
        raise RegistryError(f"invalid JSON in {path.relative_to(ROOT)}: {error}") from error
    if not isinstance(data, dict) or set(data) != {"version", "agents"}:
        raise RegistryError("registry must contain exactly version and agents")
    if data["version"] != 1:
        raise RegistryError("registry version must be 1")
    if not isinstance(data["agents"], list):
        raise RegistryError("registry agents must be a list")
    return data


def _require_string(value: Any, field: str, role: str) -> None:
    if not isinstance(value, str) or not value.strip():
        raise RegistryError(f"{role}: {field} must be a non-empty string")


def _require_strings(value: Any, field: str, role: str, *, nonempty: bool = True) -> None:
    if not isinstance(value, list) or (nonempty and not value):
        requirement = "a non-empty list" if nonempty else "a list"
        raise RegistryError(f"{role}: {field} must be {requirement}")
    for item in value:
        _require_string(item, field, role)

def _supported_ownership_pattern(pattern: str) -> bool:
    if any(character in pattern for character in "?[]"):
        return False
    return "*" not in pattern or pattern == "tests/*.rs" or (
        pattern.endswith("/**") and pattern.count("*") == 2
    )


def _glob_matches(pattern: str, path: str) -> bool:
    pattern_parts = pattern.split("/")
    path_parts = path.split("/")

    def matches(pattern_index: int, path_index: int) -> bool:
        if pattern_index == len(pattern_parts):
            return path_index == len(path_parts)
        pattern_part = pattern_parts[pattern_index]
        if pattern_part == "**":
            return any(matches(pattern_index + 1, index) for index in range(path_index, len(path_parts) + 1))
        return (
            path_index < len(path_parts)
            and fnmatchcase(path_parts[path_index], pattern_part)
            and matches(pattern_index + 1, path_index + 1)
        )

    return matches(0, 0)


def _glob_samples(pattern: str) -> set[str]:
    paths = [()]
    for pattern_part in pattern.split("/"):
        if pattern_part == "**":
            variants = ((), ("owned",), ("owned.rs",), ("owned", "item.rs"))
        elif "*" in pattern_part:
            variants = (("owned",), ("owned.rs",))
        else:
            variants = ((pattern_part,),)
        paths = [path + variant for path in paths for variant in variants]
    return {"/".join(path) for path in paths}


def _globs_overlap(left: str, right: str) -> bool:
    return any(
        _glob_matches(right, path) for path in _glob_samples(left)
    ) or any(_glob_matches(left, path) for path in _glob_samples(right))


def validate_registry(data: dict[str, Any]) -> list[dict[str, Any]]:
    agents = data["agents"]
    if len(agents) != len(CANONICAL_ROLES):
        raise RegistryError(f"registry must contain exactly {len(CANONICAL_ROLES)} roles")

    by_name: dict[str, dict[str, Any]] = {}
    for entry in agents:
        if not isinstance(entry, dict):
            raise RegistryError("every agent entry must be an object")
        name = entry.get("name", "<unnamed>")
        if set(entry) != ENTRY_FIELDS:
            missing = sorted(ENTRY_FIELDS - set(entry))
            extra = sorted(set(entry) - ENTRY_FIELDS)
            raise RegistryError(f"{name}: fields must be exact; missing={missing}, extra={extra}")
        for field in TEXT_FIELDS:
            _require_string(entry[field], field, name)
        for field in LIST_FIELDS:
            _require_strings(entry[field], field, name, nonempty=field != "dependencies")
        if CLEAN_ROOM_CONSTRAINT not in entry["constraints"]:
            raise RegistryError(f"{name}: missing clean-room constraint")
        if entry["name"] in by_name:
            raise RegistryError(f"duplicate role: {entry['name']}")
        by_name[entry["name"]] = entry

    names = set(by_name)
    expected = set(CANONICAL_ROLES)
    if names != expected:
        aliases = sorted(names - expected)
        missing = sorted(expected - names)
        raise RegistryError(f"canonical roles required; missing={missing}, aliases={aliases}")

    for role, entry in by_name.items():
        dependencies = entry["dependencies"]
        if len(dependencies) != len(set(dependencies)):
            raise RegistryError(f"{role}: duplicate dependency")
        unknown = sorted(set(dependencies) - names)
        if unknown:
            raise RegistryError(f"{role}: unknown dependencies: {unknown}")
        if role in dependencies:
            raise RegistryError(f"{role}: may not depend on itself")

    states: dict[str, int] = {}

    def visit(role: str) -> None:
        state = states.get(role, 0)
        if state == 1:
            raise RegistryError(f"dependency cycle includes {role}")
        if state == 2:
            return
        states[role] = 1
        for dependency in by_name[role]["dependencies"]:
            visit(dependency)
        states[role] = 2

    for role in CANONICAL_ROLES:
        visit(role)

    claimed: list[tuple[str, str]] = []
    for role in CANONICAL_ROLES:
        for pattern in by_name[role]["owns"]:
            if not _supported_ownership_pattern(pattern):
                raise RegistryError(f"{role}: unsupported owns glob: {pattern}")
            for parent_path in PARENT_OWNED_PATHS:
                if _globs_overlap(pattern, parent_path):
                    raise RegistryError(
                        f"parent-owned path claimed: {role}:{pattern} overlaps {parent_path}"
                    )
            for other_role, other_pattern in claimed:
                if _globs_overlap(pattern, other_pattern):
                    raise RegistryError(
                        f"ownership overlap: {role}:{pattern} and {other_role}:{other_pattern}"
                    )
            claimed.append((role, pattern))
    return [by_name[role] for role in CANONICAL_ROLES]


def _template(name: str) -> Template:
    return Template((TEMPLATE_DIR / name).read_text(encoding="utf-8"))


def _markdown_list(items: list[str]) -> str:
    return "\n".join(f"- {item}" for item in items)


def _yaml_scalar(value: str) -> str:
    return json.dumps(value, ensure_ascii=False)


def _yaml_list(items: list[str], indent: int) -> str:
    prefix = " " * indent
    return "\n".join(f"{prefix}- {_yaml_scalar(item)}" for item in items) if items else f"{prefix}[]"


def _render_agent_summary(entry: dict[str, Any]) -> str:
    dependencies = ", ".join(entry["dependencies"]) or "none"
    parts = [
        f"## {entry['name']}",
        "",
        f"**Description:** {entry['description']}",
        "",
        f"**Dependencies:** {dependencies}",
        "",
        "### Owns",
        _markdown_list(entry["owns"]),
        "",
        "### Tools",
        _markdown_list(entry["tools"]),
    ]
    for heading, field in (
        ("Role", "role"), ("Context", "context"), ("Responsibilities", "responsibilities"),
        ("Key Files", "key_files"), ("Constraints", "constraints"),
        ("Success Criteria", "success_criteria"), ("Handoff", "handoff"),
    ):
        value = entry[field]
        parts.extend(("", f"### {heading}", value if isinstance(value, str) else _markdown_list(value)))
    return "\n".join(parts)


def _render_claude(entry: dict[str, Any], template: Template) -> str:
    values: dict[str, str] = {
        "name": entry["name"], "description": entry["description"],
        "tools": ", ".join(entry["tools"]), "role": entry["role"],
    }
    for field in ("dependencies", "owns", "context", "responsibilities", "key_files", "constraints", "success_criteria", "handoff"):
        values[field] = _markdown_list(entry[field]) if entry[field] else "- none"
    return template.substitute(values)


def _render_omp(entry: dict[str, Any], template: Template) -> str:
    values = {"name": _yaml_scalar(entry["name"]), "description": _yaml_scalar(entry["description"]), "role": _yaml_scalar(entry["role"])}
    for field, indent in (("tools", 2), ("context", 4), ("responsibilities", 4),
                          ("key_files", 4), ("constraints", 4), ("success_criteria", 4),
                          ("handoff", 4)):
        values[field] = _yaml_list(entry[field], indent)
    for field in ("dependencies", "owns"):
        values[field] = f"{field}: []" if not entry[field] else f"{field}:\n" + _yaml_list(entry[field], 2)
    return template.substitute(values)


def _render_omp_registry(agents: list[dict[str, Any]]) -> str:
    lines = [
        'version: "1.0"',
        'description: "Generated canonical registry for Ultrasonic harness agents."',
        "agents:",
    ]
    for entry in agents:
        lines.extend((
            f"  - name: {_yaml_scalar(entry['name'])}",
            f"    description: {_yaml_scalar(entry['description'])}",
            f"    file: {_yaml_scalar(entry['name'] + '.yaml')}",
            "    dependencies:", _yaml_list(entry["dependencies"], 6),
            "    owns:", _yaml_list(entry["owns"], 6),
            "    tools:", _yaml_list(entry["tools"], 6),
            "    prompt:",
            f"      role: {_yaml_scalar(entry['role'])}",
        ))
        for field in ("context", "responsibilities", "key_files", "constraints", "success_criteria", "handoff"):
            lines.extend((f"      {field}:", _yaml_list(entry[field], 8)))
    return "\n".join(lines) + "\n"
def _render_fixture(agents: list[dict[str, Any]]) -> str:
    return json.dumps({"version": 1, "agents": agents}, indent=2, ensure_ascii=False) + "\n"


def expected_outputs(agents: list[dict[str, Any]]) -> dict[Path, str]:
    agents_template = _template("agents-md.txt")
    summaries = "\n\n".join(_render_agent_summary(entry) for entry in agents)
    outputs = {
        FIXTURE_PATH: _render_fixture(agents),
        ROOT / "AGENTS.md": agents_template.substitute(title="Ultrasonic Agents for Codex", agents=summaries),
        ROOT / ".claude" / "AGENTS.md": agents_template.substitute(title="Ultrasonic Agents for Claude Code", agents=summaries),
        ROOT / ".omp" / "agents" / "registry.yaml": _render_omp_registry(agents),
    }
    claude_template = _template("claude-md.txt")
    omp_template = _template("omp-yaml.txt")
    for entry in agents:
        outputs[ROOT / ".claude" / "agents" / f"{entry['name']}.md"] = _render_claude(entry, claude_template)
        outputs[ROOT / ".omp" / "agents" / f"{entry['name']}.yaml"] = _render_omp(entry, omp_template)
    return outputs


def _unexpected_definition_paths(agents: list[dict[str, Any]]) -> list[Path]:
    expected_names = {entry["name"] for entry in agents}
    unexpected: list[Path] = []
    for directory, suffix in ((ROOT / ".claude" / "agents", ".md"), (ROOT / ".omp" / "agents", ".yaml")):
        if not directory.exists():
            continue
        for path in directory.glob(f"*{suffix}"):
            if path.stem not in expected_names and not (directory.name == "agents" and path.name == "registry.yaml"):
                unexpected.append(path)
    return sorted(unexpected)


def write_outputs(outputs: dict[Path, str], agents: list[dict[str, Any]]) -> None:
    for path, content in outputs.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
    for path in _unexpected_definition_paths(agents):
        path.unlink()


def check_outputs(outputs: dict[Path, str], agents: list[dict[str, Any]]) -> list[str]:
    errors: list[str] = []
    for path, expected in outputs.items():
        relative = path.relative_to(ROOT)
        if not path.exists():
            errors.append(f"missing generated output: {relative}")
        elif path.read_bytes() != expected.encode("utf-8"):
            errors.append(f"stale generated output: {relative}")
    for path in _unexpected_definition_paths(agents):
        errors.append(f"unexpected alias definition: {path.relative_to(ROOT)}")
    return errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--write", action="store_true", help="write deterministic generated outputs")
    action.add_argument("--check", action="store_true", help="validate registry and byte-compare outputs")
    args = parser.parse_args(argv)
    try:
        agents = validate_registry(load_registry())
        outputs = expected_outputs(agents)
        if args.write:
            write_outputs(outputs, agents)
            print(f"wrote {len(outputs)} generated registry outputs")
            return 0
        errors = check_outputs(outputs, agents)
        if errors:
            raise RegistryError("\n".join(errors))
    except (OSError, KeyError, RegistryError) as error:
        print(f"sync_agents: {error}", file=sys.stderr)
        return 1
    print("agent registry and generated outputs are current")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
