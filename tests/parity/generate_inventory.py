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
TABLE = re.compile(r'\bMapper\.Entity<(?P<model>[\w.]+(?:<[^>]+>)?)>\(\s*\"(?P<table>[^\"]+)\"\s*\)')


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
    caps = [str(entry.get("name", "")) for entry in functional if isinstance(entry, dict)]
    capability_evidence = [evidence for entry in functional if isinstance(entry, dict) for evidence in entry.get("evidence", [])]
    if not all(caps) or not capability_evidence:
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

def validate_generated(providers: list[dict[str, object]], batches_: list[dict[str, object]], items: list[dict[str, object]], mappings_: list[dict[str, object]]) -> list[str]:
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
            if not values: errors.append(f"missing {key}")
            for value in values:
                evidence_error = validate_evidence(value, key)
                if evidence_error: errors.append(evidence_error)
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
