"""Issue values returned by every check. Checks return issues; they do not raise for bad input."""

from dataclasses import dataclass
from enum import StrEnum


class Severity(StrEnum):
    ERROR = "error"  # hard gate: the run fails
    REPORT = "report"  # informational: counted, never fails the run


@dataclass(frozen=True)
class Issue:
    code: str
    message: str
    rule_id: str | None = None
    line: int | None = None  # 1-based line in rules.jsonl
    severity: Severity = Severity.ERROR
