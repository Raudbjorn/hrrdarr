import os
from pathlib import Path
from typing import IO

import pytest

from arrtools import pairing
from arrtools.cli import main
from arrtools.pairing import (
    TSV_HEADER,
    Pair,
    PairClass,
    classify,
    normalize_text,
    pair_trees,
    read_pairs_tsv,
    write_pairs_tsv,
)
from rrtools.issues import Severity

BOM = "\N{ZERO WIDTH NO-BREAK SPACE}"


def tree(root: Path, files: dict[str, str]) -> Path:
    root.mkdir(parents=True, exist_ok=True)
    for rel, text in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    return root


def test_normalize_text_drops_bom_crlf_and_product_names() -> None:
    assert normalize_text(f"{BOM}Radarr\r\nSONARR sonarr\r") == "X\nX x\n"


def test_files_equal_after_name_normalisation_are_same() -> None:
    left, right = b"namespace Radarr.Core;\nclass A {}\n", b"namespace Sonarr.Core;\nclass A {}\n"
    assert classify(left, right) == (PairClass.SAME, 0, 6)


def test_bom_and_crlf_only_differences_are_same() -> None:
    left = f"{BOM}a\r\nb\r\n".encode()
    assert classify(left, b"a\nb\n")[0] is PairClass.SAME


def test_a_small_change_is_near() -> None:
    left = "".join(f"line {i}\n" for i in range(10))
    right = left.replace("line 3", "line three")
    assert classify(left.encode(), right.encode()) == (PairClass.NEAR, 2, 22)


def test_a_large_rewrite_is_far() -> None:
    left = "".join(f"alpha {i}\n" for i in range(40))
    right = "".join(f"beta {i}\n" for i in range(40))
    assert classify(left.encode(), right.encode())[0] is PairClass.FAR


def test_tiny_files_are_never_far() -> None:
    left = "".join(f"alpha {i}\n" for i in range(4))
    right = "".join(f"beta {i}\n" for i in range(4))
    assert classify(left.encode(), right.encode()) == (PairClass.NEAR, 8, 10)


def test_binary_files_compare_by_hash() -> None:
    assert classify(b"\xff\x00", b"\xff\x00")[0] is PairClass.SAME
    assert classify(b"\xff\x00", b"\xfe\x00")[0] is PairClass.FAR


