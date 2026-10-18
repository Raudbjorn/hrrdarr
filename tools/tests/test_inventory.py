import os
from pathlib import Path

import pytest
from rrtools.issues import Severity

from arrtools.cli import main
from arrtools.inventory import dir_stats, group_of


def tree(root: Path, files: dict[str, str]) -> Path:
    root.mkdir(parents=True, exist_ok=True)
    for rel, text in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    return root


@pytest.mark.parametrize(
    ("path", "depth", "expected"),
    [
        ("a/b/c/d.cs", 3, "a/b/c"),
        ("a/b/c/d.cs", 2, "a/b"),
        ("a/x.cs", 3, "a"),
        ("top.txt", 3, "."),
    ],
)
def test_group_of(path: str, depth: int, expected: str) -> None:
    assert group_of(path, depth) == expected


def test_counts_bytes_and_estimated_tokens_per_directory(tmp_path: Path) -> None:
    root = tree(tmp_path, {"a/b/x.cs": "12345", "a/b/y.cs": "123", "a/c/z.cs": "1", "top.txt": "12345678"})
    stats, issues = dir_stats(root, 2)
    assert issues == []
    assert [(s.directory, s.files, s.bytes, s.est_tokens) for s in stats] == [
        (".", 1, 8, 2),
        ("a/b", 2, 8, 2),
        ("a/c", 1, 1, 1),
    ]


def test_an_empty_tree_is_an_error(tmp_path: Path) -> None:
    stats, issues = dir_stats(tmp_path / "nope", 3)
    assert stats == []
    assert [i.code for i in issues] == ["inventory.no-files"]


def test_depth_below_one_is_an_error(tmp_path: Path) -> None:
    root = tree(tmp_path, {"a.cs": "x"})
    assert [i.code for i in dir_stats(root, 0)[1]] == ["inventory.depth"]


def test_a_dangling_symlink_is_reported_not_fatal(tmp_path: Path) -> None:
    root = tree(tmp_path, {"a.cs": "x"})
    os.symlink(tmp_path / "missing", root / "dangling")
    stats, issues = dir_stats(root, 1)
    assert [s.files for s in stats] == [1]
    assert [(i.code, i.severity) for i in issues] == [("inventory.unreadable", Severity.REPORT)]


def test_cli_writes_the_tsv(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    root = tree(tmp_path / "src", {"a/x.cs": "12345678"})
    out = tmp_path / "out" / "dirs.tsv"
    assert main(["inventory", "--source", str(root), "--depth", "1", "--out", str(out)]) == 0
    assert "1 dirs, 0 errors" in capsys.readouterr().out
    assert out.read_text(encoding="utf-8").splitlines() == ["directory\tfiles\tbytes\test_tokens", "a\t1\t8\t2"]


def test_cli_fails_on_a_missing_source_and_writes_nothing(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    out = tmp_path / "dirs.tsv"
    assert main(["inventory", "--source", str(tmp_path / "nope"), "--depth", "1", "--out", str(out)]) == 1
    assert "inventory.no-files" in capsys.readouterr().out
    assert not out.exists()


def test_a_tree_whose_files_are_all_unreadable_is_an_error(tmp_path: Path) -> None:
    root = tmp_path / "src"
    root.mkdir()
    os.symlink(tmp_path / "missing", root / "dangling")
    stats, issues = dir_stats(root, 1)
    assert stats == []
    assert [(i.code, i.severity) for i in issues] == [
        ("inventory.unreadable", Severity.REPORT),
        ("inventory.no-files", Severity.ERROR),
    ]


def test_cli_fails_when_every_file_is_unreadable_and_writes_nothing(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    root = tmp_path / "src"
    root.mkdir()
    os.symlink(tmp_path / "missing", root / "dangling")
    out = tmp_path / "out" / "dirs.tsv"
    assert main(["inventory", "--source", str(root), "--depth", "1", "--out", str(out)]) == 1
    assert "inventory.no-files" in capsys.readouterr().out
    assert not out.exists()


def test_a_directory_name_that_is_not_utf8_is_an_io_write_error_and_leaves_no_file(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    root = tree(tmp_path / "src", {os.fsdecode(b"bad\xff") + "/x.cs": "12345678"})
    out = tmp_path / "out" / "dirs.tsv"
    assert main(["inventory", "--source", str(root), "--depth", "1", "--out", str(out)]) == 1
    assert "io.write" in capsys.readouterr().out
    assert not out.exists()
    assert list(out.parent.iterdir()) == []
