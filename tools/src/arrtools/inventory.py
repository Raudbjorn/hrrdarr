"""Per-directory size inventory for any layout (Plan 1's inventory.sh only knows apps/ and packages/)."""

import argparse
import csv
import math
import uuid
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path, PurePosixPath
from typing import Any

from rrtools.cli import _common, _emit, _log
from rrtools.issues import Issue, Severity
from rrtools.slices import list_files

CHARS_PER_TOKEN = 4  # rough estimate used for budgeting only; always labelled an estimate
TSV_HEADER = ["directory", "files", "bytes", "est_tokens"]


@dataclass(frozen=True)
class DirStat:
    directory: str
    files: int
    bytes: int
    est_tokens: int


def group_of(path: str, depth: int) -> str:
    parts = PurePosixPath(path).parent.parts
    return "/".join(parts[:depth]) or "."


def dir_stats(root: Path, depth: int) -> tuple[list[DirStat], list[Issue]]:
    if depth < 1:
        return [], [Issue("inventory.depth", f"depth must be at least 1, got {depth}")]
    files = list_files(root)
    if not files:
        return [], [Issue("inventory.no-files", f"no files under {root}; check the snapshot path")]
    totals: dict[str, list[int]] = {}
    issues: list[Issue] = []
    for rel in files:
        try:
            size = (root / rel).stat().st_size
        except OSError as exc:  # a dangling symlink in the snapshot
            issues.append(Issue("inventory.unreadable", f"{rel}: {exc}", severity=Severity.REPORT))
            continue
        entry = totals.setdefault(group_of(rel, depth), [0, 0])
        entry[0] += 1
        entry[1] += size
    if not totals:  # every listed file failed stat(); an empty result must not pass as clean
        message = f"all {len(files)} listed files under {root} were unreadable; check the snapshot path"
        return [], [*issues, Issue("inventory.no-files", message)]
    stats = [DirStat(name, count, size, math.ceil(size / CHARS_PER_TOKEN)) for name, (count, size) in sorted(totals.items())]
    return stats, issues


def write_dirs_tsv(stats: Sequence[DirStat], path: Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    temp = path.with_name(f"{path.name}.{uuid.uuid4().hex}.tmp")  # same directory, so the rename is atomic
    try:
        with temp.open("x", encoding="utf-8", newline="") as handle:
            writer = csv.writer(handle, delimiter="\t", lineterminator="\n")
            writer.writerow(TSV_HEADER)
            for s in stats:
                writer.writerow([s.directory, s.files, s.bytes, s.est_tokens])
        temp.replace(path)
    finally:
        temp.unlink(missing_ok=True)  # already renamed on success; removes the partial file on failure


def _inventory(args: argparse.Namespace) -> int:
    run_id = uuid.uuid4().hex[:8]
    _log(run_id, "inventory.start", source=args.source, depth=args.depth)
    stats, issues = dir_stats(args.source, args.depth)
    if stats:
        try:
            write_dirs_tsv(stats, args.out)
        except (OSError, ValueError) as exc:  # ValueError: a name that cannot be encoded as UTF-8
            issues.append(Issue("io.write", f"cannot write {args.out}: {exc}"))
    return _emit(run_id, "inventory", args.format, len(stats), "dirs", issues, args.limit)


def register(sub: Any) -> None:
    parser = sub.add_parser("inventory", help="count files, bytes and estimated tokens per directory")
    parser.add_argument("--source", type=Path, required=True, help="snapshot root")
    parser.add_argument("--depth", type=int, default=3, help="directory components to group by")
    parser.add_argument("--out", type=Path, required=True, help="dirs.tsv to write")
    _common(parser)
    parser.set_defaults(handler=_inventory)
