from pathlib import Path

from rrtools.citations import check_cites
from rrtools.issues import Issue, Severity


def test_rrtools_is_importable_from_the_pinned_dependency() -> None:
    assert Issue("x.y", "m").severity is Severity.ERROR


def test_rrtools_citation_check_runs_unchanged(tmp_path: Path) -> None:
    (tmp_path / "a.cs").write_text("class A {}\n", encoding="utf-8")
    rule = {"id": "RQUA-001", "cites": [{"path": "a.cs", "start": 1, "end": 1, "quote": "class A {}"}]}
    assert check_cites(rule, tmp_path) == []