def test_oversized_files_compare_by_hash(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(pairing, "MAX_PAIR_BYTES", 4)
    assert classify(b"aaaaaaaa", b"aaaaaaaa")[0] is PairClass.SAME
    assert classify(b"aaaaaaaa", b"bbbbbbbb")[0] is PairClass.FAR


def test_paths_that_differ_only_by_product_name_are_paired(tmp_path: Path) -> None:
    radarr = tree(tmp_path / "r", {"src/Radarr.Api/a.cs": "x\n", "src/only_r.cs": "r\n"})
    sonarr = tree(tmp_path / "s", {"src/Sonarr.Api/a.cs": "x\n", "src/only_s.cs": "s\n"})
    pairs, issues = pair_trees(radarr, sonarr)
    assert issues == []
    assert [(p.key, p.radarr_path, p.sonarr_path, p.cls) for p in pairs] == [
        ("src/X.Api/a.cs", "src/Radarr.Api/a.cs", "src/Sonarr.Api/a.cs", PairClass.SAME),
        ("src/only_r.cs", "src/only_r.cs", "", PairClass.RADARR_ONLY),
        ("src/only_s.cs", "", "src/only_s.cs", PairClass.SONARR_ONLY),
    ]


def test_every_file_appears_exactly_once(tmp_path: Path) -> None:
    radarr = tree(tmp_path / "r", {"a.cs": "1\n", "b.cs": "2\n", "c.cs": "3\n"})
    sonarr = tree(tmp_path / "s", {"a.cs": "1\n", "b.cs": "changed\n", "d.cs": "4\n"})
    pairs, _ = pair_trees(radarr, sonarr)
    assert sorted(p.radarr_path for p in pairs if p.radarr_path) == ["a.cs", "b.cs", "c.cs"]
    assert sorted(p.sonarr_path for p in pairs if p.sonarr_path) == ["a.cs", "b.cs", "d.cs"]


def test_two_files_normalising_to_one_key_are_both_kept_and_reported(tmp_path: Path) -> None:
    radarr = tree(tmp_path / "r", {"Radarr.cs": "1\n", "Sonarr.cs": "2\n"})
    sonarr = tree(tmp_path / "s", {"z.cs": "3\n"})
    pairs, issues = pair_trees(radarr, sonarr)
    assert [i.code for i in issues] == ["pair.key-collision"]
    assert [(p.key, p.cls) for p in pairs] == [
        ("X.cs", PairClass.RADARR_ONLY),
        ("X.cs#2", PairClass.RADARR_ONLY),
        ("z.cs", PairClass.SONARR_ONLY),
    ]


def test_an_empty_or_missing_tree_is_an_error_not_a_clean_result(tmp_path: Path) -> None:
    sonarr = tree(tmp_path / "s", {"a.cs": "x\n"})
    pairs, issues = pair_trees(tmp_path / "nope", sonarr)
    assert pairs == []
    assert [i.code for i in issues] == ["pair.no-files"]


def test_a_symlink_pointing_outside_the_snapshot_is_unreadable_not_read(tmp_path: Path) -> None:
    outside = tmp_path / "outside.txt"
    outside.write_text("secret\n", encoding="utf-8")
    radarr = tree(tmp_path / "r", {"ok.cs": "1\n"})
    os.symlink(outside, radarr / "link.cs")
    sonarr = tree(tmp_path / "s", {"ok.cs": "1\n", "link.cs": "x\n"})
    pairs, issues = pair_trees(radarr, sonarr)
    by_key = {p.key: p for p in pairs}
    assert by_key["link.cs"].cls is PairClass.UNREADABLE
    assert by_key["ok.cs"].cls is PairClass.SAME
    assert [i.code for i in issues] == ["pair.unreadable"]


def test_tsv_round_trip(tmp_path: Path) -> None:
    pairs = [Pair("k", "a", "b", PairClass.NEAR, 2, 22), Pair("k2", "", "b2", PairClass.SONARR_ONLY, 0, 0)]
    path = tmp_path / "sub" / "pairs.tsv"
    write_pairs_tsv(pairs, path)
    back, issues = read_pairs_tsv(path)
    assert issues == []
    assert back == pairs


HEADER_LINE = "\t".join(TSV_HEADER) + "\n"


@pytest.mark.parametrize(
    "text",
    [
        "bad\theader\n",
        HEADER_LINE + "k\ta\tb\tmaybe\t0\t0\n",
        HEADER_LINE + "k\ta\tb\tsame\tx\t0\n",
        HEADER_LINE + "k\ta\tb\tsame\n",
    ],
)
def test_malformed_tsv_is_reported(tmp_path: Path, text: str) -> None:
    path = tmp_path / "pairs.tsv"
    path.write_text(text, encoding="utf-8")
    pairs, issues = read_pairs_tsv(path)
    assert [i.code for i in issues] == ["pair.tsv"]
    assert pairs == []


def test_missing_tsv_is_an_io_issue(tmp_path: Path) -> None:
    assert [i.code for i in read_pairs_tsv(tmp_path / "nope.tsv")[1]] == ["io.read"]


def test_cli_writes_the_tsv_and_prints_class_counts(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    radarr = tree(tmp_path / "r", {"a.cs": "x\n"})
    sonarr = tree(tmp_path / "s", {"a.cs": "x\n"})
    out = tmp_path / "out" / "pairs.tsv"
    assert main(["pair", "--radarr", str(radarr), "--sonarr", str(sonarr), "--out", str(out)]) == 0
    text = capsys.readouterr().out
    assert "classes: same=1" in text and "1 pairs, 0 errors" in text
    assert out.exists()


def test_cli_fails_on_a_missing_source_and_writes_nothing(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    sonarr = tree(tmp_path / "s", {"a.cs": "x\n"})
    out = tmp_path / "p.tsv"
    assert main(["pair", "--radarr", str(tmp_path / "nope"), "--sonarr", str(sonarr), "--out", str(out)]) == 1
    assert "pair.no-files" in capsys.readouterr().out
    assert not out.exists()


def test_a_key_collision_is_reported_as_info_not_an_error(tmp_path: Path) -> None:
    radarr = tree(tmp_path / "r", {"Radarr.cs": "1\n", "Sonarr.cs": "2\n"})
    sonarr = tree(tmp_path / "s", {"z.cs": "3\n"})
    _, issues = pair_trees(radarr, sonarr)
    assert [i.severity for i in issues] == [Severity.REPORT]


def test_a_key_collision_alone_keeps_the_cli_green_and_writes_every_pair(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    radarr = tree(tmp_path / "r", {"Radarr.cs": "1\n", "Sonarr.cs": "2\n"})
    sonarr = tree(tmp_path / "s", {"z.cs": "3\n"})
    out = tmp_path / "pairs.tsv"
    assert main(["pair", "--radarr", str(radarr), "--sonarr", str(sonarr), "--out", str(out)]) == 0
    assert "0 errors, 1 reports" in capsys.readouterr().out
    back, _ = read_pairs_tsv(out)
    assert [p.key for p in back] == ["X.cs", "X.cs#2", "z.cs"]


def test_tsv_round_trip_keeps_line_breaks_and_separators_inside_paths(tmp_path: Path) -> None:
    pairs = [
        Pair("k\nx", "a\nb.cs", "", PairClass.RADARR_ONLY, 0, 0),
        Pair("k\x0bx", "c\rd.cs", "", PairClass.RADARR_ONLY, 0, 0),
        Pair("k\u2028x", "e\x85f.cs", "g\u2029h.cs", PairClass.FAR, 12, 40),
    ]
    path = tmp_path / "pairs.tsv"
    write_pairs_tsv(pairs, path)
    back, issues = read_pairs_tsv(path)
    assert issues == []
    assert back == pairs


def test_a_name_that_is_not_utf8_fails_the_write_without_a_traceback_or_partial_file(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    radarr = tree(tmp_path / "r", {"a.cs": "x\n"})
    (radarr / os.fsdecode(b"bad\xff.cs")).write_bytes(b"y\n")
    sonarr = tree(tmp_path / "s", {"a.cs": "x\n"})
    out = tmp_path / "out" / "pairs.tsv"
    assert main(["pair", "--radarr", str(radarr), "--sonarr", str(sonarr), "--out", str(out)]) == 1
    assert "io.write" in capsys.readouterr().out
    assert list(out.parent.iterdir()) == []


def test_an_over_cap_file_is_hashed_in_bounded_chunks_and_never_read_whole(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    radarr = tree(tmp_path / "r", {"big.bin": "a" * 10, "same.bin": "c" * 10})
    sonarr = tree(tmp_path / "s", {"big.bin": "a" * 9 + "b", "same.bin": "c" * 10})
    monkeypatch.setattr(pairing, "MAX_PAIR_BYTES", 4)
    reads: list[int] = []
    real_open = Path.open

    class RecordingFile:
        def __init__(self, handle: IO[bytes]) -> None:
            self.handle = handle

        def __enter__(self) -> "RecordingFile":
            return self

        def __exit__(self, *exc: object) -> None:
            self.handle.close()

        def read(self, size: int = -1) -> bytes:
            reads.append(size)
            return self.handle.read(size)

    def forbidden_read_bytes(self: Path) -> bytes:
        raise AssertionError(f"{self} was read whole")

    monkeypatch.setattr(Path, "open", lambda self, *args, **kwargs: RecordingFile(real_open(self, *args, **kwargs)))
    monkeypatch.setattr(Path, "read_bytes", forbidden_read_bytes)
    pairs, issues = pair_trees(radarr, sonarr)
    assert issues == []
    assert {p.key: p.cls for p in pairs} == {"big.bin": PairClass.FAR, "same.bin": PairClass.SAME}
    assert reads and all(0 < size <= pairing.HASH_CHUNK_BYTES for size in reads)
