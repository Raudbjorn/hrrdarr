"""Stage 0 partition check (spec section 5): every snapshot file is in exactly one slice, or falls to 'ignored'."""

import json
import os
from collections import Counter
from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path, PurePosixPath
from typing import Any

from rrtools.issues import Issue, Severity

SKIP_DIRS = frozenset({".git", ".ua", ".understand-anything", "node_modules"})
IGNORED_OWNER = "<ignored>"
UNASSIGNED = "<unassigned>"
CONFLICT = "<conflict>"
GRAPH_EDGE_TYPES = frozenset({"imports", "calls", "depends_on"})
MAX_GRAPH_BYTES = 200 * 1024 * 1024  # bytes; a larger graph file is refused


def _matches(path: str, patterns: Iterable[str]) -> bool:
    posix = PurePosixPath(path)
    return any(posix.full_match(pattern) for pattern in patterns)


@dataclass(frozen=True)
class SliceDef:
    include: tuple[str, ...]
    exclude: tuple[str, ...] = ()


@dataclass(frozen=True)
class SliceMap:
    slices: dict[str, SliceDef]
    ignored: dict[str, str]  # glob -> reason; the fallback bucket for files no slice claims

    def claimers(self, path: str) -> list[str]:
        return [n for n, d in self.slices.items() if _matches(path, d.include) and not _matches(path, d.exclude)]

    def owners(self, path: str) -> list[str]:
        claimed = self.claimers(path)
        if claimed:
            return claimed
        return [IGNORED_OWNER] if _matches(path, self.ignored) else []

    def owner_of(self, path: str) -> str | None:
        owners = self.owners(path)
        return owners[0] if len(owners) == 1 and owners[0] != IGNORED_OWNER else None


def _is_str_list(value: object) -> bool:
    return isinstance(value, list) and all(isinstance(item, str) for item in value)


def parse_slice_map(raw: Mapping[str, Any]) -> tuple[SliceMap | None, list[Issue]]:
    issues: list[Issue] = []

    def bad(message: str) -> None:
        issues.append(Issue("slices.config", message))

    slices_raw = raw.get("slices")
    ignored_raw = raw.get("ignored", {})
    if not isinstance(slices_raw, dict) or not slices_raw:
        bad("'slices' must be a non-empty object")
        return None, issues
    if not isinstance(ignored_raw, dict):
        bad("'ignored' must be an object of glob -> reason")
        return None, issues

    slices: dict[str, SliceDef] = {}
    for name, body in slices_raw.items():
        include = body.get("include") if isinstance(body, dict) else None
        exclude = body.get("exclude", []) if isinstance(body, dict) else None
        if not _is_str_list(include) or not include:
            bad(f"slice {name}: 'include' must be a non-empty list of globs")
        elif not _is_str_list(exclude):
            bad(f"slice {name}: 'exclude' must be a list of globs")
        else:
            slices[name] = SliceDef(tuple(include), tuple(exclude))
    for pattern, reason in ignored_raw.items():
        if not isinstance(reason, str) or not reason.strip():
            bad(f"ignored {pattern!r}: a non-empty reason is required")
    if issues:
        return None, issues
    return SliceMap(slices, dict(ignored_raw)), []


def load_slice_map(path: Path) -> tuple[SliceMap | None, list[Issue]]:
    try:
        raw = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
        return None, [Issue("io.read", f"cannot read slice map {path}: {exc}")]
    if not isinstance(raw, dict):
        return None, [Issue("slices.config", "slice map must be a JSON object")]
    return parse_slice_map(raw)


def list_files(root: Path) -> list[str]:
    found: list[str] = []
    for current, dirs, files in os.walk(root):
        dirs[:] = sorted(d for d in dirs if d not in SKIP_DIRS)
        base = Path(current).relative_to(root)
        found.extend((base / name).as_posix() for name in files)
    return sorted(found)


def check_partition(files: Sequence[str], slice_map: SliceMap) -> tuple[list[Issue], Counter[str]]:
    issues: list[Issue] = []
    counts: Counter[str] = Counter()
    if not files:  # a wrong --source must not pass as a clean partition
        issues.append(Issue("slices.no-files", "no files to partition; check that --source is the snapshot root"))
        return issues, counts
    unclaimed: list[str] = []
    for path in files:
        if not slice_map.claimers(path):
            unclaimed.append(path)
        owners = slice_map.owners(path)
        if not owners:
            counts[UNASSIGNED] += 1
            issues.append(Issue("slices.unassigned", f"{path} belongs to no slice and matches no ignored pattern"))
        elif len(owners) > 1:
            counts[CONFLICT] += 1
            issues.append(Issue("slices.multi-assigned", f"{path} is claimed by {', '.join(owners)}"))
        else:
            counts[owners[0]] += 1
    issues += _dead_patterns(files, unclaimed, slice_map)
    return issues, counts


def _dead_patterns(files: Sequence[str], unclaimed: Sequence[str], slice_map: SliceMap) -> list[Issue]:
    issues: list[Issue] = []
    for name, definition in slice_map.slices.items():
        for pattern in definition.include:
            if not _matches_any(files, pattern):
                message = f"slice {name}: include {pattern!r} matches no file"
                issues.append(Issue("slices.dead-pattern", message, severity=Severity.REPORT))
    for pattern in slice_map.ignored:
        if not _matches_any(unclaimed, pattern):
            message = f"ignored {pattern!r} matches no file that a slice leaves unclaimed"
            issues.append(Issue("slices.dead-pattern", message, severity=Severity.REPORT))
    return issues


def _matches_any(paths: Iterable[str], pattern: str) -> bool:
    return any(PurePosixPath(path).full_match(pattern) for path in paths)


def load_graph(path: Path) -> tuple[dict[str, Any] | None, list[Issue]]:
    try:
        if path.stat().st_size > MAX_GRAPH_BYTES:
            return None, [Issue("io.read", f"graph {path} exceeds {MAX_GRAPH_BYTES} bytes")]
        raw = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
        return None, [Issue("io.read", f"cannot read graph {path}: {exc}")]
    if not isinstance(raw, dict):
        return None, [Issue("io.read", f"graph {path} is not a JSON object")]
    return raw, []


def _relative(file_path: str, root: Path) -> str | None:
    path = Path(file_path)
    if path.is_absolute():
        try:
            path = path.relative_to(root)
        except ValueError:
            return None
    return PurePosixPath(os.path.normpath(path.as_posix())).as_posix()


def cross_slice_edges(graph: Mapping[str, Any], slice_map: SliceMap, root: Path) -> dict[tuple[str, str], int]:
    paths = {n["id"]: n["filePath"] for n in graph.get("nodes", []) if n.get("id") and n.get("filePath")}
    counts: Counter[tuple[str, str]] = Counter()
    for edge in graph.get("edges", []):
        if edge.get("type") not in GRAPH_EDGE_TYPES:
            continue
        source, target = paths.get(edge.get("source")), paths.get(edge.get("target"))
        if not source or not target:
            continue
        a, b = _relative(source, root), _relative(target, root)
        src_slice = slice_map.owner_of(a) if a else None
        dst_slice = slice_map.owner_of(b) if b else None
        if src_slice and dst_slice and src_slice != dst_slice:
            counts[(src_slice, dst_slice)] += 1
    return dict(counts)
