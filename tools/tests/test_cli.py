import json
import logging
from pathlib import Path

import pytest
from helpers import make_rule, write_jsonl

from rrtools.cli import main

CITE_A = {"path": "a.ts", "start": 1, "end": 1, "quote": "line one"}


@pytest.fixture
def workspace(tmp_path: Path) -> Path:
    source = tmp_path / "source"
    source.mkdir()
    (source / "a.ts").write_text("line one\nexport const a = 1;\n", encoding="utf-8")
    write_jsonl(tmp_path / "rules.jsonl", [make_rule(id="RES-001"), make_rule(id="RES-002", cites=[CITE_A])])
    return tmp_path


def verify(workspace: Path, *extra: str) -> int:
    argv = ["verify-citations", str(workspace / "rules.jsonl"), "--source", str(workspace / "source"),
            "--slice", "resume-domain", *extra]
    return main(argv)


def test_clean_run_exits_zero(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    assert verify(workspace) == 0
    assert "2 rules, 0 errors, 0 reports" in capsys.readouterr().out


def test_bad_quote_exits_one(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    bad = {**CITE_A, "quote": "not in the file"}
    write_jsonl(workspace / "rules.jsonl", [make_rule(cites=[bad])])
    assert verify(workspace) == 1
    assert "cite.quote-mismatch" in capsys.readouterr().out


def test_empty_rules_file_fails_instead_of_passing(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    (workspace / "rules.jsonl").write_text("", encoding="utf-8")
    assert verify(workspace) == 1
    assert "jsonl.empty" in capsys.readouterr().out


def test_malformed_line_is_reported_with_its_line_number(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    with (workspace / "rules.jsonl").open("a", encoding="utf-8") as handle:
        handle.write('{"id"\n')
    assert verify(workspace) == 1
    out = capsys.readouterr().out
    assert "jsonl.parse" in out and "-@3" in out


def test_stack_terms_fail_the_run(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    write_jsonl(workspace / "rules.jsonl", [make_rule(then="POST returns 409")])
    assert verify(workspace) == 1
    assert "lint.stack-term" in capsys.readouterr().out


def test_schema_failures_skip_the_semantic_checks(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    broken = make_rule(kind="nope", cites=[{**CITE_A, "path": "missing.ts"}])
    write_jsonl(workspace / "rules.jsonl", [broken])
    assert verify(workspace) == 1
    out = capsys.readouterr().out
    assert "schema.invalid" in out and "cite." not in out


def test_json_format_ends_with_a_summary(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    assert verify(workspace, "--format", "json") == 0
    last = json.loads(capsys.readouterr().out.strip().splitlines()[-1])
    assert last == {"summary": {"rules": 2, "errors": 0, "reports": 0}}


def test_coverage_reports_never_fail_the_run(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    tests = workspace / "tests.txt"
    tests.write_text("tests/x.test.ts\n", encoding="utf-8")
    assert verify(workspace, "--test-files", str(tests)) == 0
    assert "coverage.test-unmapped" in capsys.readouterr().out

    waived = workspace / "waived.txt"
    waived.write_text("tests/x.test.ts\n", encoding="utf-8")
    assert verify(workspace, "--test-files", str(tests), "--waived", str(waived)) == 0
    assert "coverage.test-unmapped" not in capsys.readouterr().out


def test_unreadable_list_is_an_error(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    assert verify(workspace, "--test-files", str(workspace / "nope.txt")) == 1
    assert "io.read" in capsys.readouterr().out


def test_run_id_is_logged(workspace: Path, caplog: pytest.LogCaptureFixture) -> None:
    caplog.set_level(logging.INFO, logger="rrtools")
    verify(workspace)
    assert "event=verify.start" in caplog.text and "run=" in caplog.text


def test_render_writes_markdown(workspace: Path) -> None:
    out = workspace / "rules.md"
    assert main(["render-rules", str(workspace / "rules.jsonl"), "--slice", "resume-domain", "--output", str(out)]) == 0
    assert out.read_text(encoding="utf-8").startswith("# Rules: resume-domain")


def test_render_refuses_invalid_records_and_writes_nothing(workspace: Path) -> None:
    write_jsonl(workspace / "rules.jsonl", [make_rule(kind="nope")])
    out = workspace / "rules.md"
    assert main(["render-rules", str(workspace / "rules.jsonl"), "--slice", "s", "--output", str(out)]) == 1
    assert not out.exists()
