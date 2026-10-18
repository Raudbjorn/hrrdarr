import json
from pathlib import Path
from typing import Any

import pytest

from rrtools.cli import main
from rrtools.issues import Severity
from rrtools.slices import (
    check_partition,
    cross_slice_edges,
    list_files,
    load_slice_map,
    parse_slice_map,
    SliceMap,
)

RAW: dict[str, Any] = {
    "slices": {
        "A": {"include": ["pkg/a/**"], "exclude": ["pkg/a/gen/**"]},
        "B": {"include": ["pkg/b/**", "pkg/a/gen/**"]},
    },
    "ignored": {"*": "root-level config", "docs/**": "documentation", "pkg/*/*": "package-level config"},
}


def make_map(raw: dict[str, Any] = RAW) -> SliceMap:
    parsed, issues = parse_slice_map(raw)
    assert issues == [] and parsed is not None
    return parsed


def test_double_star_matches_nested_paths() -> None:
    assert make_map().owners("pkg/a/src/deep/x.ts") == ["A"]


def test_exclude_hands_a_file_to_another_slice() -> None:
    assert make_map().owners("pkg/a/gen/x.ts") == ["B"]


def test_ignored_is_a_fallback_never_a_conflict() -> None:
    mapping = make_map()
    assert mapping.owners("package.json") == ["<ignored>"]
    assert mapping.owners("pkg/a/package.json") == ["A"]  # claimed by A, so the ignored glob pkg/*/* does not apply
    assert mapping.owners("pkg/c/package.json") == ["<ignored>"]


def test_clean_partition_counts_each_bucket() -> None:
    files = ["pkg/a/x.ts", "pkg/b/y.ts", "pkg/a/gen/z.ts", "package.json", "docs/a.md", "pkg/c/package.json"]
    issues, counts = check_partition(files, make_map())
    assert issues == []
    assert dict(counts) == {"A": 1, "B": 2, "<ignored>": 3}


def test_unassigned_file_is_an_error() -> None:
    issues, counts = check_partition(["other/x.ts"], make_map())
    assert [i.code for i in issues if i.severity is Severity.ERROR] == ["slices.unassigned"]
    assert counts["<unassigned>"] == 1


def test_file_claimed_by_two_slices_is_an_error() -> None:
    raw = {**RAW, "slices": {**RAW["slices"], "C": {"include": ["pkg/a/**"]}}}
    issues, counts = check_partition(["pkg/a/x.ts"], make_map(raw))
    assert [i.code for i in issues if i.severity is Severity.ERROR] == ["slices.multi-assigned"]
    assert counts["<conflict>"] == 1


def test_patterns_that_match_nothing_are_reported_not_failed() -> None:
    issues, _ = check_partition(["pkg/a/x.ts"], make_map())
    dead = [i for i in issues if i.code == "slices.dead-pattern"]
    assert dead and all(i.severity is Severity.REPORT for i in dead)
    assert any("pkg/b/**" in i.message for i in dead)


def test_an_ignored_glob_that_only_matches_claimed_files_is_dead() -> None:
    issues, _ = check_partition(["pkg/a/x.ts", "package.json"], make_map())
    assert any("'pkg/*/*'" in i.message for i in issues if i.code == "slices.dead-pattern")


@pytest.mark.parametrize(
    "raw",
    [
        {},
        {"slices": {}},
        {"slices": {"A": {"include": []}}},
        {"slices": {"A": {"include": "pkg/**"}}},
        {"slices": {"A": {"include": ["x"], "exclude": "y"}}},
        {"slices": {"A": {"include": ["x"]}}, "ignored": {"*": ""}},
        {"slices": {"A": {"include": ["x"]}}, "ignored": ["*"]},
    ],
)
def test_bad_config_is_reported(raw: dict[str, Any]) -> None:
    parsed, issues = parse_slice_map(raw)
    assert parsed is None
    assert issues and {i.code for i in issues} == {"slices.config"}


