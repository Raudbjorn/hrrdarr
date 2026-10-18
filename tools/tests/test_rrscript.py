import json
import os
import subprocess
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "rrscript"
GIT = ["git", "-c", "user.name=t", "-c", "user.email=t@t.invalid"]


def _git(repo: Path, *args: str) -> str:
    done = subprocess.run([*GIT, "-C", str(repo), *args], check=True, capture_output=True, text=True)
    return done.stdout.strip()


def _make_repo(tmp_path: Path) -> tuple[Path, str]:
    """A repo whose tools/hello.sh says v1 at the first commit and v2 at HEAD; returns (repo, first sha)."""
    repo = tmp_path / "rr"
    (repo / "tools").mkdir(parents=True)
    _git(repo, "init", "-q", "-b", "main")
    script = repo / "tools" / "hello.sh"
    script.write_text('echo "v1 $*"\n', encoding="utf-8")
    _git(repo, "add", "tools/hello.sh")
    _git(repo, "commit", "-q", "-m", "v1")
    first = _git(repo, "rev-parse", "HEAD")
    script.write_text('echo "v2 $*"\n', encoding="utf-8")
    _git(repo, "commit", "-q", "-am", "v2")
    return repo, first


def _pins(tmp_path: Path, repo: Path, rev: str) -> Path:
    pins = tmp_path / "pins.json"
    pins.write_text(json.dumps({"tools": {"rr_reimpl": {"repo": str(repo), "rev": rev}}}), encoding="utf-8")
    return pins


def _run(pins: Path, *args: str) -> subprocess.CompletedProcess[str]:
    env = {**os.environ, "ARR_PINS": str(pins)}
    return subprocess.run(["bash", str(SCRIPT), *args], env=env, capture_output=True, text=True)


def test_runs_the_pinned_version_not_the_head_or_working_tree(tmp_path: Path) -> None:
    repo, first = _make_repo(tmp_path)
    done = _run(_pins(tmp_path, repo, first), "hello.sh", "a", "b")
    assert done.returncode == 0, done.stderr
    assert done.stdout.strip() == "v1 a b"


def test_unknown_script_fails(tmp_path: Path) -> None:
    repo, first = _make_repo(tmp_path)
    done = _run(_pins(tmp_path, repo, first), "nope.sh")
    assert done.returncode != 0


def test_missing_pin_fails_instead_of_running_something(tmp_path: Path) -> None:
    repo, _ = _make_repo(tmp_path)
    pins = tmp_path / "pins.json"
    pins.write_text("{}", encoding="utf-8")
    done = _run(pins, "hello.sh")
    assert done.returncode != 0
    assert done.stdout == ""
