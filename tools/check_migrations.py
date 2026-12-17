#!/usr/bin/env python3
"""Check migration filename invariants without rewriting legacy history.

The two 0080 files are an intentional compatibility exception: both are already
part of the published migration lineage. New duplicate prefixes are rejected.
Use --new-prefix N in release tooling to require a new migration to advance the
current highest prefix.
"""
from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

NAME = re.compile(r"^(?P<prefix>\d{4})_(?P<name>[a-z0-9][a-z0-9_]*?)\.sql$")
LEGACY_DUPLICATES = {80}


def prefixes(root: Path) -> list[tuple[int, Path]]:
    found: list[tuple[int, Path]] = []
    for path in sorted(root.glob("*.sql")):
        match = NAME.match(path.name)
        if not match:
            raise SystemExit(f"invalid migration filename: {path.name}")
        found.append((int(match["prefix"]), path))
    return found


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("root", nargs="?", type=Path, default=Path("migrations"))
    parser.add_argument("--new-prefix", type=int)
    args = parser.parse_args()

    found = prefixes(args.root)
    by_prefix: dict[int, list[Path]] = {}
    for prefix, path in found:
        by_prefix.setdefault(prefix, []).append(path)
    legacy_pair = {"0080_import_lists.sql", "0080_library_root_health.sql"}
    for prefix, paths in sorted(by_prefix.items()):
        names = {path.name for path in paths}
        if len(paths) > 1 and names != legacy_pair:
            listed = ", ".join(sorted(names))
            print(f"duplicate migration prefix {prefix:04d}: {listed}", file=sys.stderr)
            return 1
        if prefix in LEGACY_DUPLICATES and names != legacy_pair:
            listed = ", ".join(sorted(names))
            print(f"unexpected 0080 legacy set: {listed}", file=sys.stderr)
            return 1
    if args.new_prefix is not None:
        highest = max((prefix for prefix, _ in found), default=0)
        if args.new_prefix <= highest:
            print(
                f"new migration prefix {args.new_prefix:04d} must exceed current {highest:04d}",
                file=sys.stderr,
            )
            return 1
    gaps = [
        f"{left:04d}..{right:04d}"
        for left, right in zip(sorted(by_prefix), sorted(by_prefix)[1:])
        if right - left > 1
    ]
    if gaps:
        print("legacy migration gaps: " + ", ".join(gaps))
    print(f"migration prefixes OK ({len(found)} files; highest {max(by_prefix):04d})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
