import pytest
from helpers import make_rule

from rrtools.schema import validate_record

REQUIRED = [
    "id", "kind", "title", "given", "when", "then", "cites", "origin",
    "confidence", "intent", "stack_incidental", "verdict", "verdict_reason",
    "depends_on", "oracle", "question",
]


def test_valid_record_has_no_issues() -> None:
    assert validate_record(make_rule()) == []


@pytest.mark.parametrize("field", REQUIRED)
def test_missing_required_field_is_reported(field: str) -> None:
    rule = make_rule()
    del rule[field]
    issues = validate_record(rule)
    assert [i.code for i in issues] == ["schema.invalid"]
    assert field in issues[0].message


@pytest.mark.parametrize(
    ("field", "value"),
    [
        ("kind", "rule"), ("origin", "vibes"), ("confidence", "sure"), ("intent", "maybe"),
        ("verdict", "approve"), ("id", "res-1"), ("id", "RES-1"), ("stack_incidental", "no"),
    ],
)
def test_bad_value_is_reported(field: str, value: object) -> None:
    issues = validate_record(make_rule(**{field: value}))
    assert issues
    assert {i.code for i in issues} == {"schema.invalid"}


def test_unknown_field_is_rejected() -> None:
    issues = validate_record(make_rule(layer="core"))
    assert issues and "layer" in issues[0].message


@pytest.mark.parametrize("bad", [{"path": "a.ts", "start": 0, "end": 1, "quote": "x"},
                                 {"path": "a.ts", "start": 1, "end": 1},
                                 {"path": "", "start": 1, "end": 1, "quote": "x"}])
def test_malformed_cite_is_reported(bad: dict[str, object]) -> None:
    assert validate_record(make_rule(cites=[bad]))


@pytest.mark.parametrize("question", [None, "Is the slug case-sensitive?"])
def test_question_may_be_null_or_text(question: str | None) -> None:
    assert validate_record(make_rule(question=question)) == []


def test_non_string_id_gives_no_rule_id() -> None:
    issues = validate_record(make_rule(id=5))
    assert issues and issues[0].rule_id is None


def test_rule_id_and_line_are_attached() -> None:
    issues = validate_record(make_rule(kind="nope"), line=7)
    assert issues[0].rule_id == "RES-001"
    assert issues[0].line == 7
