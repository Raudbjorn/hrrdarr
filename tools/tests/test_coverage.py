from pathlib import Path

from helpers import make_rule

from rrtools.coverage import cited_paths, read_path_list, uncited_files, unmapped_test_files
from rrtools.issues import Severity


def cite(path: str) -> dict[str, object]:
    return {"path": path, "start": 1, "end": 1, "quote": "x"}


def test_cited_paths_are_normalized() -> None:
    assert cited_paths([make_rule(cites=[cite("./a/../b.ts"), cite("c.ts")])]) == {"b.ts", "c.ts"}


def test_unmapped_test_files_skip_cited_and_waived() -> None:
    rules = [make_rule(cites=[cite("a.test.ts")])]
    issues = unmapped_test_files(rules, ["./a.test.ts", "b.test.ts", "c.test.ts"], waived=["c.test.ts"])
    assert [i.message.split()[0] for i in issues] == ["b.test.ts"]
    assert {i.code for i in issues} == {"coverage.test-unmapped"}
    assert {i.severity for i in issues} == {Severity.REPORT}


def test_uncited_files_lists_the_gaps_sorted() -> None:
    rules = [make_rule(cites=[cite("src/a.ts")])]
    issues = uncited_files(rules, ["src/z.ts", "src/a.ts", "src/m.ts"])
    assert [i.message.split()[0] for i in issues] == ["src/m.ts", "src/z.ts"]
    assert {i.code for i in issues} == {"coverage.file-uncited"}


def test_read_path_list_skips_blanks_and_comments(tmp_path: Path) -> None:
    path = tmp_path / "list.txt"
    path.write_text("a.ts\n\n# a comment\n  b.ts  \n", encoding="utf-8")
    assert read_path_list(path) == (["a.ts", "b.ts"], [])


def test_read_path_list_missing_file_is_an_error_issue(tmp_path: Path) -> None:
    paths, issues = read_path_list(tmp_path / "nope.txt")
    assert paths == []
    assert [(i.code, i.severity) for i in issues] == [("io.read", Severity.ERROR)]
