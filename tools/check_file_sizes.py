#!/usr/bin/env python3
"""Reject oversized newly changed source files without penalizing legacy modules."""
from __future__ import annotations

import argparse
import subprocess
from pathlib import Path

LIMITS = {".rs": 800, ".ts": 800, ".svelte": 800, ".mjs": 800}
# Small line delta allowed when relocating an already-oversized legacy module (e.g. mod/import path adjustments).
LEGACY_RENAME_GRACE_LINES = 20


def changed(base: str) -> list[tuple[str, Path, Path | None]]:
    output = subprocess.check_output(
        ["git", "diff", "-z", "--name-status", "--diff-filter=ACR", f"{base}...HEAD"]
    )
    tokens = [tok for tok in output.decode().split("\0") if tok]
    entries: list[tuple[str, Path, Path | None]] = []
    idx = 0
    while idx < len(tokens):
        status = tokens[idx]
        idx += 1
        if status.startswith(("R", "C")):
            old_path = Path(tokens[idx])
            new_path = Path(tokens[idx + 1])
            idx += 2
            entries.append((status[0], new_path, old_path))
        else:
            new_path = Path(tokens[idx])
            idx += 1
            entries.append((status[0], new_path, None))
    return entries


def base_line_count(base: str, path: Path) -> int | None:
    try:
        blob = subprocess.check_output(
            ["git", "show", f"{base}:{path.as_posix()}"], stderr=subprocess.DEVNULL
        )
    except subprocess.CalledProcessError:
        return None
    return len(blob.splitlines())


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--base", default="HEAD^1")
    args = parser.parse_args()
    entries = changed(args.base)
    failures = []
    for status, path, old_path in entries:
        limit = LIMITS.get(path.suffix)
        if limit is None or not path.is_file():
            continue
        lines = sum(1 for _ in path.open(encoding="utf-8"))
        if lines <= limit:
            continue
        if status == "R" and old_path is not None:
            old_lines = base_line_count(args.base, old_path)
            if old_lines is not None and old_lines > limit and lines <= old_lines + LEGACY_RENAME_GRACE_LINES:
                continue
        failures.append(f"{path}: {lines} lines exceeds new-file budget {limit}")
    if failures:
        print("\n".join(failures))
        return 1
    print(f"file-size budget OK ({len(entries)} changed paths checked)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