def test_load_slice_map_reports_missing_and_malformed_files(tmp_path: Path) -> None:
    assert load_slice_map(tmp_path / "nope.json")[1][0].code == "io.read"
    bad = tmp_path / "bad.json"
    bad.write_text("{", encoding="utf-8")
    assert load_slice_map(bad)[1][0].code == "io.read"


def test_list_files_skips_vcs_and_dependency_dirs(tmp_path: Path) -> None:
    for rel in (".git/x", "node_modules/y", ".ua/z", "src/a.ts", "top.txt"):
        path = tmp_path / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("x", encoding="utf-8")
    assert list_files(tmp_path) == ["src/a.ts", "top.txt"]


def test_cross_slice_edges_count_only_code_edges_between_two_slices(tmp_path: Path) -> None:
    graph = {
        "nodes": [
            {"id": "n1", "filePath": "pkg/a/x.ts"},
            {"id": "n2", "filePath": str(tmp_path / "pkg/b/y.ts")},  # absolute paths are made relative
            {"id": "n3", "filePath": "docs/a.md"},
            {"id": "n4"},
        ],
        "edges": [
            {"source": "n1", "target": "n2", "type": "imports"},
            {"source": "n1", "target": "n2", "type": "calls"},
            {"source": "n2", "target": "n1", "type": "imports"},
            {"source": "n1", "target": "n1", "type": "imports"},
            {"source": "n1", "target": "n3", "type": "imports"},
            {"source": "n1", "target": "n2", "type": "contains"},
            {"source": "n1", "target": "n4", "type": "imports"},
            {"source": "n1", "target": "missing", "type": "imports"},
        ],
    }
    assert cross_slice_edges(graph, make_map(), tmp_path) == {("A", "B"): 2, ("B", "A"): 1}


@pytest.fixture
def snapshot(tmp_path: Path) -> Path:
    for rel in ("pkg/a/x.ts", "pkg/b/y.ts", "package.json"):
        path = tmp_path / "source" / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("x", encoding="utf-8")
    (tmp_path / "slices.json").write_text(json.dumps(RAW), encoding="utf-8")
    return tmp_path


def check(snapshot: Path, *extra: str) -> int:
    return main(["check-slices", "--source", str(snapshot / "source"), "--slices", str(snapshot / "slices.json"), *extra])


def test_cli_clean_run_prints_counts(snapshot: Path, capsys: pytest.CaptureFixture[str]) -> None:
    assert check(snapshot) == 0
    out = capsys.readouterr().out
    assert "slice counts:" in out and "<ignored>" in out


def test_cli_unassigned_file_fails(snapshot: Path, capsys: pytest.CaptureFixture[str]) -> None:
    (snapshot / "source" / "stray").mkdir()
    (snapshot / "source" / "stray" / "z.ts").write_text("x", encoding="utf-8")
    assert check(snapshot) == 1
    assert "slices.unassigned" in capsys.readouterr().out


def test_cli_prints_cross_slice_edges_from_a_graph(snapshot: Path, capsys: pytest.CaptureFixture[str]) -> None:
    graph = {
        "nodes": [{"id": "n1", "filePath": "pkg/a/x.ts"}, {"id": "n2", "filePath": "pkg/b/y.ts"}],
        "edges": [{"source": "n1", "target": "n2", "type": "imports"}],
    }
    (snapshot / "graph.json").write_text(json.dumps(graph), encoding="utf-8")
    assert check(snapshot, "--graph", str(snapshot / "graph.json")) == 0
    assert "A -> B: 1" in capsys.readouterr().out


def test_an_empty_file_list_is_an_error() -> None:
    issues, _ = check_partition([], make_map())
    assert "slices.no-files" in [i.code for i in issues if i.severity is Severity.ERROR]


def test_cli_missing_source_directory_fails(snapshot: Path, capsys: pytest.CaptureFixture[str]) -> None:
    args = ["check-slices", "--source", str(snapshot / "nope"), "--slices", str(snapshot / "slices.json")]
    assert main(args) == 1
    assert "slices.no-files" in capsys.readouterr().out
