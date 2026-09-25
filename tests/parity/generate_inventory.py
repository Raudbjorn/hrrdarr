#!/usr/bin/env python3
"""Generate deterministic parity contracts from the vendored Sonarr requirements snapshot.

This is intentionally a requirements extractor: it records source symbols and declarations,
not Sonarr implementation algorithms.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
from collections import defaultdict
from pathlib import Path
from xml.etree import ElementTree
from typing import Iterable

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "tests/parity"


def resolve_snapshot() -> Path:
    explicit = os.environ.get("SONARR_SNAPSHOT")
    if explicit:
        return Path(explicit)
    candidates = [ROOT / ".do-no-commit/Sonarr"]
    try:
        common = Path(subprocess.run(
            ["git", "rev-parse", "--path-format=absolute", "--git-common-dir"],
            cwd=ROOT, check=True, capture_output=True, text=True,
        ).stdout.strip())
        top = Path(subprocess.run(
            ["git", "rev-parse", "--show-toplevel"],
            cwd=ROOT, check=True, capture_output=True, text=True,
        ).stdout.strip())
        candidates.extend((common.parent / ".do-no-commit/Sonarr", top / ".do-no-commit/Sonarr"))
    except (OSError, subprocess.CalledProcessError):
        pass
    return next((candidate for candidate in candidates if candidate.is_dir()), candidates[0])


SNAPSHOT = resolve_snapshot()

CLASS = re.compile(
    r"\b(?:(public|internal|private|protected)\s+)?(?:(abstract|sealed|static)\s+)?class\s+"
    r"(?P<name>\w+)(?P<generic>\s*<[^>{}]+>)?\s*(?::\s*(?P<bases>[^\n{]+))?"
)
PROPERTY = re.compile(
    r"\bpublic\s+(?:override\s+)?(?P<type>[\w.<>,?\[\]]+)\s+(?P<name>\w+)\s*\{\s*get;\s*(?:private\s+)?set;"
)
SCHEDULED = re.compile(r"new\s+ScheduledTask\s*\{(?P<body>.*?)\}", re.DOTALL)
TYPE_NAME = re.compile(r"TypeName\s*=\s*typeof\((?P<name>\w+)\)")
TABLE = re.compile(r'\bMapper\.Entity<(?P<model>[\w.]+(?:<[^>]+>)?)>\(\s*"(?P<table>[^"]+)"\s*\)')
OPERATION = re.compile(r"\b(?:public|protected)\s+(?:override\s+)?[\w.<>,?\[\]]+\s+(?P<name>[A-Z]\w*)\s*\(")


def stable(value: str) -> str:
    return re.sub(r"[^a-z0-9]+", "-", value.lower()).strip("-")


def dump(value: object) -> bytes:
    return (json.dumps(value, indent=2, sort_keys=True) + "\n").encode()


def relative(path: Path) -> str:
    return path.relative_to(SNAPSHOT).as_posix()


def text(path: Path) -> str:
    return path.read_text(errors="ignore")


def evidence(path: Path, symbol: str) -> dict[str, str]:
    return {"source": relative(path), "symbol": symbol}


def declarations(root: Path) -> dict[str, tuple[Path, str, bool, bool]]:
    """Return concrete declaration metadata, including internal classes.

    The generic flag is used to reject open generic bases such as RssImportBase<T>.
    """
    result: dict[str, tuple[Path, str, bool, bool]] = {}
    for path in sorted(root.rglob("*.cs")):
        body = text(path)
        for match in CLASS.finditer(body):
            name = match.group("name")
            result[name] = (path, match.group("bases") or "", bool(match.group("generic")), match.group(2) == "abstract")
    return result


def concrete_classes(root: Path, bases: Iterable[str]) -> list[tuple[str, Path, str]]:
    """Follow inheritance to discover concrete public *and internal* providers."""
    declared = declarations(root)
    reachable = set(bases)
    changed = True
    while changed:
        changed = False
        for name, (_, inheritance, _, _) in declared.items():
            if name in reachable:
                continue
            if any(re.search(rf"\b{re.escape(base)}\b", inheritance) for base in reachable):
                reachable.add(name)
                changed = True
    found = []
    for name, (path, inheritance, generic, abstract) in declared.items():
        if name in reachable and name not in bases and not generic and not abstract:
            if not name.endswith(("Settings", "Validator", "Proxy", "Exception", "Response", "Resource")):
                found.append((name, path, inheritance))
    return sorted(found)


def setting_types(inheritance: str) -> list[str]:
    return re.findall(r"\b(\w*Settings\w*)\b", inheritance)


def inheritance_names(inheritance: str, declared: dict[str, tuple[Path, str, bool, bool]]) -> list[str]:
    return [name for name in re.findall(r"\b\w+\b", inheritance) if name in declared]


def setting_fields(root: Path, implementation: str, inheritance: str) -> list[dict[str, str]]:
    """Walk provider and settings inheritance to extract concrete configuration fields."""
    declared = declarations(root)
    provider_queue = [(implementation, inheritance)]
    seen_providers: set[str] = set()
    settings: list[str] = []
    while provider_queue:
        name, bases = provider_queue.pop(0)
        if name in seen_providers:
            continue
        seen_providers.add(name)
        settings.extend(setting_types(bases))
        provider_queue.extend((base, declared[base][1]) for base in inheritance_names(bases, declared))
    queue = settings
    seen: set[str] = set()
    fields: list[dict[str, str]] = []
    while queue:
        setting = queue.pop(0)
        if setting in seen or setting not in declared:
            continue
        seen.add(setting)
        path, bases, _, _ = declared[setting]
        for match in PROPERTY.finditer(text(path)):
            fields.append({"name": match.group("name"), "type": match.group("type"), "source": relative(path)})
        queue.extend(setting_types(bases))
    return sorted({field["name"]: field for field in fields}.values(), key=lambda field: field["name"])


def source_context(implementation: Path, fields: list[dict[str, str]]) -> list[Path]:
    paths = [implementation]
    for field in fields:
        path = SNAPSHOT / field["source"]
        if path not in paths:
            paths.append(path)
    return paths


def provider_context(root: Path, implementation: str, implementation_path: Path, inheritance: str, fields: list[dict[str, str]]) -> list[Path]:
    paths = source_context(implementation_path, fields)
    declared = declarations(root)
    queue = [(implementation, inheritance)]
    seen: set[str] = set()
    while queue:
        name, bases = queue.pop(0)
        if name in seen:
            continue
        seen.add(name)
        if name in declared:
            candidate = declared[name][0]
            if candidate not in paths:
                paths.append(candidate)
        queue.extend((base, declared[base][1]) for base in inheritance_names(bases, declared))
    return paths


def first_symbol(paths: list[Path], pattern: str) -> tuple[Path, str] | None:
    for path in paths:
        match = re.search(pattern, text(path))
        if match:
            return path, match.group(0)
    return None

def operation_capabilities(family: str, implementation_path: Path, contexts: list[Path]) -> list[dict[str, object]]:
    """Audit concrete download-client operations; other families use reviewed protocol contracts."""
    if family != "download_client":
        return []
    paths = [implementation_path]
    paths.extend(candidate for candidate in sorted(implementation_path.parent.glob("*.cs")) if candidate != implementation_path)
    operations: dict[str, dict[str, object]] = {}
    checks = (
        ("submission", r"Add(?:From|Torrent|Url|Nzb|File|Magnet)"),
        ("queue-status", r"Get(?:Items|Queue|Torrents|Downloads|History)"),
        ("completion-detection", r"(?:Completed|complete)"),
        ("category", r"(?:Category|Label)"),
        ("priority", r"(?:Priority|TopPrio|Queue)"),
        ("pause-resume-control", r"(?:Pause|Resume|ForceStart|InitialState)"),
        ("removal", r"(?:RemoveItem|RemoveTorrent|Delete(?:Torrent|Task)?)"),
        ("client-status", r"(?:GetStatus|GetVersion|TestConnection)"),
    )
    for candidate in paths:
        body = text(candidate)
        for name, pattern in checks:
            match = re.search(pattern, body)
            if match:
                operations.setdefault(name, {"name": name, "evidence": [evidence(candidate, match.group(0))]})
    return [operations[name] for name in sorted(operations)]

def semantic_contracts() -> dict[str, dict[str, object]]:
    """Load the reviewed, exhaustive per-provider protocol/auth contract table."""
    table = json.loads((OUT / "provider-semantic-contracts.json").read_text())
    contracts = table.get("contracts")
    if not isinstance(contracts, dict):
        raise SystemExit("provider semantic contracts must contain a contracts object")
    return contracts


def validate_evidence(row: dict[str, object], label: str) -> str | None:
    source, symbol = str(row.get("source", "")), str(row.get("symbol", ""))
    path = SNAPSHOT / source
    if not source or not symbol or not path.is_file():
        return f"{label} has missing or stale evidence {source}#{symbol}"
    if symbol not in text(path):
        return f"{label} has unproven evidence {source}#{symbol}"
    return None


def provider_row(family: str, implementation: str, path: Path, inheritance: str, root: Path, semantic_id: str | None = None) -> dict[str, object]:
    fields = setting_fields(root, implementation, inheritance)
    identifier = semantic_id or f"provider:{family.replace('_', '-')}:{stable(implementation)}"
    contract = semantic_contracts().get(identifier)
    if not isinstance(contract, dict):
        raise SystemExit(f"missing semantic provider contract for {identifier}")
    protocol = str(contract["public_protocol"])
    protocol_evidence = list(contract["protocol_evidence"])
    auth = str(contract["auth"])
    auth_evidence = list(contract["auth_evidence"])
    functional = contract.get("functional_capabilities")
    if not isinstance(functional, list) or not functional:
        raise SystemExit(f"missing functional capabilities for {identifier}")
    contexts = provider_context(root, implementation, path, inheritance, fields)
    reviewed = [{"name": "submission" if family == "download_client" and str(entry.get("name", "")).endswith("submission") else str(entry.get("name", "")), "evidence": entry.get("evidence", [])} for entry in functional if isinstance(entry, dict)]
    by_capability = {str(entry["name"]): entry for entry in reviewed}
    by_capability.update({str(entry["name"]): entry for entry in operation_capabilities(family, path, contexts)})
    capability_evidence = [by_capability[name] for name in sorted(by_capability)]
    caps = [str(entry["name"]) for entry in capability_evidence]
    if not all(caps) or any(not entry.get("evidence") for entry in capability_evidence):
        raise SystemExit(f"invalid functional capability contract for {identifier}")
    return {
        "id": identifier,
        "family": family,
        "implementation": implementation,
        "source": relative(path),
        "module": relative(path.parent),
        "public_protocol": protocol,
        "protocol_evidence": protocol_evidence,
        "auth": auth,
        "auth_evidence": auth_evidence,
        "config_fields": fields,
        "capabilities": caps,
        "capability_evidence": capability_evidence,
        "fixture": f"tests/parity/fixtures/{stable(identifier)}.json",
        "test": "provider_contracts::provider_contracts_are_sound",
        "owner": provider_owner(family),
    }


def provider_owner(family: str) -> str:
    return {
        "indexer": "indexer-providers",
        "download_client": "download-client-providers",
        "notification": "notification-providers",
        "import_list": "import-list-providers",
        "metadata": "metadata-providers",
    }[family]


def provider_rows() -> list[dict[str, object]]:
    core = SNAPSHOT / "src/NzbDrone.Core"
    specs = [
        ("indexer", core / "Indexers", ("IndexerBase",)),
        ("download_client", core / "Download/Clients", ("TorrentClientBase", "UsenetClientBase", "DownloadClientBase", "TransmissionBase")),
        ("notification", core / "Notifications", ("NotificationBase",)),
        ("import_list", core / "ImportLists", ("ImportListBase",)),
    ]
    rows = [provider_row(family, name, path, inheritance, directory)
            for family, directory, bases in specs
            for name, path, inheritance in concrete_classes(directory, bases)]
    # Provider-like metadata roots are explicit source contracts, not inferred broad categories.
    metadata = [
        ("metadata-source", "MetadataSource/SkyHook/SkyHookProxy.cs"),
        ("metadata-artwork", "Extras/Metadata/Files/MetadataFileService.cs"),
        ("metadata-nfo", "Extras/Metadata/Consumers/Xbmc/XbmcMetadata.cs"),
        ("metadata-consumer-plex", "Extras/Metadata/Consumers/Plex/PlexMetadata.cs"),
        ("metadata-consumer-roksbox", "Extras/Metadata/Consumers/Roksbox/RoksboxMetadata.cs"),
        ("metadata-consumer-wdtv", "Extras/Metadata/Consumers/Wdtv/WdtvMetadata.cs"),
        ("extra-tracking", "Extras/ExistingExtraFileService.cs"),
    ]
    all_declarations = declarations(core)
    for label, location in metadata:
        path = core / location
        candidates = [(name, bases) for name, (candidate, bases, generic, abstract) in all_declarations.items() if candidate == path and not generic and not abstract]
        if len(candidates) != 1:
            raise SystemExit(f"required concrete metadata contract missing or ambiguous: {path}")
        implementation, inheritance = candidates[0]
        row = provider_row("metadata", implementation, path, inheritance, core, f"provider:metadata:{label}")
        identifier = f"provider:metadata:{label}"
        row.update({"id": identifier, "fixture": f"tests/parity/fixtures/{stable(identifier)}.json"})
        rows.append(row)
    return sorted(rows, key=lambda row: str(row["id"]))


def canonical_api_path(path: str) -> str:
    return re.sub(r"/(api|feed)/v[35](?=/|$)", r"/\1/v", path)


def api_items() -> list[dict[str, object]]:
    authorities = [SNAPSHOT / "src/Sonarr.Api.V3/openapi.json", SNAPSHOT / "src/Sonarr.Api.V5/openapi.json"]
    merged_operations: dict[tuple[str, str], dict[str, object]] = {}
    merged_schemas: dict[str, dict[str, object]] = {}
    for authority in authorities:
        document = json.loads(authority.read_text())
        if not document.get("paths") or not document.get("components", {}).get("schemas"):
            raise SystemExit(f"unusable OpenAPI authority: {authority}")
        for path, methods in document["paths"].items():
            for method, operation in methods.items():
                if method.lower() not in {"get", "head", "put", "post", "delete", "patch"}:
                    continue
                key = (method.lower(), canonical_api_path(path))
                item = merged_operations.setdefault(key, {"id": f"api:{method.lower()}:{key[1]}", "kind": "api_operation", "source": relative(authority), "symbol": operation.get("operationId", path), "authority_sources": []})
                item["authority_sources"].append(relative(authority))
        for name in document["components"]["schemas"]:
            item = merged_schemas.setdefault(name, {"id": f"schema:{name}", "kind": "schema", "source": relative(authority), "symbol": name, "authority_sources": []})
            item["authority_sources"].append(relative(authority))
    return sorted(merged_operations.values(), key=lambda item: item["id"]) + sorted(merged_schemas.values(), key=lambda item: item["id"])


def route_items() -> list[dict[str, object]]:
    authorities = [SNAPSHOT / "src/Sonarr.Api.V3/openapi.json", SNAPSHOT / "src/Sonarr.Api.V5/openapi.json"]
    routes: dict[str, dict[str, object]] = {}
    for authority in authorities:
        for route, methods in json.loads(authority.read_text())["paths"].items():
            canonical = canonical_api_path(route)
            verbs = sorted(method.lower() for method in methods if method.lower() in {"get", "head", "put", "post", "delete", "patch"})
            if verbs:
                item = routes.setdefault(canonical, {"id": f"route:api:{canonical}", "kind": "api_route", "source": relative(authority), "symbol": "", "methods": [], "authority_sources": []})
                item["methods"] = sorted(set(item["methods"]) | set(verbs))
                item["symbol"] = ",".join(item["methods"])
                item["authority_sources"].append(relative(authority))
    items = list(routes.values())
    # HTTP attributes cover login, logout, static content, and SPA fallback routes absent from OpenAPI.
    attributes = re.compile(r"\[Http(Get|Head|Post|Put|Delete|Patch)\(\"([^\"]*)\"\)\]")
    for path in sorted((SNAPSHOT / "src/Sonarr.Http").rglob("*.cs")):
        for match in attributes.finditer(text(path)):
            verb, route = match.groups()
            items.append({"id": f"route:http:{verb.lower()}:{route}", "kind": "http_route", "source": relative(path), "symbol": match.group(0)})
    registration = re.compile(r"\b(MapGet|MapPost|MapPut|MapDelete|MapFallback(?:ToFile)?)\s*\(\s*\"([^\"]*)\"")
    hubs = re.compile(r"\bMapHub<[^>]+>\s*\(\s*\"([^\"]*)\"")
    for path in sorted((SNAPSHOT / "src").rglob("*.cs")):
        if "Sonarr.Api.V" in relative(path):
            continue
        for match in registration.finditer(text(path)):
            verb, route = match.groups()
            items.append({"id": f"route:host:{stable(verb)}:{route}", "kind": "host_route", "source": relative(path), "symbol": match.group(0)})
        for match in hubs.finditer(text(path)):
            items.append({"id": f"route:hub:{match.group(1)}", "kind": "signalr_route", "source": relative(path), "symbol": match.group(0)})
    return items




def table_items() -> list[dict[str, object]]:
    mapping = SNAPSHOT / "src/NzbDrone.Core/Datastore/TableMapping.cs"
    return [{"id": f"table:{stable(table)}", "kind": "table", "source": relative(mapping), "symbol": model, "table_name": table}
            for model, table in sorted(TABLE.findall(text(mapping)), key=lambda pair: pair[1])]


def task_items() -> list[dict[str, object]]:
    root = SNAPSHOT / "src/NzbDrone.Core"
    items = []
    for path in sorted(root.rglob("*.cs")):
        for match in CLASS.finditer(text(path)):
            inheritance = match.group("bases") or ""
            if re.search(r"\bCommand\b", inheritance) and not match.group("generic") and match.group(2) != "abstract":
                items.append({"id": f"task:command:{stable(match.group('name'))}", "kind": "task_command", "source": relative(path), "symbol": match.group("name")})
    manager = root / "Jobs/TaskManager.cs"
    for body in SCHEDULED.findall(text(manager)):
        name = TYPE_NAME.search(body)
        if name:
            items.append({"id": f"task:scheduled:{stable(name.group('name'))}", "kind": "scheduled_task", "source": relative(manager), "symbol": name.group("name")})
    return items


def behavior_items() -> list[dict[str, object]]:
    roots = {
        "http-auth": "src/Sonarr.Http/Authentication", "http-rest": "src/Sonarr.Http/REST",
        "http-middleware": "src/Sonarr.Http/Middleware", "http-frontend": "src/Sonarr.Http/Frontend",
        "core-auth": "src/NzbDrone.Core/Authentication", "core-config": "src/NzbDrone.Core/Configuration",
        "core-lifecycle": "src/NzbDrone.Host", "core-messaging": "src/NzbDrone.Core/Messaging",
        "parser": "src/NzbDrone.Core/Parser", "decision": "src/NzbDrone.Core/DecisionEngine",
        "import": "src/NzbDrone.Core/MediaFiles/EpisodeImport", "download": "src/NzbDrone.Core/Download",
        "health": "src/NzbDrone.Core/HealthCheck", "backup": "src/NzbDrone.Core/Backup", "update": "src/NzbDrone.Core/Update",
    }
    return [{"id": f"behavior:{kind}:{relative(path)}", "kind": "behavior_root", "source": relative(path), "symbol": path.stem}
            for kind, directory in roots.items()
            for path in sorted((SNAPSHOT / directory).rglob("*.cs"))]


def mapping_owner(item: dict[str, object]) -> str:
    identifier = str(item["id"])
    if identifier.startswith("provider:"):
        return provider_owner(str(identifier.split(":")[1]).replace("-", "_"))
    if identifier.startswith(("schema:", "table:")):
        return "schema-migration"
    if identifier.startswith("task:"):
        return "command-queue"
    if identifier.startswith(("api:", "route:")) or "http-" in identifier:
        return "ui-features"
    if any(f"behavior:{kind}:" in identifier for kind in ("parser", "decision")):
        return "search-grab-pipeline"
    if any(f"behavior:{kind}:" in identifier for kind in ("import", "download")):
        return "import-pipeline"
    return "provider-framework"


def mappings(items: list[dict[str, object]]) -> list[dict[str, object]]:
    result = []
    for item in items:
        owner = mapping_owner(item)
        identifier = str(item["id"])
        result.append({
            "inventory_id": identifier,
            "ultrasonic_symbol": f"Ultrasonic::{owner.replace('-', '_')}::{stable(identifier).replace('-', '_')}",
            "owner": owner, "status": "planned", "fixture": "tests/parity/fixtures/surface.json",
            "test": "parity_surface::inventory_mappings_are_sound",
            "evidence": {"source": item["source"], "symbol": item["symbol"]},
        })
    return result


def batches(providers: list[dict[str, object]]) -> list[dict[str, object]]:
    grouped: dict[tuple[str, str, str], list[dict[str, object]]] = defaultdict(list)
    for row in providers:
        grouped[(str(row["family"]), str(row["public_protocol"]), str(row["auth"]))].append(row)
    result = []
    for (family, protocol, auth), rows in sorted(grouped.items()):
        for index in range(0, len(rows), 5):
            members = rows[index:index + 5]
            result.append({
                "id": f"{family}-{stable(protocol)}-{stable(auth)}-{index // 5 + 1}",
                "family": family, "protocol": protocol, "auth": auth,
                "members": [row["id"] for row in members],
                "module_globs": [row["source"] for row in members],
                "fixture_globs": [row["fixture"] for row in members],
            })
    return result


ALLOWED_MAPPING_STATUSES = {"planned", "partial", "implemented"}


def named_test_exists(name: str) -> bool:
    try:
        module, symbol = name.split("::", 1)
    except ValueError:
        return False
    if not module or not symbol:
        return False
    rust = ROOT / "tests" / f"{module}.rs"
    python = ROOT / "tests" / f"{module}.py"
    return (rust.is_file() and bool(re.search(rf"#\[test\]\s*fn\s+{re.escape(symbol)}\b", text(rust)))) or (python.is_file() and bool(re.search(rf"\bdef\s+test_{re.escape(symbol)}\b", text(python))))


def validate_mappings(items: list[dict[str, object]], mappings_: list[dict[str, object]]) -> list[str]:
    errors: list[str] = []
    by_id = {str(item["id"]): item for item in items}
    symbols: list[str] = []
    for row in mappings_:
        item = by_id.get(str(row.get("inventory_id", "")))
        if item is not None and row.get("owner") != mapping_owner(item):
            errors.append("invalid mapping owner")
        if row.get("status") not in ALLOWED_MAPPING_STATUSES:
            errors.append("invalid mapping status")
        symbol = str(row.get("ultrasonic_symbol", "")).strip()
        if not symbol:
            errors.append("empty ultrasonic symbol")
        else:
            symbols.append(symbol)
        if not named_test_exists(str(row.get("test", ""))):
            errors.append("unresolved mapping test")
    if len(symbols) != len(set(symbols)):
        errors.append("duplicate ultrasonic symbol")
    return errors

def _validate_generated_round1(providers: list[dict[str, object]], batches_: list[dict[str, object]], items: list[dict[str, object]], mappings_: list[dict[str, object]]) -> list[str]:
    """Reject missing, duplicate, stale, alias, fixture, and batch contract records."""
    errors: list[str] = []
    errors.extend(validate_mappings(items, mappings_))
    inventory_ids = [str(item["id"]) for item in items]
    mapping_ids = [str(row.get("inventory_id", "")) for row in mappings_]
    if len(inventory_ids) != len(set(inventory_ids)): errors.append("duplicate inventory id")
    if len(mapping_ids) != len(set(mapping_ids)): errors.append("duplicate mapping")
    if set(inventory_ids) != set(mapping_ids): errors.append("missing or stale mapping")
    indexed = {str(item["id"]): item for item in items}
    for mapping in mappings_:
        item = indexed.get(str(mapping.get("inventory_id", "")))
        if set(mapping) != {"inventory_id", "ultrasonic_symbol", "owner", "status", "fixture", "test", "evidence"}: errors.append("alias mapping")
        if item is None or mapping.get("evidence") != {"source": item.get("source"), "symbol": item.get("symbol")}: errors.append("unproven mapping")
        if not (ROOT / str(mapping.get("fixture", ""))).is_file(): errors.append("missing mapping fixture")
    contracts = semantic_contracts(); provider_ids = [str(row["id"]) for row in providers]
    if len(provider_ids) != len(set(provider_ids)): errors.append("duplicate provider")
    if set(provider_ids) != set(contracts): errors.append("missing or stale semantic contract")
    by_id = {str(row["id"]): row for row in providers}
    for provider in providers:
        identifier, contract = str(provider["id"]), contracts.get(str(provider["id"]), {})
        if not named_test_exists(str(provider.get("test", ""))): errors.append("unresolved provider test")
        for key in ("public_protocol", "protocol_evidence", "auth", "auth_evidence"):
            if provider.get(key) != contract.get(key): errors.append(f"unproven {key}")
        source = SNAPSHOT / str(provider.get("source", ""))
        if not source.is_file() or str(provider.get("implementation", "")) not in text(source): errors.append("stale provider source")
        try: fixture = json.loads((ROOT / str(provider.get("fixture", ""))).read_text())
        except (OSError, json.JSONDecodeError): errors.append("missing provider fixture")
        else:
            if fixture.get("provider") != identifier or fixture.get("source") != provider.get("source"): errors.append("unproven provider fixture")
        fields = provider.get("config_fields", [])
        if len(fields) != len({field.get("name") for field in fields}): errors.append("duplicate config field")
        for field in fields:
            evidence_error = validate_evidence({"source": field.get("source"), "symbol": field.get("name")}, "config")
            if evidence_error: errors.append(evidence_error)
        for key in ("protocol_evidence", "auth_evidence", "capability_evidence"):
            values = provider.get(key, [])
            if not values:
                errors.append(f"missing {key}")
            for value in values:
                entries = value.get("evidence", []) if key == "capability_evidence" and isinstance(value, dict) else [value]
                for entry in entries:
                    evidence_error = validate_evidence(entry, key)
                    if evidence_error:
                        errors.append(evidence_error)
    members = [member for batch in batches_ for member in batch.get("members", [])]
    if len(members) != len(set(members)) or set(members) != set(provider_ids): errors.append("missing or duplicate batch member")
    if len(batches_) != len({str(batch.get("id")) for batch in batches_}): errors.append("duplicate batch")
    for batch in batches_:
        rows = [by_id.get(member) for member in batch.get("members", [])]
        if not 1 <= len(rows) <= 5: errors.append("invalid batch size")
        if any(row is None for row in rows): errors.append("stale batch member"); continue
        if any(row.get("family") != batch.get("family") or row.get("public_protocol") != batch.get("protocol") or row.get("auth") != batch.get("auth") for row in rows): errors.append("unproven batch")
        if batch.get("module_globs") != [row.get("source") for row in rows] or batch.get("fixture_globs") != [row.get("fixture") for row in rows]: errors.append("stale batch fixture")
    return errors


def fixture_value(field_type: str) -> object:
    if field_type == "bool":
        return True
    if field_type in {"int", "long"}:
        return 8080
    if field_type == "string":
        return "fixture-secret"
    return {"kind": field_type, "value": "fixture"}


def provider_fixture(row: dict[str, object]) -> dict[str, object]:
    family, identifier, protocol = str(row["family"]), str(row["id"]), str(row["public_protocol"])
    slug = stable(identifier)
    method, path, query, body, content_type = "POST", f"/{slug}/deliver", {}, {"event": "grab"}, "application/json"
    if "torznab" in protocol or "newznab" in protocol:
        method, path, query, body, content_type = "GET", f"/{slug}/api", {"t": "search", "q": "fixture-series", "apikey": "fixture-api-key"}, {}, "application/xml"
    elif "rss" in protocol:
        method, path, query, body, content_type = "GET", f"/{slug}/rss", {"q": "fixture-series"}, {}, "application/xml"
    elif protocol.startswith("smtp:"):
        method, path, body, content_type = "SMTP", "DATA", {"dialogue": ["EHLO fixture", "MAIL FROM:<fixture@example.test>", "RCPT TO:<user@example.test>", "DATA", "."]}, "text/plain"
    elif protocol == "process-script":
        method, path, body, content_type = "EXEC", f"/fixtures/{slug}.sh", {"argv": ["--event", "grab"]}, "text/plain"
    elif protocol.startswith(("watch-folder:", "filesystem:")):
        method, path, body, content_type = "WRITE", f"/downloads/{slug}.fixture", {"bytes": "fixture-payload"}, "application/octet-stream"
    elif "json-rpc" in protocol:
        method, path, body = "POST", f"/{slug}/jsonrpc", {"jsonrpc": "2.0", "method": "fixture.operation", "id": 1}
    elif family == "download_client":
        method, path, body = "POST", f"/{slug}/enqueue", {"url": "https://fixture.invalid/release"}
    elif family == "import_list":
        method, path, query, body = "GET", f"/{slug}/list", {"page": "1"}, {}
    elif family == "metadata":
        method, path, query, body = "GET", f"/{slug}/lookup", {"series_id": "1"}, {}
    request = {"transport": protocol, "method": method, "path": path, "query": query, "body": body}
    settings = {str(field["name"]): fixture_value(str(field["type"])) for field in row.get("config_fields", [])}
    status = 401 if row["auth"] != "none" else 400
    response_body = "<?xml version=\"1.0\"?><rss/>" if content_type == "application/xml" else {"provider": identifier, "transport": protocol}
    return {
        "provider": identifier, "source": row["source"], "protocol": protocol, "settings": settings, "request": request,
        "response": {"status": 200, "body": response_body, "normalization": {"content_type": content_type, "provider_id": identifier}},
        "expected": {"capabilities": row["capabilities"], "auth": row["auth"]},
        "faults": [{"name": "authentication-rejected", "request": request, "expected_status": status}, {"name": "malformed-response", "request": request, "expected_status": 502}],
    }

# Round 2 contracts deliberately distinguish requirements evidence from planned Rust code.
# The C# source remains an oracle only; target globs may never point into it.
_ROLE_MODULES = {"indexer": "indexers", "download_client": "download_clients", "notification": "notifications", "import_list": "import_lists", "metadata": "metadata"}
_provider_rows_round1 = provider_rows

def provider_rows() -> list[dict[str, object]]:
    rows = _provider_rows_round1()
    for row in rows:
        family = str(row["family"])
        row["module"] = f"src/providers/{_ROLE_MODULES[family]}/{stable(str(row['id']).split(':')[-1])}.rs"
    return rows

def batches(providers: list[dict[str, object]]) -> list[dict[str, object]]:
    # One implementation per manifest batch keeps source ownership, target modules,
    # fixtures, and failure injection completely disjoint. It also keeps batches <= 5.
    return [{
        "id": f"batch:{row['id'].replace('provider:', '')}", "family": row["family"],
        "protocol": row["public_protocol"], "auth": row["auth"], "members": [row["id"]],
        "module_globs": [row["module"]], "fixture_globs": [row["fixture"]],
    } for row in providers]

def fixture_value(field: dict[str, object]) -> object:
    name, field_type = str(field["name"]), str(field["type"])
    lower = name.lower()
    if "host" in lower or "urlbase" in lower or lower.endswith("url"):
        return "http://127.0.0.1:19003"
    if "apikey" in lower or "token" in lower or "secret" in lower:
        return "fixture-api-key"
    if "password" in lower:
        return "test-password"
    if "username" in lower or lower == "user":
        return "fixture-user"
    if "directory" in lower or "folder" in lower:
        return "/var/lib/ultrasonic-fixtures"
    if field_type == "bool": return True
    if field_type in {"int", "long"}: return 8080
    return "configured-value"

def _case(row: dict[str, object]) -> tuple[str, str, dict[str, str], object, object, str]:
    ident, family, protocol = str(row["id"]), str(row["family"]), str(row["public_protocol"])
    slug = stable(ident)
    if ident.endswith(":qbittorrent"):
        return "POST", "/api/v2/torrents/add", {}, {"form": "urls", "value": "https://releases.example.test/fixture.torrent", "category": "tv"}, "Ok.", "text/plain"
    if ident.endswith(":sabnzbd"):
        return "GET", "/api", {"mode": "addurl", "name": "https://releases.example.test/fixture.nzb", "apikey": "fixture-api-key", "output": "json"}, {}, {"status": True, "nzo_ids": ["SABnzbd_nzo_fixture"]}, "application/json"
    if "torznab" in protocol or "newznab" in protocol:
        return "GET", "/torznab/api" if "torznab" in protocol else "/newznab/api", {"t": "tvsearch", "q": "fixture-series", "apikey": "fixture-api-key"}, {}, '<?xml version="1.0"?><rss version="2.0" xmlns:newznab="http://www.newznab.com/DTD/2010/feeds/attributes/"><channel><item><title>fixture-series</title><guid isPermaLink="false">fixture-guid</guid><link>https://releases.example.test/details/fixture</link><enclosure url="https://releases.example.test/download/fixture.torrent" length="1048576" type="application/x-bittorrent"/><category>TV</category><newznab:attr name="size" value="1048576"/><newznab:attr name="seeders" value="42"/></item></channel></rss>', "application/xml"
    if ident.endswith(":transmission"):
        return "POST", "/transmission/rpc", {}, {"method": "torrent-add", "arguments": {"filename": "https://releases.example.test/fixture.torrent"}, "tag": 1}, {"result": "success", "arguments": {"torrent-added": {"hashString": "abc123"}}, "tag": 1}, "application/json"
    if ident.endswith(":deluge"):
        return "POST", "/json", {}, {"method": "core.add_torrent_url", "params": ["https://releases.example.test/fixture.torrent", {}], "id": 1}, {"id": 1, "result": "abc123", "error": None}, "application/json"
    if ident.endswith(":aria2"):
        return "POST", "/jsonrpc", {}, {"jsonrpc": "2.0", "method": "aria2.addUri", "params": [["https://releases.example.test/fixture.torrent"]], "id": "fixture"}, {"jsonrpc": "2.0", "result": "2089b05ecca3d829", "id": "fixture"}, "application/json"
    if ident.endswith(":nzbget"):
        return "POST", "/jsonrpc", {}, {"method": "append", "params": ["fixture", "https://releases.example.test/fixture.nzb"], "id": 1}, {"version": "1.1", "result": 1, "id": 1}, "application/json"
    if ident.endswith(":rtorrent"):
        return "POST", "/RPC2", {}, "<?xml version=\"1.0\"?><methodCall><methodName>load.raw_start</methodName></methodCall>", "<?xml version=\"1.0\"?><methodResponse><params><param><value><i4>0</i4></value></param></params></methodResponse>", "text/xml"
    if ident.endswith(":utorrent"):
        return "GET", "/gui/", {"action": "add-url", "s": "https://releases.example.test/fixture.torrent", "token": "fixture-token"}, {}, "ok", "text/plain"
    if protocol.startswith("smtp:"):
        return "SMTP", "DATA", {}, {"dialogue": ["EHLO fixture.example.test", "MAIL FROM:<sender@example.test>", "RCPT TO:<recipient@example.test>", "DATA", "Subject: fixture", "."]}, "250 queued", "text/plain"
    if protocol == "process-script":
        return "EXEC", "/usr/local/lib/ultrasonic/notify-fixture", {}, {"argv": ["--event", "grab"]}, {"exit_code": 0}, "application/json"
    if family == "metadata" and protocol.startswith("filesystem:"):
        files = {
            "extra-tracking": ("/media/fixture-series", {"candidate_paths": ["/media/fixture-series/fixture-series.en.srt", "/media/fixture-series/fixture-series-thumb.jpg"], "file_name_before_rename": "fixture-series.mkv"}, {"imported_paths": ["/media/fixture-series/fixture-series.en.srt"]}, "application/json"),
            "metadata-artwork": ("/media/fixture-series/poster.jpg", {"media_type": "image/jpeg", "sha256": "fixture-artwork"}, {"written": "poster.jpg"}, "application/json"),
            "metadata-consumer-plex": ("/media/fixture-series/.plexmatch", "title: fixture-series\nyear: 2024\n", {"written": ".plexmatch"}, "text/plain"),
            "metadata-consumer-roksbox": ("/media/fixture-series/fixture-series.xml", "<?xml version=\"1.0\"?><movie><title>fixture-series</title></movie>", {"written": "roksbox.xml"}, "application/xml"),
            "metadata-consumer-wdtv": ("/media/fixture-series/fixture-series.xml", "<?xml version=\"1.0\"?><details><title>fixture-series</title></details>", {"written": "wdtv.xml"}, "application/xml"),
            "metadata-nfo": ("/media/fixture-series/tvshow.nfo", "<?xml version=\"1.0\"?><tvshow><title>fixture-series</title><tvdbid>1</tvdbid></tvshow>", {"written": "tvshow.nfo"}, "application/xml"),
        }
        name = ident.rsplit(":", 1)[-1]
        path, body, response, content_type = files[name]
        return "SCAN" if name == "extra-tracking" else "WRITE", path, {}, body, response, content_type
    if protocol.startswith(("watch-folder:", "filesystem:")):
        return "WRITE", "/var/lib/ultrasonic-fixtures/fixture", {}, {"bytes": "fixture-payload"}, {"written": True}, "application/json"
    if family == "import_list":
        paths = {"anilistimport": ("POST", "/graphql", {"query": "query { MediaListCollection { lists { entries { media { id title { romaji } } } } } }"}), "myanimelistimport": ("GET", "/v2/users/@me/animelist", {}), "pleximport": ("GET", "/library/sections/1/all", {}), "plexrssimport": ("GET", "/library/sections/1/all?type=2", {}), "simkluserimport": ("GET", "/sync/all-items/fixture-user", {}), "sonarrimport": ("GET", "/api/v3/series", {}), "traktlistimport": ("GET", "/users/fixture-user/lists/fixture/items", {}), "traktpopularimport": ("GET", "/movies/popular", {}), "traktuserimport": ("GET", "/users/fixture-user/watched/shows", {})}
        name = ident.rsplit(":", 1)[-1]
        method, path, body = paths.get(name, ("GET", "/custom/list.json", {}))
        responses = {
            "anilistimport": {"data": {"MediaListCollection": {"lists": [{"entries": [{"media": {"id": 1, "title": {"romaji": "fixture-series"}}}]}]}}},
            "customimport": [{"title": "fixture-series", "tvdbId": 1}],
            "myanimelistimport": {"data": [{"node": {"id": 1, "title": "fixture-series"}}]},
            "pleximport": {"MediaContainer": {"Metadata": [{"ratingKey": "1", "title": "fixture-series", "type": "show"}]}},
            "plexrssimport": '<?xml version="1.0"?><rss version="2.0"><channel><item><title>fixture-series</title><guid>plex-fixture</guid><enclosure url="https://releases.example.test/fixture" length="1" type="application/octet-stream"/></item></channel></rss>',
            "simkluserimport": {"anime": [{"show": {"ids": {"simkl": 1}, "title": "fixture-series"}}]},
            "sonarrimport": [{"id": 1, "title": "fixture-series", "tvdbId": 1}],
            "traktlistimport": [{"type": "show", "show": {"ids": {"trakt": 1}, "title": "fixture-series"}}],
            "traktpopularimport": [{"title": "fixture-series", "ids": {"trakt": 1}}],
            "traktuserimport": [{"show": {"ids": {"trakt": 1}, "title": "fixture-series"}}],
        }
        response = responses[name]
        return method, path, {}, body, response, "application/xml" if name == "plexrssimport" else "application/json"
    if family == "notification":
        if ident.endswith(":webhook"): return "POST", "/webhook", {}, {"event":"Grab","series":{"title":"fixture-series"}}, {"accepted":True,"event":"Grab"}, "application/json"
        if ident.endswith(":discord"): return "POST", "/api/webhooks/fixture-id/fixture-token", {}, {"content":"fixture-series grabbed"}, {"id":"fixture-message"}, "application/json"
        if ident.endswith(":telegram"): return "POST", "/botfixture-token/sendMessage", {}, {"chat_id":"12345","text":"fixture-series grabbed"}, {"ok":True,"result":{"message_id":1}}, "application/json"
        if ident.endswith(":slack"): return "POST", "/services/T000/B000/fixture", {}, {"text":"fixture-series grabbed"}, "ok", "text/plain"
        if ident.endswith(":pushbullet"): return "POST", "/v2/pushes", {}, {"type":"note","title":"fixture-series","body":"grabbed"}, {"iden":"fixture-push"}, "application/json"
        if ident.endswith(":gotify"): return "POST", "/message", {}, {"title":"fixture-series","message":"grabbed","priority":5}, {"id":1}, "application/json"
        if ident.endswith(":pushover"): return "POST", "/1/messages.json", {}, {"token":"fixture-token","user":"fixture-user","message":"fixture-series grabbed"}, {"status":1,"request":"fixture"}, "application/json"
        if ident.endswith(":sendgrid"): return "POST", "/v3/mail/send", {}, {"personalizations":[{"to":[{"email":"recipient@example.test"}]}],"from":{"email":"sender@example.test"},"subject":"fixture-series","content":[{"type":"text/plain","value":"grabbed"}]}, "", "text/plain"
        name = ident.rsplit(":", 1)[-1]
        profiles = {
            "apprise": ("/notify/fixture", {"title":"fixture-series", "body":"grabbed", "type":"info"}, {"status":"success"}),
            "join": ("/sendPush", {"deviceNames":["fixture-device"], "text":"fixture-series grabbed"}, {"success":True, "pushes":1}),
            "mailgun": ("/v3/example.test/messages", {"from":"sender@example.test", "to":"recipient@example.test", "subject":"fixture-series", "text":"grabbed"}, {"id":"<fixture>", "message":"Queued. Thank you."}),
            "mediabrowser": ("/Notifications/Admin", {"Name":"fixture-series", "Description":"grabbed", "NotificationType":"New"}, {"success":True}),
            "notifiarr": ("/api/v1/notification/sonarr", {"notification":"grab", "series":"fixture-series"}, {"result":"success"}),
            "ntfy": ("/fixture-topic", {"topic":"fixture-topic", "title":"fixture-series", "message":"grabbed", "priority":4}, {"id":"fixture", "event":"message"}),
            "plexserver": ("/:/websockets/notifications", {"event":"activity", "Metadata":{"title":"fixture-series"}}, {"status":"ok"}),
            "prowl": ("/publicapi/add", {"apikey":"fixture-api-key", "application":"Ultrasonic", "event":"Grab", "description":"fixture-series"}, '<?xml version="1.0"?><prowl><success code="200"/></prowl>'),
            "pushcut": ("/api/v1/notifications/fixture", {"text":"fixture-series grabbed", "title":"Grab"}, {"id":"fixture"}),
            "signal": ("/v2/send", {"number":"+15555550100", "recipients":["+15555550101"], "message":"fixture-series grabbed"}, {"timestamp":"fixture"}),
            "simplepush": ("/send", {"key":"fixture-key", "title":"Grab", "msg":"fixture-series"}, {"status":"ok"}),
            "synologyindexer": ("/webapi/entry.cgi", {"api":"SYNO.SDS.Notification", "version":"1", "method":"notify", "title":"Grab", "message":"fixture-series"}, {"success":True}),
            "trakt": ("/sync/history", {"shows":[{"ids":{"trakt":1}}]}, {"added":{"shows":1}}),
            "twitter": ("/2/tweets", {"text":"fixture-series grabbed"}, {"data":{"id":"fixture", "text":"fixture-series grabbed"}}),
            "xbmc": ("/jsonrpc", {"jsonrpc":"2.0", "method":"GUI.ShowNotification", "params":{"title":"Grab", "message":"fixture-series"}, "id":1}, {"jsonrpc":"2.0", "result":"OK", "id":1}),
        }
        try: path, body, response = profiles[name]
        except KeyError as error: raise ValueError(f"missing explicit notification profile: {ident}") from error
        return "POST", path, {}, body, response, "application/xml" if name == "prowl" else "application/json"
    if family == "metadata":
        return "GET", "/v1/series/1", {}, {}, {"id":1,"title":"fixture-series"}, "application/json"
    if "rss" in protocol:
        name = ident.rsplit(":", 1)[-1]
        rss_paths = {"fanzub":"/rss", "iptorrents":"/t", "nyaa":"/", "torrentrssindexer":"/feed"}
        extensions = {"fanzub": "", "iptorrents": "<torrent:seeds xmlns:torrent=\"http://xmlns.ezrss.it/0.1/\">42</torrent:seeds><torrent:peers xmlns:torrent=\"http://xmlns.ezrss.it/0.1/\">7</torrent:peers>", "nyaa": "<nyaa:seeders xmlns:nyaa=\"https://nyaa.si/xmlns/nyaa\">42</nyaa:seeders><nyaa:leechers xmlns:nyaa=\"https://nyaa.si/xmlns/nyaa\">7</nyaa:leechers>", "torrentrssindexer": "<torrent:seeds xmlns:torrent=\"http://xmlns.ezrss.it/0.1/\">42</torrent:seeds>"}
        response = f'<?xml version="1.0"?><rss version="2.0"><channel><item><title>fixture-series</title><guid isPermaLink="false">fixture-guid</guid><link>https://releases.example.test/details/fixture</link><enclosure url="https://releases.example.test/download/fixture.torrent" length="1048576" type="application/x-bittorrent"/><pubDate>Tue, 14 Nov 2023 22:13:20 +0000</pubDate><category>TV</category>{extensions[name]}</item></channel></rss>'
        return "GET", rss_paths.get(name, "/rss"), {} if name in {"iptorrents", "torrentrssindexer"} else {"q":"fixture-series"}, {}, response, "application/xml"
    if ident.endswith(":hdbits"):
        return "POST", "/api/torrents", {}, {"username": "fixture-user", "passkey": "fixture-passkey", "search": "fixture-series", "category": [2], "codec": [1], "medium": [5], "limit": 100}, {"status": 0, "data": [{"id": 1, "name": "fixture-series"}]}, "application/json"
    profiles = {
        "hadouken": ("POST", "/api", {}, {"jsonrpc": "2.0", "method": "webui.addTorrent", "params": ["url", "https://releases.example.test/fixture.torrent", {"label": "tv"}], "id": 1}, {"jsonrpc": "2.0", "result": "fixture-hadouken", "id": 1}, "application/json"),
        "flood": ("POST", "/torrents/add-urls", {}, {"urls": ["https://releases.example.test/fixture.torrent"], "tags": ["tv"], "destination": "/downloads/tv", "start": True}, {"id": "fixture-flood"}, "application/json"),
        "nzbvortex": ("POST", "/api", {"apikey": "fixture-api-key"}, {"action": "add", "url": "https://releases.example.test/fixture.nzb"}, {"result": "ok", "nzbId": 1}, "application/json"),
        "rqbit": ("POST", "/api/torrents", {}, {"urls": ["https://releases.example.test/fixture.torrent"]}, {"id": "fixture-rqbit"}, "application/json"),
        "torrentdownloadstation": ("POST", "/webapi/entry.cgi", {}, {"api": "SYNO.DownloadStation.Task", "version": "1", "method": "create", "uri": "https://releases.example.test/fixture.torrent"}, {"success": True, "data": {"task_id": "fixture"}}, "application/json"),
        "torrentfreeboxdownload": ("POST", "/api/v8/downloads/add", {}, {"download_url": "https://releases.example.test/fixture.torrent"}, {"success": True, "result": {"id": 1}}, "application/json"),
        "triblerdownloadclient": ("POST", "/downloads", {}, {"uri": "https://releases.example.test/fixture.torrent"}, {"infohash": "fixture"}, "application/json"),
        "usenetdownloadstation": ("POST", "/webapi/entry.cgi", {}, {"api": "SYNO.DownloadStation.Task", "version": "1", "method": "create", "uri": "https://releases.example.test/fixture.nzb"}, {"success": True, "data": {"task_id": "fixture"}}, "application/json"),
        "vuze": ("POST", "/transmission/rpc", {}, {"method": "torrent-add", "arguments": {"filename": "https://releases.example.test/fixture.torrent"}, "tag": 1}, {"result": "success", "arguments": {"torrent-added": {"hashString": "fixture"}}, "tag": 1}, "application/json"),
        "broadcasthenet": ("POST", "/", {}, {"jsonrpc": "2.0", "method": "getTorrents", "params": {"search": "fixture-series"}, "id": 1}, {"jsonrpc": "2.0", "result": {"torrents": [{"id": 1, "name": "fixture-series"}]}, "id": 1}, "application/json"),
        "filelist": ("GET", "/browse.php", {"search": "fixture-series", "category": "21"}, {}, '<html><a href="details.php?id=1">fixture-series</a></html>', "text/html"),
        "torrentleech": ("GET", "/torrents/browse/list", {"query": "fixture-series"}, {}, {"torrentList": [{"fid": 1, "filename": "fixture-series"}]}, "application/json"),
    }
    try: return profiles[ident.rsplit(":", 1)[-1]]
    except KeyError as error: raise ValueError(f"missing explicit public protocol profile: {ident}") from error

def provider_fixture(row: dict[str, object]) -> dict[str, object]:
    method, path, query, body, response, content_type = _case(row)
    request = {"transport": row["public_protocol"], "method": method, "path": path, "query": query, "body": body}
    fault_kind = "malformed-xml" if content_type.endswith("xml") else "malformed-json"
    parsed, state = expected_outcome(row, response, content_type, path)
    return {"provider": row["id"], "source": row["source"], "protocol": row["public_protocol"],
            "settings": {str(f["name"]): fixture_value(f) for f in row.get("config_fields", [])}, "request": request,
            "response": {"status": 200, "body": response, "normalization": {"content_type": content_type, "provider_id": row["id"]}},
            "expected": {"capabilities": row["capabilities"], "auth": row["auth"], "parsed": parsed, "state": state},
            "faults": provider_faults(request, row["auth"], fault_kind)}

def expected_outcome(row: dict[str, object], response: object, content_type: str, path: str) -> tuple[dict[str, object], dict[str, object]]:
    family, ident = str(row["family"]), str(row["id"])
    if family == "indexer":
        rich_xml = any(token in str(response) for token in ("<enclosure", "newznab:attr", "torrent:seeds", "nyaa:seeders"))
        if rich_xml:
            return ({"entity": "release", "title": "fixture-series", "category": "TV", "size_bytes": 1048576, "seeders": 42}, {"operation": "search", "release_count": 1, "provider": ident})
        if ident.endswith(":hdbits"):
            return ({"entity": "release", "id": 1, "title": "fixture-series"}, {"operation": "search", "release_count": 1, "provider": ident})
        if ident.endswith(":broadcasthenet"):
            return ({"entity": "release", "id": 1, "title": "fixture-series"}, {"operation": "search", "release_count": 1, "provider": ident})
        if ident.endswith(":torrentleech"):
            return ({"entity": "release", "id": 1, "title": "fixture-series"}, {"operation": "search", "release_count": 1, "provider": ident})
        return ({"entity": "release", "title": "fixture-series"}, {"operation": "search", "release_count": 1, "provider": ident})
    if family == "download_client":
        if ident.endswith(":sabnzbd"):
            return ({"entity": "download", "remote_id": "SABnzbd_nzo_fixture"}, {"operation": "enqueue", "queue_state": "queued", "remote_id": "SABnzbd_nzo_fixture"})
        if str(row["public_protocol"]).startswith("watch-folder:"):
            return ({"entity": "download-file", "path": path}, {"operation": "write", "file_state": "written", "path": path})
        return ({"entity": "download-submission", "accepted": True, "protocol": str(row["public_protocol"])}, {"operation": "enqueue", "queue_state": "accepted"})
    if family == "import_list":
        external = {"anilistimport": "anilist:1", "myanimelistimport": "mal:1", "pleximport": "plex:1", "plexrssimport": "plex:fixture", "simkluserimport": "simkl:1", "sonarrimport": "sonarr:1", "traktlistimport": "trakt:1", "traktpopularimport": "trakt:1", "traktuserimport": "trakt:1"}.get(ident.rsplit(":", 1)[-1], "custom:1")
        return ({"entity": "series", "external_id": external, "title": "fixture-series"}, {"operation": "import-list-sync", "candidate_count": 1, "external_id": external})
    if family == "notification":
        parsed: dict[str, object] = {"entity": "notification", "event": "Grab"}
        state: dict[str, object] = {"operation": "deliver", "delivery_state": "accepted"}
        if isinstance(response, dict):
            delivery = response.get("id", response.get("iden"))
            if isinstance(delivery, str):
                parsed["delivery_id"] = delivery; state["delivery_id"] = delivery
            result = response.get("result")
            if isinstance(result, dict) and "message_id" in result:
                parsed["message_id"] = result["message_id"]; state["message_id"] = result["message_id"]
            if "timestamp" in response:
                parsed["delivery_timestamp"] = response["timestamp"]; state["delivery_timestamp"] = response["timestamp"]
        return parsed, state
    if family == "metadata":
        if ident.endswith(":extra-tracking"):
            imported = "/media/fixture-series/fixture-series.en.srt"
            return ({"entity": "extra-file-import", "candidate_count": 2, "imported_paths": [imported]}, {"operation": "scan-import-extras", "imported_count": 1, "imported_paths": [imported]})
        if str(row["public_protocol"]).startswith("filesystem:"):
            return ({"entity": "metadata-file", "path": path, "content_type": content_type}, {"operation": "write", "file_state": "written", "path": path})
        return ({"entity": "series", "external_id": "skyhook:1", "title": "fixture-series"}, {"operation": "metadata-lookup", "record_state": "resolved"})
    raise ValueError(f"missing expected outcome profile: {ident}")

def provider_faults(request: dict[str, object], auth: object, malformed_kind: str) -> list[dict[str, object]]:
    def altered(kind: str) -> dict[str, object]:
        copy = json.loads(json.dumps(request))
        if kind == "auth":
            if "apikey" in copy["query"]: copy["query"]["apikey"] = "invalid-api-key"
            elif "fixture-token" in str(copy["path"]): copy["path"] = str(copy["path"]).replace("fixture-token", "invalid-token")
            elif isinstance(copy["body"], dict) and "passkey" in copy["body"]: copy["body"]["passkey"] = "invalid-passkey"
            elif isinstance(copy["body"], dict) and "token" in copy["body"]: copy["body"]["token"] = "invalid-token"
            elif isinstance(copy["body"], dict) and "username" in copy["body"]: copy["body"]["username"] = "invalid-user"
            elif isinstance(copy["body"], dict): copy["body"]["authorization"] = "invalid"
            else: copy["query"]["authorization"] = "invalid"
        elif kind == "malformed":
            copy["body"] = {"malformed": True}
        else:
            copy["query"]["timeout"] = "1"
        return copy
    if str(request["transport"]).startswith("filesystem:"):
        malformed = "malformed-xml" if str(request["path"]).endswith((".nfo", ".xml")) else "malformed-file"
        return [{"name": "permission-denied", "request": altered("auth"), "expected_status": 403}, {"name": "disk-full", "request": altered("network"), "expected_status": 507}, {"name": malformed, "request": altered("malformed"), "expected_status": 422}]
    faults = [{"name": malformed_kind, "request": altered("malformed"), "expected_status": 502}, {"name": "network-timeout", "request": altered("network"), "expected_status": 504}]
    if auth != "none": faults.insert(0, {"name": "authentication-rejected", "request": altered("auth"), "expected_status": 401})
    return faults

def wire_request(row: dict[str, object], request: dict[str, object], content_type: str) -> dict[str, object]:
    wire = json.loads(json.dumps(request))
    wire["headers"] = {}
    wire["encoding"] = "application/json" if isinstance(wire["body"], dict) else content_type
    ident, auth = str(row["id"]), str(row["auth"])
    if ident.endswith(":qbittorrent"):
        wire["body"] = {"urls": wire["body"]["value"], "category": wire["body"]["category"]}
        wire["encoding"] = "application/x-www-form-urlencoded"
        wire["headers"]["Authorization"] = "Bearer fixture-api-key"
    elif ident.endswith(":aria2"):
        wire["body"]["params"].insert(0, "token:fixture-secret")
    elif auth != "none":
        body, query, headers = wire["body"], wire["query"], wire["headers"]
        if isinstance(body, dict) and any(key in body for key in ("passkey", "apikey", "token", "key")):
            pass
        elif "apikey" in query or "token" in query or "fixture-token" in str(wire["path"]):
            pass
        elif "basic" in auth or "username-password" in auth:
            headers["Authorization"] = "Basic Zml4dHVyZS11c2VyOnRlc3QtcGFzc3dvcmQ="
        elif "api-key" in auth:
            headers["X-Api-Key"] = "fixture-api-key"
        else:
            headers["Authorization"] = "Bearer fixture-token"
    return wire


def invalid_auth_request(request: dict[str, object]) -> dict[str, object]:
    altered = json.loads(json.dumps(request))
    body, query, headers = altered["body"], altered["query"], altered["headers"]
    if isinstance(body, dict) and isinstance(body.get("params"), list) and body["params"] and str(body["params"][0]).startswith("token:"):
        body["params"][0] = "token:invalid-secret"
        return altered
    if "fixture-token" in str(altered["path"]):
        altered["path"] = str(altered["path"]).replace("fixture-token", "invalid-token")
        return altered
    if headers:
        name = next(iter(headers))
        headers[name] = "invalid-credentials"
        return altered
    if isinstance(body, dict):
        for name in ("passkey", "apikey", "token", "key", "username"):
            if name in body:
                body[name] = f"invalid-{name}"
                return altered
    for name in ("apikey", "token"):
        if name in query:
            query[name] = f"invalid-{name}"
            return altered
    raise ValueError("authenticated request has no wire credential")


def provider_faults(request: dict[str, object], auth: object, malformed_kind: str) -> list[dict[str, object]]:
    response_faults = [
        {"name": malformed_kind, "request": request, "expected_status": 502, "response_behavior": {"kind": "malformed"}, "backoff": {"attempts": 0, "delay_ms": 0}},
        {"name": "network-timeout", "request": request, "expected_status": 504, "response_behavior": {"kind": "timeout"}, "backoff": {"attempts": 3, "delay_ms": 500}},
        {"name": "disconnect", "request": request, "expected_status": 503, "response_behavior": {"kind": "disconnect"}, "backoff": {"attempts": 3, "delay_ms": 500}},
    ]
    if str(request["transport"]).startswith("filesystem:"):
        response_faults[0]["expected_status"] = 422
        response_faults.extend([
            {"name": "permission-denied", "request": request, "expected_status": 403, "response_behavior": {"kind": "status"}, "backoff": {"attempts": 0, "delay_ms": 0}},
            {"name": "disk-full", "request": request, "expected_status": 507, "response_behavior": {"kind": "status"}, "backoff": {"attempts": 0, "delay_ms": 0}},
        ])
    if auth != "none":
        response_faults.insert(0, {"name": "authentication-rejected", "request": invalid_auth_request(request), "expected_status": 401, "response_behavior": {"kind": "authentication"}, "backoff": {"attempts": 0, "delay_ms": 0}})
    return response_faults


def execution_outcome(capability: str, response: dict[str, object]) -> dict[str, object]:
    content_type, body = str(response["normalization"]["content_type"]), response["body"]
    if content_type.endswith("xml") and isinstance(body, str):
        wire_body: object = ElementTree.fromstring(body).tag
    elif isinstance(body, (dict, list)):
        wire_body = json.loads(json.dumps(body, sort_keys=True))
    else:
        wire_body = body
    return {"capability": capability, "status": response["status"], "content_type": content_type, "body": wire_body}
def capability_case(row: dict[str, object], capability: str, request: dict[str, object], response_case: dict[str, object], expected: dict[str, object]) -> dict[str, object]:
    case_request, case_response = json.loads(json.dumps(request)), json.loads(json.dumps(response_case))
    ident = str(row["id"])
    if ident.endswith(":qbittorrent"):
        qbit = {
            "queue-status": ("GET", "/api/v2/torrents/info", {}, [{"hash": "fixture", "state": "downloading"}]),
            "completion-detection": ("GET", "/api/v2/torrents/info", {}, [{"hash": "fixture", "state": "uploading"}]),
            "category": ("POST", "/api/v2/torrents/setCategory", {"hashes": "fixture", "category": "tv"}, "Ok."),
            "priority": ("POST", "/api/v2/torrents/topPrio", {"hashes": "fixture"}, "Ok."),
            "pause-resume-control": ("POST", "/api/v2/torrents/setForceStart", {"hashes": "fixture", "value": "true"}, "Ok."),
            "removal": ("POST", "/api/v2/torrents/delete", {"hashes": "fixture", "deleteFiles": "false"}, "Ok."),
            "client-status": ("GET", "/api/v2/app/version", {}, "v5.0.0"),
        }.get(capability)
        if qbit:
            method, path, body, response = qbit
            case_request.update({"method": method, "path": path, "query": {}, "body": body, "encoding": "application/x-www-form-urlencoded"})
            case_response["body"] = response
            case_response["normalization"]["content_type"] = "application/json" if isinstance(response, (dict, list)) else "text/plain"
    elif ident.endswith(":aria2"):
        aria = {
            "queue-status": ("aria2.tellActive", [], []),
            "completion-detection": ("aria2.tellStopped", [0, 1], []),
            "removal": ("aria2.remove", ["fixture-gid"], "OK"),
            "client-status": ("aria2.getVersion", [], {"version": "1.36.0"}),
        }.get(capability)
        if aria:
            method, params, response = aria
            case_request["body"] = {"jsonrpc": "2.0", "method": method, "params": ["token:fixture-secret", *params], "id": "fixture"}
            case_response["body"] = {"jsonrpc": "2.0", "result": response, "id": "fixture"}
    declared = json.loads(json.dumps(expected))
    declared["state"]["operation"] = capability
    return {"capability": capability, "request": case_request, "response": case_response, "expected": execution_outcome(capability, case_response), "declared": declared}
def provider_fixture(row: dict[str, object]) -> dict[str, object]:
    method, path, query, body, response, content_type = _case(row)
    request = wire_request(row, {"transport": row["public_protocol"], "method": method, "path": path, "query": query, "body": body}, content_type)
    fault_kind = "malformed-xml" if content_type.endswith("xml") else "malformed-json"
    parsed, state = expected_outcome(row, response, content_type, path)
    expected = {"capabilities": row["capabilities"], "auth": row["auth"], "parsed": parsed, "state": state}
    response_case = {"status": 200, "body": response, "normalization": {"content_type": content_type, "provider_id": row["id"]}}
    evidence = {str(entry["name"]): entry["evidence"] for entry in row["capability_evidence"]}
    cases = [{**capability_case(row, capability, request, response_case, expected), "evidence": evidence[capability]} for capability in row["capabilities"]]
    return {"provider": row["id"], "source": row["source"], "protocol": row["public_protocol"],
            "settings": {str(f["name"]): fixture_value(f) for f in row.get("config_fields", [])}, "request": request,
            "response": response_case, "expected": expected, "cases": cases,
            "faults": provider_faults(request, row["auth"], fault_kind)}
def validate_generated(providers: list[dict[str, object]], batches_: list[dict[str, object]], items: list[dict[str, object]], mappings_: list[dict[str, object]]) -> list[str]:
    # Retain every Round 1 inventory/evidence assertion. These two findings are
    # intentionally superseded below: fixtures are generated after this check and
    # batches now use canonical target modules instead of C# source paths.
    errors = [error for error in _validate_generated_round1(providers, batches_, items, mappings_) if error not in {"unproven provider fixture", "stale batch fixture"}]
    modules: set[str] = set()
    by_id = {str(row.get("id")): row for row in providers}
    if len(by_id) != 72: errors.append("provider count")
    for row in providers:
        source, module, family = str(row.get("source", "")), str(row.get("module", "")), str(row.get("family", ""))
        expected = f"src/providers/{_ROLE_MODULES.get(family, '')}/"
        if not source.startswith("src/") or not source.endswith(".cs"): errors.append("invalid source evidence")
        if not module.startswith(expected) or not module.endswith(".rs") or module in modules: errors.append("invalid canonical module")
        modules.add(module)
        try: fixture = json.loads((ROOT / str(row["fixture"])).read_text())
        except (OSError, KeyError, json.JSONDecodeError): errors.append("missing provider fixture"); continue
        if fixture.get("provider") != row.get("id") or fixture.get("source") != source : errors.append("unproven provider fixture")
    member_modules: set[str] = set()
    for batch in batches_:
        rows = [by_id.get(str(m)) for m in batch.get("members", [])]
        if not 1 <= len(rows) <= 5 or any(row is None for row in rows): errors.append("invalid batch") ; continue
        actual = [str(row["module"]) for row in rows if row]
        if batch.get("module_globs") != actual or any(not m.startswith("src/providers/") for m in actual): errors.append("stale batch target")
        if batch.get("fixture_globs") != [str(row["fixture"]) for row in rows if row]: errors.append("stale batch fixture")
        if member_modules.intersection(actual): errors.append("overlapping batch module")
        member_modules.update(actual)
    if member_modules != modules: errors.append("batch ownership coverage")
    return errors

def validate_round2_generated(providers: list[dict[str, object]], batches_: list[dict[str, object]], items: list[dict[str, object]], mappings_: list[dict[str, object]]) -> list[str]:
    errors: list[str] = []
    modules: set[str] = set()
    by_id = {str(row.get("id")): row for row in providers}
    if len(by_id) != 72: errors.append("provider count")
    for row in providers:
        source, module, family = str(row.get("source", "")), str(row.get("module", "")), str(row.get("family", ""))
        expected = f"src/providers/{_ROLE_MODULES.get(family, '')}/"
        if not source.startswith("src/") or not source.endswith(".cs"): errors.append("invalid source evidence")
        if not module.startswith(expected) or not module.endswith(".rs") or module in modules: errors.append("invalid canonical module")
        modules.add(module)
        try: fixture = json.loads((ROOT / str(row["fixture"])).read_text())
        except (OSError, KeyError, json.JSONDecodeError): errors.append("missing provider fixture"); continue
        if fixture.get("provider") != row.get("id") or fixture.get("source") != source : errors.append("unproven provider fixture")
    member_modules: set[str] = set()
    for batch in batches_:
        rows = [by_id.get(str(m)) for m in batch.get("members", [])]
        if not 1 <= len(rows) <= 5 or any(row is None for row in rows): errors.append("invalid batch") ; continue
        actual = [str(row["module"]) for row in rows if row]
        if batch.get("module_globs") != actual or any(not m.startswith("src/providers/") for m in actual): errors.append("stale batch target")
        if batch.get("fixture_globs") != [str(row["fixture"]) for row in rows if row]: errors.append("stale batch fixture")
        if member_modules.intersection(actual): errors.append("overlapping batch module")
        member_modules.update(actual)
    if member_modules != modules: errors.append("batch ownership coverage")
    return errors

def build() -> dict[Path, bytes]:
    if not SNAPSHOT.is_dir():
        raise SystemExit(f"vendored Sonarr snapshot not found: {SNAPSHOT}")
    providers = provider_rows()
    required = {"indexer": 10, "download_client": 20, "notification": 25, "import_list": 10}
    actual = {family: sum(row["family"] == family for row in providers) for family in required}
    if actual != required:
        raise SystemExit(f"provider discovery mismatch: expected {required}, got {actual}")
    items = api_items() + route_items() + table_items() + task_items() + behavior_items()
    tables = [item for item in items if item["kind"] == "table"]
    if len(tables) != 40 or not any(item["id"] == "table:autotagging" and "AutoTagging" in item["symbol"] for item in tables):
        raise SystemExit("table inventory must contain 40 rows including AutoTagging")
    items.extend({"id": row["id"], "kind": "provider", "source": row["source"], "symbol": row["implementation"]} for row in providers)
    indexed = {str(item["id"]): item for item in items}
    if len(indexed) != len(items):
        raise SystemExit("duplicate inventory IDs discovered")
    ordered = [indexed[key] for key in sorted(indexed)]
    provider_batches = batches(providers)
    mapping_rows = mappings(ordered)
    errors = validate_generated(providers, provider_batches, ordered, mapping_rows)
    if errors:
        raise SystemExit("invalid generated parity contracts: " + "; ".join(sorted(set(errors))))
    result = {
        OUT / "sonarr-inventory.json": dump({"snapshot": "Sonarr", "source_inputs": ["src/Sonarr.Api.V3/openapi.json", "src/Sonarr.Api.V5/openapi.json", "src/Sonarr.Api.V3", "src/Sonarr.Http", "src/NzbDrone.Core/Datastore/TableMapping.cs", "src/NzbDrone.Core/Jobs/TaskManager.cs", "src/NzbDrone.Core"], "items": ordered}),
        OUT / "ultrasonic-mapping.json": dump({"mappings": mapping_rows}),
        OUT / "provider-contracts.json": dump({"providers": providers, "batches": provider_batches}),
    }
    for row in providers:
        result[ROOT / str(row["fixture"])] = dump(provider_fixture(row))
    result[ROOT / "tests/parity/fixtures/surface.json"] = dump({"surface": "offline"})
    return result


def validate_committed_artifacts() -> list[str]:
    required = [OUT / name for name in ("sonarr-inventory.json", "ultrasonic-mapping.json", "provider-contracts.json")]
    fixtures = sorted((OUT / "fixtures").glob("*.json")) if (OUT / "fixtures").is_dir() else []
    if not fixtures:
        return ["committed provider fixtures are missing"]
    try:
        inventory, mapping, contracts = (json.loads(path.read_text()) for path in required)
    except (OSError, json.JSONDecodeError) as error:
        return [f"invalid committed artifact: {error}"]
    items, mappings_, providers, batches_ = inventory.get("items", []), mapping.get("mappings", []), contracts.get("providers", []), contracts.get("batches", [])
    if not all(isinstance(value, list) for value in (items, mappings_, providers, batches_)):
        return ["invalid committed artifact structure"]
    errors = validate_mappings(items, mappings_)
    item_ids = [str(item.get("id", "")) for item in items]
    mapping_ids = [str(row.get("inventory_id", "")) for row in mappings_]
    if len(item_ids) != len(set(item_ids)) or len(mapping_ids) != len(set(mapping_ids)) or set(item_ids) != set(mapping_ids):
        errors.append("stale inventory mapping relation")
    provider_ids = [str(row.get("id", "")) for row in providers]
    if not provider_ids or len(provider_ids) != len(set(provider_ids)):
        errors.append("invalid provider identifiers")
    for provider in providers:
        try:
            fixture = json.loads((ROOT / str(provider.get("fixture", ""))).read_text())
        except (OSError, json.JSONDecodeError):
            errors.append("missing provider fixture")
            continue
        if fixture.get("provider") != provider.get("id") or fixture.get("protocol") != provider.get("public_protocol") or not named_test_exists(str(provider.get("test", ""))):
            errors.append("stale provider contract relation")
    members = [member for batch in batches_ for member in batch.get("members", [])]
    if len(members) != len(set(members)) or set(members) != set(provider_ids):
        errors.append("stale provider batch relation")
    errors.extend(validate_round2_generated(providers, batches_, items, mappings_))
    return errors

def main() -> int:
    parser = argparse.ArgumentParser()
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--write", action="store_true")
    group.add_argument("--check", action="store_true")
    args = parser.parse_args()
    if args.check and not SNAPSHOT.is_dir():
        errors = validate_committed_artifacts()
        if errors:
            print("invalid committed parity artifacts:\n" + "\n".join(errors), file=sys.stderr)
            return 1
        return 0
    generated = build()
    stale = [str(path.relative_to(ROOT)) for path, content in generated.items() if not path.is_file() or path.read_bytes() != content]
    if args.check:
        if stale:
            print("stale generated parity artifacts:\n" + "\n".join(stale), file=sys.stderr)
            return 1
        return 0
    for path, content in generated.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
