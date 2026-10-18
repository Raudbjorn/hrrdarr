import os
import shutil
import subprocess
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "inventory.sh"

# Mimics repomix's summary: ANSI noise, "Total Files: N files", "Total Tokens: N tokens" (with thousands commas).
STUB = r"""#!/usr/bin/env bash
out=""; compress=0
while [ $# -gt 0 ]; do
  case "$1" in -o) out=$2; shift ;; --compress) compress=1 ;; esac
  shift
done
[ "${STUB_FAIL:-0}" = 1 ] && exit 1
: > "$out"
if [ "$compress" = 1 ]; then tokens=400; else tokens=1,234; fi
printf '\033[?25l\033[32mPack Summary:\033[0m\n  Total Files: 3 files\n Total Tokens: %s tokens\n' "$tokens"
"""


def run_inventory(tmp_path: Path, *, fail: bool = False) -> tuple[subprocess.CompletedProcess[str], list[str]]:
    src = tmp_path / "src"
    for sub in ("apps/web", "packages/a", "docs"):
        (src / sub).mkdir(parents=True)
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    stub = bin_dir / "repomix"
    stub.write_text(STUB)
    stub.chmod(0o755)
    env = {**os.environ, "PATH": f"{bin_dir}:{os.environ['PATH']}", "STUB_FAIL": "1" if fail else "0"}
    done = subprocess.run(["bash", str(SCRIPT), str(src), str(tmp_path / "out")], env=env, capture_output=True, text=True)
    rows = (tmp_path / "out" / "token-counts.tsv").read_text().splitlines()
    return done, rows


def test_writes_one_row_per_package_with_commas_stripped(tmp_path: Path) -> None:
    done, rows = run_inventory(tmp_path)
    assert done.returncode == 0, done.stderr
    assert rows[0] == "package\tfiles\ttokens_full\ttokens_compressed"
    assert sorted(rows[1:]) == ["apps/web\t3\t1234\t400", "packages/a\t3\t1234\t400"]


def test_packs_are_written_under_the_out_dir(tmp_path: Path) -> None:
    run_inventory(tmp_path)
    packs = tmp_path / "out" / "packs"
    assert (packs / "apps__web.full.md").exists()
    assert (packs / "packages__a.compressed.md").exists()


def test_a_failing_repomix_marks_err_and_exits_nonzero(tmp_path: Path) -> None:
    done, rows = run_inventory(tmp_path, fail=True)
    assert done.returncode == 1
    assert all(row.endswith("ERR\tERR\tERR") for row in rows[1:])
    assert len(rows) == 3


@pytest.mark.skipif(shutil.which("repomix") is None, reason="repomix is not installed")
def test_snapshot_inside_a_repo_that_gitignores_it_is_still_packed(tmp_path: Path) -> None:
    # Regression: the real snapshot lives at <workspace>/source, which the workspace .gitignore excludes;
    # repomix honors the enclosing repo's .gitignore and packed 0 files.
    repo = tmp_path / "repo"
    package = repo / "source" / "packages" / "a"
    package.mkdir(parents=True)
    (package / "x.ts").write_text("export const x = 1;\n", encoding="utf-8")
    (repo / ".gitignore").write_text("source/\n", encoding="utf-8")
    subprocess.run(["git", "init", "-q", str(repo)], check=True)

    done = subprocess.run(
        ["bash", str(SCRIPT), str(repo / "source"), str(repo / "out")], capture_output=True, text=True
    )

    rows = (repo / "out" / "token-counts.tsv").read_text().splitlines()
    assert done.returncode == 0, done.stderr
    assert rows[1].split("\t")[:2] == ["packages/a", "1"]
