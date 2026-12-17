#!/usr/bin/env python3
"""Reject oversized newly changed source files without penalizing legacy modules."""
from __future__ import annotations

import argparse
import subprocess
from pathlib import Path

LIMITS = {".rs": 800, ".ts": 800, ".svelte": 800, ".mjs": 800}


def changed(base: str) -> list[Path]:
    output = subprocess.check_output(
        ["git", "diff", "--name-only", "--diff-filter=ACMR", f"{base}...HEAD"],
        text=True,
    )
    return [Path(line) for line in output.splitlines() if line]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--base", default="HEAD^1")
    args = parser.parse_args()
    failures = []
    for path in changed(args.base):
        limit = LIMITS.get(path.suffix)
        if limit is None or not path.is_file():
            continue
        lines = sum(1 for _ in path.open(encoding="utf-8"))
        if lines > limit:
            failures.append(f"{path}: {lines} lines exceeds new-file budget {limit}")
    if failures:
        print("\n".join(failures))
        return 1
    print(f"file-size budget OK ({len(changed(args.base))} changed paths checked)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
