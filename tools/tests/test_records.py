import json
from pathlib import Path

from helpers import make_rule, write_jsonl

from rrtools.records import load_rules


def test_loads_records_with_line_numbers(tmp_path: Path) -> None:
    path = tmp_path / "rules.jsonl"
    write_jsonl(path, [make_rule(id="RES-001"), make_rule(id="RES-002")])
    loaded, issues = load_rules(path)
    assert issues == []
    assert [item.line for item in loaded] == [1, 2]
    assert loaded[1].data["id"] == "RES-002"


def test_blank_lines_and_crlf_are_tolerated(tmp_path: Path) -> None:
    line = json.dumps(make_rule())
    path = tmp_path / "rules.jsonl"
    path.write_bytes(f"{line}\r\n\r\n{line}\r\n\n".encode())
    loaded, issues = load_rules(path)
    assert issues == []
    assert [item.line for item in loaded] == [1, 3]


def test_u2028_inside_a_string_does_not_split_the_record(tmp_path: Path) -> None:
    path = tmp_path / "rules.jsonl"
    path.write_text(json.dumps(make_rule(title="a\u2028b"), ensure_ascii=False) + "\n", encoding="utf-8")
    loaded, issues = load_rules(path)
    assert issues == []
    assert loaded[0].data["title"] == "a\u2028b"


def test_truncated_line_is_reported_with_its_line_number(tmp_path: Path) -> None:
    path = tmp_path / "rules.jsonl"
    path.write_text(json.dumps(make_rule()) + '\n{"id": "RES-002", "kind"\n', encoding="utf-8")
    loaded, issues = load_rules(path)
    assert len(loaded) == 1
    assert [(i.code, i.line) for i in issues] == [("jsonl.parse", 2)]


def test_non_object_line_is_reported(tmp_path: Path) -> None:
    path = tmp_path / "rules.jsonl"
    path.write_text("[1, 2]\n", encoding="utf-8")
    loaded, issues = load_rules(path)
    assert loaded == []
    assert [(i.code, i.line) for i in issues] == [("jsonl.not-object", 1)]


def test_empty_or_all_blank_file_is_an_error(tmp_path: Path) -> None:
    for content in ("", "\n\n  \n"):
        path = tmp_path / "rules.jsonl"
        path.write_text(content, encoding="utf-8")
        loaded, issues = load_rules(path)
        assert loaded == []
        assert [i.code for i in issues] == ["jsonl.empty"]


def test_missing_file_is_an_issue_not_an_exception(tmp_path: Path) -> None:
    loaded, issues = load_rules(tmp_path / "nope.jsonl")
    assert loaded == []
    assert [i.code for i in issues] == ["io.read"]


def test_invalid_utf8_is_an_issue(tmp_path: Path) -> None:
    path = tmp_path / "rules.jsonl"
    path.write_bytes(b"\xff\xfe\n")
    _, issues = load_rules(path)
    assert [i.code for i in issues] == ["io.read"]
