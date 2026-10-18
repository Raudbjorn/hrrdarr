import json
import subprocess
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "snapshot.sh"
GIT = ["git", "-c", "user.name=t", "-c", "user.email=t@t.invalid"]


def _git(repo: Path, *args: str) -> str:
    done = subprocess.run([*GIT, "-C", str(repo), *args], check=True, capture_output=True, text=True)
    return done.stdout.strip()


def _make_repo(tmp_path: Path) -> tuple[Path, str]:
    repo = tmp_path / "donor"
    repo.mkdir()
    _git(repo, "init", "-q", "-b", "main")
    (repo / "a.txt").write_text("hello\n")
    _git(repo, "add", "a.txt")
    _git(repo, "commit", "-q", "-m", "init")
    return repo, _git(repo, "rev-parse", "HEAD")


def _run(*args: Path | str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(["bash", str(SCRIPT), *map(str, args)], capture_output=True, text=True)


def test_exports_the_commit_without_git_dir_or_untracked_files(tmp_path: Path) -> None:
    repo, sha = _make_repo(tmp_path)
    (repo / "scratch.txt").write_text("untracked\n")
    dest, pins = tmp_path / "snap" / "source", tmp_path / "pins.json"

    done = _run("donor", repo, sha, dest, pins)

    assert done.returncode == 0, done.stderr
    assert (dest / "a.txt").read_text() == "hello\n"
    assert not (dest / ".git").exists()
    assert not (dest / "scratch.txt").exists()


def test_records_sha_and_dirty_state_in_pins(tmp_path: Path) -> None:
    repo, sha = _make_repo(tmp_path)
    (repo / "scratch.txt").write_text("untracked\n")
    pins = tmp_path / "pins.json"

    _run("donor", repo, "HEAD", tmp_path / "source", pins)

    entry = json.loads(pins.read_text())["donor"]
    assert entry["sha"] == sha
    assert any("scratch.txt" in line for line in entry["dirty"])
    assert entry["repo"] == str(repo.resolve())


def test_second_pin_is_added_not_overwritten(tmp_path: Path) -> None:
    repo, _ = _make_repo(tmp_path)
    pins = tmp_path / "pins.json"
    _run("one", repo, "HEAD", tmp_path / "s1", pins)
    _run("two", repo, "HEAD", tmp_path / "s2", pins)
    assert sorted(json.loads(pins.read_text())) == ["one", "two"]


def test_refuses_a_non_empty_destination(tmp_path: Path) -> None:
    repo, _ = _make_repo(tmp_path)
    dest = tmp_path / "source"
    dest.mkdir()
    (dest / "keep.txt").write_text("mine\n")

    done = _run("donor", repo, "HEAD", dest, tmp_path / "pins.json")

    assert done.returncode == 1
    assert (dest / "keep.txt").read_text() == "mine\n"


def test_rejects_an_unknown_revision(tmp_path: Path) -> None:
    repo, _ = _make_repo(tmp_path)
    done = _run("donor", repo, "deadbeef", tmp_path / "source", tmp_path / "pins.json")
    assert done.returncode == 1
    assert "unknown revision" in done.stderr
    assert not (tmp_path / "source").exists()


def test_fails_when_export_ignore_drops_files(tmp_path: Path) -> None:
    repo, _ = _make_repo(tmp_path)
    (repo / "b.txt").write_text("dropped\n")
    (repo / ".gitattributes").write_text("b.txt export-ignore\n")
    _git(repo, "add", "b.txt", ".gitattributes")
    _git(repo, "commit", "-q", "-m", "ignore b")

    done = _run("donor", repo, "HEAD", tmp_path / "source", tmp_path / "pins.json")

    assert done.returncode == 1
    assert "file count mismatch" in done.stderr


def test_refuses_a_malformed_pins_file_and_exports_nothing(tmp_path: Path) -> None:
    repo, _ = _make_repo(tmp_path)
    pins = tmp_path / "pins.json"
    pins.write_text("{", encoding="utf-8")

    done = _run("donor", repo, "HEAD", tmp_path / "source", pins)

    assert done.returncode == 1
    assert "not valid JSON" in done.stderr
    assert not (tmp_path / "source").exists()
    assert pins.read_text(encoding="utf-8") == "{"
