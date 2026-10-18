import pytest
from helpers import make_rule

from rrtools.consistency import check_record, check_set
from rrtools.records import Loaded


def record_codes(slice_name: str = "resume-domain", **overrides: object) -> list[str]:
    return [i.code for i in check_record(make_rule(**overrides), slice_name=slice_name)]


def test_a_clean_keep_rule_passes() -> None:
    assert record_codes() == []


@pytest.mark.parametrize("confidence", ["confirmed", "inferred"])
def test_evidence_based_rules_need_a_cite(confidence: str) -> None:
    assert record_codes(confidence=confidence, cites=[], verdict="change") == ["rule.no-cites"]


def test_gap_rules_may_have_no_cites_but_need_a_question() -> None:
    assert record_codes(confidence="gap", cites=[], verdict="decide", question=None) == ["rule.question-required"]
    assert record_codes(confidence="gap", cites=[], verdict="decide", question="Is X intended?") == []


def test_decide_needs_a_question_even_when_confirmed() -> None:
    assert record_codes(verdict="decide", question="  ") == ["rule.question-required"]


@pytest.mark.parametrize(
    "override",
    [{"confidence": "inferred"}, {"intent": "incidental"}, {"intent": "unknown"}, {"stack_incidental": True}],
)
def test_keep_requires_confirmed_intended_and_not_stack_incidental(override: dict[str, object]) -> None:
    assert "rule.keep-ineligible" in record_codes(**override)


def test_discard_needs_stack_incidental_or_platform_slice() -> None:
    assert record_codes(verdict="discard") == ["rule.discard-ineligible"]
    assert record_codes(verdict="discard", stack_incidental=True) == []
    assert record_codes("platform", verdict="discard") == []


@pytest.mark.parametrize("verdict", ["change", "decide"])
def test_change_and_decide_are_always_proposable(verdict: str) -> None:
    assert record_codes(verdict=verdict, question="Why?") == []


def loaded(*rules: dict[str, object]) -> list[Loaded]:
    return [Loaded(line=n, data=r) for n, r in enumerate(rules, start=1)]


def test_clean_set_passes() -> None:
    items = loaded(make_rule(id="RES-001"), make_rule(id="RES-002", depends_on=["RES-001"]))
    assert check_set(items) == []


def test_duplicate_id_points_at_the_first_definition() -> None:
    issues = check_set(loaded(make_rule(id="RES-001"), make_rule(id="RES-001")))
    assert [(i.code, i.line) for i in issues] == [("set.duplicate-id", 2)]
    assert "line 1" in issues[0].message


def test_unresolved_and_self_dependencies() -> None:
    issues = check_set(loaded(make_rule(id="RES-001", depends_on=["RES-001", "RES-999"])))
    assert sorted(i.code for i in issues) == ["set.self-dependency", "set.unresolved-dependency"]
