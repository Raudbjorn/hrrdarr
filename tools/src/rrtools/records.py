"""Load rules.jsonl into records, reporting malformed input as issues."""

import json
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from rrtools.issues import Issue


@dataclass(frozen=True)
class Loaded:
    line: int
    data: dict[str, Any]


def load_rules(path: Path) -> tuple[list[Loaded], list[Issue]]:
    try:
        text = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        return [], [Issue("io.read", f"cannot read {path}: {exc}")]

    loaded: list[Loaded] = []
    issues: list[Issue] = []
    # split on \n only: str.splitlines also splits on U+2028, which json.dumps(ensure_ascii=False) can emit
    for number, raw in enumerate(text.split("\n"), start=1):
        raw = raw.rstrip("\r")
        if not raw.strip():
            continue
        try:
            data = json.loads(raw)
        except json.JSONDecodeError as exc:
            issues.append(Issue("jsonl.parse", f"invalid JSON: {exc.msg} (column {exc.colno})", line=number))
            continue
        if not isinstance(data, dict):
            issues.append(Issue("jsonl.not-object", f"expected a JSON object, got {type(data).__name__}", line=number))
            continue
        loaded.append(Loaded(line=number, data=data))

    if not loaded and not issues:
        issues.append(Issue("jsonl.empty", f"{path} contains no rule records"))
    return loaded, issues
