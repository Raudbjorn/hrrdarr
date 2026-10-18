from pathlib import Path

import pytest

from arrtools.cli import main
from arrtools.config import Caps
from arrtools.pairing import Pair, PairClass, pair_trees, write_pairs_tsv
from arrtools.plan import Unit, extraction_units, in_scope, plan_calls, read_scope

CAPS = Caps(file_calls=100, directory_calls=10, max_input_tokens_per_call=10000, max_repair_rounds=3, request_timeout_s=60)


def pair(cls: PairClass, radarr: str = "src/A/x.cs", sonarr: str = "src/A/x.cs") -> Pair:
    return Pair(key=radarr or sonarr, radarr_path=radarr, sonarr_path=sonarr, cls=cls, diff_lines=0, total_lines=0)


def small(_: Unit) -> int:
    return 10


def test_units_per_pair_class() -> None:
    assert extraction_units(pair(PairClass.SAME)) == [Unit("radarr", "src/A/x.cs", None)]
    assert extraction_units(pair(PairClass.NEAR)) == [
        Unit("radarr", "src/A/x.cs", None),
        Unit("sonarr", "src/A/x.cs", "src/A/x.cs"),
    ]
    assert [u.partner for u in extraction_units(pair(PairClass.FAR))] == [None, None]
    assert extraction_units(pair(PairClass.RADARR_ONLY, sonarr="")) == [Unit("radarr", "src/A/x.cs", None)]
    assert extraction_units(pair(PairClass.SONARR_ONLY, radarr="")) == [Unit("sonarr", "src/A/x.cs", None)]
    assert extraction_units(pair(PairClass.UNREADABLE)) == []


@pytest.mark.parametrize(
    ("path", "expected"),
    [("src/a/x.cs", True), ("src/a", True), ("src/ab/x.cs", False), ("other/x.cs", False)],
)
def test_in_scope_matches_whole_directory_components(path: str, expected: bool) -> None:
    assert in_scope(path, ["src/a/"]) is expected


def test_counts_calls_for_in_scope_pairs_only() -> None:
    pairs = [
        pair(PairClass.SAME, "src/A/1.cs", "src/A/1.cs"),
        pair(PairClass.NEAR, "src/A/2.cs", "src/A/2.cs"),
        pair(PairClass.FAR, "src/B/3.cs", "src/B/3.cs"),
        pair(PairClass.RADARR_ONLY, "src/B/4.cs", ""),
        pair(PairClass.SONARR_ONLY, "", "src/B/5.cs"),
        pair(PairClass.SAME, "elsewhere/6.cs", "elsewhere/6.cs"),
    ]
    plan, issues = plan_calls(pairs, ["src/A", "src/B"], CAPS, small)
    assert issues == []
    assert (plan.file_calls, plan.directory_calls, plan.scope_dirs) == (7, 3, 2)
    assert plan.by_class == {"same": 1, "near": 1, "far": 1, "radarr-only": 1, "sonarr-only": 1}


def test_over_cap_is_an_error_per_tier() -> None:
    pairs = [pair(PairClass.FAR, f"src/A/{n}.cs", f"src/A/{n}.cs") for n in range(60)]
    tight = Caps(100, 1, 10000, 3, 60)
    _, issues = plan_calls(pairs, ["src/A"], tight, small)
    assert sorted(i.code for i in issues) == ["plan.over-cap", "plan.over-cap"]
    assert any("file tier" in i.message for i in issues) and any("directory tier" in i.message for i in issues)


def test_exactly_at_the_cap_passes() -> None:
    pairs = [pair(PairClass.SAME, f"src/A/{n}.cs", f"src/A/{n}.cs") for n in range(100)]
    _, issues = plan_calls(pairs, ["src/A"], Caps(100, 2, 10000, 3, 60), small)
    assert issues == []


def test_an_oversized_unit_is_an_error_that_names_the_file() -> None:
    pairs = [pair(PairClass.SAME, "src/A/big.cs", "src/A/big.cs")]
    plan, issues = plan_calls(pairs, ["src/A"], CAPS, lambda _: 9000)
    assert [i.code for i in issues] == ["plan.oversized"]
    assert plan.oversized == ("radarr:src/A/big.cs",)


def test_an_unreadable_file_is_an_error() -> None:
    _, issues = plan_calls([pair(PairClass.SAME)], ["src/A"], CAPS, lambda _: None)
    assert [i.code for i in issues] == ["plan.unreadable-file"]


def test_a_scope_that_matches_nothing_is_an_error_not_a_clean_plan() -> None:
    plan, issues = plan_calls([pair(PairClass.SAME)], ["src/A", "src/Missing"], CAPS, small)
    assert [i.code for i in issues] == ["plan.scope-unmatched"]
    assert "src/Missing" in issues[0].message
    assert plan.file_calls == 1


