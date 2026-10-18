from helpers import make_rule

from rrtools.render import render_rules_md


def test_decide_rules_come_first_and_output_is_order_independent() -> None:
    rules = [
        make_rule(id="RES-002", verdict="keep"),
        make_rule(id="RES-001", verdict="decide", question="Is the slug case-sensitive?"),
    ]
    text = render_rules_md("resume-domain", rules)
    assert text.index("RES-001") < text.index("RES-002")
    assert text == render_rules_md("resume-domain", list(reversed(rules)))


def test_header_counts_and_slice_name() -> None:
    text = render_rules_md("resume-domain", [make_rule(id="RES-001"), make_rule(id="RES-002", verdict="change")])
    assert text.startswith("# Rules: resume-domain")
    assert "2 rules (decide: 0, change: 1, keep: 1, discard: 0)" in text


def test_question_cites_and_given_when_then_are_rendered() -> None:
    text = render_rules_md("s", [make_rule(verdict="decide", question="Why?")])
    assert "> Question: Why?" in text
    assert "`a.ts:1-2`" in text
    assert "**Given** a user already owns a resume" in text
    assert "**Then** creation is rejected" in text
