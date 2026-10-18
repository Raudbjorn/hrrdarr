"""Record-level and set-level rules from spec sections 7 and 8 (checks 4-5 and the verdict rules)."""

from collections.abc import Mapping, Sequence
from typing import Any

from rrtools.issues import Issue
from rrtools.records import Loaded

DISCARD_ALLOWED_SLICES = frozenset({"platform"})  # S7 is classification-only (spec section 6)


def check_record(rule: Mapping[str, Any], *, slice_name: str) -> list[Issue]:
    rule_id = rule.get("id")
    issues: list[Issue] = []

    def add(code: str, message: str) -> None:
        issues.append(Issue(code, message, rule_id=rule_id))

    confidence, verdict = rule["confidence"], rule["verdict"]
    if confidence in ("confirmed", "inferred") and not rule["cites"]:
        add("rule.no-cites", f"{confidence} rules need at least one cite")
    if (confidence == "gap" or verdict == "decide") and not (rule["question"] or "").strip():
        add("rule.question-required", "gap and decide rules need a question for the author")
    keep_ok = confidence == "confirmed" and rule["intent"] == "intended" and not rule["stack_incidental"]
    if verdict == "keep" and not keep_ok:
        add("rule.keep-ineligible", "keep requires confirmed + intended + not stack_incidental")
    if verdict == "discard" and not (rule["stack_incidental"] or slice_name in DISCARD_ALLOWED_SLICES):
        add(
            "rule.discard-ineligible",
            f"discard requires stack_incidental or a slice in {sorted(DISCARD_ALLOWED_SLICES)}",
        )
    return issues


def check_set(loaded: Sequence[Loaded]) -> list[Issue]:
    issues: list[Issue] = []
    first_line: dict[str, int] = {}
    for item in loaded:
        rule_id = item.data["id"]
        if rule_id in first_line:
            message = f"{rule_id} is already defined on line {first_line[rule_id]}"
            issues.append(Issue("set.duplicate-id", message, rule_id=rule_id, line=item.line))
        else:
            first_line[rule_id] = item.line
    for item in loaded:
        rule_id = item.data["id"]
        for dep in item.data["depends_on"]:
            if dep == rule_id:
                issues.append(Issue("set.self-dependency", f"{rule_id} depends on itself", rule_id=rule_id, line=item.line))
            elif dep not in first_line:
                message = f"{rule_id} depends on {dep}, which is not defined in this file"
                issues.append(Issue("set.unresolved-dependency", message, rule_id=rule_id, line=item.line))
    return issues
