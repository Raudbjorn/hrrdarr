"""Completeness reports (spec section 8): report-only, they never fail a run."""

import os
from collections.abc import Iterable, Mapping
from pathlib import Path
from typing import Any

from rrtools.issues import Issue, Severity


def normalize_path(path: str) -> str:
    return os.path.normpath(path).replace("\\", "/")


def cited_paths(rules: Iterable[Mapping[str, Any]]) -> set[str]:
    return {normalize_path(cite["path"]) for rule in rules for cite in rule["cites"]}


def unmapped_test_files(
    rules: Iterable[Mapping[str, Any]], test_files: Iterable[str], waived: Iterable[str]
) -> list[Issue]:
    cited = cited_paths(rules)
    skip = {normalize_path(path) for path in waived}
    missing = sorted({normalize_path(path) for path in test_files} - cited - skip)
    return [
        Issue("coverage.test-unmapped", f"{path} is cited by no rule and not waived as not-behavioral", severity=Severity.REPORT)
        for path in missing
    ]


def uncited_files(rules: Iterable[Mapping[str, Any]], slice_files: Iterable[str]) -> list[Issue]:
    missing = sorted({normalize_path(path) for path in slice_files} - cited_paths(rules))
    return [
        Issue("coverage.file-uncited", f"{path} is in the slice but cited by no rule", severity=Severity.REPORT)
        for path in missing
    ]


def read_path_list(path: Path) -> tuple[list[str], list[Issue]]:
    try:
        text = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        return [], [Issue("io.read", f"cannot read {path}: {exc}")]
    lines = [line.strip() for line in text.splitlines()]
    return [line for line in lines if line and not line.startswith("#")], []
