import os
from pathlib import Path
from typing import Any

import pytest
from helpers import make_rule

from rrtools import citations
from rrtools.citations import check_cites

BODY = "line one\nexport const a = 1;\n\tindented   text here\nlast line"  # no trailing newline: 4 lines


@pytest.fixture
def source(tmp_path: Path) -> Path:
    root = tmp_path / "source"
    root.mkdir()
    (root / "a.ts").write_text(BODY, encoding="utf-8")
    return root


def cite(path: str = "a.ts", start: int = 2, end: int = 2, quote: str = "export const a = 1;") -> dict[str, Any]:
    return {"path": path, "start": start, "end": end, "quote": quote}


def codes(source: Path, *cites: dict[str, Any]) -> list[str]:
    return [i.code for i in check_cites(make_rule(cites=list(cites)), source)]


def test_valid_cite_passes(source: Path) -> None:
    assert codes(source, cite()) == []


def test_last_line_without_trailing_newline_is_citable(source: Path) -> None:
    assert codes(source, cite(start=4, end=4, quote="last line")) == []


def test_whitespace_differences_are_normalized(source: Path) -> None:
    assert codes(source, cite(start=3, end=3, quote="indented text here")) == []


def test_crlf_source_uses_editor_line_numbers(source: Path) -> None:
    (source / "b.ts").write_bytes(b"one\r\ntwo\r\n")
    assert codes(source, cite(path="b.ts", start=2, end=2, quote="two")) == []
    assert codes(source, cite(path="b.ts", start=2, end=3, quote="two")) == ["cite.range"]


def test_nfc_and_nfd_forms_match(source: Path) -> None:
    (source / "c.ts").write_text("caf\u00e9\n", encoding="utf-8")  # composed (NFC)
    assert codes(source, cite(path="c.ts", start=1, end=1, quote="cafe\u0301")) == []  # decomposed (NFD)


def test_u2028_inside_a_line_does_not_shift_numbering(source: Path) -> None:
    (source / "d.ts").write_text("a\u2028b\nsecond\n", encoding="utf-8")
    assert codes(source, cite(path="d.ts", start=2, end=2, quote="second")) == []


def test_missing_file(source: Path) -> None:
    assert codes(source, cite(path="nope.ts")) == ["cite.missing-file"]


def test_parent_traversal_is_an_escape(source: Path) -> None:
    (source.parent / "outside.ts").write_text("export const a = 1;\n", encoding="utf-8")
    assert codes(source, cite(path="../outside.ts", start=1, end=1)) == ["cite.path-escape"]


def test_absolute_path_is_an_escape(source: Path) -> None:
    outside = source.parent / "outside.ts"
    outside.write_text("export const a = 1;\n", encoding="utf-8")
    assert codes(source, cite(path=str(outside), start=1, end=1)) == ["cite.path-escape"]


def test_symlink_pointing_outside_is_an_escape(source: Path) -> None:
    outside = source.parent / "outside.ts"
    outside.write_text("export const a = 1;\n", encoding="utf-8")
    os.symlink(outside, source / "link.ts")
    assert codes(source, cite(path="link.ts", start=1, end=1)) == ["cite.path-escape"]


def test_nul_byte_in_path_is_invalid_not_a_crash(source: Path) -> None:
    assert codes(source, cite(path="a\x00.ts")) == ["cite.path-invalid"]


def test_range_past_end_of_file(source: Path) -> None:
    assert codes(source, cite(start=2, end=5)) == ["cite.range"]


def test_range_end_before_start(source: Path) -> None:
    assert codes(source, cite(start=3, end=2)) == ["cite.range"]


def test_quote_must_sit_inside_the_cited_range(source: Path) -> None:
    assert codes(source, cite(start=2, end=2, quote="last line")) == ["cite.quote-mismatch"]


def test_quote_longer_than_three_lines(source: Path) -> None:
    assert codes(source, cite(start=1, end=4, quote="a\nb\nc\nd")) == ["cite.quote-too-long"]


def test_whitespace_only_quote(source: Path) -> None:
    assert codes(source, cite(quote="   \t ")) == ["cite.quote-empty"]


def test_non_utf8_file(source: Path) -> None:
    (source / "e.bin").write_bytes(b"\xff\xfe\x00")
    assert codes(source, cite(path="e.bin", start=1, end=1, quote="x")) == ["cite.not-utf8"]


def test_oversized_file(source: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(citations, "MAX_SOURCE_BYTES", 5)
    assert codes(source, cite()) == ["cite.too-large"]


def test_message_names_the_failing_cite_index(source: Path) -> None:
    issues = check_cites(make_rule(cites=[cite(), cite(path="nope.ts")]), source)
    assert [i.message.startswith("cite[1]") for i in issues] == [True]
    assert issues[0].rule_id == "RES-001"


def test_over_long_path_component_is_invalid_not_a_crash(source: Path) -> None:
    assert codes(source, cite(path="a" * 300 + ".ts")) == ["cite.path-invalid"]
