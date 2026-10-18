from pathlib import Path

import pytest

from rrtools.cli import main
from rrtools.seams import check_seam_slices, parse_seams
from rrtools.slices import parse_slice_map

TABLE = """# Seam registry

| Seam | Status | Attach points | Added by |
|---|---|---|---|
| SEAM-AI-PROVIDER-PORT | proposed | S5, port:ai-provider | od-overlay |
| SEAM-EXPORT | proposed | S3 | od-overlay |
"""


def codes(text: str) -> list[str]:
    return [i.code for i in parse_seams(text)[1]]


def row(line: str) -> str:
    return TABLE.split("| SEAM-AI")[0] + line + "\n"


def test_valid_table_is_parsed_with_line_numbers() -> None:
    seams, issues = parse_seams(TABLE)
    assert issues == []
    assert [(s.id, s.status, s.attach, s.line) for s in seams] == [
        ("SEAM-AI-PROVIDER-PORT", "proposed", ("S5", "port:ai-provider"), 5),
        ("SEAM-EXPORT", "proposed", ("S3",), 6),
    ]


def test_header_must_match() -> None:
    assert "seams.header" in codes(TABLE.replace("Attach points", "Where"))


@pytest.mark.parametrize(
    ("line", "expected"),
    [
        ("| seam-export | proposed | S3 | od-overlay |", "seams.bad-id"),
        ("| SEAM-EXPORT | maybe | S3 | od-overlay |", "seams.bad-status"),
        ("| SEAM-EXPORT | proposed |  | od-overlay |", "seams.no-attach"),
        ("| SEAM-EXPORT | proposed | S3, banana | od-overlay |", "seams.bad-attach"),
        ("| SEAM-EXPORT | proposed | port: | od-overlay |", "seams.bad-attach"),
        ("| SEAM-EXPORT | proposed | S3 |  |", "seams.no-owner"),
        ("| SEAM-EXPORT | proposed | S3 |", "seams.columns"),
    ],
)
def test_bad_rows_are_reported(line: str, expected: str) -> None:
    assert codes(row(line)) == [expected]


def test_duplicate_id_points_at_the_first_row() -> None:
    issues = parse_seams(TABLE + "| SEAM-EXPORT | proposed | S3 | od-overlay |\n")[1]
    assert [i.code for i in issues] == ["seams.duplicate-id"]
    assert "line 6" in issues[0].message


@pytest.mark.parametrize("text", ["", "# only prose\n", row("").rstrip("\n")])
def test_a_registry_with_no_seams_is_an_error(text: str) -> None:
    assert codes(text) == ["seams.empty"]


def slice_map(*names: str):
    parsed, issues = parse_slice_map({"slices": {n: {"include": [f"{n}/**"]} for n in names}})
    assert issues == [] and parsed is not None
    return parsed


def test_unknown_slice_is_reported_but_ports_are_not_checked() -> None:
    seams, _ = parse_seams(TABLE)
    issues = check_seam_slices(seams, slice_map("S3"))  # S5 is missing; port:ai-provider is not a slice
    assert [(i.code, i.line) for i in issues] == [("seams.unknown-slice", 5)]
    assert check_seam_slices(seams, slice_map("S3", "S5")) == []


def test_cli_checks_the_registry_against_the_slice_map(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    seams_file = tmp_path / "seams.md"
    seams_file.write_text(TABLE, encoding="utf-8")
    slices_file = tmp_path / "slices.json"
    slices_file.write_text('{"slices": {"S3": {"include": ["a/**"]}, "S5": {"include": ["b/**"]}}}', encoding="utf-8")
    args = ["check-seams", "--seams", str(seams_file), "--slices", str(slices_file)]
    assert main(args) == 0
    assert "2 seams, 0 errors" in capsys.readouterr().out

    slices_file.write_text('{"slices": {"S3": {"include": ["a/**"]}}}', encoding="utf-8")
    assert main(args) == 1
    assert "seams.unknown-slice" in capsys.readouterr().out
