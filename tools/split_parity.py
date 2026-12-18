#!/usr/bin/env python3
"""Produce review-sized parity views from the authoritative root ledger."""
from __future__ import annotations

from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "docs" / "parity-ledger.md"
OUT = ROOT / "docs" / "parity"
BUCKETS = {
    "library": {
        "Frontend views",
        "Persistence and recovery requirements",
        "Frontend routes and native workflows",
        "Actions within or alongside these views",
    },
    "providers": {
        "Indexers",
        "Download clients",
        "Notifications",
        "Metadata consumers",
        "Import lists",
        "Concrete providers — December source inventory",
    },
    "pipelines": {
        "Scheduled jobs",
        "User-invoked commands",
        "Search and decision engine",
        "End-to-end scenarios",
    },
    "policies": {"API capabilities (Sonarr/Radarr V3 controllers)"},
    "system": {
        "Foundations and early blockers",
        "Health checks",
        "December native checks",
        "December client contract crosswalk",
        "December domain crosswalks",
        "Deferred work: open issues",
        "Maintenance and integration",
    },
}


def bucket_for(title: str) -> str:
    for bucket, titles in BUCKETS.items():
        if title in titles:
            return bucket
    return "system"


def rewrite_links(line: str) -> str:
    def replace(match: re.Match[str]) -> str:
        target = match.group(1)
        if re.match(r"^[A-Za-z][A-Za-z0-9+.-]*:", target):
            return f"]({target})"
        if target.startswith("docs/"):
            target = "../" + target.removeprefix("docs/")
        elif target.startswith("../"):
            target = "../../" + target.removeprefix("../")
        elif target.startswith("#"):
            target = "../parity-ledger.md" + target
        else:
            target = "../" + target
        return f"]({target})"

    return re.sub(r"\]\(([^)]+)\)", replace, line)


def main() -> None:
    lines = SOURCE.read_text(encoding="utf-8").splitlines()
    sections: dict[str, list[str]] = {bucket: [] for bucket in BUCKETS}
    references = [line for line in lines if line.startswith("[") and "]: " in line]
    current = "system"
    title = "Ledger context"
    for line in lines:
        if line.startswith("## "):
            title = line[3:].strip()
            current = bucket_for(title)
        elif line.startswith("### ") or line.startswith("#### "):
            # Nested tables belong to the nearest major section.
            pass
        sections[current].append(line)

    for bucket, body in sections.items():
        while body and not body[-1]:
            body.pop()
        text = "\n".join(
            [
                f"# Parity view: {bucket}",
                "",
                "Generated from [`../parity-ledger.md`](../parity-ledger.md). Edit the root ledger and rerun `python3 tools/split_parity.py`.",
                "",
                *(rewrite_links(line) for line in body),
                "",
                *references,
            ]
        ) + "\n"
        (OUT / f"{bucket}.md").write_text(text, encoding="utf-8")


if __name__ == "__main__":
    main()