def test_no_pairs_and_an_unreadable_pair_are_errors() -> None:
    assert [i.code for i in plan_calls([], ["src/A"], CAPS, small)[1]] == ["plan.no-pairs"]
    assert "plan.unreadable-pair" in [i.code for i in plan_calls([pair(PairClass.UNREADABLE)], ["src/A"], CAPS, small)[1]]


def test_read_scope_skips_blanks_and_comments_and_rejects_an_empty_file(tmp_path: Path) -> None:
    path = tmp_path / "scope.txt"
    path.write_text("src/A\n\n# note\n  src/B  \n", encoding="utf-8")
    assert read_scope(path) == (["src/A", "src/B"], [])
    path.write_text("# only a comment\n", encoding="utf-8")
    assert [i.code for i in read_scope(path)[1]] == ["plan.scope-empty"]
    assert [i.code for i in read_scope(tmp_path / "nope.txt")[1]] == ["io.read"]


RUN_TOML = """
[tiers.file]
runner = "codex"
model = "m"
[tiers.directory]
runner = "codex"
model = "m"
[tiers.refute_file]
runner = "claude"
model = "m"
[tiers.refute_directory]
runner = "claude"
model = "m"
[caps.tiny]
file_calls = {files}
directory_calls = 5
max_input_tokens_per_call = 10000
max_repair_rounds = 3
request_timeout_s = 60
"""


def workspace(tmp_path: Path, file_cap: int) -> list[str]:
    for side, name in (("r", "Radarr"), ("s", "Sonarr")):
        for rel, text in {f"src/A/{name}.cs": "x\n", "src/A/same.cs": "same\n"}.items():
            path = tmp_path / side / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
    pairs, _ = pair_trees(tmp_path / "r", tmp_path / "s")
    write_pairs_tsv(pairs, tmp_path / "pairs.tsv")
    (tmp_path / "scope.txt").write_text("src/A\n", encoding="utf-8")
    (tmp_path / "run.toml").write_text(RUN_TOML.format(files=file_cap), encoding="utf-8")
    return [
        "plan-calls", "--pairs", str(tmp_path / "pairs.tsv"), "--scope", str(tmp_path / "scope.txt"),
        "--config", str(tmp_path / "run.toml"), "--caps", "tiny",
        "--radarr", str(tmp_path / "r"), "--sonarr", str(tmp_path / "s"),
    ]


def test_cli_prints_the_plan_and_passes_under_the_cap(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    assert main(workspace(tmp_path, file_cap=10)) == 0
    out = capsys.readouterr().out
    assert "file tier: 2 calls (cap 10)" in out and "directory tier: 2 calls (cap 5)" in out


def test_cli_fails_over_the_cap(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    assert main(workspace(tmp_path, file_cap=1)) == 1
    assert "plan.over-cap" in capsys.readouterr().out


PAIR_HEADER = "key\tradarr_path\tsonarr_path\tclass\tdiff_lines\ttotal_lines\n"


def write_rows(tmp_path: Path, rows: str) -> None:
    (tmp_path / "pairs.tsv").write_text(PAIR_HEADER + rows, encoding="utf-8")


def test_a_nul_byte_in_a_path_is_an_unreadable_file_not_a_traceback(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    argv = workspace(tmp_path, file_cap=10)
    write_rows(tmp_path, "k\tsrc/A/x\x00.cs\tsrc/A/x\x00.cs\tsame\t0\t1\n")
    assert main(argv) == 1
    assert "plan.unreadable-file" in capsys.readouterr().out


@pytest.mark.parametrize(
    "row",
    [
        "k\t\tsrc/A/same.cs\tsame\t0\t1\n",
        "k\tsrc/A/same.cs\t\tnear\t0\t1\n",
        "k\tsrc/A\tsrc/A\tsame\t0\t1\n",
    ],
    ids=["same-empty-radarr-path", "near-empty-sonarr-path", "directory-path"],
)
def test_a_path_that_is_not_a_regular_file_is_unreadable(
    tmp_path: Path, capsys: pytest.CaptureFixture[str], row: str
) -> None:
    argv = workspace(tmp_path, file_cap=10)
    write_rows(tmp_path, row)
    assert main(argv) == 1
    assert "plan.unreadable-file" in capsys.readouterr().out


def test_an_absolute_path_is_unreadable(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    argv = workspace(tmp_path, file_cap=10)
    absolute = str(tmp_path / "r" / "src/A/same.cs")
    write_rows(tmp_path, f"k\t{absolute}\t{absolute}\tsame\t0\t1\n")
    (tmp_path / "scope.txt").write_text(str(tmp_path / "r" / "src/A") + "\n", encoding="utf-8")
    assert main(argv) == 1
    assert "plan.unreadable-file" in capsys.readouterr().out
