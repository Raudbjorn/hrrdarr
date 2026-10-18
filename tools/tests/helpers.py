import json
from collections.abc import Iterable, Mapping
from pathlib import Path
from typing import Any


def make_rule(**overrides: Any) -> dict[str, Any]:
    """A valid, citation-bearing record. Tests override only the field under test."""
    rule: dict[str, Any] = {
        "id": "RES-001",
        "kind": "invariant",
        "title": "Slug must be unique per user",
        "given": "a user already owns a resume with slug 'cv'",
        "when": "the user creates another resume with slug 'cv'",
        "then": "creation is rejected",
        "cites": [{"path": "a.ts", "start": 1, "end": 2, "quote": "export const a = 1;"}],
        "origin": "code",
        "confidence": "confirmed",
        "intent": "intended",
        "stack_incidental": False,
        "verdict": "keep",
        "verdict_reason": "core invariant",
        "depends_on": [],
        "oracle": [],
        "question": None,
    }
    rule.update(overrides)
    return rule


def write_jsonl(path: Path, rules: Iterable[Mapping[str, Any]]) -> None:
    path.write_text("".join(json.dumps(r, ensure_ascii=False) + "\n" for r in rules), encoding="utf-8")
