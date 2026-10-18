import pytest
from helpers import make_rule

from rrtools.domain_lint import lint_record


def messages(**overrides: object) -> list[str]:
    return [i.message for i in lint_record(make_rule(**overrides))]


def test_domain_phrasing_passes() -> None:
    assert lint_record(make_rule(title="Creating a resume with a taken slug fails")) == []


def test_spec_example_post_returns_409_is_flagged() -> None:
    found = messages(then="POST returns 409")
    assert any("http-verb" in m for m in found)
    assert any("http-status" in m for m in found)


@pytest.mark.parametrize(
    ("field", "text", "kind"),
    [
        ("then", "HTTP 409 is sent back", "http-status"),
        ("then", "the status code 404 is shown", "http-status"),
        ("when", "the client calls /api/rpc/resume/create", "route-path"),
        ("given", "the oRPC procedure is protected", "framework"),
        ("title", "React renders the list", "framework"),
        ("then", "Drizzle rejects the insert", "framework"),
    ],
)
def test_stack_terms_are_flagged_per_field(field: str, text: str, kind: str) -> None:
    found = messages(**{field: text})
    assert any(kind in m and field in m for m in found)


@pytest.mark.parametrize("text", ["returns 100 items", "Delete the resume", "reads and/or writes the file"])
def test_ordinary_prose_is_not_flagged(text: str) -> None:
    assert lint_record(make_rule(then=text)) == []


def test_stack_incidental_records_are_skipped() -> None:
    assert lint_record(make_rule(then="POST returns 409 via oRPC", stack_incidental=True)) == []


def test_issue_carries_the_rule_id() -> None:
    assert lint_record(make_rule(then="POST returns 409"))[0].rule_id == "RES-001"
