# arr-spec Tooling Implementation Plan (Plan 2)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build and test the deterministic tools and the headless model runner that the Radarr+Sonarr single-spec challenge needs (pairing, per-directory inventory, run config and call caps, schema-constrained runner for `codex exec` and `claude -p`, entity records, concept documents with checks, generated views, handoff and proxy reports, spec-kit export), then run stage 0 on the real Radarr and Sonarr snapshots and show the author the pairing and pilot call plan.

**Architecture:** One uv-managed Python package, `arrtools`, under `tools/` in `~/dev/arr-spec/`. It depends on `rrtools` (Plan 1, pinned by commit) and reuses its `Issue` values, JSONL loader, rule schema validation, citation checks, verdict and set consistency checks, stack-term lint and CLI helpers unchanged. Every check is a pure function returning `list[Issue]` (errors as values); each module registers its own argparse subcommand. No module calls a model except `runner.py`, which is only reached through `orchestrate.py`, which refuses to call anything without `--execute` and enforces call caps before each call.

**Tech Stack:** bash + jq, Python >= 3.13 via uv, `rrtools` 0.1.0 (git dependency), `pyyaml`, `jsonschema`, pytest, `codex-cli` 0.163.0 and Claude Code 2.1.302 as headless runners (stubbed in tests).

**Spec:** `docs/superpowers/specs/2026-10-18-arr-spec-design.md` (all sections). Process background: `~/dev/rr-reimpl/docs/superpowers/specs/2026-10-17-rr-reimplementation-process-design.md` (sections 4, 7, 8). Vocabulary: `CONTEXT.md`.

**Not in this plan (Plan 3, the pilot run):** the extraction, refutation and concept-synthesis prompts, the actual model runs on the pilot scope, the Understand-Anything and Reversa bake-off, and `bakeoff/comparison.md`. Plan 2 ends with a dry-run call plan checked against the confirmed caps; it spends nothing. (Plan 1's text calls the RR S1a pilot "Plan 2"; that plan is now Plan 4, after this one and the arr pilot.)

All paths are relative to `~/dev/arr-spec/` unless stated. Run Python commands from `tools/`.

## Global Constraints

- Sources are pinned: Radarr `7879a635dd5ae22e41bbe75dd39b6aadfe2e2358` (branch `develop`, 4620 tracked files) and Sonarr `2b39049ee6e16e1b326792009ea4b985e29adf48` (branch `develop`, 4543 tracked files), exported with `git archive` by Plan 1's `snapshot.sh`. The source repositories at `~/drr/radarr` and `~/drr/sonarr` are never modified.
- `rrtools` is consumed as a git dependency at commit `199d7890036716304214aeddd6f9bb58111722c3` of `~/dev/rr-reimpl` (subdirectory `tools`), and Plan 1's shell scripts are run from the same commit by `tools/rrscript`. Do not edit `rrtools`. If a reuse gap needs a change, record it in `reports/reuse-findings.md` and work around it in `arrtools`.
- Rule records are the Plan 1 schema unchanged and are verified by `rrtools verify-citations` unchanged. Entity records and concept documents are new schemas defined here.
- Record ids: rule `^[A-Z][A-Z0-9]{1,5}-[0-9]{3,}$` whose first letter is the codebase (`R` Radarr, `S` Sonarr); entity `^ENT-[A-Z0-9]{2,5}-[0-9]{3,}$`; concept `C-0000`; drift `D-0000`; scenario `S-0000`. The namespaces must not overlap.
- Rule and entity text stays at domain level: no HTTP verbs, status codes, route paths or framework names unless `stack_incidental` (Plan 1's lint, reused). Nothing in a concept assumes TCP, HTTP or a transport.
- Every concept body claim line cites records in square brackets; a deterministic check verifies the ids exist and that every record is covered.
- Every generated report that rests on citations and refutation says "oracle: none; weaker evidence" and labels each proxy as a proxy.
- Models are never called without `--execute`. Spend is bounded by call counts per tier per run (caps in `run.toml`, pilot: `file_calls = 300`, `directory_calls = 30`, retries included), a per-call input-token ceiling and a repair-round limit. No dollar metering is built or read.
- Headless runs: the prompt goes on stdin (never argv); Claude runs with `--strict-mcp-config --disable-slash-commands --setting-sources "" --tools ""`; Codex runs with `--ignore-user-config --ignore-rules --ephemeral -s read-only` in an empty temporary working directory. No shell is used; argv is a list.
- Linux only. Personal data never enters the repository; `private/` is gitignored.
- Author conventions: shell scripts under 70 LOC; Python via uv with type hints; errors as values; structured log lines carrying a run correlation id; named constants with units; bounded resources (file-size caps); no secrets in code.
- Source files must be ASCII-only. Write Unicode in test literals as escapes (`\N{...}` or `\uXXXX`); after writing any file run `grep -nP '[^\x00-\x7F]' tools/src/arrtools/*.py tools/tests/*.py` and expect no output.
- Commit messages follow Conventional Commits and end with the trailer `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`.

## Review Focus

Inputs the spec implies but no happy-path test exercises, most likely to bite first. Each has a pinning test in the task that owns the code.

1. **Pairing that silently drops or mis-pairs:** two files normalising to one key, files differing only by BOM or CRLF, non-UTF-8 or oversized files, a symlink pointing outside the snapshot. Expected: BOM/CRLF-only differences are `same`; collisions and unreadable files are reported as issues; no file vanishes from `pairs.tsv`. (Task 2)
2. **A runner result that looks fine and is not:** exit 0 with no output file, output that is not JSON, JSON that violates the schema, a timeout, a missing executable. Expected: a `runner.*` issue each time, never a crash, never `output=None` without an issue. (Task 6)
3. **Caps that do not bind:** an off-by-one at the cap, a dry run that spends, a prompt over the input ceiling, retries that are not counted. Expected: calls never exceed the cap; a dry run makes zero calls; an oversized prompt is refused before the call. (Task 7)
4. **A concept that passes by saying nothing or by citing ids that do not exist:** uncited claim lines, ids inside code fences, ids from the wrong namespace, an empty concepts directory. Expected: errors; an empty directory fails. (Task 9)
5. **Vacuous gates (the lesson of Plan 1's final review):** a missing or empty input to any command must fail with an issue, never print a clean result: `pair` on an empty tree, `plan-calls` whose scope matches nothing, `check-concepts` on an empty directory, `proxies` with zero records, `views` with no drift item (a report, never a silent empty view). (Tasks 2, 5, 9, 10, 11)

---

## File structure

```
tools/pyproject.toml  tools/rrscript  tools/uv.lock
tools/src/arrtools/__init__.py   cli.py
tools/src/arrtools/pairing.py    inventory.py   config.py   plan.py
tools/src/arrtools/runner.py     orchestrate.py
tools/src/arrtools/entities.py   entity.schema.json
tools/src/arrtools/concepts.py   concept.schema.json
tools/src/arrtools/handoff.py    proxies.py     speckit.py    views.py
tools/tests/...                  one test file per module, plus support.py (shared builders) and test_pipeline_e2e.py
run.toml  pins.json  PROCESS.md  .gitignore
extract/pairs.tsv  extract/inventory/dirs-radarr.tsv  extract/inventory/dirs-sonarr.tsv  extract/pilot-scope.txt
```

---

### Task 1: Workspace scaffold, pins and the pinned-script bridge

**Files:**
- Create: `tools/pyproject.toml`, `tools/src/arrtools/__init__.py`, `tools/tests/test_smoke.py`, `tools/tests/test_rrtools_reuse.py`
- Create: `tools/rrscript`, `tools/tests/test_rrscript.py`
- Create: `PROCESS.md`, `.gitignore`, `pins.json`, `run.toml`

**Interfaces:**
- Produces: the `arrtools` package (importable, `arrtools.__version__ == "0.1.0"`) and the `uv run pytest -q` command used by every later task.
- Produces: `tools/rrscript <script.sh> [args...]`: runs `tools/<script.sh>` from the `rrtools` commit pinned in `pins.json` (`.tools.rr_reimpl.repo` and `.rev`), not from the working tree. `ARR_PINS` overrides the pins path (used by tests). Exit status is the script's.
- Produces: `rrtools` importable (`from rrtools.issues import Issue`) through the pinned git dependency.

- [ ] **Step 1: Write the scaffold and the failing smoke test**

Run `git init -q -b main` in `~/dev/arr-spec` (CONTEXT.md and docs/ already exist and are committed in Step 9).

`tools/pyproject.toml`:

```toml
[project]
name = "arrtools"
version = "0.1.0"
description = "Pairing, runner, concept and export tools for the Radarr+Sonarr single-spec challenge"
requires-python = ">=3.13"
dependencies = ["rrtools", "jsonschema>=4.23", "pyyaml>=6"]

[project.scripts]
arrtools = "arrtools.cli:main"

[dependency-groups]
dev = ["pytest>=8"]

[tool.uv.sources]
rrtools = { git = "file:///home/svnbjrn/dev/rr-reimpl", rev = "199d7890036716304214aeddd6f9bb58111722c3", subdirectory = "tools" }

[build-system]
requires = ["hatchling"]
build-backend = "hatchling.build"

[tool.hatch.build.targets.wheel]
packages = ["src/arrtools"]

[tool.pytest.ini_options]
testpaths = ["tests"]
pythonpath = ["tests"]
```

`tools/src/arrtools/__init__.py` (empty file for now).

`tools/tests/test_smoke.py`:

```python
import arrtools


def test_package_is_importable_and_versioned() -> None:
    assert arrtools.__version__ == "0.1.0"
```

`pins.json`:

```json
{
  "tools": {
    "rr_reimpl": {
      "repo": "/home/svnbjrn/dev/rr-reimpl",
      "rev": "199d7890036716304214aeddd6f9bb58111722c3",
      "note": "branch feat/pipeline-tooling when pinned; if that branch is squash-merged, update this rev and tools/pyproject.toml together"
    }
  }
}
```

`run.toml` (the figures are the author's; do not change them without asking):

```toml
# Run configuration. Spend is bounded by call counts per tier per run; no dollar metering exists or is read.
[tiers.file]
runner = "codex"
model = "gpt-6-luna"

[tiers.directory]
runner = "codex"
model = "gpt-6-astra"

[tiers.refute_file]
runner = "claude"
model = "haiku"

[tiers.refute_directory]
runner = "claude"
model = "opus"

[caps.pilot]
file_calls = 300
directory_calls = 30
max_input_tokens_per_call = 60000
max_repair_rounds = 3
request_timeout_s = 600
```

`.gitignore`:

```
# source snapshots and throwaway tool copies (Reversa and Understand-Anything write into their project root)
source/
bakeoff/*/*/
private/
.venv/
__pycache__/
.pytest_cache/
extract/inventory/packs/
```

`PROCESS.md`:

```markdown
# arr-spec workspace

- Design: `docs/superpowers/specs/2026-10-18-arr-spec-design.md`; vocabulary: `CONTEXT.md`
- Plans: `docs/superpowers/plans/`
- Tools: `tools/` (uv project `arrtools`; `rrscript` runs Plan 1's shell scripts from the pinned commit)
- Tests: `cd tools && uv run pytest -q`
- Pins: `pins.json` (sources and the rrtools commit); run configuration and call caps: `run.toml`
- Snapshots: `source/radarr`, `source/sonarr` (gitignored)
- Private fixtures: `private/` (gitignored, never committed)
```

- [ ] **Step 2: Run the test to verify it fails**

Run: `cd tools && uv sync && uv run pytest tests/test_smoke.py -q`
Expected: FAIL with `AttributeError: module 'arrtools' has no attribute '__version__'`. `uv sync` must also install `rrtools==0.1.0 (from git+file:///home/svnbjrn/dev/rr-reimpl@199d789...#subdirectory=tools)`; if it cannot resolve the commit, stop: the dependency pin is wrong.

- [ ] **Step 3: Implement**

`tools/src/arrtools/__init__.py`:

```python
__version__ = "0.1.0"
```

- [ ] **Step 4: Run the test to verify it passes, then pin the dependency with a test**

Run: `cd tools && uv run pytest tests/test_smoke.py -q`
Expected: `1 passed`

`tools/tests/test_rrtools_reuse.py` (this test passes at once by design: it pins the dependency, not new code):

```python
from pathlib import Path

from rrtools.citations import check_cites
from rrtools.issues import Issue, Severity


def test_rrtools_is_importable_from_the_pinned_dependency() -> None:
    assert Issue("x.y", "m").severity is Severity.ERROR


def test_rrtools_citation_check_runs_unchanged(tmp_path: Path) -> None:
    (tmp_path / "a.cs").write_text("class A {}\n", encoding="utf-8")
    rule = {"id": "RQUA-001", "cites": [{"path": "a.cs", "start": 1, "end": 1, "quote": "class A {}"}]}
    assert check_cites(rule, tmp_path) == []
```

Run: `cd tools && uv run pytest -q`
Expected: `3 passed`

- [ ] **Step 5: Write the failing bridge tests**

`tools/tests/test_rrscript.py`:

```python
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
```

- [ ] **Step 6: Run the bridge tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_rrscript.py -q`
Expected: FAIL; `rrscript` does not exist, so `bash` exits 127 (`assert 127 == 0` in the first test).

- [ ] **Step 7: Implement `tools/rrscript`**

```bash
#!/usr/bin/env bash
# rrscript <script.sh> [args...]
# Run tools/<script.sh> from the rrtools commit pinned in pins.json (.tools.rr_reimpl.repo and .rev), not the working tree.
set -euo pipefail

here=$(dirname "$(readlink -f "$0")")
pins=${ARR_PINS:-$here/../pins.json}
script=${1:?script name}
shift

repo=$(jq -er '.tools.rr_reimpl.repo' "$pins")
rev=$(jq -er '.tools.rr_reimpl.rev' "$pins")
git -C "$repo" show "$rev:tools/$script" | bash -s -- "$@"
```

Run: `chmod +x tools/rrscript`

- [ ] **Step 8: Run all tests to verify they pass**

Run: `cd tools && uv run pytest -q`
Expected: `6 passed` (1 smoke + 2 reuse + 3 bridge)

- [ ] **Step 9: Commit**

```bash
git add CONTEXT.md PROCESS.md pins.json run.toml .gitignore docs tools
git commit -m "feat(tools): scaffold arr-spec workspace, pins and pinned-script bridge" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 2: Pairing

**Files:**
- Create: `tools/src/arrtools/pairing.py`, `tools/src/arrtools/cli.py`, `tools/tests/test_pairing.py`

**Interfaces:**
- Consumes: `Issue`, `Severity` (`rrtools.issues`); `list_files` (`rrtools.slices`); `_common`, `_emit`, `_log` (`rrtools.cli`).
- Produces `arrtools.pairing`: `PairClass(StrEnum)` (`SAME`, `NEAR`, `FAR`, `RADARR_ONLY`, `SONARR_ONLY`, `UNREADABLE`); `Pair(key, radarr_path, sonarr_path, cls, diff_lines, total_lines)` (frozen dataclass; an empty path means the file is absent on that side); `normalize_names(text) -> str`; `normalize_text(text) -> str`; `classify(radarr: bytes, sonarr: bytes) -> tuple[PairClass, int, int]` (class, differing lines, total lines); `pair_trees(radarr_root, sonarr_root) -> tuple[list[Pair], list[Issue]]`; `write_pairs_tsv(pairs, path)`; `read_pairs_tsv(path) -> tuple[list[Pair], list[Issue]]`; constants `PRODUCT_NAMES`, `MAX_PAIR_BYTES`, `NEAR_MAX_RATIO`, `MIN_FAR_DIFF_LINES`, `TSV_HEADER`; `register(sub)` for the CLI. Issue codes: `pair.no-files`, `pair.key-collision`, `pair.unreadable`, `pair.tsv`, `io.read`, `io.write`.
- Produces `arrtools.cli`: `build_parser()`, `main(argv) -> int`, and the tuple `COMMANDS` of modules that each expose `register(sub)`. Later tasks add their module to the import line and to `COMMANDS`.
- Produces CLI: `arrtools pair --radarr DIR --sonarr DIR --out FILE [--format text|json] [--limit N]`. Exit 0 if no ERROR issue, 1 otherwise.
- Semantics: a file's key is its path with product names replaced (`Radarr`/`Sonarr` become `X`, lower case `x`). Text is compared after dropping a BOM, folding CRLF/CR to LF and replacing product names. `same` = equal after that. Otherwise `near` if the share of differing lines (both sides counted) is at most `NEAR_MAX_RATIO` **or** fewer than `MIN_FAR_DIFF_LINES` lines differ, else `far`. Files over `MAX_PAIR_BYTES` or not UTF-8 are compared by SHA-256 only (`same` or `far`, counts 0). Every file in either tree appears exactly once in the result.

- [ ] **Step 1: Write the failing tests**

`tools/tests/test_pairing.py`:

```python
import os
from pathlib import Path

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
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_pairing.py -q`
Expected: FAIL at collection with `ImportError: cannot import name 'pairing' from 'arrtools'`.

- [ ] **Step 3: Implement**

`tools/src/arrtools/pairing.py`:

```python
"""Pair Radarr and Sonarr files before any model call (design section 3, step 2)."""

import argparse
import csv
import difflib
import hashlib
import uuid
from collections import Counter
from collections.abc import Sequence
from dataclasses import dataclass
from enum import StrEnum
from pathlib import Path
from typing import Any

from rrtools.cli import _common, _emit, _log
from rrtools.issues import Issue
from rrtools.slices import list_files

BOM = "\N{ZERO WIDTH NO-BREAK SPACE}"
PRODUCT_NAMES = (("Radarr", "X"), ("radarr", "x"), ("RADARR", "X"), ("Sonarr", "X"), ("sonarr", "x"), ("SONARR", "X"))
MAX_PAIR_BYTES = 2 * 1024 * 1024  # bytes; larger or non-UTF-8 files are compared by hash only
NEAR_MAX_RATIO = 0.20  # share of differing lines at or below which a pair is near
MIN_FAR_DIFF_LINES = 10  # fewer differing lines than this is never far (small-file noise)
TSV_HEADER = ["key", "radarr_path", "sonarr_path", "class", "diff_lines", "total_lines"]


class PairClass(StrEnum):
    SAME = "same"
    NEAR = "near"
    FAR = "far"
    RADARR_ONLY = "radarr-only"
    SONARR_ONLY = "sonarr-only"
    UNREADABLE = "unreadable"


@dataclass(frozen=True)
class Pair:
    key: str
    radarr_path: str  # "" when the file exists only in Sonarr
    sonarr_path: str  # "" when the file exists only in Radarr
    cls: PairClass
    diff_lines: int
    total_lines: int


def normalize_names(text: str) -> str:
    for old, new in PRODUCT_NAMES:
        text = text.replace(old, new)
    return text


def normalize_text(text: str) -> str:
    text = text.removeprefix(BOM)
    return normalize_names(text.replace("\r\n", "\n").replace("\r", "\n"))


def _by_hash(left: bytes, right: bytes) -> tuple[PairClass, int, int]:
    same = hashlib.sha256(left).digest() == hashlib.sha256(right).digest()
    return (PairClass.SAME if same else PairClass.FAR), 0, 0


def _changed_lines(left: list[str], right: list[str]) -> int:
    matcher = difflib.SequenceMatcher(None, left, right, autojunk=False)
    return sum((i2 - i1) + (j2 - j1) for tag, i1, i2, j1, j2 in matcher.get_opcodes() if tag != "equal")


def classify(radarr: bytes, sonarr: bytes) -> tuple[PairClass, int, int]:
    if len(radarr) > MAX_PAIR_BYTES or len(sonarr) > MAX_PAIR_BYTES:
        return _by_hash(radarr, sonarr)
    try:
        left_text, right_text = radarr.decode("utf-8"), sonarr.decode("utf-8")
    except UnicodeDecodeError:
        return _by_hash(radarr, sonarr)
    left, right = normalize_text(left_text).split("\n"), normalize_text(right_text).split("\n")
    total = len(left) + len(right)
    if left == right:
        return PairClass.SAME, 0, total
    changed = _changed_lines(left, right)
    if changed / total <= NEAR_MAX_RATIO or changed < MIN_FAR_DIFF_LINES:
        return PairClass.NEAR, changed, total
    return PairClass.FAR, changed, total


def _index(files: Sequence[str], side: str) -> tuple[dict[str, str], list[Issue]]:
    index: dict[str, str] = {}
    issues: list[Issue] = []
    for path in files:  # list_files is sorted, so collisions resolve the same way on every run
        key = normalize_names(path)
        if key in index:
            number = 2
            while f"{key}#{number}" in index:
                number += 1
            issues.append(
                Issue("pair.key-collision", f"{side}: {path} and {index[key]} normalise to {key}; kept as {key}#{number}")
            )
            key = f"{key}#{number}"
        index[key] = path
    return index, issues


def _read(root: Path, rel: str) -> tuple[bytes | None, Issue | None]:
    try:
        target = (root / rel).resolve()
        if not target.is_relative_to(root.resolve()) or not target.is_file():
            return None, Issue("pair.unreadable", f"{rel}: not a regular file inside the snapshot")
        return target.read_bytes(), None
    except OSError as exc:
        return None, Issue("pair.unreadable", f"{rel}: {exc}")


def pair_trees(radarr_root: Path, sonarr_root: Path) -> tuple[list[Pair], list[Issue]]:
    radarr_files, sonarr_files = list_files(radarr_root), list_files(sonarr_root)
    for root, files in ((radarr_root, radarr_files), (sonarr_root, sonarr_files)):
        if not files:
            return [], [Issue("pair.no-files", f"no files under {root}; check the snapshot path")]
    radarr_index, issues = _index(radarr_files, "radarr")
    sonarr_index, more = _index(sonarr_files, "sonarr")
    issues += more
    pairs: list[Pair] = []
    for key in sorted(radarr_index.keys() | sonarr_index.keys()):
        radarr_path, sonarr_path = radarr_index.get(key, ""), sonarr_index.get(key, "")
        if not radarr_path:
            pairs.append(Pair(key, "", sonarr_path, PairClass.SONARR_ONLY, 0, 0))
            continue
        if not sonarr_path:
            pairs.append(Pair(key, radarr_path, "", PairClass.RADARR_ONLY, 0, 0))
            continue
        left, left_issue = _read(radarr_root, radarr_path)
        right, right_issue = _read(sonarr_root, sonarr_path)
        if left is None or right is None:
            issues += [issue for issue in (left_issue, right_issue) if issue]
            pairs.append(Pair(key, radarr_path, sonarr_path, PairClass.UNREADABLE, 0, 0))
            continue
        cls, changed, total = classify(left, right)
        pairs.append(Pair(key, radarr_path, sonarr_path, cls, changed, total))
    return pairs, issues


def write_pairs_tsv(pairs: Sequence[Pair], path: Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="") as handle:
        writer = csv.writer(handle, delimiter="\t", lineterminator="\n")
        writer.writerow(TSV_HEADER)
        for p in pairs:
            writer.writerow([p.key, p.radarr_path, p.sonarr_path, p.cls.value, p.diff_lines, p.total_lines])


def read_pairs_tsv(path: Path) -> tuple[list[Pair], list[Issue]]:
    try:
        text = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        return [], [Issue("io.read", f"cannot read {path}: {exc}")]
    rows = list(csv.reader(text.splitlines(), delimiter="\t"))
    if not rows or rows[0] != TSV_HEADER:
        return [], [Issue("pair.tsv", f"{path}: expected header {TSV_HEADER}")]
    pairs: list[Pair] = []
    for number, row in enumerate(rows[1:], start=2):
        try:
            key, radarr_path, sonarr_path, cls, diff_lines, total_lines = row
            pairs.append(Pair(key, radarr_path, sonarr_path, PairClass(cls), int(diff_lines), int(total_lines)))
        except ValueError as exc:  # wrong column count, unknown class or non-integer count
            return [], [Issue("pair.tsv", f"{path} row {number}: {exc}", line=number)]
    return pairs, []


def _pair(args: argparse.Namespace) -> int:
    run_id = uuid.uuid4().hex[:8]
    _log(run_id, "pair.start", radarr=args.radarr, sonarr=args.sonarr)
    pairs, issues = pair_trees(args.radarr, args.sonarr)
    if pairs:
        try:
            write_pairs_tsv(pairs, args.out)
        except OSError as exc:
            issues.append(Issue("io.write", f"cannot write {args.out}: {exc}"))
    code = _emit(run_id, "pair", args.format, len(pairs), "pairs", issues, args.limit)
    if args.format == "text" and pairs:
        counts = Counter(p.cls.value for p in pairs)
        print("classes: " + " ".join(f"{c.value}={counts.get(c.value, 0)}" for c in PairClass))
    return code


def register(sub: Any) -> None:
    parser = sub.add_parser("pair", help="pair Radarr and Sonarr files by normalised path and classify each pair")
    parser.add_argument("--radarr", type=Path, required=True, help="Radarr snapshot root")
    parser.add_argument("--sonarr", type=Path, required=True, help="Sonarr snapshot root")
    parser.add_argument("--out", type=Path, required=True, help="pairs.tsv to write")
    _common(parser)
    parser.set_defaults(handler=_pair)
```

`tools/src/arrtools/cli.py`:

```python
"""arrtools command line: every module registers its own subcommand."""

import argparse
import logging
import sys
from collections.abc import Sequence

from arrtools import pairing

COMMANDS = (pairing,)


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="arrtools")
    sub = parser.add_subparsers(dest="command", required=True)
    for module in COMMANDS:
        module.register(sub)
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    logging.basicConfig(stream=sys.stderr, level=logging.INFO, format="%(asctime)s %(levelname)s %(message)s")
    args = build_parser().parse_args(argv)
    return args.handler(args)
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd tools && grep -nP '[^\x00-\x7F]' src/arrtools/*.py tests/*.py; uv run pytest -q`
Expected: no grep output; all tests pass (`tests/test_pairing.py` has 21 tests).

- [ ] **Step 5: Commit**

```bash
git add tools
git commit -m "feat(tools): pair Radarr and Sonarr files with product-name normalisation" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 3: Per-directory inventory

**Files:**
- Create: `tools/src/arrtools/inventory.py`, `tools/tests/test_inventory.py`
- Modify: `tools/src/arrtools/cli.py` (register `inventory`)

**Interfaces:**
- Consumes: `Issue`, `Severity` (`rrtools.issues`); `list_files` (`rrtools.slices`); `_common`, `_emit`, `_log` (`rrtools.cli`); `COMMANDS` and the import line in `arrtools.cli` (Task 2).
- Produces `arrtools.inventory`: `DirStat(directory, files, bytes, est_tokens)` (frozen dataclass); `group_of(path, depth) -> str`; `dir_stats(root, depth) -> tuple[list[DirStat], list[Issue]]`; `write_dirs_tsv(stats, path)`; constants `CHARS_PER_TOKEN = 4` and `TSV_HEADER`; `register(sub)`. Issue codes: `inventory.no-files`, `inventory.depth`, `inventory.unreadable` (REPORT), `io.write`.
- Produces CLI: `arrtools inventory --source DIR --depth N --out FILE`. Layout-agnostic replacement for Plan 1's `inventory.sh`, which only knows `apps/*` and `packages/*` and finds nothing in Radarr or Sonarr.
- Semantics: a file belongs to the first `depth` directory components of its parent (`a/b/c/d.cs` at depth 3 is `a/b/c`; `a/x.cs` is `a`; a root file is `.`). `est_tokens = ceil(bytes / CHARS_PER_TOKEN)`: an estimate for budgeting, never a measured token count.

- [ ] **Step 1: Write the failing tests**

`tools/tests/test_inventory.py`:

```python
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
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_inventory.py -q`
Expected: FAIL at collection with `ModuleNotFoundError: No module named 'arrtools.inventory'`.

- [ ] **Step 3: Implement**

`tools/src/arrtools/inventory.py`:

```python
"""Per-directory size inventory for any layout (Plan 1's inventory.sh only knows apps/ and packages/)."""

import argparse
import csv
import math
import uuid
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path, PurePosixPath
from typing import Any

from rrtools.cli import _common, _emit, _log
from rrtools.issues import Issue, Severity
from rrtools.slices import list_files

CHARS_PER_TOKEN = 4  # rough estimate used for budgeting only; always labelled an estimate
TSV_HEADER = ["directory", "files", "bytes", "est_tokens"]


@dataclass(frozen=True)
class DirStat:
    directory: str
    files: int
    bytes: int
    est_tokens: int


def group_of(path: str, depth: int) -> str:
    parts = PurePosixPath(path).parent.parts
    return "/".join(parts[:depth]) or "."


def dir_stats(root: Path, depth: int) -> tuple[list[DirStat], list[Issue]]:
    if depth < 1:
        return [], [Issue("inventory.depth", f"depth must be at least 1, got {depth}")]
    files = list_files(root)
    if not files:
        return [], [Issue("inventory.no-files", f"no files under {root}; check the snapshot path")]
    totals: dict[str, list[int]] = {}
    issues: list[Issue] = []
    for rel in files:
        try:
            size = (root / rel).stat().st_size
        except OSError as exc:  # a dangling symlink in the snapshot
            issues.append(Issue("inventory.unreadable", f"{rel}: {exc}", severity=Severity.REPORT))
            continue
        entry = totals.setdefault(group_of(rel, depth), [0, 0])
        entry[0] += 1
        entry[1] += size
    stats = [DirStat(name, count, size, math.ceil(size / CHARS_PER_TOKEN)) for name, (count, size) in sorted(totals.items())]
    return stats, issues


def write_dirs_tsv(stats: Sequence[DirStat], path: Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="") as handle:
        writer = csv.writer(handle, delimiter="\t", lineterminator="\n")
        writer.writerow(TSV_HEADER)
        for s in stats:
            writer.writerow([s.directory, s.files, s.bytes, s.est_tokens])


def _inventory(args: argparse.Namespace) -> int:
    run_id = uuid.uuid4().hex[:8]
    _log(run_id, "inventory.start", source=args.source, depth=args.depth)
    stats, issues = dir_stats(args.source, args.depth)
    if stats:
        try:
            write_dirs_tsv(stats, args.out)
        except OSError as exc:
            issues.append(Issue("io.write", f"cannot write {args.out}: {exc}"))
    return _emit(run_id, "inventory", args.format, len(stats), "dirs", issues, args.limit)


def register(sub: Any) -> None:
    parser = sub.add_parser("inventory", help="count files, bytes and estimated tokens per directory")
    parser.add_argument("--source", type=Path, required=True, help="snapshot root")
    parser.add_argument("--depth", type=int, default=3, help="directory components to group by")
    parser.add_argument("--out", type=Path, required=True, help="dirs.tsv to write")
    _common(parser)
    parser.set_defaults(handler=_inventory)
```

In `tools/src/arrtools/cli.py` replace

```python
from arrtools import pairing

COMMANDS = (pairing,)
```

with

```python
from arrtools import inventory, pairing

COMMANDS = (inventory, pairing)
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd tools && grep -nP '[^\x00-\x7F]' src/arrtools/*.py tests/*.py; uv run pytest -q`
Expected: no grep output; all tests pass (`tests/test_inventory.py` has 10 tests).

- [ ] **Step 5: Commit**

```bash
git add tools
git commit -m "feat(tools): add layout-agnostic per-directory inventory" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 4: Run configuration

**Files:**
- Create: `tools/src/arrtools/config.py`, `tools/tests/test_config.py`
- Modify: `tools/src/arrtools/cli.py` (register `config`)

**Interfaces:**
- Consumes: `Issue` (`rrtools.issues`); `_common`, `_emit`, `_log` (`rrtools.cli`); the real `run.toml` from Task 1.
- Produces `arrtools.config`: `TierConfig(runner, model)`, `Caps(file_calls, directory_calls, max_input_tokens_per_call, max_repair_rounds, request_timeout_s)`, `RunConfig(tiers: dict[str, TierConfig], caps: dict[str, Caps])` (frozen dataclasses); `parse_config(raw) -> tuple[RunConfig | None, list[Issue]]`; `load_config(path) -> tuple[RunConfig | None, list[Issue]]`; constants `RUNNERS = {"codex", "claude"}`, `REQUIRED_TIERS = ("file", "directory", "refute_file", "refute_directory")`, `CAP_FIELDS`; `register(sub)`. Issue codes: `config.invalid`, `io.read`.
- Produces CLI: `arrtools check-config --config FILE [--caps NAME]`.
- Semantics: all four required tiers must exist with a known runner and a non-empty model; at least one caps set must exist; every cap is a positive integer (booleans rejected); an unknown cap field is an error, so no dollar figure can sit in the file unread.

- [ ] **Step 1: Write the failing tests**

`tools/tests/test_config.py`:

```python
from pathlib import Path
from typing import Any

import pytest

from arrtools.cli import main
from arrtools.config import Caps, TierConfig, load_config, parse_config

TIERS: dict[str, Any] = {
    "file": {"runner": "codex", "model": "gpt-6-luna"},
    "directory": {"runner": "codex", "model": "gpt-6-astra"},
    "refute_file": {"runner": "claude", "model": "haiku"},
    "refute_directory": {"runner": "claude", "model": "opus"},
}
CAPS: dict[str, Any] = {
    "pilot": {
        "file_calls": 300,
        "directory_calls": 30,
        "max_input_tokens_per_call": 60000,
        "max_repair_rounds": 3,
        "request_timeout_s": 600,
    }
}
RAW: dict[str, Any] = {"tiers": TIERS, "caps": CAPS}
REAL_RUN_TOML = Path(__file__).resolve().parents[2] / "run.toml"


def test_valid_config_is_parsed() -> None:
    config, issues = parse_config(RAW)
    assert issues == [] and config is not None
    assert config.tiers["file"] == TierConfig("codex", "gpt-6-luna")
    assert config.caps["pilot"] == Caps(300, 30, 60000, 3, 600)


def test_a_missing_required_tier_is_reported() -> None:
    raw = {**RAW, "tiers": {k: v for k, v in TIERS.items() if k != "refute_file"}}
    config, issues = parse_config(raw)
    assert config is None
    assert [i.code for i in issues] == ["config.invalid"] and "refute_file" in issues[0].message


@pytest.mark.parametrize(
    "tier",
    [{"runner": "openai", "model": "m"}, {"runner": "codex", "model": ""}, {"runner": "codex"}, "codex"],
)
def test_a_bad_tier_is_reported(tier: Any) -> None:
    config, issues = parse_config({**RAW, "tiers": {**TIERS, "file": tier}})
    assert config is None
    assert {i.code for i in issues} == {"config.invalid"}


@pytest.mark.parametrize("value", [0, -1, 1.5, "300", True, None])
def test_a_bad_cap_value_is_reported(value: Any) -> None:
    caps = {"pilot": {**CAPS["pilot"], "file_calls": value}}
    config, issues = parse_config({**RAW, "caps": caps})
    assert config is None
    assert {i.code for i in issues} == {"config.invalid"}


def test_an_unknown_cap_field_is_rejected_so_no_dollar_figure_hides_in_the_file() -> None:
    caps = {"pilot": {**CAPS["pilot"], "budget_usd": 20}}
    config, issues = parse_config({**RAW, "caps": caps})
    assert config is None
    assert "budget_usd" in issues[0].message


@pytest.mark.parametrize("caps", [{}, {"pilot": {}}, {"pilot": "x"}])
def test_missing_or_empty_caps_are_reported(caps: Any) -> None:
    config, issues = parse_config({**RAW, "caps": caps})
    assert config is None
    assert issues


def test_load_config_reports_missing_and_malformed_files(tmp_path: Path) -> None:
    assert load_config(tmp_path / "nope.toml")[1][0].code == "io.read"
    bad = tmp_path / "bad.toml"
    bad.write_text("[tiers\n", encoding="utf-8")
    assert load_config(bad)[1][0].code == "config.invalid"


def test_the_real_run_toml_holds_the_confirmed_pilot_caps(capsys: pytest.CaptureFixture[str]) -> None:
    assert main(["check-config", "--config", str(REAL_RUN_TOML), "--caps", "pilot"]) == 0
    out = capsys.readouterr().out
    assert "file_calls=300" in out and "directory_calls=30" in out
    assert "file: codex gpt-6-luna" in out and "directory: codex gpt-6-astra" in out


def test_cli_fails_on_an_unknown_caps_set(capsys: pytest.CaptureFixture[str]) -> None:
    assert main(["check-config", "--config", str(REAL_RUN_TOML), "--caps", "nope"]) == 1
    assert "config.invalid" in capsys.readouterr().out
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_config.py -q`
Expected: FAIL at collection with `ModuleNotFoundError: No module named 'arrtools.config'`.

- [ ] **Step 3: Implement**

`tools/src/arrtools/config.py`:

```python
"""Run configuration (run.toml): tiers and call caps. Spend is bounded in calls; no dollar field exists by design."""

import argparse
import tomllib
import uuid
from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from rrtools.cli import _common, _emit, _log
from rrtools.issues import Issue

RUNNERS = frozenset({"codex", "claude"})
REQUIRED_TIERS = ("file", "directory", "refute_file", "refute_directory")
CAP_FIELDS = ("file_calls", "directory_calls", "max_input_tokens_per_call", "max_repair_rounds", "request_timeout_s")


@dataclass(frozen=True)
class TierConfig:
    runner: str
    model: str


@dataclass(frozen=True)
class Caps:
    file_calls: int
    directory_calls: int
    max_input_tokens_per_call: int
    max_repair_rounds: int
    request_timeout_s: int


@dataclass(frozen=True)
class RunConfig:
    tiers: dict[str, TierConfig]
    caps: dict[str, Caps]


def _positive_int(value: object) -> bool:
    return isinstance(value, int) and not isinstance(value, bool) and value > 0


def _parse_tiers(raw: object, bad: Any) -> dict[str, TierConfig]:
    tiers: dict[str, TierConfig] = {}
    if not isinstance(raw, Mapping):
        bad("'tiers' must be a table")
        return tiers
    for name in REQUIRED_TIERS:
        if name not in raw:
            bad(f"tier {name!r} is required")
    for name, body in raw.items():
        runner = body.get("runner") if isinstance(body, Mapping) else None
        model = body.get("model") if isinstance(body, Mapping) else None
        if runner not in RUNNERS:
            bad(f"tier {name}: runner must be one of {sorted(RUNNERS)}")
        elif not isinstance(model, str) or not model.strip():
            bad(f"tier {name}: model must be a non-empty string")
        else:
            tiers[name] = TierConfig(runner, model)
    return tiers


def _parse_caps(raw: object, bad: Any) -> dict[str, Caps]:
    caps: dict[str, Caps] = {}
    if not isinstance(raw, Mapping) or not raw:
        bad("'caps' must be a non-empty table of named sets")
        return caps
    for name, body in raw.items():
        if not isinstance(body, Mapping):
            bad(f"caps {name}: must be a table")
            continue
        unknown = sorted(set(body) - set(CAP_FIELDS))
        if unknown:
            bad(f"caps {name}: unknown field(s) {unknown}; allowed: {list(CAP_FIELDS)}")
            continue
        wrong = [field for field in CAP_FIELDS if not _positive_int(body.get(field))]
        if wrong:
            bad(f"caps {name}: {wrong} must be positive integers")
            continue
        caps[name] = Caps(*(body[field] for field in CAP_FIELDS))
    return caps


def parse_config(raw: Mapping[str, Any]) -> tuple[RunConfig | None, list[Issue]]:
    issues: list[Issue] = []

    def bad(message: str) -> None:
        issues.append(Issue("config.invalid", message))

    tiers = _parse_tiers(raw.get("tiers"), bad)
    caps = _parse_caps(raw.get("caps"), bad)
    if issues:
        return None, issues
    return RunConfig(tiers, caps), []


def load_config(path: Path) -> tuple[RunConfig | None, list[Issue]]:
    try:
        raw = tomllib.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError) as exc:
        return None, [Issue("io.read", f"cannot read {path}: {exc}")]
    except tomllib.TOMLDecodeError as exc:
        return None, [Issue("config.invalid", f"{path} is not valid TOML: {exc}")]
    return parse_config(raw)


def _check_config(args: argparse.Namespace) -> int:
    run_id = uuid.uuid4().hex[:8]
    _log(run_id, "config.start", config=args.config, caps=args.caps)
    config, issues = load_config(args.config)
    lines: list[str] = []
    if config is not None:
        lines += [f"tier {name}: {tier.runner} {tier.model}" for name, tier in config.tiers.items()]
        if args.caps:
            chosen = config.caps.get(args.caps)
            if chosen is None:
                issues.append(Issue("config.invalid", f"no caps set named {args.caps!r}; have {sorted(config.caps)}"))
            else:
                lines.append(f"caps {args.caps}: " + " ".join(f"{k}={v}" for k, v in vars(chosen).items()))
    code = _emit(run_id, "config", args.format, len(config.tiers) if config else 0, "tiers", issues, args.limit)
    if args.format == "text":
        print("\n".join(lines))
    return code


def register(sub: Any) -> None:
    parser = sub.add_parser("check-config", help="validate run.toml and print the tiers and one caps set")
    parser.add_argument("--config", type=Path, required=True, help="run.toml")
    parser.add_argument("--caps", help="name of the caps set to print and require, e.g. pilot")
    _common(parser)
    parser.set_defaults(handler=_check_config)
```

In `tools/src/arrtools/cli.py` replace

```python
from arrtools import inventory, pairing

COMMANDS = (inventory, pairing)
```

with

```python
from arrtools import config, inventory, pairing

COMMANDS = (config, inventory, pairing)
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd tools && grep -nP '[^\x00-\x7F]' src/arrtools/*.py tests/*.py; uv run pytest -q`
Expected: no grep output; all tests pass (`tests/test_config.py` has 19 tests). If the real-`run.toml` test fails on a figure, do not edit the test or `run.toml`: the figures are the author's; report the mismatch.

- [ ] **Step 5: Commit**

```bash
git add tools
git commit -m "feat(tools): validate run.toml tiers and call caps" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 5: Call planning against the caps

**Files:**
- Create: `tools/src/arrtools/plan.py`, `tools/tests/test_plan.py`
- Modify: `tools/src/arrtools/cli.py` (register `plan`)

**Interfaces:**
- Consumes: `Pair`, `PairClass`, `read_pairs_tsv` (Task 2); `Caps`, `load_config` (Task 4); `CHARS_PER_TOKEN` (Task 3); `Issue` (`rrtools.issues`); `_common`, `_emit`, `_log` (`rrtools.cli`).
- Produces `arrtools.plan`: `Unit(repo, path, partner)` (frozen dataclass; `repo` is `"radarr"` or `"sonarr"`, `partner` is the other side's path for a delta extraction, else `None`); `CallPlan(file_calls, directory_calls, scope_dirs, oversized, by_class)`; `read_scope(path) -> tuple[list[str], list[Issue]]`; `in_scope(path, scope) -> bool`; `extraction_units(pair) -> list[Unit]`; `plan_calls(pairs, scope, caps, tokens_of) -> tuple[CallPlan, list[Issue]]` where `tokens_of(unit) -> int | None`; constants `PROMPT_OVERHEAD_TOKENS = 4000` and `MAX_LISTED = 10`; `register(sub)`. Issue codes: `plan.no-pairs`, `plan.scope-empty`, `plan.scope-unmatched`, `plan.unreadable-pair`, `plan.unreadable-file`, `plan.oversized`, `plan.over-cap`, `io.read`.
- Produces CLI: `arrtools plan-calls --pairs FILE --scope FILE --config FILE --caps NAME --radarr DIR --sonarr DIR`. Exit 1 on any ERROR (including over cap). It reads sizes only; it calls no model and measures no cost.
- Semantics: file-tier units per pair class: `same` -> 1 (Radarr's copy; Sonarr inherits the records); `near` -> 2 (Radarr base, plus Sonarr as a delta against it); `far` -> 2; `radarr-only` -> 1; `sonarr-only` -> 1; `unreadable` -> 0 plus a `plan.unreadable-pair` error. Directory tier: one synthesis call per scope directory plus one reconciliation call. A unit is oversized when `estimated tokens (its file plus its partner) + PROMPT_OVERHEAD_TOKENS` exceeds `caps.max_input_tokens_per_call`. A scope entry that matches no pair is an error (a scope that matches nothing must not pass).

- [ ] **Step 1: Write the failing tests**

`tools/tests/test_plan.py`:

```python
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
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_plan.py -q`
Expected: FAIL at collection with `ImportError: cannot import name 'plan' from 'arrtools'` (or `ModuleNotFoundError: No module named 'arrtools.plan'`).

- [ ] **Step 3: Implement**

`tools/src/arrtools/plan.py`:

```python
"""Plan the model calls for a scope and check them against the caps. Counting only; no cost is measured."""

import argparse
import math
import uuid
from collections import Counter
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from rrtools.cli import _common, _emit, _log
from rrtools.issues import Issue

from arrtools.config import Caps, load_config
from arrtools.inventory import CHARS_PER_TOKEN
from arrtools.pairing import Pair, PairClass, read_pairs_tsv

PROMPT_OVERHEAD_TOKENS = 4000  # tokens assumed for instructions and the output schema around each file
MAX_LISTED = 10  # oversized or unmatched entries named in one message


@dataclass(frozen=True)
class Unit:
    repo: str  # "radarr" or "sonarr"
    path: str
    partner: str | None  # path on the other side when this is a delta extraction against it


@dataclass(frozen=True)
class CallPlan:
    file_calls: int
    directory_calls: int
    scope_dirs: int
    oversized: tuple[str, ...]
    by_class: dict[str, int]


def read_scope(path: Path) -> tuple[list[str], list[Issue]]:
    try:
        text = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        return [], [Issue("io.read", f"cannot read {path}: {exc}")]
    entries = [line.strip() for line in text.splitlines()]
    entries = [entry for entry in entries if entry and not entry.startswith("#")]
    if not entries:
        return [], [Issue("plan.scope-empty", f"{path} lists no directories")]
    return entries, []


def in_scope(path: str, scope: Sequence[str]) -> bool:
    return any(path == entry.rstrip("/") or path.startswith(entry.rstrip("/") + "/") for entry in scope)


def extraction_units(pair: Pair) -> list[Unit]:
    match pair.cls:
        case PairClass.SAME:
            return [Unit("radarr", pair.radarr_path, None)]
        case PairClass.NEAR:
            return [Unit("radarr", pair.radarr_path, None), Unit("sonarr", pair.sonarr_path, pair.radarr_path)]
        case PairClass.FAR:
            return [Unit("radarr", pair.radarr_path, None), Unit("sonarr", pair.sonarr_path, None)]
        case PairClass.RADARR_ONLY:
            return [Unit("radarr", pair.radarr_path, None)]
        case PairClass.SONARR_ONLY:
            return [Unit("sonarr", pair.sonarr_path, None)]
        case _:
            return []


def _pair_in_scope(pair: Pair, scope: Sequence[str]) -> bool:
    return in_scope(pair.radarr_path, scope) or in_scope(pair.sonarr_path, scope)


def plan_calls(
    pairs: Sequence[Pair], scope: Sequence[str], caps: Caps, tokens_of: Callable[[Unit], int | None]
) -> tuple[CallPlan, list[Issue]]:
    issues: list[Issue] = []
    if not pairs:
        issues.append(Issue("plan.no-pairs", "pairs.tsv holds no pairs; run `arrtools pair` first"))
    chosen = [p for p in pairs if _pair_in_scope(p, scope)]
    unmatched = [entry for entry in scope if not any(_pair_in_scope(p, [entry]) for p in pairs)]
    if unmatched and pairs:
        listed = ", ".join(unmatched[:MAX_LISTED])
        issues.append(Issue("plan.scope-unmatched", f"scope entries matching no pair: {listed}"))
    for pair in chosen:
        if pair.cls is PairClass.UNREADABLE:
            issues.append(Issue("plan.unreadable-pair", f"{pair.key} could not be read when pairing"))
    units = [unit for pair in chosen for unit in extraction_units(pair)]
    oversized: list[str] = []
    for unit in units:
        tokens = tokens_of(unit)
        if tokens is None:
            issues.append(Issue("plan.unreadable-file", f"cannot size {unit.repo}:{unit.path}"))
        elif tokens + PROMPT_OVERHEAD_TOKENS > caps.max_input_tokens_per_call:
            oversized.append(f"{unit.repo}:{unit.path}")
    if oversized:
        message = f"{len(oversized)} unit(s) exceed {caps.max_input_tokens_per_call} input tokens: "
        issues.append(Issue("plan.oversized", message + ", ".join(oversized[:MAX_LISTED])))
    plan = CallPlan(
        file_calls=len(units),
        directory_calls=len(scope) + 1,
        scope_dirs=len(scope),
        oversized=tuple(oversized),
        by_class=dict(Counter(p.cls.value for p in chosen)),
    )
    if plan.file_calls > caps.file_calls:
        issues.append(Issue("plan.over-cap", f"file tier needs {plan.file_calls} calls, cap is {caps.file_calls}"))
    if plan.directory_calls > caps.directory_calls:
        issues.append(
            Issue("plan.over-cap", f"directory tier needs {plan.directory_calls} calls, cap is {caps.directory_calls}")
        )
    return plan, issues


def _sizer(roots: Mapping[str, Path]) -> Callable[[Unit], int | None]:
    other = {"radarr": "sonarr", "sonarr": "radarr"}

    def tokens_of(unit: Unit) -> int | None:
        try:
            size = (roots[unit.repo] / unit.path).stat().st_size
            if unit.partner is not None:
                size += (roots[other[unit.repo]] / unit.partner).stat().st_size
        except OSError:
            return None
        return math.ceil(size / CHARS_PER_TOKEN)

    return tokens_of


def _plan_calls(args: argparse.Namespace) -> int:
    run_id = uuid.uuid4().hex[:8]
    _log(run_id, "plan.start", pairs=args.pairs, scope=args.scope, caps=args.caps)
    config, issues = load_config(args.config)
    pairs, problems = read_pairs_tsv(args.pairs)
    scope, more = read_scope(args.scope)
    issues += problems + more
    caps = config.caps.get(args.caps) if config else None
    if config is not None and caps is None:
        issues.append(Issue("config.invalid", f"no caps set named {args.caps!r}; have {sorted(config.caps)}"))
    plan: CallPlan | None = None
    if caps is not None and not problems and not more:
        sizer = _sizer({"radarr": args.radarr, "sonarr": args.sonarr})
        plan, found = plan_calls(pairs, scope, caps, sizer)
        issues += found
    count = plan.file_calls + plan.directory_calls if plan else 0
    code = _emit(run_id, "plan", args.format, count, "calls", issues, args.limit)
    if args.format == "text" and plan is not None and caps is not None:
        print(f"file tier: {plan.file_calls} calls (cap {caps.file_calls})")
        print(f"directory tier: {plan.directory_calls} calls (cap {caps.directory_calls})")
        print("in-scope pairs by class: " + " ".join(f"{k}={v}" for k, v in sorted(plan.by_class.items())))
    return code


def register(sub: Any) -> None:
    parser = sub.add_parser("plan-calls", help="count the model calls a scope needs and check them against the caps")
    parser.add_argument("--pairs", type=Path, required=True, help="pairs.tsv from `arrtools pair`")
    parser.add_argument("--scope", type=Path, required=True, help="directories in scope, one per line")
    parser.add_argument("--config", type=Path, required=True, help="run.toml")
    parser.add_argument("--caps", required=True, help="caps set name, e.g. pilot")
    parser.add_argument("--radarr", type=Path, required=True, help="Radarr snapshot root (sizes only)")
    parser.add_argument("--sonarr", type=Path, required=True, help="Sonarr snapshot root (sizes only)")
    _common(parser)
    parser.set_defaults(handler=_plan_calls)
```

In `tools/src/arrtools/cli.py` replace

```python
from arrtools import config, inventory, pairing

COMMANDS = (config, inventory, pairing)
```

with

```python
from arrtools import config, inventory, pairing, plan

COMMANDS = (config, inventory, pairing, plan)
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd tools && grep -nP '[^\x00-\x7F]' src/arrtools/*.py tests/*.py; uv run pytest -q`
Expected: no grep output; all tests pass (`tests/test_plan.py` has 15 tests).

- [ ] **Step 5: Commit**

```bash
git add tools
git commit -m "feat(tools): plan model calls for a scope and check them against the caps" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 6: Headless runners

**Files:**
- Create: `tools/src/arrtools/runner.py`, `tools/tests/test_runner.py`

**Interfaces:**
- Consumes: `Issue` (`rrtools.issues`); `TierConfig` (Task 4).
- Produces `arrtools.runner`: `RunRequest(prompt, schema, timeout_s)` and `RunResult(output: dict | None, issues: tuple[Issue, ...])` (frozen dataclasses); `Runner` protocol with `run(request) -> RunResult`; `CodexRunner(model, executable="codex")`, `ClaudeRunner(model, executable="claude")`, `FakeRunner(results)` (records `requests`); `make_runner(tier, *, executable=None) -> Runner`; constants `STDERR_TAIL_CHARS = 300` and `MAX_SCHEMA_ISSUES = 5`. Issue codes: `runner.missing-exe`, `runner.timeout`, `runner.exit`, `runner.output`, `runner.schema`, `runner.fake-exhausted`. A result has exactly one of: `output` set with no issues, or `output=None` with at least one issue.
- Contract with the CLIs (observed 2026-10-18 with codex-cli 0.163.0 and Claude Code 2.1.302 on a trivial prompt, not a documented API):
  - Codex: `codex exec -m MODEL --ignore-user-config --ignore-rules --output-schema FILE --ephemeral -s read-only --skip-git-repo-check -C EMPTY_DIR -o OUT_FILE -` with the prompt on stdin. The model's last message, a JSON object, is written to `OUT_FILE`. stderr is noisy (MCP errors) and is ignored; only the exit code and `OUT_FILE` matter.
  - Claude: `claude -p --model MODEL --json-schema JSON --no-session-persistence --output-format json --strict-mcp-config --disable-slash-commands --setting-sources "" --tools ""` with the prompt on stdin. stdout is one JSON envelope with `is_error` (false on success) and `structured_output` (the object). Isolation cut the per-call input from about 41.8k to 3.7k tokens in the probe.
  - Passing the prompt as an argument hung Codex and was swallowed by Claude's variadic `--tools`; always use stdin.
- Not claimed here: that the tiers' models extract well, and that `--setting-sources ""` isolates every hook on other machines. Task 13 records the real-CLI check as a manual, non-gating step.

- [ ] **Step 1: Write the failing tests**

`tools/tests/test_runner.py`:

```python
import json
from pathlib import Path

import pytest
from rrtools.issues import Issue

from arrtools.config import TierConfig
from arrtools.runner import ClaudeRunner, CodexRunner, FakeRunner, RunRequest, RunResult, make_runner

SCHEMA = {
    "type": "object",
    "properties": {"answer": {"type": "integer"}},
    "required": ["answer"],
    "additionalProperties": False,
}
PROMPT = "PROMPT-TEXT-MARKER return answer 4"

CODEX_STUB = r"""#!/usr/bin/env bash
printf '%s\n' "$@" > "$STUB_DIR/args.txt"
cat > "$STUB_DIR/stdin.txt"
out=""
while [ $# -gt 0 ]; do [ "$1" = "-o" ] && out=$2; shift; done
[ -n "${STUB_SLEEP:-}" ] && exec sleep "$STUB_SLEEP"
[ -n "${STUB_FAIL:-}" ] && { echo "boom: $STUB_FAIL" >&2; exit 3; }
[ -n "${STUB_NOOUT:-}" ] && exit 0
if [ -z "${STUB_OUTPUT+x}" ]; then printf '%s' '{"answer":4}' > "$out"; else printf '%s' "$STUB_OUTPUT" > "$out"; fi
echo '{"type":"turn.completed"}'
"""

CLAUDE_STUB = r"""#!/usr/bin/env bash
printf '%s\n' "$@" > "$STUB_DIR/args.txt"
cat > "$STUB_DIR/stdin.txt"
[ -n "${STUB_SLEEP:-}" ] && exec sleep "$STUB_SLEEP"
[ -n "${STUB_FAIL:-}" ] && { echo "boom: $STUB_FAIL" >&2; exit 3; }
if [ -z "${STUB_STDOUT+x}" ]; then
  printf '%s' '{"type":"result","subtype":"success","is_error":false,"result":"{\"answer\":4}","structured_output":{"answer":4},"num_turns":2}'
else
  printf '%s' "$STUB_STDOUT"
fi
"""


def make_stub(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, name: str, body: str) -> str:
    stub = tmp_path / name
    stub.write_text(body, encoding="utf-8")
    stub.chmod(0o755)
    monkeypatch.setenv("STUB_DIR", str(tmp_path))
    return str(stub)


def request(timeout_s: int = 30) -> RunRequest:
    return RunRequest(prompt=PROMPT, schema=SCHEMA, timeout_s=timeout_s)


def args_of(tmp_path: Path) -> list[str]:
    return (tmp_path / "args.txt").read_text(encoding="utf-8").split("\n")


def test_codex_returns_the_schema_constrained_last_message(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    runner = CodexRunner("gpt-6-luna", make_stub(tmp_path, monkeypatch, "codex", CODEX_STUB))
    result = runner.run(request())
    assert result == RunResult({"answer": 4}, ())


def test_codex_isolation_flags_are_passed_and_the_prompt_goes_on_stdin(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    CodexRunner("gpt-6-luna", make_stub(tmp_path, monkeypatch, "codex", CODEX_STUB)).run(request())
    args = args_of(tmp_path)
    for flag in ("exec", "--ignore-user-config", "--ignore-rules", "--ephemeral", "--output-schema", "--skip-git-repo-check"):
        assert flag in args
    assert args[args.index("-m") + 1] == "gpt-6-luna"
    assert args[args.index("-s") + 1] == "read-only"
    assert args[-2] == "-"  # last real argument; the trailing element is the empty string after the final newline
    assert not any("PROMPT-TEXT-MARKER" in line for line in args)
    assert (tmp_path / "stdin.txt").read_text(encoding="utf-8") == PROMPT


def test_codex_nonzero_exit_is_an_issue_with_a_stderr_tail(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("STUB_FAIL", "quota")
    result = CodexRunner("m", make_stub(tmp_path, monkeypatch, "codex", CODEX_STUB)).run(request())
    assert result.output is None
    assert [i.code for i in result.issues] == ["runner.exit"] and "boom: quota" in result.issues[0].message


def test_codex_exit_zero_without_an_output_file_is_an_issue(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("STUB_NOOUT", "1")
    result = CodexRunner("m", make_stub(tmp_path, monkeypatch, "codex", CODEX_STUB)).run(request())
    assert result.output is None and [i.code for i in result.issues] == ["runner.output"]


@pytest.mark.parametrize("output", ["not json", "[1, 2]", ""])
def test_codex_output_that_is_not_a_json_object_is_an_issue(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, output: str
) -> None:
    monkeypatch.setenv("STUB_OUTPUT", output)
    result = CodexRunner("m", make_stub(tmp_path, monkeypatch, "codex", CODEX_STUB)).run(request())
    assert result.output is None and [i.code for i in result.issues] == ["runner.output"]


def test_codex_output_that_violates_the_schema_is_an_issue(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("STUB_OUTPUT", '{"answer": "four"}')
    result = CodexRunner("m", make_stub(tmp_path, monkeypatch, "codex", CODEX_STUB)).run(request())
    assert result.output is None
    assert [i.code for i in result.issues] == ["runner.schema"] and "answer" in result.issues[0].message


def test_a_timeout_is_an_issue_not_a_hang(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("STUB_SLEEP", "5")
    result = CodexRunner("m", make_stub(tmp_path, monkeypatch, "codex", CODEX_STUB)).run(request(timeout_s=1))
    assert result.output is None and [i.code for i in result.issues] == ["runner.timeout"]


def test_a_missing_executable_is_an_issue(tmp_path: Path) -> None:
    result = CodexRunner("m", str(tmp_path / "nope")).run(request())
    assert result.output is None and [i.code for i in result.issues] == ["runner.missing-exe"]


def test_an_invalid_request_schema_is_an_issue_not_a_crash(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    bad = RunRequest(prompt=PROMPT, schema={"type": 5}, timeout_s=30)
    result = CodexRunner("m", make_stub(tmp_path, monkeypatch, "codex", CODEX_STUB)).run(bad)
    assert result.output is None and [i.code for i in result.issues] == ["runner.schema"]


def test_claude_returns_the_structured_output(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    runner = ClaudeRunner("haiku", make_stub(tmp_path, monkeypatch, "claude", CLAUDE_STUB))
    assert runner.run(request()) == RunResult({"answer": 4}, ())


def test_claude_isolation_flags_are_passed_and_the_prompt_goes_on_stdin(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    ClaudeRunner("haiku", make_stub(tmp_path, monkeypatch, "claude", CLAUDE_STUB)).run(request())
    args = args_of(tmp_path)
    for flag in ("-p", "--no-session-persistence", "--strict-mcp-config", "--disable-slash-commands"):
        assert flag in args
    assert args[args.index("--model") + 1] == "haiku"
    assert args[args.index("--output-format") + 1] == "json"
    assert json.loads(args[args.index("--json-schema") + 1]) == SCHEMA
    assert args[args.index("--setting-sources") + 1] == ""
    assert args[args.index("--tools") + 1] == ""
    assert not any("PROMPT-TEXT-MARKER" in line for line in args)
    assert (tmp_path / "stdin.txt").read_text(encoding="utf-8") == PROMPT


@pytest.mark.parametrize(
    "stdout",
    [
        "not json",
        '{"is_error": true, "structured_output": {"answer": 4}}',
        '{"is_error": false}',
        '{"is_error": false, "structured_output": [1]}',
        "[]",
    ],
)
def test_claude_bad_envelopes_are_issues(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, stdout: str) -> None:
    monkeypatch.setenv("STUB_STDOUT", stdout)
    result = ClaudeRunner("m", make_stub(tmp_path, monkeypatch, "claude", CLAUDE_STUB)).run(request())
    assert result.output is None and [i.code for i in result.issues] == ["runner.output"]


def test_claude_schema_violation_and_failures_are_issues(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    exe = make_stub(tmp_path, monkeypatch, "claude", CLAUDE_STUB)
    monkeypatch.setenv("STUB_STDOUT", '{"is_error": false, "structured_output": {"answer": "x"}}')
    assert [i.code for i in ClaudeRunner("m", exe).run(request()).issues] == ["runner.schema"]
    monkeypatch.delenv("STUB_STDOUT")
    monkeypatch.setenv("STUB_FAIL", "limit")
    assert [i.code for i in ClaudeRunner("m", exe).run(request()).issues] == ["runner.exit"]


def test_fake_runner_returns_results_in_order_records_requests_and_reports_exhaustion() -> None:
    first, second = RunResult({"answer": 1}, ()), RunResult(None, (Issue("x.y", "m"),))
    fake = FakeRunner([first, second])
    assert fake.run(request()) is first
    assert fake.run(request()) is second
    assert [i.code for i in fake.run(request()).issues] == ["runner.fake-exhausted"]
    assert len(fake.requests) == 3


def test_make_runner_picks_the_runner_class_and_model() -> None:
    codex = make_runner(TierConfig("codex", "gpt-6-luna"))
    claude = make_runner(TierConfig("claude", "haiku"), executable="/x/claude")
    assert isinstance(codex, CodexRunner) and codex.model == "gpt-6-luna"
    assert isinstance(claude, ClaudeRunner) and claude.model == "haiku" and claude.executable == "/x/claude"
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_runner.py -q`
Expected: FAIL at collection with `ModuleNotFoundError: No module named 'arrtools.runner'`.

- [ ] **Step 3: Implement**

`tools/src/arrtools/runner.py`:

```python
"""Headless model runners. The prompt goes on stdin; output is schema-constrained JSON; failures are Issues."""

import json
import subprocess
import tempfile
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Protocol

from jsonschema import Draft202012Validator
from jsonschema.exceptions import SchemaError
from rrtools.issues import Issue

from arrtools.config import TierConfig

STDERR_TAIL_CHARS = 300  # characters of stderr kept in an issue message; the rest is dropped
MAX_SCHEMA_ISSUES = 5  # schema violations reported per result


@dataclass(frozen=True)
class RunRequest:
    prompt: str
    schema: dict[str, Any]
    timeout_s: int


@dataclass(frozen=True)
class RunResult:
    output: dict[str, Any] | None
    issues: tuple[Issue, ...] = ()


class Runner(Protocol):
    def run(self, request: RunRequest) -> RunResult: ...


def _fail(*issues: Issue) -> RunResult:
    return RunResult(None, issues)


def _execute(argv: Sequence[str], request: RunRequest) -> tuple[subprocess.CompletedProcess[str] | None, Issue | None]:
    try:
        done = subprocess.run(
            list(argv), input=request.prompt, capture_output=True, text=True, timeout=request.timeout_s, check=False
        )
    except FileNotFoundError:
        return None, Issue("runner.missing-exe", f"executable not found: {argv[0]}")
    except subprocess.TimeoutExpired:
        return None, Issue("runner.timeout", f"{argv[0]} exceeded {request.timeout_s}s")
    except OSError as exc:
        return None, Issue("runner.missing-exe", f"cannot start {argv[0]}: {exc}")
    if done.returncode != 0:
        tail = done.stderr[-STDERR_TAIL_CHARS:].strip()
        return None, Issue("runner.exit", f"{argv[0]} exited {done.returncode}: {tail}")
    return done, None


def _check_output(value: object, schema: dict[str, Any]) -> RunResult:
    if not isinstance(value, dict):
        return _fail(Issue("runner.output", "model output is not a JSON object"))
    try:
        Draft202012Validator.check_schema(schema)
    except SchemaError as exc:
        return _fail(Issue("runner.schema", f"the request schema is invalid: {exc.message}"))
    errors = sorted(Draft202012Validator(schema).iter_errors(value), key=lambda e: [str(p) for p in e.absolute_path])
    if errors:
        return _fail(
            *(
                Issue("runner.schema", f"{'/'.join(str(p) for p in e.absolute_path) or '<root>'}: {e.message}")
                for e in errors[:MAX_SCHEMA_ISSUES]
            )
        )
    return RunResult(value, ())


@dataclass(frozen=True)
class CodexRunner:
    model: str
    executable: str = "codex"

    def run(self, request: RunRequest) -> RunResult:
        try:
            Draft202012Validator.check_schema(request.schema)
        except SchemaError as exc:
            return _fail(Issue("runner.schema", f"the request schema is invalid: {exc.message}"))
        with tempfile.TemporaryDirectory(prefix="arr-codex-") as tmp:
            base = Path(tmp)
            workdir = base / "work"
            workdir.mkdir()
            schema_path, out_path = base / "schema.json", base / "last.json"
            schema_path.write_text(json.dumps(request.schema), encoding="utf-8")
            argv = [
                self.executable, "exec", "-m", self.model, "--ignore-user-config", "--ignore-rules",
                "--output-schema", str(schema_path), "--ephemeral", "-s", "read-only", "--skip-git-repo-check",
                "-C", str(workdir), "-o", str(out_path), "-",
            ]
            _, issue = _execute(argv, request)
            if issue:
                return _fail(issue)
            try:
                text = out_path.read_text(encoding="utf-8")
            except (OSError, UnicodeDecodeError):
                return _fail(Issue("runner.output", "codex exited 0 but wrote no last-message file"))
        try:
            value = json.loads(text)
        except json.JSONDecodeError as exc:
            return _fail(Issue("runner.output", f"codex output is not JSON: {exc.msg}"))
        return _check_output(value, request.schema)


@dataclass(frozen=True)
class ClaudeRunner:
    model: str
    executable: str = "claude"

    def run(self, request: RunRequest) -> RunResult:
        try:
            Draft202012Validator.check_schema(request.schema)
        except SchemaError as exc:
            return _fail(Issue("runner.schema", f"the request schema is invalid: {exc.message}"))
        argv = [
            self.executable, "-p", "--model", self.model, "--json-schema", json.dumps(request.schema),
            "--no-session-persistence", "--output-format", "json", "--strict-mcp-config",
            "--disable-slash-commands", "--setting-sources", "", "--tools", "",
        ]
        done, issue = _execute(argv, request)
        if issue or done is None:
            return _fail(issue or Issue("runner.exit", "claude produced no result"))
        try:
            envelope = json.loads(done.stdout)
        except json.JSONDecodeError as exc:
            return _fail(Issue("runner.output", f"claude stdout is not JSON: {exc.msg}"))
        if not isinstance(envelope, dict) or envelope.get("is_error") is not False:
            return _fail(Issue("runner.output", "claude reported an error or returned an unexpected envelope"))
        return _check_output(envelope.get("structured_output"), request.schema)


class FakeRunner:
    """Returns prepared results in order and records every request; used by tests and dry rehearsals."""

    def __init__(self, results: Sequence[RunResult]) -> None:
        self._results = list(results)
        self.requests: list[RunRequest] = []

    def run(self, request: RunRequest) -> RunResult:
        self.requests.append(request)
        if not self._results:
            return _fail(Issue("runner.fake-exhausted", "FakeRunner has no more prepared results"))
        return self._results.pop(0)


def make_runner(tier: TierConfig, *, executable: str | None = None) -> Runner:
    if tier.runner == "codex":
        return CodexRunner(tier.model, executable or "codex")
    return ClaudeRunner(tier.model, executable or "claude")
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd tools && grep -nP '[^\x00-\x7F]' src/arrtools/*.py tests/*.py; uv run pytest -q`
Expected: no grep output; all tests pass (`tests/test_runner.py` has 21 tests). The timeout test takes about 1 second.

- [ ] **Step 5: Commit**

```bash
git add tools
git commit -m "feat(tools): add schema-constrained headless runners for codex and claude" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 7: Guarded calls and the repair loop

**Files:**
- Create: `tools/src/arrtools/orchestrate.py`, `tools/tests/test_orchestrate.py`

**Interfaces:**
- Consumes: `Runner`, `RunRequest`, `RunResult`, `FakeRunner` (Task 6); `Caps` (Task 4); `CHARS_PER_TOKEN` (Task 3); `Issue` (`rrtools.issues`); `_log` (`rrtools.cli`).
- Produces `arrtools.orchestrate`: `Budget(file_calls, directory_calls, max_input_tokens, execute=False, used_file=0, used_directory=0)` (mutable dataclass) with `Budget.from_caps(caps, *, execute)`, `Budget.charge(kind) -> bool`, `Budget.used(kind) -> int`; `estimate_tokens(text) -> int`; `guarded_call(runner, kind, request, budget, run_id) -> RunResult`; `Outcome(output, issues, rounds)` (frozen dataclass); `run_with_repair(runner, kind, build_request, validate, budget, max_rounds, run_id) -> Outcome`; constant `TERMINAL_PREFIXES = ("run.", "cap.")`. `kind` is `"file"` or `"directory"`. Issue codes: `run.dry-run`, `cap.input-too-large`, `cap.exceeded`, `repair.exhausted`, plus the runner's.
- Semantics: nothing is called unless `budget.execute` is true. A call is refused before it is made if its prompt (estimated tokens) exceeds the ceiling or the tier's cap is used up; a call that is made is counted whether or not it succeeds, so retries count against the cap. `run_with_repair` calls the runner, validates the output, and on failure rebuilds the request with the issues and tries again, up to `max_rounds`; `run.*` and `cap.*` issues end the loop at once; exhausting the rounds returns `output=None` with the last issues plus `repair.exhausted`. Nothing unverified is ever returned as output.

- [ ] **Step 1: Write the failing tests**

`tools/tests/test_orchestrate.py`:

```python
import logging
from collections.abc import Sequence
from typing import Any

import pytest
from rrtools.issues import Issue

from arrtools.config import Caps
from arrtools.orchestrate import Budget, estimate_tokens, guarded_call, run_with_repair
from arrtools.runner import FakeRunner, RunRequest, RunResult

SCHEMA: dict[str, Any] = {"type": "object"}
GOOD = RunResult({"answer": 4}, ())
RUN = "run0001"


def req(text: str = "hello") -> RunRequest:
    return RunRequest(prompt=text, schema=SCHEMA, timeout_s=30)


def budget(files: int = 5, directories: int = 5, ceiling: int = 1000, execute: bool = True) -> Budget:
    return Budget(file_calls=files, directory_calls=directories, max_input_tokens=ceiling, execute=execute)


def test_a_dry_run_calls_nothing_and_charges_nothing() -> None:
    fake, b = FakeRunner([GOOD]), budget(execute=False)
    result = guarded_call(fake, "file", req(), b, RUN)
    assert result.output is None and [i.code for i in result.issues] == ["run.dry-run"]
    assert fake.requests == [] and b.used("file") == 0


def test_a_call_runs_and_is_counted() -> None:
    fake, b = FakeRunner([GOOD]), budget()
    assert guarded_call(fake, "file", req(), b, RUN) is GOOD
    assert b.used("file") == 1 and b.used("directory") == 0


def test_the_cap_binds_exactly() -> None:
    fake, b = FakeRunner([GOOD, GOOD, GOOD]), budget(files=2)
    assert guarded_call(fake, "file", req(), b, RUN).output is not None
    assert guarded_call(fake, "file", req(), b, RUN).output is not None
    refused = guarded_call(fake, "file", req(), b, RUN)
    assert refused.output is None and [i.code for i in refused.issues] == ["cap.exceeded"]
    assert len(fake.requests) == 2 and b.used("file") == 2


def test_tiers_are_capped_independently() -> None:
    fake, b = FakeRunner([GOOD, GOOD]), budget(files=1, directories=1)
    assert guarded_call(fake, "file", req(), b, RUN).output is not None
    assert guarded_call(fake, "directory", req(), b, RUN).output is not None
    assert [i.code for i in guarded_call(fake, "file", req(), b, RUN).issues] == ["cap.exceeded"]


def test_an_oversized_prompt_is_refused_before_the_call_and_not_charged() -> None:
    fake, b = FakeRunner([GOOD]), budget(ceiling=10)
    result = guarded_call(fake, "file", req("x" * 100), b, RUN)
    assert [i.code for i in result.issues] == ["cap.input-too-large"]
    assert fake.requests == [] and b.used("file") == 0


def test_a_failed_call_still_counts_against_the_cap() -> None:
    fake, b = FakeRunner([RunResult(None, (Issue("runner.exit", "boom"),))]), budget(files=1)
    guarded_call(fake, "file", req(), b, RUN)
    assert b.used("file") == 1


def test_estimate_tokens_uses_the_inventory_ratio() -> None:
    assert estimate_tokens("") == 0
    assert estimate_tokens("abcde") == 2


def test_budget_from_caps() -> None:
    b = Budget.from_caps(Caps(300, 30, 60000, 3, 600), execute=True)
    assert (b.file_calls, b.directory_calls, b.max_input_tokens, b.execute) == (300, 30, 60000, True)


def test_calls_are_logged_with_the_run_id(caplog: pytest.LogCaptureFixture) -> None:
    caplog.set_level(logging.INFO, logger="rrtools")
    guarded_call(FakeRunner([GOOD]), "file", req(), budget(), RUN)
    assert "run=run0001 event=call.start" in caplog.text and "event=call.done" in caplog.text


def passes(output: dict[str, Any]) -> list[Issue]:
    return [] if output.get("answer") == 4 else [Issue("check.bad", "answer must be 4")]


def test_repair_passes_on_a_later_round_and_feeds_the_issues_back() -> None:
    fake = FakeRunner([RunResult({"answer": 1}, ()), GOOD])
    seen: list[Sequence[Issue]] = []

    def build(prior: Sequence[Issue]) -> RunRequest:
        seen.append(prior)
        return req()

    outcome = run_with_repair(fake, "file", build, passes, budget(), max_rounds=3, run_id=RUN)
    assert outcome.output == {"answer": 4} and outcome.issues == () and outcome.rounds == 2
    assert seen[0] == [] and [i.code for i in seen[1]] == ["check.bad"]


def test_repair_that_never_passes_fails_loudly_after_exactly_max_rounds() -> None:
    fake = FakeRunner([RunResult({"answer": n}, ()) for n in (1, 2, 3, 4)])
    outcome = run_with_repair(fake, "file", lambda _: req(), passes, budget(), max_rounds=3, run_id=RUN)
    assert outcome.output is None and outcome.rounds == 3 and len(fake.requests) == 3
    assert [i.code for i in outcome.issues] == ["check.bad", "repair.exhausted"]


def test_a_runner_error_is_retried_like_a_validation_failure() -> None:
    fake = FakeRunner([RunResult(None, (Issue("runner.timeout", "slow"),)), GOOD])
    outcome = run_with_repair(fake, "file", lambda _: req(), passes, budget(), max_rounds=3, run_id=RUN)
    assert outcome.output == {"answer": 4} and outcome.rounds == 2


def test_the_cap_ends_the_loop_at_once() -> None:
    fake = FakeRunner([RunResult({"answer": 1}, ()), GOOD])
    outcome = run_with_repair(fake, "file", lambda _: req(), passes, budget(files=1), max_rounds=3, run_id=RUN)
    assert outcome.output is None and [i.code for i in outcome.issues] == ["cap.exceeded"]
    assert len(fake.requests) == 1


def test_a_dry_run_repair_makes_no_calls() -> None:
    fake = FakeRunner([GOOD])
    outcome = run_with_repair(fake, "file", lambda _: req(), passes, budget(execute=False), max_rounds=3, run_id=RUN)
    assert outcome.output is None and [i.code for i in outcome.issues] == ["run.dry-run"]
    assert fake.requests == []
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_orchestrate.py -q`
Expected: FAIL at collection with `ModuleNotFoundError: No module named 'arrtools.orchestrate'`.

- [ ] **Step 3: Implement**

`tools/src/arrtools/orchestrate.py`:

```python
"""Guarded model calls: dry run by default, hard call caps, an input ceiling and a bounded repair loop."""

import math
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from typing import Any, Literal

from rrtools.cli import _log
from rrtools.issues import Issue

from arrtools.config import Caps
from arrtools.inventory import CHARS_PER_TOKEN
from arrtools.runner import Runner, RunRequest, RunResult

Kind = Literal["file", "directory"]
TERMINAL_PREFIXES = ("run.", "cap.")  # issues that end a repair loop at once; retrying cannot help


def estimate_tokens(text: str) -> int:
    return math.ceil(len(text) / CHARS_PER_TOKEN)


@dataclass
class Budget:
    file_calls: int
    directory_calls: int
    max_input_tokens: int
    execute: bool = False
    used_file: int = 0
    used_directory: int = 0

    @classmethod
    def from_caps(cls, caps: Caps, *, execute: bool) -> "Budget":
        return cls(caps.file_calls, caps.directory_calls, caps.max_input_tokens_per_call, execute)

    def used(self, kind: Kind) -> int:
        return self.used_file if kind == "file" else self.used_directory

    def charge(self, kind: Kind) -> bool:
        """Count one call if the tier still has room; return False (and count nothing) at the cap."""
        if kind == "file":
            if self.used_file >= self.file_calls:
                return False
            self.used_file += 1
        else:
            if self.used_directory >= self.directory_calls:
                return False
            self.used_directory += 1
        return True


def _refuse(code: str, message: str) -> RunResult:
    return RunResult(None, (Issue(code, message),))


def guarded_call(runner: Runner, kind: Kind, request: RunRequest, budget: Budget, run_id: str) -> RunResult:
    if not budget.execute:
        return _refuse("run.dry-run", "dry run: pass --execute to call a model")
    tokens = estimate_tokens(request.prompt)
    if tokens > budget.max_input_tokens:
        return _refuse("cap.input-too-large", f"prompt is about {tokens} tokens, ceiling is {budget.max_input_tokens}")
    if not budget.charge(kind):
        return _refuse("cap.exceeded", f"{kind} tier call cap reached")
    _log(run_id, "call.start", kind=kind, tokens=tokens, used=budget.used(kind))
    result = runner.run(request)
    _log(run_id, "call.done", kind=kind, ok=result.output is not None, issues=len(result.issues))
    return result


@dataclass(frozen=True)
class Outcome:
    output: dict[str, Any] | None
    issues: tuple[Issue, ...]
    rounds: int


def run_with_repair(
    runner: Runner,
    kind: Kind,
    build_request: Callable[[Sequence[Issue]], RunRequest],
    validate: Callable[[dict[str, Any]], list[Issue]],
    budget: Budget,
    max_rounds: int,
    run_id: str,
) -> Outcome:
    prior: list[Issue] = []
    for round_number in range(1, max_rounds + 1):
        result = guarded_call(runner, kind, build_request(list(prior)), budget, run_id)
        if result.output is None:
            if any(issue.code.startswith(TERMINAL_PREFIXES) for issue in result.issues):
                return Outcome(None, result.issues, round_number)
            prior = list(result.issues)
            continue
        problems = validate(result.output)
        if not problems:
            return Outcome(result.output, (), round_number)
        prior = problems
    exhausted = Issue("repair.exhausted", f"{max_rounds} rounds without a passing output")
    return Outcome(None, (*prior, exhausted), max_rounds)
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd tools && grep -nP '[^\x00-\x7F]' src/arrtools/*.py tests/*.py; uv run pytest -q`
Expected: no grep output; all tests pass (`tests/test_orchestrate.py` has 14 tests).

- [ ] **Step 5: Commit**

```bash
git add tools
git commit -m "feat(tools): add guarded model calls with caps, dry run and a bounded repair loop" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 8: Entity records

**Files:**
- Create: `tools/src/arrtools/entities.py`, `tools/src/arrtools/entity.schema.json`, `tools/tests/test_entities.py`
- Modify: `tools/src/arrtools/cli.py` (register `entities`)

**Interfaces:**
- Consumes: `load_rules`, `Loaded` (`rrtools.records`); `check_cites` (`rrtools.citations`); `check_record`, `check_set` (`rrtools.consistency`); `STACK_PATTERNS` (`rrtools.domain_lint`); `Issue` (`rrtools.issues`); `_common`, `_emit`, `_log` (`rrtools.cli`).
- Produces `arrtools.entities`: `validate_entity(record, *, line=None) -> list[Issue]` (code `entity.invalid`); `lint_entity(record) -> list[Issue]` (code `lint.stack-term`; skips `stack_incidental` records; checks `name`, `summary`, each attribute `meaning` and each relation `note`); `check_entity(record, source_root, *, slice_name) -> list[Issue]` (the `rrtools` cite checks plus `check_record`, unchanged); `verify_entities(path, source_root, slice_name) -> tuple[int, list[Issue]]`; `register(sub)`.
- Produces CLI: `arrtools verify-entities FILE --source DIR --slice NAME [--format text|json] [--limit N]`. Exit 1 on any ERROR.
- Entity record: `id` (`ENT-<area>-<n>`), `name`, `summary`, `attributes[{name, meaning, optional}]`, `relations[{to, kind, note}]` (`kind`: `has-many`, `belongs-to`, `references`, `owns`), `cites`, `origin`, `confidence`, `intent`, `stack_incidental`, `verdict`, `verdict_reason`, `depends_on` (entity ids only), `question`. Same cite, confidence, intent and verdict rules as rule records: reuse proves out because `check_record` and `check_set` read only fields the entity schema shares. The id pattern is disjoint from the rule id pattern on purpose.

- [ ] **Step 1: Write the failing tests**

`tools/tests/test_entities.py`:

```python
import json
from pathlib import Path
from typing import Any

import pytest

from arrtools.cli import main
from arrtools.entities import check_entity, lint_entity, validate_entity

REQUIRED = [
    "id", "name", "summary", "attributes", "relations", "cites", "origin", "confidence", "intent",
    "stack_incidental", "verdict", "verdict_reason", "depends_on", "question",
]


def make_entity(**overrides: Any) -> dict[str, Any]:
    entity: dict[str, Any] = {
        "id": "ENT-QUA-001",
        "name": "Quality profile",
        "summary": "A named set of acceptable qualities with a cutoff and an upgrade rule.",
        "attributes": [{"name": "cutoff", "meaning": "lowest quality that stops upgrades", "optional": False}],
        "relations": [{"to": "ENT-QUA-002", "kind": "has-many", "note": "ordered quality items"}],
        "cites": [{"path": "a.cs", "start": 1, "end": 1, "quote": "class A {}"}],
        "origin": "code",
        "confidence": "confirmed",
        "intent": "intended",
        "stack_incidental": False,
        "verdict": "keep",
        "verdict_reason": "core data",
        "depends_on": [],
        "question": None,
    }
    entity.update(overrides)
    return entity


def test_valid_entity_has_no_issues() -> None:
    assert validate_entity(make_entity()) == []


@pytest.mark.parametrize("field", REQUIRED)
def test_missing_required_field_is_reported(field: str) -> None:
    entity = make_entity()
    del entity[field]
    issues = validate_entity(entity)
    assert [i.code for i in issues] == ["entity.invalid"] and field in issues[0].message


@pytest.mark.parametrize(
    ("field", "value"),
    [
        ("id", "RQUA-001"),  # a rule id must not be accepted as an entity id
        ("id", "ENT-QUA-1"),
        ("id", "ent-qua-001"),
        ("origin", "vibes"),
        ("confidence", "sure"),
        ("verdict", "approve"),
        ("stack_incidental", "no"),
        ("depends_on", ["RQUA-001"]),  # entity dependencies name entities only
        ("attributes", [{"name": "x", "meaning": "y"}]),
        ("relations", [{"to": "x", "kind": "likes", "note": "y"}]),
    ],
)
def test_bad_value_is_reported(field: str, value: object) -> None:
    issues = validate_entity(make_entity(**{field: value}))
    assert issues and {i.code for i in issues} == {"entity.invalid"}


def test_unknown_field_is_rejected_and_the_issue_carries_id_and_line() -> None:
    issues = validate_entity(make_entity(layer="core"), line=7)
    assert issues and "layer" in issues[0].message
    assert (issues[0].rule_id, issues[0].line) == ("ENT-QUA-001", 7)


def test_stack_terms_in_entity_text_are_linted_unless_stack_incidental() -> None:
    assert [i.code for i in lint_entity(make_entity(summary="Persisted through Drizzle"))] == ["lint.stack-term"]
    attr = [{"name": "x", "meaning": "sent as POST", "optional": False}]
    assert [i.code for i in lint_entity(make_entity(attributes=attr))] == ["lint.stack-term"]
    note = [{"to": "x", "kind": "owns", "note": "see /api/rpc/thing"}]
    assert [i.code for i in lint_entity(make_entity(relations=note))] == ["lint.stack-term"]
    assert lint_entity(make_entity(summary="Persisted through Drizzle", stack_incidental=True)) == []
    assert lint_entity(make_entity()) == []


def test_check_entity_reuses_the_cite_and_verdict_rules(tmp_path: Path) -> None:
    (tmp_path / "a.cs").write_text("class A {}\n", encoding="utf-8")
    assert check_entity(make_entity(), tmp_path, slice_name="quality") == []
    bad_cite = make_entity(cites=[{"path": "a.cs", "start": 1, "end": 1, "quote": "class B {}"}])
    assert [i.code for i in check_entity(bad_cite, tmp_path, slice_name="quality")] == ["cite.quote-mismatch"]
    inferred_keep = make_entity(confidence="inferred")
    assert [i.code for i in check_entity(inferred_keep, tmp_path, slice_name="quality")] == ["rule.keep-ineligible"]


@pytest.fixture
def workspace(tmp_path: Path) -> Path:
    (tmp_path / "source").mkdir()
    (tmp_path / "source" / "a.cs").write_text("class A {}\n", encoding="utf-8")
    return tmp_path


def write_entities(workspace: Path, entities: list[dict[str, Any]]) -> Path:
    path = workspace / "entities.jsonl"
    path.write_text("".join(json.dumps(e) + "\n" for e in entities), encoding="utf-8")
    return path


def verify(workspace: Path, path: Path) -> int:
    return main(["verify-entities", str(path), "--source", str(workspace / "source"), "--slice", "quality"])


def test_cli_clean_run_exits_zero(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    path = write_entities(workspace, [make_entity(), make_entity(id="ENT-QUA-002", depends_on=["ENT-QUA-001"])])
    assert verify(workspace, path) == 0
    assert "2 entities, 0 errors" in capsys.readouterr().out


def test_cli_empty_file_fails_instead_of_passing(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    path = workspace / "entities.jsonl"
    path.write_text("", encoding="utf-8")
    assert verify(workspace, path) == 1
    assert "jsonl.empty" in capsys.readouterr().out


def test_cli_reports_duplicates_and_bad_cites_and_skips_semantic_checks_on_schema_failures(
    workspace: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    bad_cite = make_entity(id="ENT-QUA-002", cites=[{"path": "a.cs", "start": 1, "end": 1, "quote": "nope"}])
    path = write_entities(workspace, [make_entity(), make_entity(), bad_cite])
    assert verify(workspace, path) == 1
    out = capsys.readouterr().out
    assert "set.duplicate-id" in out and "cite.quote-mismatch" in out
    broken = write_entities(workspace, [make_entity(kind="x", cites=[{"path": "missing.cs", "start": 1, "end": 1, "quote": "q"}])])
    assert verify(workspace, broken) == 1
    out = capsys.readouterr().out
    assert "entity.invalid" in out and "cite." not in out
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_entities.py -q`
Expected: FAIL at collection with `ModuleNotFoundError: No module named 'arrtools.entities'`.

- [ ] **Step 3: Implement**

`tools/src/arrtools/entity.schema.json`:

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "https://arr-spec.local/entity.schema.json",
  "title": "Extracted entity record",
  "type": "object",
  "additionalProperties": false,
  "required": [
    "id", "name", "summary", "attributes", "relations", "cites", "origin", "confidence", "intent",
    "stack_incidental", "verdict", "verdict_reason", "depends_on", "question"
  ],
  "properties": {
    "id": {"type": "string", "pattern": "^ENT-[A-Z0-9]{2,5}-[0-9]{3,}$"},
    "name": {"type": "string", "minLength": 1},
    "summary": {"type": "string", "minLength": 1},
    "attributes": {
      "type": "array",
      "items": {
        "type": "object",
        "additionalProperties": false,
        "required": ["name", "meaning", "optional"],
        "properties": {
          "name": {"type": "string", "minLength": 1},
          "meaning": {"type": "string", "minLength": 1},
          "optional": {"type": "boolean"}
        }
      }
    },
    "relations": {
      "type": "array",
      "items": {
        "type": "object",
        "additionalProperties": false,
        "required": ["to", "kind", "note"],
        "properties": {
          "to": {"type": "string", "minLength": 1},
          "kind": {"enum": ["has-many", "belongs-to", "references", "owns"]},
          "note": {"type": "string", "minLength": 1}
        }
      }
    },
    "cites": {
      "type": "array",
      "items": {
        "type": "object",
        "additionalProperties": false,
        "required": ["path", "start", "end", "quote"],
        "properties": {
          "path": {"type": "string", "minLength": 1},
          "start": {"type": "integer", "minimum": 1},
          "end": {"type": "integer", "minimum": 1},
          "quote": {"type": "string", "minLength": 1}
        }
      }
    },
    "origin": {"enum": ["code", "test", "schema", "docs"]},
    "confidence": {"enum": ["confirmed", "inferred", "gap"]},
    "intent": {"enum": ["intended", "incidental", "unknown"]},
    "stack_incidental": {"type": "boolean"},
    "verdict": {"enum": ["keep", "change", "discard", "decide"]},
    "verdict_reason": {"type": "string", "minLength": 1},
    "depends_on": {"type": "array", "items": {"type": "string", "pattern": "^ENT-[A-Z0-9]{2,5}-[0-9]{3,}$"}},
    "question": {"type": ["string", "null"]}
  }
}
```

`tools/src/arrtools/entities.py`:

```python
"""Entity records: the data side of the single spec. Cite, verdict and set checks are rrtools', unchanged."""

import argparse
import json
import uuid
from collections.abc import Iterable, Mapping
from dataclasses import replace
from functools import cache
from importlib.resources import files
from pathlib import Path
from typing import Any

from jsonschema import Draft202012Validator
from rrtools.citations import check_cites
from rrtools.cli import _common, _emit, _log
from rrtools.consistency import check_record, check_set
from rrtools.domain_lint import STACK_PATTERNS
from rrtools.issues import Issue
from rrtools.records import Loaded, load_rules


@cache
def _validator() -> Draft202012Validator:
    schema = json.loads(files("arrtools").joinpath("entity.schema.json").read_text(encoding="utf-8"))
    Draft202012Validator.check_schema(schema)
    return Draft202012Validator(schema)


def _where(path: Iterable[object]) -> str:
    return "/".join(str(part) for part in path) or "<root>"


def validate_entity(record: Mapping[str, Any], *, line: int | None = None) -> list[Issue]:
    raw_id = record.get("id")
    entity_id = raw_id if isinstance(raw_id, str) else None
    errors = sorted(_validator().iter_errors(dict(record)), key=lambda e: ([str(p) for p in e.absolute_path], e.message))
    return [Issue("entity.invalid", f"{_where(e.absolute_path)}: {e.message}", rule_id=entity_id, line=line) for e in errors]


def _texts(record: Mapping[str, Any]) -> list[tuple[str, str]]:
    found = [("name", record.get("name", "")), ("summary", record.get("summary", ""))]
    found += [(f"attributes[{i}].meaning", a.get("meaning", "")) for i, a in enumerate(record.get("attributes", []))]
    found += [(f"relations[{i}].note", r.get("note", "")) for i, r in enumerate(record.get("relations", []))]
    return found


def lint_entity(record: Mapping[str, Any]) -> list[Issue]:
    if record.get("stack_incidental"):
        return []
    issues: list[Issue] = []
    for field, text in _texts(record):
        for name, pattern in STACK_PATTERNS:
            match = pattern.search(text)
            if match:
                message = f"{field} contains {name} term {match.group(0)!r}; rewrite in domain terms or set stack_incidental"
                issues.append(Issue("lint.stack-term", message, rule_id=record.get("id")))
    return issues


def check_entity(record: Mapping[str, Any], source_root: Path, *, slice_name: str) -> list[Issue]:
    return [*check_cites(record, source_root), *check_record(record, slice_name=slice_name), *lint_entity(record)]


def verify_entities(path: Path, source_root: Path, slice_name: str) -> tuple[int, list[Issue]]:
    loaded, issues = load_rules(path)  # generic JSONL loader: one object per line, line numbers, empty file is an error
    valid: list[Loaded] = []
    for item in loaded:
        problems = validate_entity(item.data, line=item.line)
        issues += problems
        if not problems:
            valid.append(item)
    for item in valid:
        issues += [replace(i, line=item.line) for i in check_entity(item.data, source_root, slice_name=slice_name)]
    issues += check_set(valid)
    return len(loaded), issues


def _verify(args: argparse.Namespace) -> int:
    run_id = uuid.uuid4().hex[:8]
    _log(run_id, "entities.start", entities=args.entities, source=args.source, slice=args.slice)
    count, issues = verify_entities(args.entities, args.source, args.slice)
    return _emit(run_id, "entities", args.format, count, "entities", issues, args.limit)


def register(sub: Any) -> None:
    parser = sub.add_parser("verify-entities", help="check an entities.jsonl file against the source snapshot")
    parser.add_argument("entities", type=Path)
    parser.add_argument("--source", type=Path, required=True, help="snapshot root that cites are relative to")
    parser.add_argument("--slice", required=True, help="slice name used by the verdict rules")
    _common(parser)
    parser.set_defaults(handler=_verify)
```

In `tools/src/arrtools/cli.py` replace

```python
from arrtools import config, inventory, pairing, plan

COMMANDS = (config, inventory, pairing, plan)
```

with

```python
from arrtools import config, entities, inventory, pairing, plan

COMMANDS = (config, entities, inventory, pairing, plan)
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd tools && grep -nP '[^\x00-\x7F]' src/arrtools/*.py tests/*.py; uv run pytest -q`
Expected: no grep output; all tests pass (`tests/test_entities.py` has 31 tests). If `lint_entity` flags nothing for `Drizzle`, `STACK_PATTERNS` changed upstream: the pinned commit is wrong.

- [ ] **Step 5: Commit**

```bash
git add tools
git commit -m "feat(tools): add entity records with schema, lint and reused cite and verdict checks" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 9: Concept documents and their checks

**Files:**
- Create: `tools/src/arrtools/concepts.py`, `tools/src/arrtools/concept.schema.json`, `tools/tests/support.py`, `tools/tests/test_concepts.py`
- Modify: `tools/src/arrtools/cli.py` (register `concepts`)

**Interfaces:**
- Consumes: `load_rules` (`rrtools.records`); `Issue`, `Severity` (`rrtools.issues`); `_common`, `_emit`, `_log` (`rrtools.cli`).
- Produces `arrtools.concepts`: `Concept(path, data, body, body_line_offset, size_bytes)` (frozen dataclass); `RecordSet(records: dict[id, record], by_repo: dict[repo, set[id]])`; `parse_concept(text, path) -> tuple[Concept | None, list[Issue]]`; `load_concepts(directory) -> tuple[list[Concept], list[Issue]]`; `referenced_ids(concept) -> set[str]`; `check_concepts(concepts, record_ids) -> list[Issue]`; `coverage_issues(concepts, record_ids) -> list[Issue]` (REPORT); `collect_records(dirs) -> tuple[RecordSet, list[Issue]]`; `parse_repo_args(values, flag) -> tuple[dict[str, Path], list[Issue]]` (also used for `--source`); `parse_records_args(values)` (`parse_repo_args` for `--records`); `load_inputs(concepts_dir, records_args) -> tuple[list[Concept], RecordSet, list[Issue]]`; `load_checked(concepts_dir, records_args)` (same return as `load_inputs`, with `check_concepts` and `coverage_issues` issues appended; the single entry point for every command that reads a spec); `errors_in(issues) -> list[Issue]` (the ERROR-severity ones); `unfenced_lines(concept) -> Iterator[tuple[int, str]]` (file line number and stripped text of every body line outside code fences); `add_input_arguments(parser)` (the shared `--concepts` and `--records` options); constants `ID`, `REF`, `LABEL`, `SKIP_PREFIXES`, `REPOS = ("radarr", "sonarr")`; `register(sub)`. Issue codes: `concept.front-matter`, `concept.invalid`, `concept.none`, `concept.duplicate-id`, `concept.no-records`, `concept.unknown-record`, `concept.variation-kind`, `concept.drift-empty`, `concept.unknown-decision`, `concept.unknown-dependency`, `concept.self-dependency`, `concept.duplicate-scenario`, `concept.uncited-claim`, `concept.abstraction-proposed` (REPORT), `coverage.record-uncovered` (REPORT), `records.none`, `records.no-id`, `records.duplicate-id`, `records.repo-prefix`, `args.invalid`, `io.read`.
- Produces CLI: `arrtools check-concepts --concepts DIR --records radarr=DIR --records sonarr=DIR`. Exit 1 on any ERROR.
- Concept file: `---` YAML front matter `---` then a markdown body (design section 4). The front matter is validated against `concept.schema.json`. Body rules: outside code fences, every non-blank line that does not start with `#`, `>`, `|` or `<!--` is a claim line and must contain a reference such as `[RQUA-001]` or `[RQUA-001, SQUA-002]`; every referenced id must exist in the record set. Ids inside code fences are neither claims nor references.
- Record directories: `extract/radarr/records/*.jsonl` and `extract/sonarr/records/*.jsonl` (rule and entity records). Ids must be globally unique and begin with the codebase letter (`R`/`S`; for entities the letter after `ENT-`).

- [ ] **Step 1: Write the shared test builders and the failing tests**

`tools/tests/support.py` (imported by name, `from support import ...`, because `pyproject.toml` puts `tests/` on `pythonpath`; it needs `arrtools.concepts`, so it is only importable once Step 3 exists, which is why every test file fails at collection first). It also holds the second and "first, proposed" concepts the handoff, views and later tests share:

```python
"""Shared builders for the concept, handoff, proxy and export tests."""

import copy
import json
from pathlib import Path
from typing import Any

import yaml

from arrtools.concepts import Concept, parse_concept

RECORD_IDS = {"RQUA-001", "SQUA-001", "ENT-RQUA-001", "RQUA-002", "RQUA-003"}

BODY = """# Quality profile evaluation

A profile decides which releases are acceptable and when to upgrade. [RQUA-001, SQUA-001]

- A release at or above the cutoff stops upgrades. [RQUA-001]
- Movies also rank pre-release sources. [RQUA-002]
"""


def make_front(**overrides: Any) -> dict[str, Any]:
    front: dict[str, Any] = {
        "id": "C-0001",
        "title": "Quality profile evaluation",
        "tier": "capability",
        "applies_to": ["movie", "series"],
        "abstraction": "none",
        "records": ["RQUA-001", "SQUA-001", "ENT-RQUA-001"],
        "variations": [{"media_kind": "movie", "summary": "Movies add a pre-release source tier.", "records": ["RQUA-002"]}],
        "drift": [
            {
                "id": "D-0001",
                "summary": "Radarr carries cookie auth for indexers; Sonarr does not.",
                "sides": {"radarr": ["RQUA-003"], "sonarr": []},
                "verdict": "decide",
                "question": "Keep cookie auth for both kinds?",
            }
        ],
        "evidence": {"cites_verified": True, "refuted_sample": 0.2, "oracle": "none"},
        "needs": {
            "stage4": {
                "scenarios": [
                    {
                        "id": "S-0001",
                        "given": "a profile with a cutoff",
                        "when": "a release at the cutoff exists",
                        "then": "no upgrade is sought",
                        "records": ["RQUA-001"],
                    }
                ],
                "fixtures": [],
                "external": ["indexer protocol"],
            },
            "stage5": {"decisions": ["D-0001"], "stack_capabilities": ["scheduled-jobs"]},
            "stage6": {"depends_on": [], "size_proxy": 4},
        },
    }
    front.update(overrides)
    return front


def text_of(front: dict[str, Any], body: str = BODY) -> str:
    return "---\n" + yaml.safe_dump(front, sort_keys=False) + "---\n" + body


def concept(front: dict[str, Any] | None = None, body: str = BODY, name: str = "c.md") -> Concept:
    parsed, issues = parse_concept(text_of(front or make_front(), body), Path(name))
    assert issues == [] and parsed is not None
    return parsed


def codes(issues: list[Any]) -> list[str]:
    return [i.code for i in issues]


def write_records(directory: Path, name: str, ids: list[str]) -> None:
    directory.mkdir(parents=True, exist_ok=True)
    (directory / name).write_text("".join(json.dumps({"id": i}) + "\n" for i in ids), encoding="utf-8")


def build_workspace(root: Path) -> Path:
    """One clean concept (C-0001) and the five records it cites, laid out as the commands expect."""
    (root / "concepts").mkdir()
    (root / "concepts" / "c.md").write_text(text_of(make_front()), encoding="utf-8")
    write_records(root / "r", "a.jsonl", ["RQUA-001", "ENT-RQUA-001", "RQUA-002", "RQUA-003"])
    write_records(root / "s", "a.jsonl", ["SQUA-001"])
    return root


def inputs_argv(root: Path) -> list[str]:
    return ["--concepts", str(root / "concepts"), "--records", f"radarr={root / 'r'}", "--records", f"sonarr={root / 's'}"]


SECOND_BODY = "# Release naming\n\nNames follow a template. [SQUA-001]\n"


def second_front(**overrides: Any) -> dict[str, Any]:
    """A series-only concept with no scenarios, a settled drift item, two stack needs, no size and a dependency on C-0001."""
    front = make_front(
        id="C-0002",
        title="Release naming",
        applies_to=["series"],
        records=["SQUA-001"],
        variations=[],
        drift=[
            {
                "id": "D-0002",
                "summary": "Sonarr pads episode numbers; Radarr has none.",
                "sides": {"radarr": [], "sonarr": ["SQUA-001"]},
                "verdict": "keep",
                "question": "Pad episode numbers?",
            }
        ],
    )
    front["needs"] = {
        "stage4": {"scenarios": [], "fixtures": ["sample release names"], "external": []},
        "stage5": {"decisions": [], "stack_capabilities": ["scheduled-jobs", "templating"]},
        "stage6": {"depends_on": ["C-0001"], "size_proxy": 0},
    }
    front.update(overrides)
    return front


def second(**overrides: Any) -> Concept:
    return concept(second_front(**overrides), SECOND_BODY, name="d.md")


def first(**stage6: Any) -> Concept:
    front = copy.deepcopy(make_front(abstraction="proposed"))
    front["needs"]["stage6"].update(stage6)
    return concept(front, BODY)
```

`tools/tests/test_concepts.py`:

```python
import copy
from pathlib import Path
from typing import Any

import pytest
import yaml
from rrtools.issues import Issue, Severity
from support import BODY, RECORD_IDS, build_workspace, codes, concept, inputs_argv, make_front, text_of, write_records

from arrtools.cli import main
from arrtools.concepts import (
    check_concepts,
    collect_records,
    coverage_issues,
    errors_in,
    load_checked,
    load_concepts,
    parse_concept,
    parse_records_args,
    referenced_ids,
)


def test_a_valid_concept_parses_with_its_body_and_offset() -> None:
    parsed = concept()
    assert parsed.data["id"] == "C-0001" and parsed.body.startswith("# Quality profile evaluation")
    assert parsed.body_line_offset == len(yaml.safe_dump(make_front(), sort_keys=False).split("\n")) + 1
    assert parsed.size_bytes > 100


@pytest.mark.parametrize(
    "text",
    ["no front matter\n", "---\nid: C-0001\n", "---\nkey: [unclosed\n---\nbody\n", "---\n- a\n- b\n---\nbody\n"],
)
def test_broken_front_matter_is_reported(text: str) -> None:
    parsed, issues = parse_concept(text, Path("c.md"))
    assert parsed is None and codes(issues) == ["concept.front-matter"]


@pytest.mark.parametrize(
    "overrides",
    [
        {"id": "C-1"},
        {"tier": "module"},
        {"applies_to": []},
        {"applies_to": ["film"]},
        {"abstraction": "maybe"},
        {"surprise": 1},
        {"evidence": {"cites_verified": True, "refuted_sample": 0.2, "oracle": "ran"}},
        {"evidence": {"cites_verified": True, "refuted_sample": 2, "oracle": "none"}},
    ],
)
def test_front_matter_that_violates_the_schema_is_reported(overrides: dict[str, Any]) -> None:
    parsed, issues = parse_concept(text_of(make_front(**overrides)), Path("c.md"))
    assert parsed is None and set(codes(issues)) == {"concept.invalid"}


def test_a_missing_needs_block_is_reported() -> None:
    front = make_front()
    del front["needs"]
    parsed, issues = parse_concept(text_of(front), Path("c.md"))
    assert parsed is None and codes(issues) == ["concept.invalid"]


def test_load_concepts_reads_markdown_files_in_name_order(tmp_path: Path) -> None:
    (tmp_path / "b.md").write_text(text_of(make_front(id="C-0002")), encoding="utf-8")
    (tmp_path / "a.md").write_text(text_of(make_front(id="C-0001")), encoding="utf-8")
    (tmp_path / "notes.txt").write_text("ignored", encoding="utf-8")
    loaded, issues = load_concepts(tmp_path)
    assert issues == [] and [c.data["id"] for c in loaded] == ["C-0001", "C-0002"]


def test_an_empty_or_missing_directory_is_an_error_not_a_clean_result(tmp_path: Path) -> None:
    assert codes(load_concepts(tmp_path)[1]) == ["concept.none"]
    assert codes(load_concepts(tmp_path / "nope")[1]) == ["concept.none"]


def test_a_valid_concept_passes_every_check() -> None:
    assert check_concepts([concept()], RECORD_IDS) == []


def test_referenced_ids_cover_front_matter_and_body() -> None:
    assert referenced_ids(concept()) == {"RQUA-001", "SQUA-001", "ENT-RQUA-001", "RQUA-002", "RQUA-003"}


def test_duplicate_concept_ids_are_reported() -> None:
    issues = check_concepts([concept(name="a.md"), concept(name="b.md")], RECORD_IDS)
    assert "concept.duplicate-id" in codes(issues)


def test_an_unknown_record_in_front_matter_or_body_is_reported() -> None:
    front = make_front(records=["RQUA-001", "RQUA-404"])
    body = BODY + "- Something extra. [SQUA-404]\n"
    found = [i for i in check_concepts([concept(front, body)], RECORD_IDS) if i.code == "concept.unknown-record"]
    assert len(found) == 2
    assert any("RQUA-404" in i.message for i in found) and any("SQUA-404" in i.message for i in found)


def test_variation_kind_must_be_in_applies_to() -> None:
    front = make_front(applies_to=["series"])
    assert "concept.variation-kind" in codes(check_concepts([concept(front)], RECORD_IDS))


def test_a_drift_item_with_no_side_is_reported() -> None:
    front = make_front()
    front["drift"][0]["sides"] = {"radarr": [], "sonarr": []}
    assert "concept.drift-empty" in codes(check_concepts([concept(front)], RECORD_IDS))


def test_a_decision_that_names_no_drift_item_is_reported() -> None:
    front = make_front()
    front["needs"]["stage5"]["decisions"] = ["D-0009"]
    assert "concept.unknown-decision" in codes(check_concepts([concept(front)], RECORD_IDS))


def test_dependencies_must_exist_and_not_point_at_self() -> None:
    front = make_front()
    front["needs"]["stage6"]["depends_on"] = ["C-0001", "C-0099"]
    found = codes(check_concepts([concept(front)], RECORD_IDS))
    assert "concept.self-dependency" in found and "concept.unknown-dependency" in found


def test_scenario_ids_must_be_unique_across_concepts() -> None:
    other = make_front(id="C-0002")
    assert "concept.duplicate-scenario" in codes(check_concepts([concept(), concept(other, name="d.md")], RECORD_IDS))


def test_an_uncited_claim_line_is_an_error_with_its_file_line_number() -> None:
    body = BODY + "\nThis sentence cites nothing.\n"
    parsed = concept(make_front(), body)
    found = [i for i in check_concepts([parsed], RECORD_IDS) if i.code == "concept.uncited-claim"]
    assert len(found) == 1
    assert found[0].line == parsed.body_line_offset + len(BODY.split("\n")) + 1


def test_structure_lines_and_code_fences_are_not_claims_and_fenced_ids_are_not_references() -> None:
    body = BODY + "\n> a quote\n| a | table |\n<!-- note -->\n\n```text\nuncited prose [RQUA-404]\n```\n"
    assert check_concepts([concept(make_front(), body)], RECORD_IDS) == []


def test_a_concept_that_cites_nothing_at_all_is_an_error() -> None:
    front = make_front(records=[], variations=[], drift=[])
    front["needs"]["stage4"]["scenarios"] = []
    front["needs"]["stage5"]["decisions"] = []
    found = codes(check_concepts([concept(front, "# Title only\n")], RECORD_IDS))
    assert "concept.no-records" in found


def test_a_proposed_abstraction_is_listed_for_the_author_as_a_report() -> None:
    issues = check_concepts([concept(make_front(abstraction="proposed"))], RECORD_IDS)
    assert [(i.code, i.severity) for i in issues] == [("concept.abstraction-proposed", Severity.REPORT)]


def test_uncovered_records_are_reported_not_failed() -> None:
    issues = coverage_issues([concept()], RECORD_IDS | {"SQUA-777"})
    assert [(i.code, i.severity) for i in issues] == [("coverage.record-uncovered", Severity.REPORT)]
    assert "SQUA-777" in issues[0].message
    assert coverage_issues([concept()], RECORD_IDS) == []


def test_collect_records_gathers_ids_by_repo(tmp_path: Path) -> None:
    write_records(tmp_path / "r", "a.jsonl", ["RQUA-001", "ENT-RQUA-001"])
    write_records(tmp_path / "s", "a.jsonl", ["SQUA-001"])
    record_set, issues = collect_records({"radarr": tmp_path / "r", "sonarr": tmp_path / "s"})
    assert issues == []
    assert record_set.by_repo == {"radarr": {"RQUA-001", "ENT-RQUA-001"}, "sonarr": {"SQUA-001"}}
    assert set(record_set.records) == {"RQUA-001", "ENT-RQUA-001", "SQUA-001"}


def test_collect_records_flags_duplicates_wrong_prefixes_and_empty_dirs(tmp_path: Path) -> None:
    write_records(tmp_path / "r", "a.jsonl", ["RQUA-001", "SQUA-009"])
    write_records(tmp_path / "s", "a.jsonl", ["RQUA-001"])
    _, issues = collect_records({"radarr": tmp_path / "r", "sonarr": tmp_path / "s"})
    assert sorted(codes(issues)) == ["records.duplicate-id", "records.repo-prefix"]
    _, issues = collect_records({"radarr": tmp_path / "r", "sonarr": tmp_path / "nope"})
    assert "records.none" in codes(issues)


def test_parse_records_args() -> None:
    dirs, issues = parse_records_args(["radarr=a", "sonarr=b"])
    assert issues == [] and dirs == {"radarr": Path("a"), "sonarr": Path("b")}
    for bad in (["radarr=a"], ["radarr=a", "sonarr"], ["radarr=a", "x=b"], ["radarr=", "sonarr=b"]):
        assert "args.invalid" in codes(parse_records_args(bad)[1])


def test_load_checked_stops_before_the_checks_when_the_records_arguments_are_wrong(tmp_path: Path) -> None:
    (tmp_path / "c.md").write_text(text_of(make_front()), encoding="utf-8")
    _, _, issues = load_checked(tmp_path, ["radarr=x"])
    assert codes(issues).count("args.invalid") == 1 and "concept.unknown-record" not in codes(issues)


def test_errors_in_keeps_only_error_severity() -> None:
    error, report = Issue("x.error", "m"), Issue("x.report", "m", severity=Severity.REPORT)
    assert errors_in([report, error, report]) == [error]


@pytest.fixture
def workspace(tmp_path: Path) -> Path:
    return build_workspace(tmp_path)


def run_check(workspace: Path) -> int:
    return main(["check-concepts", *inputs_argv(workspace)])


def test_cli_clean_run_exits_zero(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    assert run_check(workspace) == 0
    assert "1 concepts, 0 errors, 0 reports" in capsys.readouterr().out


def test_cli_fails_on_an_empty_concepts_directory(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    (workspace / "concepts" / "c.md").unlink()
    assert run_check(workspace) == 1
    assert "concept.none" in capsys.readouterr().out


def test_cli_fails_on_an_unknown_record_and_reports_uncovered_ones(
    workspace: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    front = copy.deepcopy(make_front(records=["RQUA-001", "RQUA-404"]))
    (workspace / "concepts" / "c.md").write_text(text_of(front), encoding="utf-8")
    assert run_check(workspace) == 1
    out = capsys.readouterr().out
    assert "concept.unknown-record" in out and "coverage.record-uncovered" in out


def test_cli_rejects_bad_records_arguments(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    assert main(["check-concepts", "--concepts", str(workspace / "concepts"), "--records", "radarr=x"]) == 1
    assert "args.invalid" in capsys.readouterr().out
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_concepts.py -q`
Expected: FAIL at collection with `ModuleNotFoundError: No module named 'arrtools.concepts'` (raised from `support.py`'s import).

- [ ] **Step 3: Implement**

`tools/src/arrtools/concept.schema.json`:

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "https://arr-spec.local/concept.schema.json",
  "title": "Concept front matter",
  "type": "object",
  "additionalProperties": false,
  "required": ["id", "title", "tier", "applies_to", "abstraction", "records", "variations", "drift", "evidence", "needs"],
  "properties": {
    "id": {"type": "string", "pattern": "^C-[0-9]{4}$"},
    "title": {"type": "string", "minLength": 1},
    "tier": {"enum": ["feature", "capability", "data"]},
    "applies_to": {"type": "array", "minItems": 1, "uniqueItems": true, "items": {"enum": ["movie", "series"]}},
    "abstraction": {"enum": ["none", "proposed"]},
    "records": {"type": "array", "items": {"type": "string"}},
    "variations": {
      "type": "array",
      "items": {
        "type": "object",
        "additionalProperties": false,
        "required": ["media_kind", "summary", "records"],
        "properties": {
          "media_kind": {"enum": ["movie", "series"]},
          "summary": {"type": "string", "minLength": 1},
          "records": {"type": "array", "minItems": 1, "items": {"type": "string"}}
        }
      }
    },
    "drift": {
      "type": "array",
      "items": {
        "type": "object",
        "additionalProperties": false,
        "required": ["id", "summary", "sides", "verdict", "question"],
        "properties": {
          "id": {"type": "string", "pattern": "^D-[0-9]{4}$"},
          "summary": {"type": "string", "minLength": 1},
          "sides": {
            "type": "object",
            "additionalProperties": false,
            "required": ["radarr", "sonarr"],
            "properties": {
              "radarr": {"type": "array", "items": {"type": "string"}},
              "sonarr": {"type": "array", "items": {"type": "string"}}
            }
          },
          "verdict": {"enum": ["decide", "change", "keep", "discard"]},
          "question": {"type": "string", "minLength": 1}
        }
      }
    },
    "evidence": {
      "type": "object",
      "additionalProperties": false,
      "required": ["cites_verified", "refuted_sample", "oracle"],
      "properties": {
        "cites_verified": {"type": "boolean"},
        "refuted_sample": {"type": "number", "minimum": 0, "maximum": 1},
        "oracle": {"const": "none"}
      }
    },
    "needs": {
      "type": "object",
      "additionalProperties": false,
      "required": ["stage4", "stage5", "stage6"],
      "properties": {
        "stage4": {
          "type": "object",
          "additionalProperties": false,
          "required": ["scenarios", "fixtures", "external"],
          "properties": {
            "scenarios": {
              "type": "array",
              "items": {
                "type": "object",
                "additionalProperties": false,
                "required": ["id", "given", "when", "then", "records"],
                "properties": {
                  "id": {"type": "string", "pattern": "^S-[0-9]{4}$"},
                  "given": {"type": "string", "minLength": 1},
                  "when": {"type": "string", "minLength": 1},
                  "then": {"type": "string", "minLength": 1},
                  "records": {"type": "array", "minItems": 1, "items": {"type": "string"}}
                }
              }
            },
            "fixtures": {"type": "array", "items": {"type": "string"}},
            "external": {"type": "array", "items": {"type": "string"}}
          }
        },
        "stage5": {
          "type": "object",
          "additionalProperties": false,
          "required": ["decisions", "stack_capabilities"],
          "properties": {
            "decisions": {"type": "array", "items": {"type": "string"}},
            "stack_capabilities": {"type": "array", "items": {"type": "string"}}
          }
        },
        "stage6": {
          "type": "object",
          "additionalProperties": false,
          "required": ["depends_on", "size_proxy"],
          "properties": {
            "depends_on": {"type": "array", "items": {"type": "string", "pattern": "^C-[0-9]{4}$"}},
            "size_proxy": {"type": "integer", "minimum": 0}
          }
        }
      }
    }
  }
}
```

`tools/src/arrtools/concepts.py`:

```python
"""Concept documents: the single spec. Front matter is machine-checked; every body claim line cites record ids."""

import argparse
import json
import re
import uuid
from collections.abc import Collection, Iterable, Iterator, Mapping, Sequence
from dataclasses import dataclass
from functools import cache
from importlib.resources import files
from pathlib import Path
from typing import Any

import yaml
from jsonschema import Draft202012Validator
from rrtools.cli import _common, _emit, _log
from rrtools.issues import Issue, Severity
from rrtools.records import load_rules

ID = r"(?:ENT-[A-Z0-9]{2,5}-[0-9]{3,}|[A-Z][A-Z0-9]{1,5}-[0-9]{3,})"
REF = re.compile(rf"\[({ID}(?:\s*,\s*{ID})*)\]")
ID_TOKEN = re.compile(ID)
FENCE = "```"
FRONT_MATTER_FENCE = "---"
SKIP_PREFIXES = ("#", ">", "|", "<!--")  # headings, quotes, table rows and comments are structure, not claims
LABEL = "oracle: none; weaker evidence"  # printed on every generated document that rests on citations and refutation
REPOS = ("radarr", "sonarr")
REPO_LETTER = {"radarr": "R", "sonarr": "S"}


@dataclass(frozen=True)
class Concept:
    path: Path
    data: dict[str, Any]
    body: str
    body_line_offset: int  # lines before the body, so body line n is file line offset + n
    size_bytes: int


@dataclass(frozen=True)
class RecordSet:
    records: dict[str, dict[str, Any]]
    by_repo: dict[str, set[str]]


@cache
def _validator() -> Draft202012Validator:
    schema = json.loads(files("arrtools").joinpath("concept.schema.json").read_text(encoding="utf-8"))
    Draft202012Validator.check_schema(schema)
    return Draft202012Validator(schema)


def _where(path: Iterable[object]) -> str:
    return "/".join(str(part) for part in path) or "<root>"


def parse_concept(text: str, path: Path) -> tuple[Concept | None, list[Issue]]:
    size = len(text.encode("utf-8"))
    lines = text.replace("\r\n", "\n").split("\n")
    if lines[0].strip() != FRONT_MATTER_FENCE:
        return None, [Issue("concept.front-matter", f"{path}: must start with a '---' line")]
    end = next((i for i in range(1, len(lines)) if lines[i].strip() == FRONT_MATTER_FENCE), None)
    if end is None:
        return None, [Issue("concept.front-matter", f"{path}: front matter is not closed by a '---' line")]
    try:
        data = yaml.safe_load("\n".join(lines[1:end]))
    except yaml.YAMLError as exc:
        return None, [Issue("concept.front-matter", f"{path}: invalid YAML: {exc}")]
    if not isinstance(data, dict):
        return None, [Issue("concept.front-matter", f"{path}: front matter must be a mapping")]
    raw_id = data.get("id")
    concept_id = raw_id if isinstance(raw_id, str) else None
    errors = sorted(_validator().iter_errors(data), key=lambda e: ([str(p) for p in e.absolute_path], e.message))
    if errors:
        return None, [Issue("concept.invalid", f"{path}: {_where(e.absolute_path)}: {e.message}", rule_id=concept_id) for e in errors]
    return Concept(path, data, "\n".join(lines[end + 1 :]), end + 1, size), []


def load_concepts(directory: Path) -> tuple[list[Concept], list[Issue]]:
    paths = sorted(directory.glob("*.md")) if directory.is_dir() else []
    if not paths:
        return [], [Issue("concept.none", f"no concept documents (*.md) in {directory}")]
    concepts: list[Concept] = []
    issues: list[Issue] = []
    for path in paths:
        try:
            text = path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError) as exc:
            issues.append(Issue("io.read", f"cannot read {path}: {exc}"))
            continue
        concept, problems = parse_concept(text, path)
        issues += problems
        if concept is not None:
            concepts.append(concept)
    return concepts, issues


def unfenced_lines(concept: Concept) -> Iterator[tuple[int, str]]:
    in_fence = False
    for number, line in enumerate(concept.body.split("\n"), start=1):
        stripped = line.strip()
        if stripped.startswith(FENCE):
            in_fence = not in_fence
            continue
        if not in_fence:
            yield concept.body_line_offset + number, stripped


def _body_refs(concept: Concept) -> set[str]:
    return {i for _, line in unfenced_lines(concept) for m in REF.finditer(line) for i in ID_TOKEN.findall(m.group(1))}


def referenced_ids(concept: Concept) -> set[str]:
    data = concept.data
    ids: set[str] = set(data["records"])
    for variation in data["variations"]:
        ids |= set(variation["records"])
    for item in data["drift"]:
        ids |= set(item["sides"]["radarr"]) | set(item["sides"]["sonarr"])
    for scenario in data["needs"]["stage4"]["scenarios"]:
        ids |= set(scenario["records"])
    return ids | _body_refs(concept)


def check_concepts(concepts: Sequence[Concept], record_ids: Collection[str]) -> list[Issue]:
    issues: list[Issue] = []
    known = set(record_ids)
    first_path: dict[str, Path] = {}
    scenario_owner: dict[str, str] = {}
    concept_ids = {c.data["id"] for c in concepts}
    for concept in concepts:
        data, cid = concept.data, concept.data["id"]

        def add(code: str, message: str, line: int | None = None, severity: Severity = Severity.ERROR) -> None:
            issues.append(Issue(code, f"{concept.path}: {message}", rule_id=cid, line=line, severity=severity))

        if cid in first_path:
            add("concept.duplicate-id", f"{cid} is already defined in {first_path[cid]}")
        first_path.setdefault(cid, concept.path)
        refs = referenced_ids(concept)
        if not refs:
            add("concept.no-records", "the concept cites no record anywhere")
        for ref in sorted(refs - known):
            add("concept.unknown-record", f"{ref} is not in the record set")
        for variation in data["variations"]:
            if variation["media_kind"] not in data["applies_to"]:
                add("concept.variation-kind", f"variation for {variation['media_kind']} but applies_to is {data['applies_to']}")
        drift_ids = {item["id"] for item in data["drift"]}
        for item in data["drift"]:
            if not item["sides"]["radarr"] and not item["sides"]["sonarr"]:
                add("concept.drift-empty", f"{item['id']} cites no record on either side")
        for decision in data["needs"]["stage5"]["decisions"]:
            if decision.startswith("D-") and decision not in drift_ids:
                add("concept.unknown-decision", f"decision {decision} is not a drift item of this concept")
        for dependency in data["needs"]["stage6"]["depends_on"]:
            if dependency == cid:
                add("concept.self-dependency", f"{cid} depends on itself")
            elif dependency not in concept_ids:
                add("concept.unknown-dependency", f"depends on {dependency}, which is not a concept in this set")
        for scenario in data["needs"]["stage4"]["scenarios"]:
            if scenario["id"] in scenario_owner:
                add("concept.duplicate-scenario", f"{scenario['id']} is already used by {scenario_owner[scenario['id']]}")
            scenario_owner.setdefault(scenario["id"], cid)
        for number, line in unfenced_lines(concept):
            if line and not line.startswith(SKIP_PREFIXES) and not REF.search(line):
                add("concept.uncited-claim", f"line has no record reference: {line[:60]!r}", line=number)
        if data["abstraction"] == "proposed":
            add("concept.abstraction-proposed", "abstraction proposed; needs the author's decision", severity=Severity.REPORT)
    return issues


def coverage_issues(concepts: Sequence[Concept], record_ids: Collection[str]) -> list[Issue]:
    cited: set[str] = set()
    for concept in concepts:
        cited |= referenced_ids(concept)
    return [
        Issue("coverage.record-uncovered", f"{rid} is cited by no concept", rule_id=rid, severity=Severity.REPORT)
        for rid in sorted(set(record_ids) - cited)
    ]


def _repo_letter(record_id: str) -> str:
    match = re.match(r"^ENT-([A-Z])", record_id)
    return match.group(1) if match else record_id[:1]


def collect_records(dirs: Mapping[str, Path]) -> tuple[RecordSet, list[Issue]]:
    records: dict[str, dict[str, Any]] = {}
    by_repo: dict[str, set[str]] = {repo: set() for repo in dirs}
    owner: dict[str, str] = {}
    issues: list[Issue] = []
    for repo, directory in dirs.items():
        paths = sorted(directory.glob("*.jsonl")) if directory.is_dir() else []
        if not paths:
            issues.append(Issue("records.none", f"no *.jsonl records in {directory} ({repo})"))
            continue
        for path in paths:
            loaded, problems = load_rules(path)
            issues += problems
            for item in loaded:
                record_id = item.data.get("id")
                if not isinstance(record_id, str):
                    issues.append(Issue("records.no-id", f"{path} line {item.line} has no string id", line=item.line))
                    continue
                if record_id in records:
                    message = f"{record_id} in {path} is already defined in {owner[record_id]}"
                    issues.append(Issue("records.duplicate-id", message, rule_id=record_id, line=item.line))
                    continue
                if _repo_letter(record_id) != REPO_LETTER.get(repo):
                    message = f"{record_id} in {repo} records must start with {REPO_LETTER.get(repo)}"
                    issues.append(Issue("records.repo-prefix", message, rule_id=record_id, line=item.line))
                records[record_id] = item.data
                by_repo[repo].add(record_id)
                owner[record_id] = str(path)
    return RecordSet(records, by_repo), issues


def parse_repo_args(values: Sequence[str], flag: str) -> tuple[dict[str, Path], list[Issue]]:
    """Parse repeated `radarr=DIR` and `sonarr=DIR` options; both are required once the option is used at all."""
    dirs: dict[str, Path] = {}
    issues: list[Issue] = []
    for value in values:
        name, separator, raw = value.partition("=")
        if not separator or name not in REPOS or not raw:
            issues.append(Issue("args.invalid", f"{flag} expects radarr=DIR or sonarr=DIR, got {value!r}"))
            continue
        dirs[name] = Path(raw)
    for repo in REPOS:
        if repo not in dirs:
            issues.append(Issue("args.invalid", f"{flag} {repo}=DIR is required"))
    return dirs, issues


def parse_records_args(values: Sequence[str]) -> tuple[dict[str, Path], list[Issue]]:
    return parse_repo_args(values, "--records")


def load_inputs(concepts_dir: Path, records_args: Sequence[str]) -> tuple[list[Concept], RecordSet, list[Issue]]:
    concepts, issues = load_concepts(concepts_dir)
    dirs, problems = parse_records_args(records_args)
    issues += problems
    if problems:
        return concepts, RecordSet({}, {}), issues
    record_set, more = collect_records(dirs)
    return concepts, record_set, issues + more


def load_checked(concepts_dir: Path, records_args: Sequence[str]) -> tuple[list[Concept], RecordSet, list[Issue]]:
    concepts, record_set, issues = load_inputs(concepts_dir, records_args)
    if not any(i.code == "args.invalid" for i in issues):
        ids = set(record_set.records)
        issues += check_concepts(concepts, ids)
        issues += coverage_issues(concepts, ids)
    return concepts, record_set, issues


def errors_in(issues: Iterable[Issue]) -> list[Issue]:
    return [i for i in issues if i.severity is Severity.ERROR]


def _check(args: argparse.Namespace) -> int:
    run_id = uuid.uuid4().hex[:8]
    _log(run_id, "concepts.start", concepts=args.concepts)
    concepts, _, issues = load_checked(args.concepts, args.records)
    return _emit(run_id, "concepts", args.format, len(concepts), "concepts", issues, args.limit)


def add_input_arguments(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("--concepts", type=Path, required=True, help="directory of concept documents (*.md)")
    parser.add_argument("--records", action="append", default=[], help="radarr=DIR and sonarr=DIR of *.jsonl records")


def register(sub: Any) -> None:
    parser = sub.add_parser("check-concepts", help="check concept documents against the records they cite")
    add_input_arguments(parser)
    _common(parser)
    parser.set_defaults(handler=_check)
```

In `tools/src/arrtools/cli.py` replace

```python
from arrtools import config, entities, inventory, pairing, plan

COMMANDS = (config, entities, inventory, pairing, plan)
```

with

```python
from arrtools import concepts, config, entities, inventory, pairing, plan

COMMANDS = (concepts, config, entities, inventory, pairing, plan)
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd tools && grep -nP '[^\x00-\x7F]' src/arrtools/*.py tests/*.py; uv run pytest -q`
Expected: no grep output; all tests pass (`tests/test_concepts.py` has 39 tests). If `test_an_uncited_claim_line...` is off by one on the line number, fix the offset arithmetic in `unfenced_lines`, not the test: body line `n` is file line `body_line_offset + n`.

- [ ] **Step 5: Commit**

```bash
git add tools
git commit -m "feat(tools): add concept documents with front-matter schema, claim citation and coverage checks" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 10: Stage 4-6 handoff, proxy report and spec-kit export

**Files:**
- Create: `tools/src/arrtools/handoff.py`, `tools/src/arrtools/proxies.py`, `tools/src/arrtools/speckit.py`
- Create: `tools/tests/test_handoff.py`, `tools/tests/test_proxies.py`, `tools/tests/test_speckit.py`
- Modify: `tools/src/arrtools/cli.py` (register `handoff`, `proxies`, `speckit`)

**Interfaces:**
- Consumes (Task 9): `Concept`, `RecordSet`, `LABEL`, `SKIP_PREFIXES`, `add_input_arguments`, `errors_in`, `load_checked`, `referenced_ids`, `unfenced_lines`; `CHARS_PER_TOKEN` (Task 3); `STACK_PATTERNS` (`rrtools.domain_lint`); `Issue`, `Severity` (`rrtools.issues`); `_common`, `_emit`, `_log` (`rrtools.cli`).
- Produces `arrtools.handoff`: `Handoff(documents: dict[str, str], issues: list[Issue])`; `topological_order(concepts) -> tuple[list[str], list[Issue]]`; `cell(text) -> str` (escapes `|` for a markdown table cell); `sides_text(drift_item) -> str` (`radarr [ids]; sonarr [ids]`); `render_stage4(concepts)`, `render_stage5(concepts)`, `render_stage6(concepts)` (each `-> tuple[str, list[Issue]]`); `build_handoff(concepts) -> Handoff`; `write_handoff(handoff, out_dir) -> list[Issue]`; constants `STAGE4_FILE = "stage4-oracle.md"`, `STAGE5_FILE = "stage5-target.md"`, `STAGE6_FILE = "stage6-build.md"`; `register(sub)`. Issue codes: `handoff.no-scenarios`, `handoff.decision-open`, `handoff.no-stack-capabilities`, `handoff.no-size` (all REPORT), `handoff.cycle` (ERROR), `io.write`.
- Produces `arrtools.proxies`: `Proxies` (frozen dataclass); `compute_proxies(concepts, record_set, sources=None) -> tuple[Proxies | None, list[Issue]]` (`sources` maps `radarr`/`sonarr` to snapshot roots); `citation_pass_rate(record_set, sources) -> tuple[float | None, int]`; `render_proxies(proxies) -> str`; `tokens_of(concept) -> int`; `stack_leaks(concept) -> int`; constant `KIND_REPO = {"movie": "radarr", "series": "sonarr"}`; `register(sub)`. Issue codes: `proxies.no-concepts`, `proxies.no-records`, `io.write`.
- Produces `arrtools.speckit`: `slugify(title) -> str`; `claim_texts(concept) -> list[str]`; `render_spec(concept, number, record_set) -> str`; `export_speckit(concepts, record_set, out_dir) -> tuple[list[Path], list[Issue]]` (the paths of the `spec.md` files written); constant `MAX_SLUG_CHARS = 40`; `register(sub)`. Issue codes: `export.not-empty`, `io.write`.
- Produces CLIs. All three take `--concepts DIR --records radarr=DIR --records sonarr=DIR`, run `load_checked` first, and write nothing if it reports any ERROR:
  - `arrtools handoff ... --out DIR` writes the three stage documents (overwriting them: they are generated).
  - `arrtools proxies ... --out FILE [--source radarr=DIR --source sonarr=DIR]` writes the proxy report (overwriting it). With `--source` it re-runs the cite check over every record that has cites and reports the pass rate; without it that row says "not measured".
  - `arrtools export-speckit ... --out DIR` writes `DIR/specs/NNN-slug/spec.md` per concept (numbered in concept-id order) and `DIR/README.md`; it refuses if `DIR/specs` is not empty.
- Every generated document carries `LABEL` ("oracle: none; weaker evidence"). Every figure in the proxy report is labelled a proxy. The spec-kit export is a sketch of the mapping; `specify` was not run on it.
- Semantics, handoff: stage 4 lists each concept's scenarios, fixtures and external systems and reports concepts with no scenarios; stage 5 separates open decisions (drift verdict `decide`) from the extractor's proposed resolutions, lists proposed abstractions, and maps each stack capability to the concepts that need it; stage 6 gives the dependency order (dependencies first; each wave sorted by id) with the size proxy per concept and its total. A dependency cycle is an error.
- Semantics, proxies: a concept's tokens are `ceil(size_bytes / CHARS_PER_TOKEN)`; `single_tokens` sums them over all concepts; a kind's projection sums them over the concepts whose `applies_to` contains the kind; `reuse_saving = 1 - single / (movie + series projections)`, or `None` when that sum is 0. A kind's projection gap is the records of its codebase (`movie` is `radarr`, `series` is `sonarr`) that no concept applying to that kind cites. Stack leakage counts `STACK_PATTERNS` hits in titles, variation and drift text and body lines outside code fences. The citation pass rate is the share of records with at least one cite for which `check_cites` finds no issue (a cite missing a required key counts as a failure; `verify-citations` reports the detail); it is a re-run of the cite check, not a replacement for it.

- [ ] **Step 1: Write the failing tests**

`tools/tests/test_handoff.py`:

```python
import copy
from pathlib import Path

import pytest
from rrtools.issues import Severity
from support import SECOND_BODY, BODY, build_workspace, codes, first, inputs_argv, make_front, second, second_front, text_of

from arrtools.cli import main
from arrtools.concepts import LABEL
from arrtools.handoff import STAGE4_FILE, STAGE5_FILE, STAGE6_FILE, build_handoff, topological_order, write_handoff

def test_every_document_carries_the_label_and_a_numbered_needs_list() -> None:
    handoff = build_handoff([first(), second()])
    assert set(handoff.documents) == {STAGE4_FILE, STAGE5_FILE, STAGE6_FILE}
    for text in handoff.documents.values():
        assert LABEL in text and "It needs:" in text and "\n1. " in text


def test_stage4_lists_scenarios_fixtures_and_externals_and_reports_a_concept_with_no_scenario() -> None:
    handoff = build_handoff([first(), second()])
    text = handoff.documents[STAGE4_FILE]
    assert "### S-0001 (records: RQUA-001)" in text
    assert "- given: a profile with a cutoff" in text and "- then: no upgrade is sought" in text
    assert "- external: indexer protocol" in text and "- fixture: sample release names" in text
    assert "GAP: no scenarios" in text and "Observed: 0" in text
    found = [i for i in handoff.issues if i.code == "handoff.no-scenarios"]
    assert [(i.rule_id, i.severity) for i in found] == [("C-0002", Severity.REPORT)]


def test_stage5_separates_open_decisions_from_proposed_resolutions() -> None:
    text = build_handoff([first(), second()]).documents[STAGE5_FILE]
    open_part, rest = text.split("## Proposed resolutions")
    assert "D-0001 (C-0001)" in open_part and "Keep cookie auth for both kinds?" in open_part
    assert "radarr [RQUA-003]; sonarr []" in open_part
    assert "D-0002" not in open_part and "D-0002 (C-0002, verdict keep)" in rest
    abstractions = text.split("## Proposed abstractions")[1].split("##")[0]
    assert "- C-0001 Quality profile evaluation" in abstractions
    assert "- scheduled-jobs: C-0001, C-0002" in text and "- templating: C-0002" in text


def test_stage5_reports_each_open_decision_and_a_spec_with_no_stack_capability() -> None:
    issues = build_handoff([first(), second()]).issues
    assert [i.rule_id for i in issues if i.code == "handoff.decision-open"] == ["C-0001"]
    bare = first()
    bare.data["needs"]["stage5"]["stack_capabilities"] = []
    assert "handoff.no-stack-capabilities" in codes(build_handoff([bare]).issues)


def test_stage6_orders_dependencies_first_and_labels_size_a_proxy() -> None:
    text = build_handoff([second(), first()]).documents[STAGE6_FILE]
    assert text.index("C-0001") < text.index("C-0002") and "size (proxy)" in text
    assert "Total size (proxy): 4" in text


def test_stage6_states_what_done_means() -> None:
    text = build_handoff([first()]).documents[STAGE6_FILE]
    assert "A concept is done when every scenario under its id in the stage 4 document passes" in text


def test_stage6_reports_a_concept_with_no_size() -> None:
    found = [i for i in build_handoff([first(), second()]).issues if i.code == "handoff.no-size"]
    assert [i.rule_id for i in found] == ["C-0002"]


def test_topological_order_sorts_each_wave_whatever_the_input_order() -> None:
    a, b, c = first(), second(), second(id="C-0003")
    b.data["needs"]["stage6"]["depends_on"] = []
    c.data["needs"]["stage6"]["depends_on"] = ["C-0001", "C-0002"]
    order, issues = topological_order([c, b, a])
    assert issues == [] and order == ["C-0001", "C-0002", "C-0003"]


def test_a_dependency_cycle_is_an_error_naming_the_members() -> None:
    a, b = first(depends_on=["C-0002"]), second()
    order, issues = topological_order([a, b])
    assert order == [] and codes(issues) == ["handoff.cycle"] and "C-0001, C-0002" in issues[0].message
    assert "handoff.cycle" in codes(build_handoff([a, b]).issues)


def test_write_handoff_writes_the_three_files(tmp_path: Path) -> None:
    assert write_handoff(build_handoff([first(), second()]), tmp_path / "handoff") == []
    assert sorted(p.name for p in (tmp_path / "handoff").iterdir()) == [STAGE4_FILE, STAGE5_FILE, STAGE6_FILE]


def test_write_handoff_reports_an_unwritable_target(tmp_path: Path) -> None:
    blocker = tmp_path / "handoff"
    blocker.write_text("a file where a directory belongs", encoding="utf-8")
    assert codes(write_handoff(build_handoff([first()]), blocker)) == ["io.write"]


@pytest.fixture
def workspace(tmp_path: Path) -> Path:
    return build_workspace(tmp_path)


def run_handoff(workspace: Path) -> int:
    return main(["handoff", *inputs_argv(workspace), "--out", str(workspace / "handoff")])


def test_cli_writes_the_documents_for_a_clean_spec(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    assert run_handoff(workspace) == 0
    assert (workspace / "handoff" / STAGE6_FILE).is_file()
    assert "1 concepts, 0 errors" in capsys.readouterr().out


def test_cli_writes_nothing_when_the_spec_has_errors(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    (workspace / "concepts" / "c.md").write_text(text_of(make_front(records=["RQUA-404"]), BODY), encoding="utf-8")
    assert run_handoff(workspace) == 1
    assert not (workspace / "handoff").exists() and "concept.unknown-record" in capsys.readouterr().out


def test_cli_writes_nothing_on_a_dependency_cycle(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    one = copy.deepcopy(make_front())
    one["needs"]["stage6"]["depends_on"] = ["C-0002"]
    (workspace / "concepts" / "c.md").write_text(text_of(one, BODY), encoding="utf-8")
    (workspace / "concepts" / "d.md").write_text(text_of(second_front(), SECOND_BODY), encoding="utf-8")
    assert run_handoff(workspace) == 1
    assert not (workspace / "handoff").exists() and "handoff.cycle" in capsys.readouterr().out
```

`tools/tests/test_proxies.py`:

```python
import math
from pathlib import Path

import pytest
from support import BODY, build_workspace, codes, concept, inputs_argv, make_front, text_of

from arrtools.cli import main
from arrtools.concepts import LABEL, Concept, RecordSet
from arrtools.inventory import CHARS_PER_TOKEN
from arrtools.proxies import compute_proxies, render_proxies, stack_leaks, tokens_of

RADARR = {"RQUA-001", "RQUA-002", "RQUA-003", "ENT-RQUA-001"}
SONARR = {"SQUA-001", "SQUA-002"}
RECORDS = RecordSet(records={i: {"id": i} for i in RADARR | SONARR}, by_repo={"radarr": RADARR, "sonarr": SONARR})


def series_only() -> Concept:
    front = make_front(id="C-0002", title="Release naming", applies_to=["series"], records=["SQUA-001"], variations=[], drift=[])
    front["needs"]["stage4"]["scenarios"] = []
    front["needs"]["stage5"]["decisions"] = []
    return concept(front, "# Release naming\n\nNames follow a template. [SQUA-001]\n", name="d.md")


def test_tokens_use_the_inventory_ratio() -> None:
    c = concept()
    assert tokens_of(c) == math.ceil(c.size_bytes / CHARS_PER_TOKEN)


def test_the_single_spec_is_compared_with_the_sum_of_its_projections() -> None:
    both, series = concept(), series_only()
    proxies, issues = compute_proxies([both, series], RECORDS)
    assert issues == [] and proxies is not None
    shared, only = tokens_of(both), tokens_of(series)
    assert proxies.single_tokens == shared + only
    assert proxies.projection_tokens == {"movie": shared, "series": shared + only}
    assert proxies.reuse_saving == pytest.approx(1 - (shared + only) / (2 * shared + only))
    assert (proxies.concepts, proxies.shared_concepts) == (2, 1)


def test_projection_gaps_name_the_records_a_kind_never_reaches() -> None:
    proxies, _ = compute_proxies([concept(), series_only()], RECORDS)
    assert proxies is not None and proxies.projection_gaps == {"movie": [], "series": ["SQUA-002"]}


def test_a_movie_only_concept_leaves_the_series_projection_empty_and_saves_nothing() -> None:
    proxies, _ = compute_proxies([concept(make_front(applies_to=["movie"]), BODY)], RECORDS)
    assert proxies is not None
    assert proxies.projection_gaps["series"] == ["SQUA-001", "SQUA-002"] and proxies.projection_gaps["movie"] == []
    assert proxies.reuse_saving == pytest.approx(0.0)


def test_citation_and_refutation_rates() -> None:
    evidence = {"cites_verified": False, "refuted_sample": 0.0, "oracle": "none"}
    unverified = concept(make_front(id="C-0003", evidence=evidence), BODY, name="e.md")
    proxies, _ = compute_proxies([concept(), unverified], RECORDS)
    assert proxies is not None
    assert proxies.cites_verified_rate == 0.5 and proxies.mean_refuted_sample == pytest.approx(0.1)


def test_the_citation_pass_rate_re_runs_the_cite_check_when_sources_are_given(tmp_path: Path) -> None:
    (tmp_path / "a.cs").write_text("class A {}\n", encoding="utf-8")
    cite = {"path": "a.cs", "start": 1, "end": 1, "quote": "class A {}"}
    records = {
        "RQUA-001": {"id": "RQUA-001", "cites": [cite]},
        "RQUA-002": {"id": "RQUA-002", "cites": [{**cite, "quote": "class B {}"}]},
        "RQUA-003": {"id": "RQUA-003", "cites": [{"path": "a.cs"}]},
        "ENT-RQUA-001": {"id": "ENT-RQUA-001"},
    }
    record_set = RecordSet(records, {"radarr": set(records), "sonarr": set()})
    proxies, _ = compute_proxies([concept()], record_set, {"radarr": tmp_path, "sonarr": tmp_path})
    assert proxies is not None and proxies.citations_checked == 3
    assert proxies.citation_pass_rate == pytest.approx(1 / 3)
    assert "33% of 3 records with cites" in render_proxies(proxies)


def test_the_citation_pass_rate_is_not_measured_without_sources() -> None:
    proxies, _ = compute_proxies([concept()], RECORDS)
    assert proxies is not None and proxies.citation_pass_rate is None and proxies.citations_checked == 0
    assert "not measured" in render_proxies(proxies)


def test_uncovered_records_and_open_drift_and_proposed_abstractions_are_counted() -> None:
    proposed = concept(make_front(abstraction="proposed"), BODY)
    proxies, _ = compute_proxies([proposed], RECORDS)
    assert proxies is not None
    assert (proxies.uncovered_records, proxies.open_drift, proxies.proposed_abstractions) == (1, 1, 1)


def test_stack_leakage_counts_prose_but_not_code_fences() -> None:
    leaky = concept(make_front(), BODY + "- Sent as POST to /api/rpc. [RQUA-001]\n")
    fenced = concept(make_front(), BODY + "\n```text\nPOST /api/rpc\n```\n")
    assert stack_leaks(leaky) >= 2 and stack_leaks(fenced) == 0 and stack_leaks(concept()) == 0
    proxies, _ = compute_proxies([leaky, concept(make_front(id="C-0002"), BODY, name="d.md")], RECORDS)
    assert proxies is not None and proxies.concepts_with_leaks == 1 and proxies.leaks == stack_leaks(leaky)


def test_no_records_or_no_concepts_is_an_error_not_a_clean_report() -> None:
    empty = RecordSet({}, {"radarr": set(), "sonarr": set()})
    proxies, issues = compute_proxies([concept()], empty)
    assert proxies is None and codes(issues) == ["proxies.no-records"]
    proxies, issues = compute_proxies([], RECORDS)
    assert proxies is None and codes(issues) == ["proxies.no-concepts"]


def test_the_report_carries_the_label_and_marks_every_figure_a_proxy() -> None:
    proxies, _ = compute_proxies([concept(), series_only()], RECORDS)
    assert proxies is not None
    text = render_proxies(proxies)
    assert LABEL in text
    rows = [line for line in text.splitlines() if line.startswith("| ")][2:]
    assert len(rows) == 12 and all("(proxy)" in row for row in rows)


@pytest.fixture
def workspace(tmp_path: Path) -> Path:
    return build_workspace(tmp_path)


def test_cli_writes_the_report(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    out = workspace / "proxies.md"
    assert main(["proxies", *inputs_argv(workspace), "--out", str(out)]) == 0
    assert LABEL in out.read_text(encoding="utf-8") and "1 concepts, 0 errors" in capsys.readouterr().out


def test_cli_rejects_a_half_given_source_option(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    out = workspace / "proxies.md"
    assert main(["proxies", *inputs_argv(workspace), "--source", f"radarr={workspace}", "--out", str(out)]) == 1
    assert not out.exists() and "args.invalid" in capsys.readouterr().out


def test_cli_writes_nothing_when_the_records_are_missing(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    for name in ("r", "s"):
        for path in (workspace / name).iterdir():
            path.unlink()
    out = workspace / "proxies.md"
    assert main(["proxies", *inputs_argv(workspace), "--out", str(out)]) == 1
    assert not out.exists() and "records.none" in capsys.readouterr().out


def test_cli_writes_nothing_when_the_spec_has_errors(workspace: Path) -> None:
    (workspace / "concepts" / "c.md").write_text(text_of(make_front(records=["RQUA-404"]), BODY), encoding="utf-8")
    out = workspace / "proxies.md"
    assert main(["proxies", *inputs_argv(workspace), "--out", str(out)]) == 1 and not out.exists()
```

`tools/tests/test_speckit.py`:

```python
from pathlib import Path

import pytest
from support import BODY, build_workspace, codes, concept, inputs_argv, make_front, text_of

from arrtools.cli import main
from arrtools.concepts import LABEL, Concept, RecordSet
from arrtools.speckit import claim_texts, export_speckit, render_spec, slugify

RECORDS = RecordSet(
    records={
        "ENT-RQUA-001": {"id": "ENT-RQUA-001", "name": "Quality profile", "summary": "A named set of acceptable qualities."},
        "RQUA-001": {"id": "RQUA-001"},
    },
    by_repo={"radarr": {"ENT-RQUA-001", "RQUA-001"}, "sonarr": set()},
)


def naming() -> Concept:
    front = make_front(id="C-0002", title="Release naming", applies_to=["series"], records=["SQUA-001"], variations=[], drift=[])
    front["needs"]["stage4"]["scenarios"] = []
    front["needs"]["stage5"]["decisions"] = []
    return concept(front, "# Release naming\n\nNames follow a template. [SQUA-001]\n", name="d.md")


@pytest.mark.parametrize(
    ("title", "slug"),
    [
        ("Quality profile evaluation", "quality-profile-evaluation"),
        ("  Rate-limits & back-pressure!  ", "rate-limits-back-pressure"),
        ("\N{LATIN SMALL LETTER E WITH ACUTE}\N{LATIN SMALL LETTER E WITH ACUTE}", "concept"),
        ("x" * 100, "x" * 40),
    ],
)
def test_slugify(title: str, slug: str) -> None:
    assert slugify(title) == slug


def test_claim_texts_are_the_cited_prose_lines_without_bullets_headings_or_fences() -> None:
    body = BODY + "\n> a quote\n| a | table |\n\n```text\nuncited [RQUA-001]\n```\n"
    assert claim_texts(concept(make_front(), body)) == [
        "A profile decides which releases are acceptable and when to upgrade. [RQUA-001, SQUA-001]",
        "A release at or above the cutoff stops upgrades. [RQUA-001]",
        "Movies also rank pre-release sources. [RQUA-002]",
    ]


def test_render_spec_follows_the_spec_kit_template_sections() -> None:
    text = render_spec(concept(), 1, RECORDS)
    assert text.startswith("# Feature Specification: Quality profile evaluation")
    assert "**Feature Branch**: `001-quality-profile-evaluation`" in text and LABEL in text
    for heading in (
        "## User Scenarios & Testing *(mandatory)*",
        "## Requirements *(mandatory)*",
        "### Functional Requirements",
        "### Key Entities",
        "## Success Criteria *(mandatory)*",
    ):
        assert heading in text


def test_render_spec_maps_scenarios_claims_variations_drift_and_entities() -> None:
    text = render_spec(concept(), 1, RECORDS)
    assert "1. **Given** a profile with a cutoff, **When** a release at the cutoff exists, **Then** no upgrade is sought" in text
    assert "- **FR-001**: A profile decides which releases are acceptable and when to upgrade. [RQUA-001, SQUA-001]" in text
    assert "- **FR-003**: Movies also rank pre-release sources. [RQUA-002]" in text
    assert "- **FR-004**: (movie variation) Movies add a pre-release source tier. [RQUA-002]" in text
    assert "- **FR-005**: [NEEDS CLARIFICATION: Keep cookie auth for both kinds?] Drift D-0001:" in text
    assert "(radarr [RQUA-003]; sonarr [])" in text
    assert "- **Quality profile**: A named set of acceptable qualities. [ENT-RQUA-001]" in text


def test_an_entity_record_without_a_name_falls_back_to_its_id() -> None:
    bare = RecordSet(records={"ENT-RQUA-001": {"id": "ENT-RQUA-001"}}, by_repo={"radarr": {"ENT-RQUA-001"}, "sonarr": set()})
    assert "- **ENT-RQUA-001**: no summary recorded [ENT-RQUA-001]" in render_spec(concept(), 1, bare)


def test_a_concept_without_scenarios_or_entities_says_so() -> None:
    text = render_spec(naming(), 2, RECORDS)
    assert "No scenarios were extracted for this concept (stage 4 gap)." in text
    assert "No entities are cited by this concept." in text


def test_export_writes_numbered_directories_in_concept_id_order(tmp_path: Path) -> None:
    written, issues = export_speckit([naming(), concept()], RECORDS, tmp_path / "speckit")
    assert issues == []
    assert [p.parent.name for p in written] == ["001-quality-profile-evaluation", "002-release-naming"]
    readme = (tmp_path / "speckit" / "README.md").read_text(encoding="utf-8")
    assert LABEL in readme and "sketch" in readme


def test_export_refuses_a_specs_directory_that_is_not_empty(tmp_path: Path) -> None:
    keep = tmp_path / "speckit" / "specs" / "001-old" / "spec.md"
    keep.parent.mkdir(parents=True)
    keep.write_text("an earlier export", encoding="utf-8")
    written, issues = export_speckit([concept()], RECORDS, tmp_path / "speckit")
    assert written == [] and codes(issues) == ["export.not-empty"]
    assert keep.read_text(encoding="utf-8") == "an earlier export"


@pytest.fixture
def workspace(tmp_path: Path) -> Path:
    return build_workspace(tmp_path)


def test_cli_exports_a_clean_spec(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    out = workspace / "speckit"
    assert main(["export-speckit", *inputs_argv(workspace), "--out", str(out)]) == 0
    assert (out / "specs" / "001-quality-profile-evaluation" / "spec.md").is_file()
    assert "1 concepts, 0 errors" in capsys.readouterr().out


def test_cli_exports_nothing_when_the_spec_has_errors(workspace: Path) -> None:
    (workspace / "concepts" / "c.md").write_text(text_of(make_front(records=["RQUA-404"]), BODY), encoding="utf-8")
    out = workspace / "speckit"
    assert main(["export-speckit", *inputs_argv(workspace), "--out", str(out)]) == 1 and not out.exists()
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_handoff.py tests/test_proxies.py tests/test_speckit.py -q`
Expected: FAIL at collection with `ModuleNotFoundError: No module named 'arrtools.handoff'` (and `proxies`, `speckit`).

- [ ] **Step 3: Implement**

`tools/src/arrtools/handoff.py`:

```python
"""Stage 4-6 handoff: what each skipped stage needs from the single spec, and where the spec falls short of it."""

import argparse
import uuid
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from rrtools.cli import _common, _emit, _log
from rrtools.issues import Issue, Severity

from arrtools.concepts import LABEL, Concept, add_input_arguments, errors_in, load_checked

STAGE4_FILE = "stage4-oracle.md"
STAGE5_FILE = "stage5-target.md"
STAGE6_FILE = "stage6-build.md"

STAGE4_NEEDS = (
    "the original, built and runnable from its pinned source snapshot, one build per codebase",
    "the fixtures listed under each concept",
    "the external systems listed under each concept, reachable or stubbed",
    "one recorded observation per scenario, replacing its `then` claim, which is only a reading of the code",
)
STAGE5_NEEDS = (
    "an answer to every open decision below, recorded against its D-id",
    "a ruling on every proposed abstraction",
    "the target stack's answer for each stack capability below",
)
STAGE6_NEEDS = (
    "the stage 5 decisions",
    "the build order below, dependencies first",
    "the stage 4 observations as acceptance tests",
)


@dataclass(frozen=True)
class Handoff:
    documents: dict[str, str]
    issues: list[Issue]


def _head(title: str, purpose: str, needs: Sequence[str]) -> list[str]:
    numbered = [f"{n}. {need}" for n, need in enumerate(needs, start=1)]
    return [f"# {title}", "", f"> {LABEL}. Generated from the concept documents; do not edit by hand.", "", purpose, "",
            "It needs:", "", *numbered, ""]


def cell(text: str) -> str:
    return text.replace("|", "\\|")


def _report(code: str, message: str, concept_id: str) -> Issue:
    return Issue(code, message, rule_id=concept_id, severity=Severity.REPORT)


def topological_order(concepts: Sequence[Concept]) -> tuple[list[str], list[Issue]]:
    ids = {c.data["id"] for c in concepts}
    waiting = {c.data["id"]: {d for d in c.data["needs"]["stage6"]["depends_on"] if d in ids} for c in concepts}
    order: list[str] = []
    while waiting:
        ready = sorted(cid for cid, deps in waiting.items() if not deps)
        if not ready:
            members = ", ".join(sorted(waiting))
            return order, [Issue("handoff.cycle", f"concepts in or behind a dependency cycle: {members}")]
        for cid in ready:
            del waiting[cid]
        for deps in waiting.values():
            deps.difference_update(ready)
        order += ready
    return order, []


def render_stage4(concepts: Sequence[Concept]) -> tuple[str, list[Issue]]:
    purpose = "Stage 4 observes the original running, so the target can be judged against behaviour and not against this reading of the code."
    total = sum(len(c.data["needs"]["stage4"]["scenarios"]) for c in concepts)
    lines = _head("Stage 4: oracle", purpose, STAGE4_NEEDS)
    lines += [f"Scenarios: {total}. Observed: 0 (no oracle was run).", ""]
    issues: list[Issue] = []
    for concept in concepts:
        cid, need = concept.data["id"], concept.data["needs"]["stage4"]
        lines += [f"## {cid} {concept.data['title']}", ""]
        if not need["scenarios"]:
            lines += ["GAP: no scenarios; nothing to observe for this concept.", ""]
            issues.append(_report("handoff.no-scenarios", f"{cid} has no stage 4 scenarios", cid))
        for s in need["scenarios"]:
            lines += [f"### {s['id']} (records: {', '.join(s['records'])})", "", f"- given: {s['given']}",
                      f"- when: {s['when']}", f"- then: {s['then']}", ""]
        extras = [f"- fixture: {f}" for f in need["fixtures"]] + [f"- external: {e}" for e in need["external"]]
        lines += [*extras, ""] if extras else []
    return "\n".join(lines) + "\n", issues


def sides_text(item: dict[str, Any]) -> str:
    sides = item["sides"]
    return f"radarr [{', '.join(sides['radarr'])}]; sonarr [{', '.join(sides['sonarr'])}]"


def render_stage5(concepts: Sequence[Concept]) -> tuple[str, list[Issue]]:
    purpose = "Stage 5 chooses the target stack and settles what this spec leaves open. Nothing here presumes a transport, framework or storage engine."
    issues: list[Issue] = []
    open_items: list[str] = []
    proposed: list[str] = []
    abstractions: list[str] = []
    capabilities: dict[str, list[str]] = {}
    for concept in concepts:
        cid = concept.data["id"]
        for item in concept.data["drift"]:
            detail = f"{item['question']} Drift: {item['summary']} {sides_text(item)}"
            if item["verdict"] == "decide":
                open_items.append(f"- {item['id']} ({cid}): {detail}")
                issues.append(_report("handoff.decision-open", f"{item['id']} in {cid} awaits a decision", cid))
            else:
                proposed.append(f"- {item['id']} ({cid}, verdict {item['verdict']}): {detail}")
        if concept.data["abstraction"] == "proposed":
            abstractions.append(f"- {cid} {concept.data['title']}")
        for capability in concept.data["needs"]["stage5"]["stack_capabilities"]:
            capabilities.setdefault(capability, []).append(cid)
    if not capabilities:
        issues.append(Issue("handoff.no-stack-capabilities", "no concept names a stack capability", severity=Severity.REPORT))
    lines = _head("Stage 5: target", purpose, STAGE5_NEEDS)
    sections = (
        ("## Open decisions", open_items),
        ("## Proposed resolutions (the extractor's default; the author confirms each)", proposed),
        ("## Proposed abstractions", abstractions),
        ("## Stack capabilities", [f"- {name}: {', '.join(ids)}" for name, ids in sorted(capabilities.items())]),
    )
    for heading, items in sections:
        lines += [heading, "", *(items or ["None."]), ""]
    return "\n".join(lines) + "\n", issues


def render_stage6(concepts: Sequence[Concept]) -> tuple[str, list[Issue]]:
    purpose = (
        "Stage 6 builds the target concept by concept. A concept is done when every scenario under its id in the stage 4 "
        "document passes and every entity it cites is implemented. Sizes are the extractor's estimates: proxies, not measurements."
    )
    order, issues = topological_order(concepts)
    by_id = {c.data["id"]: c for c in concepts}
    lines = _head("Stage 6: build", purpose, STAGE6_NEEDS)
    lines += ["| order | concept | title | depends on | applies to | size (proxy) |", "| --- | --- | --- | --- | --- | --- |"]
    total = 0
    for number, cid in enumerate(order, start=1):
        data = by_id[cid].data
        size, deps = data["needs"]["stage6"]["size_proxy"], data["needs"]["stage6"]["depends_on"]
        total += size
        if size == 0:
            issues.append(_report("handoff.no-size", f"{cid} has no size estimate", cid))
        cells = [str(number), cid, cell(data["title"]), ", ".join(deps) or "-", ", ".join(data["applies_to"]), str(size)]
        lines.append("| " + " | ".join(cells) + " |")
    lines += ["", f"Total size (proxy): {total}", ""]
    return "\n".join(lines) + "\n", issues


def build_handoff(concepts: Sequence[Concept]) -> Handoff:
    ordered = sorted(concepts, key=lambda c: c.data["id"])
    documents: dict[str, str] = {}
    issues: list[Issue] = []
    for name, render in ((STAGE4_FILE, render_stage4), (STAGE5_FILE, render_stage5), (STAGE6_FILE, render_stage6)):
        text, found = render(ordered)
        documents[name] = text
        issues += found
    return Handoff(documents, issues)


def write_handoff(handoff: Handoff, out_dir: Path) -> list[Issue]:
    try:
        out_dir.mkdir(parents=True, exist_ok=True)
        for name, text in handoff.documents.items():
            (out_dir / name).write_text(text, encoding="utf-8")
    except OSError as exc:
        return [Issue("io.write", f"cannot write handoff documents to {out_dir}: {exc}")]
    return []


def _handoff(args: argparse.Namespace) -> int:
    run_id = uuid.uuid4().hex[:8]
    _log(run_id, "handoff.start", concepts=args.concepts, out=args.out)
    concepts, _, issues = load_checked(args.concepts, args.records)
    if not errors_in(issues):
        built = build_handoff(concepts)
        issues += built.issues
        if not errors_in(built.issues):
            issues += write_handoff(built, args.out)
    return _emit(run_id, "handoff", args.format, len(concepts), "concepts", issues, args.limit)


def register(sub: Any) -> None:
    parser = sub.add_parser("handoff", help="write the stage 4, 5 and 6 needs documents")
    add_input_arguments(parser)
    parser.add_argument("--out", type=Path, required=True, help="directory for the three stage documents")
    _common(parser)
    parser.set_defaults(handler=_handoff)
```

`tools/src/arrtools/proxies.py`:

```python
"""Proxy measures of the single spec. Every figure is a stand-in for something not measured; none is a result."""

import argparse
import math
import uuid
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from rrtools.citations import check_cites
from rrtools.cli import _common, _emit, _log
from rrtools.domain_lint import STACK_PATTERNS
from rrtools.issues import Issue

from arrtools.concepts import (
    LABEL,
    Concept,
    RecordSet,
    add_input_arguments,
    errors_in,
    load_checked,
    parse_repo_args,
    referenced_ids,
    unfenced_lines,
)
from arrtools.inventory import CHARS_PER_TOKEN

KIND_REPO = {"movie": "radarr", "series": "sonarr"}


@dataclass(frozen=True)
class Proxies:
    concepts: int
    shared_concepts: int
    records: int
    uncovered_records: int
    single_tokens: int
    projection_tokens: dict[str, int]
    reuse_saving: float | None
    projection_gaps: dict[str, list[str]]
    citation_pass_rate: float | None
    citations_checked: int
    cites_verified_rate: float
    mean_refuted_sample: float
    concepts_with_leaks: int
    leaks: int
    open_drift: int
    proposed_abstractions: int


def tokens_of(concept: Concept) -> int:
    return math.ceil(concept.size_bytes / CHARS_PER_TOKEN)


def _texts(concept: Concept) -> list[str]:
    data = concept.data
    texts = [data["title"], *(v["summary"] for v in data["variations"])]
    texts += [part for item in data["drift"] for part in (item["summary"], item["question"])]
    return texts + [line for _, line in unfenced_lines(concept)]


def stack_leaks(concept: Concept) -> int:
    return sum(len(pattern.findall(text)) for text in _texts(concept) for _, pattern in STACK_PATTERNS)


def _cited(concepts: Sequence[Concept]) -> set[str]:
    return set().union(*(referenced_ids(c) for c in concepts))


def citation_pass_rate(record_set: RecordSet, sources: Mapping[str, Path]) -> tuple[float | None, int]:
    checked = passed = 0
    for repo, root in sources.items():
        for record_id in sorted(record_set.by_repo.get(repo, set())):
            record = record_set.records[record_id]
            if not record.get("cites"):
                continue
            checked += 1
            try:
                passed += not check_cites(record, root)
            except (KeyError, TypeError):  # a malformed cite is a failure here; verify-citations reports the detail
                pass
    return (passed / checked if checked else None), checked


def compute_proxies(
    concepts: Sequence[Concept], record_set: RecordSet, sources: Mapping[str, Path] | None = None
) -> tuple[Proxies | None, list[Issue]]:
    if not concepts:
        return None, [Issue("proxies.no-concepts", "no concepts to measure")]
    if not record_set.records:
        return None, [Issue("proxies.no-records", "no records: every ratio would be vacuous")]
    projection = {k: sum(tokens_of(c) for c in concepts if k in c.data["applies_to"]) for k in KIND_REPO}
    total = sum(projection.values())
    single = sum(tokens_of(c) for c in concepts)
    gaps = {
        kind: sorted(record_set.by_repo.get(repo, set()) - _cited([c for c in concepts if kind in c.data["applies_to"]]))
        for kind, repo in KIND_REPO.items()
    }
    leaks = [stack_leaks(c) for c in concepts]
    drift = [item for c in concepts for item in c.data["drift"]]
    pass_rate, checked = citation_pass_rate(record_set, sources) if sources else (None, 0)
    return Proxies(
        concepts=len(concepts),
        shared_concepts=sum(1 for c in concepts if len(c.data["applies_to"]) == len(KIND_REPO)),
        records=len(record_set.records),
        uncovered_records=len(set(record_set.records) - _cited(concepts)),
        single_tokens=single,
        projection_tokens=projection,
        reuse_saving=None if total == 0 else 1 - single / total,
        projection_gaps=gaps,
        citation_pass_rate=pass_rate,
        citations_checked=checked,
        cites_verified_rate=sum(1 for c in concepts if c.data["evidence"]["cites_verified"]) / len(concepts),
        mean_refuted_sample=sum(c.data["evidence"]["refuted_sample"] for c in concepts) / len(concepts),
        concepts_with_leaks=sum(1 for n in leaks if n),
        leaks=sum(leaks),
        open_drift=sum(1 for item in drift if item["verdict"] == "decide"),
        proposed_abstractions=sum(1 for c in concepts if c.data["abstraction"] == "proposed"),
    ), []


def render_proxies(p: Proxies) -> str:
    saving = "n/a" if p.reuse_saving is None else f"{p.reuse_saving:.1%}"
    movie, series = p.projection_tokens["movie"], p.projection_tokens["series"]
    if p.citation_pass_rate is None:
        citations = "not measured (no --source given, or no record has cites)"
    else:
        citations = f"{p.citation_pass_rate:.0%} of {p.citations_checked} records with cites"
    rows = [
        ("Concepts (proxy)", f"{p.concepts}, of which {p.shared_concepts} apply to both kinds", "breadth of the single spec"),
        ("Single spec, tokens to read (proxy)", str(p.single_tokens), "cost of one implementer reading the spec once"),
        ("Per-kind projections, tokens (proxy)", f"movie {movie} + series {series} = {movie + series}",
         "stand-in for reading two specs in sequence"),
        ("Reuse saving (proxy)", saving, "1 - single / sum of projections"),
        ("Projection gaps (proxy)", f"movie {len(p.projection_gaps['movie'])}, series {len(p.projection_gaps['series'])}",
         "records a kind's projection never reaches"),
        ("Uncovered records (proxy)", f"{p.uncovered_records} of {p.records}", "records no concept cites"),
        ("Record citation pass rate (proxy)", citations, "a re-run of the cite check; `verify-citations` stays the gate"),
        ("Concepts claiming verified cites (proxy)", f"{p.cites_verified_rate:.0%}", "a self-reported front-matter flag"),
        ("Mean refuted sample (proxy)", f"{p.mean_refuted_sample:.0%}", "share of claims put to the second vendor"),
        ("Stack leakage (proxy)", f"{p.leaks} hits in {p.concepts_with_leaks} concepts", "stack terms in the prose"),
        ("Open drift items (proxy)", str(p.open_drift), "decisions the author still owes"),
        ("Proposed abstractions (proxy)", str(p.proposed_abstractions), "abstractions awaiting the author"),
    ]
    lines = ["# Proxy report", "", f"> {LABEL}. Every figure below is a proxy.", "",
             "| measure | value | stands in for |", "| --- | --- | --- |"]
    lines += [f"| {name} | {value} | {meaning} |" for name, value, meaning in rows]
    for kind, ids in p.projection_gaps.items():
        if ids:
            lines += ["", f"Projection gap, {kind}: {', '.join(ids[:20])}" + (" ..." if len(ids) > 20 else "")]
    lines += [
        "",
        "Not claimed: a projection counts whole concept documents, so it is the single spec filtered to one kind, not a",
        "spec extracted from that codebase alone; the saving is therefore a reading-cost proxy and says nothing about",
        "build effort until stage 6 runs. No implementation was timed and no oracle was run.",
        "",
    ]
    return "\n".join(lines)


def _proxies(args: argparse.Namespace) -> int:
    run_id = uuid.uuid4().hex[:8]
    _log(run_id, "proxies.start", concepts=args.concepts, out=args.out)
    concepts, record_set, issues = load_checked(args.concepts, args.records)
    sources: dict[str, Path] | None = None
    if args.source:
        sources, problems = parse_repo_args(args.source, "--source")
        issues += problems
    if not errors_in(issues):
        proxies, found = compute_proxies(concepts, record_set, sources)
        issues += found
        if proxies is not None:
            try:
                args.out.parent.mkdir(parents=True, exist_ok=True)
                args.out.write_text(render_proxies(proxies), encoding="utf-8")
            except OSError as exc:
                issues.append(Issue("io.write", f"cannot write {args.out}: {exc}"))
    return _emit(run_id, "proxies", args.format, len(concepts), "concepts", issues, args.limit)


def register(sub: Any) -> None:
    parser = sub.add_parser("proxies", help="write the proxy report for the single spec")
    add_input_arguments(parser)
    parser.add_argument("--out", type=Path, required=True, help="markdown report to write")
    parser.add_argument("--source", action="append", default=[], help="radarr=DIR and sonarr=DIR snapshot roots; enables the citation pass rate")
    _common(parser)
    parser.set_defaults(handler=_proxies)
```

`tools/src/arrtools/speckit.py`:

```python
"""Export concepts as spec-kit feature specs. A sketch of the mapping: `specify` was not run on the result."""

import argparse
import re
import uuid
from collections.abc import Sequence
from pathlib import Path
from typing import Any

from rrtools.cli import _common, _emit, _log
from rrtools.issues import Issue

from arrtools.concepts import (
    LABEL,
    SKIP_PREFIXES,
    Concept,
    RecordSet,
    add_input_arguments,
    errors_in,
    load_checked,
    referenced_ids,
    unfenced_lines,
)

MAX_SLUG_CHARS = 40
BULLET = re.compile(r"^(?:[-*]|\d+\.)\s+")

README = f"""# spec-kit export

> {LABEL}.

One directory per concept under `specs/`, numbered in concept-id order. Each `spec.md` follows the sections of
spec-kit's `spec-template.md`: acceptance scenarios from the concept's stage 4 scenarios, `FR-###` lines from its cited
claims, variations and drift items (drift becomes `[NEEDS CLARIFICATION]`), and key entities from the entity records it
cites. This is a sketch of the mapping: `specify` was not run on it and the files were not checked against any
spec-kit validator.
"""


def slugify(title: str) -> str:
    slug = re.sub(r"[^a-z0-9]+", "-", title.lower()).strip("-")[:MAX_SLUG_CHARS].strip("-")
    return slug or "concept"


def claim_texts(concept: Concept) -> list[str]:
    lines = (line for _, line in unfenced_lines(concept) if line and not line.startswith(SKIP_PREFIXES))
    return [BULLET.sub("", line) for line in lines]


def _drift_line(item: dict[str, Any]) -> str:
    sides = item["sides"]
    where = f"radarr [{', '.join(sides['radarr'])}]; sonarr [{', '.join(sides['sonarr'])}]"
    return f"[NEEDS CLARIFICATION: {item['question']}] Drift {item['id']}: {item['summary']} ({where})"


def _entity_line(entity_id: str, record: dict[str, Any]) -> str:
    return f"- **{record.get('name', entity_id)}**: {record.get('summary', 'no summary recorded')} [{entity_id}]"


def render_spec(concept: Concept, number: int, record_set: RecordSet) -> str:
    data = concept.data
    branch = f"{number:03d}-{slugify(data['title'])}"
    lines = [
        f"# Feature Specification: {data['title']}",
        "",
        f"**Feature Branch**: `{branch}`  ",
        "**Status**: Draft  ",
        f"**Input**: concept {data['id']}, applies to {', '.join(data['applies_to'])}. {LABEL}.",
        "",
        "## User Scenarios & Testing *(mandatory)*",
        "",
    ]
    scenarios = data["needs"]["stage4"]["scenarios"]
    if scenarios:
        lines += [f"### User Story 1 - {data['title']} (Priority: P1)", "", "**Acceptance Scenarios**:", ""]
        for n, s in enumerate(scenarios, start=1):
            lines.append(
                f"{n}. **Given** {s['given']}, **When** {s['when']}, **Then** {s['then']} ({s['id']}; {', '.join(s['records'])})"
            )
    else:
        lines.append("No scenarios were extracted for this concept (stage 4 gap).")
    requirements = claim_texts(concept)
    requirements += [f"({v['media_kind']} variation) {v['summary']} [{', '.join(v['records'])}]" for v in data["variations"]]
    requirements += [_drift_line(item) for item in data["drift"]]
    lines += ["", "## Requirements *(mandatory)*", "", "### Functional Requirements", ""]
    lines += [f"- **FR-{n:03d}**: {text}" for n, text in enumerate(requirements, start=1)]
    entity_ids = sorted(i for i in referenced_ids(concept) if i.startswith("ENT-") and i in record_set.records)
    lines += ["", "### Key Entities *(include if feature involves data)*", ""]
    if entity_ids:
        lines += [_entity_line(i, record_set.records[i]) for i in entity_ids]
    else:
        lines.append("No entities are cited by this concept.")
    lines += [
        "",
        "## Success Criteria *(mandatory)*",
        "",
        "- **SC-001**: Every acceptance scenario above holds in the target build. Not yet measured: no oracle exists (stage 4 skipped).",
        "",
    ]
    return "\n".join(lines)


def export_speckit(concepts: Sequence[Concept], record_set: RecordSet, out_dir: Path) -> tuple[list[Path], list[Issue]]:
    specs = out_dir / "specs"
    if specs.is_dir() and any(specs.iterdir()):
        return [], [Issue("export.not-empty", f"{specs} is not empty; remove it or choose another --out")]
    written: list[Path] = []
    try:
        for number, concept in enumerate(sorted(concepts, key=lambda c: c.data["id"]), start=1):
            target = specs / f"{number:03d}-{slugify(concept.data['title'])}" / "spec.md"
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(render_spec(concept, number, record_set), encoding="utf-8")
            written.append(target)
        (out_dir / "README.md").write_text(README, encoding="utf-8")
    except OSError as exc:
        return written, [Issue("io.write", f"cannot write under {out_dir}: {exc}")]
    return written, []


def _export(args: argparse.Namespace) -> int:
    run_id = uuid.uuid4().hex[:8]
    _log(run_id, "export.start", concepts=args.concepts, out=args.out)
    concepts, record_set, issues = load_checked(args.concepts, args.records)
    if not errors_in(issues):
        _, found = export_speckit(concepts, record_set, args.out)
        issues += found
    return _emit(run_id, "export", args.format, len(concepts), "concepts", issues, args.limit)


def register(sub: Any) -> None:
    parser = sub.add_parser("export-speckit", help="write one spec-kit feature spec per concept")
    add_input_arguments(parser)
    parser.add_argument("--out", type=Path, required=True, help="directory to export into")
    _common(parser)
    parser.set_defaults(handler=_export)
```

In `tools/src/arrtools/cli.py` replace

```python
from arrtools import concepts, config, entities, inventory, pairing, plan

COMMANDS = (concepts, config, entities, inventory, pairing, plan)
```

with

```python
from arrtools import concepts, config, entities, handoff, inventory, pairing, plan, proxies, speckit

COMMANDS = (concepts, config, entities, handoff, inventory, pairing, plan, proxies, speckit)
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd tools && grep -nP '[^\x00-\x7F]' src/arrtools/*.py tests/*.py; uv run pytest -q`
Expected: no grep output; all tests pass (`tests/test_handoff.py` has 14 tests, `tests/test_proxies.py` 15, `tests/test_speckit.py` 13). `tokens_of` and the slug limit are the only places a number is written; if `test_the_report_carries_the_label...` fails on `len(rows) == 12`, the table gained or lost a row: the report has 12.

- [ ] **Step 5: Commit**

```bash
git add tools
git commit -m "feat(tools): add stage 4-6 handoff documents, proxy report and spec-kit export" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 11: Generated views (index and drift)

**Files:**
- Create: `tools/src/arrtools/views.py`, `tools/tests/test_views.py`
- Modify: `tools/src/arrtools/cli.py` (register `views`)

**Interfaces:**
- Consumes: `Concept`, `LABEL`, `add_input_arguments`, `errors_in`, `load_checked`, `referenced_ids` (Task 9); `cell`, `sides_text` (Task 10, `arrtools.handoff`); `Issue`, `Severity`; `_common`, `_emit`, `_log`.
- Produces `arrtools.views`: `render_index(concepts) -> str`; `render_drift(concepts) -> tuple[str, list[Issue]]`; `write_views(concepts, out_dir) -> list[Issue]`; constants `INDEX_FILE = "index.md"`, `DRIFT_FILE = "drift.md"`, `VERDICT_ORDER = ("decide", "change", "keep", "discard")`; `register(sub)`. Issue codes: `views.no-drift` (REPORT), `io.write`.
- Produces CLI: `arrtools views --concepts DIR --records radarr=DIR --records sonarr=DIR --out DIR`. Like `handoff`, it runs `load_checked` first and writes nothing if that reports any ERROR. In the workspace the output directory is `spec/`, beside `spec/concepts/`.
- Semantics: `index.md` has one row per concept in id order (id, title, tier, applies to, distinct record ids cited, variation count, drift count, abstraction). `drift.md` lists every drift item grouped by verdict in `VERDICT_ORDER`, each naming both sides and the question; a spec with no drift item at all gets a `views.no-drift` report (two codebases rarely agree everywhere, so an empty drift view deserves a second look) and the line "No drift items recorded.".

- [ ] **Step 1: Write the failing tests**

`tools/tests/test_views.py`:

```python
from pathlib import Path

import pytest
from rrtools.issues import Severity
from support import BODY, build_workspace, codes, first, inputs_argv, make_front, second, text_of

from arrtools.cli import main
from arrtools.concepts import LABEL
from arrtools.views import DRIFT_FILE, INDEX_FILE, render_drift, render_index, write_views


def test_the_index_has_one_row_per_concept_in_id_order_whatever_the_input_order() -> None:
    text = render_index([second(), first()])
    assert LABEL in text and "2 concepts." in text
    assert text.index("| C-0001 |") < text.index("| C-0002 |")
    assert "| C-0001 | Quality profile evaluation | capability | movie, series | 5 | 1 | 1 | proposed |" in text
    assert "| C-0002 | Release naming | capability | series | 1 | 0 | 1 | none |" in text


def test_a_pipe_in_a_title_does_not_break_the_table() -> None:
    odd = first()
    odd.data["title"] = "Rank | order"
    assert "| Rank \\| order |" in render_index([odd])


def test_drift_is_grouped_by_verdict_and_names_both_sides() -> None:
    text, issues = render_drift([second(), first()])
    assert issues == [] and LABEL in text
    assert text.index("## decide (1)") < text.index("## keep (1)")
    assert (
        "- D-0001 (C-0001): Radarr carries cookie auth for indexers; Sonarr does not. "
        "radarr [RQUA-003]; sonarr []. Question: Keep cookie auth for both kinds?"
    ) in text
    assert "- D-0002 (C-0002): Sonarr pads episode numbers; Radarr has none. radarr []; sonarr [SQUA-001]." in text
    assert "## change" not in text and "## discard" not in text


def test_a_spec_without_any_drift_item_is_reported_not_silently_clean() -> None:
    bare = first()
    bare.data["drift"] = []
    text, issues = render_drift([bare])
    assert "No drift items recorded." in text
    assert [(i.code, i.severity) for i in issues] == [("views.no-drift", Severity.REPORT)]


def test_write_views_writes_both_files(tmp_path: Path) -> None:
    assert write_views([first(), second()], tmp_path / "spec") == []
    assert sorted(p.name for p in (tmp_path / "spec").iterdir()) == [DRIFT_FILE, INDEX_FILE]


def test_write_views_reports_an_unwritable_target(tmp_path: Path) -> None:
    blocker = tmp_path / "spec"
    blocker.write_text("a file where a directory belongs", encoding="utf-8")
    assert codes(write_views([first()], blocker)) == ["io.write"]


@pytest.fixture
def workspace(tmp_path: Path) -> Path:
    return build_workspace(tmp_path)


def test_cli_writes_the_views_for_a_clean_spec(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    assert main(["views", *inputs_argv(workspace), "--out", str(workspace / "spec")]) == 0
    assert "C-0001" in (workspace / "spec" / INDEX_FILE).read_text(encoding="utf-8")
    assert "1 concepts, 0 errors" in capsys.readouterr().out


def test_cli_writes_nothing_when_the_spec_has_errors(workspace: Path) -> None:
    (workspace / "concepts" / "c.md").write_text(text_of(make_front(records=["RQUA-404"]), BODY), encoding="utf-8")
    assert main(["views", *inputs_argv(workspace), "--out", str(workspace / "spec")]) == 1
    assert not (workspace / "spec").exists()
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_views.py -q`
Expected: FAIL at collection with `ModuleNotFoundError: No module named 'arrtools.views'`.

- [ ] **Step 3: Implement**

`tools/src/arrtools/views.py`:

```python
"""Generated views of the single spec: index.md (what exists) and drift.md (what differs between the codebases)."""

import argparse
import uuid
from collections.abc import Sequence
from pathlib import Path
from typing import Any

from rrtools.cli import _common, _emit, _log
from rrtools.issues import Issue, Severity

from arrtools.concepts import LABEL, Concept, add_input_arguments, errors_in, load_checked, referenced_ids
from arrtools.handoff import cell, sides_text

INDEX_FILE = "index.md"
DRIFT_FILE = "drift.md"
VERDICT_ORDER = ("decide", "change", "keep", "discard")


def _by_id(concepts: Sequence[Concept]) -> list[Concept]:
    return sorted(concepts, key=lambda c: c.data["id"])


def render_index(concepts: Sequence[Concept]) -> str:
    lines = [
        "# Concept index",
        "",
        f"> {LABEL}. Generated from the concept documents; do not edit by hand.",
        "",
        f"{len(concepts)} concepts.",
        "",
        "| id | title | tier | applies to | records | variations | drift | abstraction |",
        "| --- | --- | --- | --- | --- | --- | --- | --- |",
    ]
    for concept in _by_id(concepts):
        data = concept.data
        cells = [data["id"], cell(data["title"]), data["tier"], ", ".join(data["applies_to"]),
                 str(len(referenced_ids(concept))), str(len(data["variations"])), str(len(data["drift"])), data["abstraction"]]
        lines.append("| " + " | ".join(cells) + " |")
    return "\n".join(lines) + "\n"


def render_drift(concepts: Sequence[Concept]) -> tuple[str, list[Issue]]:
    items = [(c.data["id"], item) for c in _by_id(concepts) for item in c.data["drift"]]
    lines = ["# Drift", "", f"> {LABEL}. Generated from the concept documents; do not edit by hand.", "",
             "Drift is a difference not driven by media kind. Each item names both sides; none is kept silently.", ""]
    issues: list[Issue] = []
    if not items:
        message = "no drift items: the codebases agree everywhere, or drift was not looked for"
        issues.append(Issue("views.no-drift", message, severity=Severity.REPORT))
        lines += ["No drift items recorded.", ""]
    for verdict in VERDICT_ORDER:
        chosen = [(cid, item) for cid, item in items if item["verdict"] == verdict]
        if chosen:
            lines += [f"## {verdict} ({len(chosen)})", ""]
            lines += [f"- {i['id']} ({cid}): {i['summary']} {sides_text(i)}. Question: {i['question']}" for cid, i in chosen]
            lines.append("")
    return "\n".join(lines) + "\n", issues


def write_views(concepts: Sequence[Concept], out_dir: Path) -> list[Issue]:
    drift, issues = render_drift(concepts)
    try:
        out_dir.mkdir(parents=True, exist_ok=True)
        (out_dir / INDEX_FILE).write_text(render_index(concepts), encoding="utf-8")
        (out_dir / DRIFT_FILE).write_text(drift, encoding="utf-8")
    except OSError as exc:
        issues.append(Issue("io.write", f"cannot write views to {out_dir}: {exc}"))
    return issues


def _views(args: argparse.Namespace) -> int:
    run_id = uuid.uuid4().hex[:8]
    _log(run_id, "views.start", concepts=args.concepts, out=args.out)
    concepts, _, issues = load_checked(args.concepts, args.records)
    if not errors_in(issues):
        issues += write_views(concepts, args.out)
    return _emit(run_id, "views", args.format, len(concepts), "concepts", issues, args.limit)


def register(sub: Any) -> None:
    parser = sub.add_parser("views", help="write the generated index and drift views")
    add_input_arguments(parser)
    parser.add_argument("--out", type=Path, required=True, help="directory for index.md and drift.md, e.g. spec/")
    _common(parser)
    parser.set_defaults(handler=_views)
```

In `tools/src/arrtools/cli.py` replace

```python
from arrtools import concepts, config, entities, handoff, inventory, pairing, plan, proxies, speckit

COMMANDS = (concepts, config, entities, handoff, inventory, pairing, plan, proxies, speckit)
```

with

```python
from arrtools import concepts, config, entities, handoff, inventory, pairing, plan, proxies, speckit, views

COMMANDS = (concepts, config, entities, handoff, inventory, pairing, plan, proxies, speckit, views)
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd tools && grep -nP '[^\x00-\x7F]' src/arrtools/*.py tests/*.py; uv run pytest -q`
Expected: no grep output; all tests pass (`tests/test_views.py` has 8 tests).

- [ ] **Step 5: Commit**

```bash
git add tools
git commit -m "feat(tools): add generated concept index and drift views" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 12: End-to-end test on synthetic trees

**Files:**
- Create: `tools/tests/test_pipeline_e2e.py`

**Interfaces:**
- Consumes everything above through its public surfaces: the `arrtools` commands `pair`, `plan-calls`, `verify-entities`, `check-concepts`, `handoff`, `proxies`, `export-speckit`, `views`; the library calls `read_pairs_tsv`, `extraction_units`, `in_scope`, `load_config`, `Budget`, `run_with_repair`, `FakeRunner`; and, unchanged, `rrtools verify-citations`, `validate_record`, `check_cites`, `check_record`.
- Produces nothing for later tasks. It is the proof that the parts fit: the model is the only fake, every checker is real.
- Layout the test builds under `tmp_path`: `source/radarr` and `source/sonarr` (synthetic snapshots), `run.toml` (caps sets `test`: 5 file calls and 2 directory calls; `small`: 2 and 2), `extract/pairs.tsv`, `extract/scope.txt`, `extract/{radarr,sonarr}/records/{quality,entities}.jsonl`, `spec/concepts/*.md`.
- The synthetic trees: `src/Core/Qualities/QualityProfile.cs` (same after name normalisation), `src/Core/Qualities/CutoffRule.cs` (near: one differing line), `src/Core/Movies/Movie.cs` (Radarr only), `src/Core/Series/Series.cs` (Sonarr only), `src/Core/Notifications/Notifier.cs` (same, out of scope). Scope: `src/Core/Qualities`. Expected plan: 3 file calls (QualityProfile 1, CutoffRule 2), 2 directory calls (1 scope directory + 1 reconciliation).

- [ ] **Step 1: Write the test**

`tools/tests/test_pipeline_e2e.py`:

```python
"""End to end on tiny synthetic trees. Every stage's real checker runs; the model is the only fake."""

import json
from collections.abc import Callable, Sequence
from pathlib import Path
from typing import Any

import pytest
from rrtools.citations import check_cites
from rrtools.cli import main as rrtools_main
from rrtools.consistency import check_record
from rrtools.issues import Issue
from rrtools.schema import validate_record
from support import make_front, text_of

from arrtools.cli import main
from arrtools.concepts import LABEL
from arrtools.config import Caps, load_config
from arrtools.orchestrate import Budget, run_with_repair
from arrtools.pairing import PairClass, read_pairs_tsv
from arrtools.plan import Unit, extraction_units, in_scope
from arrtools.runner import FakeRunner, RunRequest, RunResult

Q = "src/Core/Qualities"
SCOPE = [Q]

PROFILE = "public class RadarrQualityProfile\n{\n    public int Cutoff { get; set; }\n    public bool UpgradeAllowed { get; set; }\n}\n"
RULE_R = "public bool IsUpgrade(int current, int candidate)\n{\n    return candidate > current;\n}\npublic bool PrefersPreRelease { get; set; }\n"
RULE_S = RULE_R.replace("PrefersPreRelease", "PrefersProper")
MOVIE = "public class Movie\n{\n    public int Year { get; set; }\n}\n"
SERIES = "public class Series\n{\n    public int Seasons { get; set; }\n}\n"
NOTIFIER = "public class RadarrNotifier\n{\n}\n"

RUN_TOML = """
[tiers.file]
runner = "codex"
model = "gpt-6-luna"
[tiers.directory]
runner = "codex"
model = "gpt-6-astra"
[tiers.refute_file]
runner = "claude"
model = "haiku"
[tiers.refute_directory]
runner = "claude"
model = "opus"
[caps.test]
file_calls = 5
directory_calls = 2
max_input_tokens_per_call = 60000
max_repair_rounds = 3
request_timeout_s = 600
[caps.small]
file_calls = 2
directory_calls = 2
max_input_tokens_per_call = 60000
max_repair_rounds = 3
request_timeout_s = 600
"""

OUTPUT_SCHEMA: dict[str, Any] = {"type": "object", "required": ["rules"]}


def make_rule(rule_id: str, title: str, given: str, when: str, then: str, path: str, line: int, quote: str) -> dict[str, Any]:
    return {
        "id": rule_id, "kind": "invariant", "title": title, "given": given, "when": when, "then": then,
        "cites": [{"path": path, "start": line, "end": line, "quote": quote}],
        "origin": "code", "confidence": "confirmed", "intent": "intended", "stack_incidental": False,
        "verdict": "keep", "verdict_reason": "core behaviour", "depends_on": [], "oracle": [], "question": None,
    }


CUTOFF = make_rule("RQUA-001", "Cutoff stops upgrades", "a profile with a cutoff", "a release at or above the cutoff exists",
                   "no upgrade is sought", f"{Q}/QualityProfile.cs", 3, "public int Cutoff { get; set; }")
UPGRADE = make_rule("RQUA-003", "Upgrade needs a better rank", "a current release", "a candidate ranks above it",
                    "the candidate is an upgrade", f"{Q}/CutoffRule.cs", 3, "return candidate > current;")
PRERELEASE = make_rule("RQUA-002", "Pre-release preference", "a profile that prefers pre-release sources",
                       "candidates are ranked", "pre-release sources rank higher", f"{Q}/CutoffRule.cs", 5,
                       "public bool PrefersPreRelease { get; set; }")
PROPER = make_rule("SQUA-001", "Proper preference", "a profile that prefers proper releases", "candidates are ranked",
                   "proper releases rank higher", f"{Q}/CutoffRule.cs", 5, "public bool PrefersProper { get; set; }")
BAD_CUTOFF = {**CUTOFF, "cites": [{**CUTOFF["cites"][0], "quote": "public int Ceiling { get; set; }"}]}

# What the fake model returns per extraction unit; a list holds one attempt per call. The first attempt for
# QualityProfile.cs cites a quote that is not in the file, so the repair loop must run.
SCRIPT: dict[tuple[str, str], list[dict[str, Any]]] = {
    ("radarr", f"{Q}/CutoffRule.cs"): [{"rules": [UPGRADE, PRERELEASE]}],
    ("sonarr", f"{Q}/CutoffRule.cs"): [{"rules": [PROPER]}],
    ("radarr", f"{Q}/QualityProfile.cs"): [{"rules": [BAD_CUTOFF]}, {"rules": [CUTOFF]}],
}

ENTITY: dict[str, Any] = {
    "id": "ENT-RQUA-001", "name": "Quality profile",
    "summary": "A named set of acceptable qualities with a cutoff and an upgrade switch.",
    "attributes": [{"name": "cutoff", "meaning": "lowest quality that stops upgrades", "optional": False}],
    "relations": [],
    "cites": [{"path": f"{Q}/QualityProfile.cs", "start": 1, "end": 1, "quote": "public class RadarrQualityProfile"}],
    "origin": "code", "confidence": "confirmed", "intent": "intended", "stack_incidental": False,
    "verdict": "keep", "verdict_reason": "core data", "depends_on": [], "question": None,
}

FIRST_BODY = """# Quality profile evaluation

A release at or above the cutoff stops upgrades. [RQUA-001]

- A candidate is an upgrade only when it ranks above the current release. [RQUA-003]
- Movies also rank pre-release sources. [RQUA-002]
- Series prefer proper releases. [SQUA-001]
"""
SECOND_BODY = "# Quality profile data\n\nA profile names a cutoff and whether upgrades are allowed. [ENT-RQUA-001]\n"


def write_tree(root: Path, files: dict[str, str]) -> None:
    for rel, text in files.items():
        target = root / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text, encoding="utf-8")


def write_jsonl(path: Path, records: Sequence[dict[str, Any]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("".join(json.dumps(r) + "\n" for r in records), encoding="utf-8")


@pytest.fixture
def ws(tmp_path: Path) -> Path:
    write_tree(tmp_path / "source" / "radarr", {
        f"{Q}/QualityProfile.cs": PROFILE, f"{Q}/CutoffRule.cs": RULE_R,
        "src/Core/Movies/Movie.cs": MOVIE, "src/Core/Notifications/Notifier.cs": NOTIFIER,
    })
    write_tree(tmp_path / "source" / "sonarr", {
        f"{Q}/QualityProfile.cs": PROFILE.replace("Radarr", "Sonarr"), f"{Q}/CutoffRule.cs": RULE_S,
        "src/Core/Series/Series.cs": SERIES, "src/Core/Notifications/Notifier.cs": NOTIFIER.replace("Radarr", "Sonarr"),
    })
    write_tree(tmp_path, {"run.toml": RUN_TOML, "extract/scope.txt": "\n".join(SCOPE) + "\n"})
    return tmp_path


def pair_args(ws: Path) -> list[str]:
    return ["pair", "--radarr", str(ws / "source" / "radarr"), "--sonarr", str(ws / "source" / "sonarr"),
            "--out", str(ws / "extract" / "pairs.tsv")]


def plan_args(ws: Path, caps: str) -> list[str]:
    return ["plan-calls", "--pairs", str(ws / "extract" / "pairs.tsv"), "--scope", str(ws / "extract" / "scope.txt"),
            "--config", str(ws / "run.toml"), "--caps", caps, "--radarr", str(ws / "source" / "radarr"),
            "--sonarr", str(ws / "source" / "sonarr")]


def test_pairing_classifies_every_file_and_loses_none(ws: Path) -> None:
    assert main(pair_args(ws)) == 0
    pairs, issues = read_pairs_tsv(ws / "extract" / "pairs.tsv")
    assert issues == []
    assert {p.key: p.cls for p in pairs} == {
        f"{Q}/QualityProfile.cs": PairClass.SAME,
        f"{Q}/CutoffRule.cs": PairClass.NEAR,
        "src/Core/Movies/Movie.cs": PairClass.RADARR_ONLY,
        "src/Core/Series/Series.cs": PairClass.SONARR_ONLY,
        "src/Core/Notifications/Notifier.cs": PairClass.SAME,
    }


def test_the_call_plan_fits_the_test_caps_and_breaks_the_small_ones(ws: Path, capsys: pytest.CaptureFixture[str]) -> None:
    assert main(pair_args(ws)) == 0
    capsys.readouterr()
    assert main(plan_args(ws, "test")) == 0
    out = capsys.readouterr().out
    assert "file tier: 3 calls (cap 5)" in out and "directory tier: 2 calls (cap 2)" in out
    assert "in-scope pairs by class: near=1 same=1" in out
    assert main(plan_args(ws, "small")) == 1
    assert "plan.over-cap" in capsys.readouterr().out


def test_a_scope_that_matches_nothing_fails_instead_of_planning_zero_calls(ws: Path, capsys: pytest.CaptureFixture[str]) -> None:
    assert main(pair_args(ws)) == 0
    (ws / "extract" / "scope.txt").write_text("src/Core/Nothing\n", encoding="utf-8")
    assert main(plan_args(ws, "test")) == 1
    assert "plan.scope-unmatched" in capsys.readouterr().out


def request_builder(unit: Unit, caps: Caps) -> Callable[[Sequence[Issue]], RunRequest]:
    def build(prior: Sequence[Issue]) -> RunRequest:
        fix = "".join(f"\nfix {i.code}" for i in prior)
        return RunRequest(prompt=f"extract {unit.repo}:{unit.path}{fix}", schema=OUTPUT_SCHEMA, timeout_s=caps.request_timeout_s)

    return build


def validator(root: Path) -> Callable[[dict[str, Any]], list[Issue]]:
    def validate(output: dict[str, Any]) -> list[Issue]:
        issues: list[Issue] = []
        for rule in output["rules"]:
            problems = validate_record(rule)
            issues += problems or [*check_cites(rule, root), *check_record(rule, slice_name="quality")]
        return issues

    return validate


def extract_all(ws: Path) -> tuple[dict[str, list[dict[str, Any]]], Budget, FakeRunner]:
    assert main(pair_args(ws)) == 0
    pairs, _ = read_pairs_tsv(ws / "extract" / "pairs.tsv")
    chosen = sorted((p for p in pairs if in_scope(p.radarr_path, SCOPE) or in_scope(p.sonarr_path, SCOPE)), key=lambda p: p.key)
    units = [unit for pair in chosen for unit in extraction_units(pair)]
    assert {(u.repo, u.path) for u in units} == set(SCRIPT)  # the pairing decides exactly which calls are made
    config, _ = load_config(ws / "run.toml")
    assert config is not None
    caps = config.caps["test"]
    runner = FakeRunner([RunResult(attempt, ()) for u in units for attempt in SCRIPT[(u.repo, u.path)]])
    budget = Budget.from_caps(caps, execute=True)
    roots = {"radarr": ws / "source" / "radarr", "sonarr": ws / "source" / "sonarr"}
    records: dict[str, list[dict[str, Any]]] = {"radarr": [], "sonarr": []}
    for unit in units:
        outcome = run_with_repair(runner, "file", request_builder(unit, caps), validator(roots[unit.repo]),
                                  budget, caps.max_repair_rounds, "e2e")
        assert outcome.output is not None, outcome.issues
        records[unit.repo] += outcome.output["rules"]
    for repo, rules in records.items():
        write_jsonl(ws / "extract" / repo / "records" / "quality.jsonl", sorted(rules, key=lambda r: r["id"]))
    return records, budget, runner


def test_extraction_repairs_a_bad_cite_with_the_checker_issues_and_stays_within_the_cap(ws: Path) -> None:
    records, budget, runner = extract_all(ws)
    assert sorted(r["id"] for r in records["radarr"]) == ["RQUA-001", "RQUA-002", "RQUA-003"]
    assert [r["id"] for r in records["sonarr"]] == ["SQUA-001"]
    assert len(runner.requests) == 4 and budget.used("file") == 4 and budget.used("directory") == 0
    assert "fix cite.quote-mismatch" in runner.requests[-1].prompt and "fix" not in runner.requests[0].prompt


def test_unchanged_rrtools_accepts_the_extracted_rules_and_rejects_a_tampered_quote(ws: Path, capsys: pytest.CaptureFixture[str]) -> None:
    extract_all(ws)
    for repo in ("radarr", "sonarr"):
        records = ws / "extract" / repo / "records" / "quality.jsonl"
        assert rrtools_main(["verify-citations", str(records), "--source", str(ws / "source" / repo), "--slice", "quality"]) == 0
    radarr = ws / "extract" / "radarr" / "records" / "quality.jsonl"
    radarr.write_text(radarr.read_text(encoding="utf-8").replace("Cutoff { get", "Ceiling { get"), encoding="utf-8")
    capsys.readouterr()
    assert rrtools_main(["verify-citations", str(radarr), "--source", str(ws / "source" / "radarr"), "--slice", "quality"]) == 1
    assert "cite.quote-mismatch" in capsys.readouterr().out


def write_spec(ws: Path) -> None:
    write_jsonl(ws / "extract" / "radarr" / "records" / "entities.jsonl", [ENTITY])
    first = make_front(
        records=["RQUA-001", "RQUA-003", "SQUA-001"],
        variations=[
            {"media_kind": "movie", "summary": "Movies also rank pre-release sources.", "records": ["RQUA-002"]},
            {"media_kind": "series", "summary": "Series prefer proper releases.", "records": ["SQUA-001"]},
        ],
        drift=[{
            "id": "D-0001", "summary": "Radarr compares candidates strictly; Sonarr first prefers proper releases.",
            "sides": {"radarr": ["RQUA-003"], "sonarr": ["SQUA-001"]}, "verdict": "decide",
            "question": "Should proper releases outrank on both kinds?",
        }],
    )
    first["needs"]["stage6"]["depends_on"] = ["C-0002"]
    second = make_front(id="C-0002", title="Quality profile data", tier="data", records=["ENT-RQUA-001"], variations=[], drift=[])
    second["needs"] = {
        "stage4": {"scenarios": [], "fixtures": [], "external": []},
        "stage5": {"decisions": [], "stack_capabilities": []},
        "stage6": {"depends_on": [], "size_proxy": 2},
    }
    concepts = ws / "spec" / "concepts"
    write_tree(concepts, {"c0001.md": text_of(first, FIRST_BODY), "c0002.md": text_of(second, SECOND_BODY)})


def spec_inputs(ws: Path) -> list[str]:
    return ["--concepts", str(ws / "spec" / "concepts"), "--records", f"radarr={ws / 'extract' / 'radarr' / 'records'}",
            "--records", f"sonarr={ws / 'extract' / 'sonarr' / 'records'}"]


def spec_args(ws: Path, command: str, out: str) -> list[str]:
    return [command, *spec_inputs(ws), "--out", str(ws / out)]


@pytest.fixture
def spec(ws: Path) -> Path:
    extract_all(ws)
    write_spec(ws)
    return ws


def test_entities_pass_the_reused_cite_checks(spec: Path, capsys: pytest.CaptureFixture[str]) -> None:
    entities = spec / "extract" / "radarr" / "records" / "entities.jsonl"
    assert main(["verify-entities", str(entities), "--source", str(spec / "source" / "radarr"), "--slice", "quality"]) == 0
    assert "1 entities, 0 errors" in capsys.readouterr().out


def test_the_concepts_are_checked_and_turned_into_handoff_proxies_and_a_speckit_export(spec: Path, capsys: pytest.CaptureFixture[str]) -> None:
    assert main(["check-concepts", *spec_inputs(spec)]) == 0
    assert "2 concepts, 0 errors, 0 reports" in capsys.readouterr().out
    assert main(spec_args(spec, "handoff", "handoff")) == 0
    stage6 = (spec / "handoff" / "stage6-build.md").read_text(encoding="utf-8")
    assert "| 1 | C-0002 |" in stage6 and "| 2 | C-0001 |" in stage6 and LABEL in stage6
    stage5 = (spec / "handoff" / "stage5-target.md").read_text(encoding="utf-8")
    assert "D-0001 (C-0001): Should proper releases outrank on both kinds?" in stage5
    sources = ["--source", f"radarr={spec / 'source' / 'radarr'}", "--source", f"sonarr={spec / 'source' / 'sonarr'}"]
    assert main([*spec_args(spec, "proxies", "proxies.md"), *sources]) == 0
    report = (spec / "proxies.md").read_text(encoding="utf-8")
    assert LABEL in report and "Reuse saving (proxy)" in report
    assert "Record citation pass rate (proxy) | 100% of 5 records with cites" in report
    assert main(spec_args(spec, "export-speckit", "speckit")) == 0
    names = sorted(p.name for p in (spec / "speckit" / "specs").iterdir())
    assert names == ["001-quality-profile-evaluation", "002-quality-profile-data"]
    first = (spec / "speckit" / "specs" / names[0] / "spec.md").read_text(encoding="utf-8")
    assert "[NEEDS CLARIFICATION: Should proper releases outrank on both kinds?]" in first
    assert main(spec_args(spec, "views", "spec-views")) == 0
    assert "| C-0001 |" in (spec / "spec-views" / "index.md").read_text(encoding="utf-8")
    assert "D-0001 (C-0001)" in (spec / "spec-views" / "drift.md").read_text(encoding="utf-8")


def test_an_uncited_sentence_stops_every_command_that_reads_the_spec(spec: Path, capsys: pytest.CaptureFixture[str]) -> None:
    path = spec / "spec" / "concepts" / "c0001.md"
    path.write_text(path.read_text(encoding="utf-8") + "\nThis sentence cites nothing.\n", encoding="utf-8")
    assert main(["check-concepts", *spec_inputs(spec)]) == 1
    assert "concept.uncited-claim" in capsys.readouterr().out
    for command, out in (("handoff", "handoff"), ("proxies", "proxies.md"), ("export-speckit", "speckit"), ("views", "spec-views")):
        assert main(spec_args(spec, command, out)) == 1
        assert not (spec / out).exists()


def test_a_record_no_concept_cites_is_reported_but_does_not_fail(spec: Path, capsys: pytest.CaptureFixture[str]) -> None:
    extra = make_rule("RQUA-009", "Unused", "a", "b", "c", f"{Q}/QualityProfile.cs", 3, "public int Cutoff { get; set; }")
    path = spec / "extract" / "radarr" / "records" / "quality.jsonl"
    path.write_text(path.read_text(encoding="utf-8") + json.dumps(extra) + "\n", encoding="utf-8")
    assert main(["check-concepts", *spec_inputs(spec)]) == 0
    out = capsys.readouterr().out
    assert "coverage.record-uncovered" in out and "RQUA-009" in out
```

- [ ] **Step 2: Run the test to verify it passes**

Run: `cd tools && grep -nP '[^\x00-\x7F]' src/arrtools/*.py tests/*.py; uv run pytest tests/test_pipeline_e2e.py -v`
Expected: no grep output; 9 tests pass. The tests need no new production code: they exercise Tasks 2 to 11 together. If one fails, the defect is in an earlier task or in how two tasks meet; fix it there with a test of its own first, not here.

- [ ] **Step 3: Run the whole suite**

Run: `cd tools && uv run pytest -q`
Expected: all tests pass (235: the per-file counts stated in Tasks 1 to 12 add up to this).

- [ ] **Step 4: Commit**

```bash
git add tools
git commit -m "test(tools): add an end-to-end pipeline test on synthetic trees with a fake model" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 13: Stage 0 on the real Radarr and Sonarr snapshots

**Files:**
- Create (generated): `source/radarr/`, `source/sonarr/` (gitignored), `pins.json` entries, `extract/pairs.tsv`, `extract/inventory/dirs-radarr.tsv`, `extract/inventory/dirs-sonarr.tsv`, `extract/pilot-scope.txt`
- Create: `reports/stage0.md`, `reports/reuse-findings.md`, `reports/plan-calls-pilot.txt`

**Interfaces:**
- Consumes: `tools/rrscript` and Plan 1's `snapshot.sh` (Task 1), `arrtools pair`, `inventory`, `plan-calls`, `check-config` (Tasks 2 to 5), `run.toml` (Task 1).
- Produces: the pinned snapshots, the pairing table and the call plan the author reviews before Plan 3. No model is called by any step except the optional Step 9.
- Stop rule: if `plan-calls` reports `plan.over-cap`, `plan.oversized` or any other ERROR for the pilot scope, still complete Steps 7 and 8 so the numbers are recorded and committed, then report to the author and write no Plan 3 material. Do not edit `run.toml`, do not trim the scope to fit. The caps are the author's.

- [ ] **Step 1: Export both snapshots**

```bash
tools/rrscript snapshot.sh radarr ~/drr/radarr 7879a635dd5ae22e41bbe75dd39b6aadfe2e2358 source/radarr pins.json
tools/rrscript snapshot.sh sonarr ~/drr/sonarr 2b39049ee6e16e1b326792009ea4b985e29adf48 source/sonarr pins.json
jq -r 'to_entries[] | select(.key != "tools") | "\(.key) \(.value.sha) dirty=\(.value.dirty | length)"' pins.json
```

Expected: `snapshot: radarr = 7879a635... -> source/radarr (4620 files)` and `snapshot: sonarr = 2b39049e... -> source/sonarr (4543 files)`; the `jq` line prints both full SHAs. A `dirty` count above 0 is recorded, not exported: note it in `reports/stage0.md`. Both source repositories stay untouched (`git -C ~/drr/radarr status --porcelain` is unchanged by this task).

- [ ] **Step 2: Pair the two trees**

```bash
cd tools && uv run arrtools pair --radarr ../source/radarr --sonarr ../source/sonarr --out ../extract/pairs.tsv --limit 20; cd ..
```

Expected: exit 0 and a `classes:` line. Task 2's review found one `pair.key-collision` report on these snapshots (`logo-radarr.png` and `logo-sonarr.png` both sit in Radarr's tree and normalise to `logo-x.png`; they are kept as `logo-x.png` and `logo-x.png#2`, so none is lost): list each collision in `reports/stage0.md` under Findings. Any ERROR is a pairing defect: fix it in Task 2 with a test first. The shell pre-measure for orientation: 2,335 shared raw paths, 877 byte-identical, 944 identical after name normalisation, 894 near, 497 far. This tool also normalises path names and uses the 10-line floor, so its numbers differ; record both sets in `reports/stage0.md` and say which is which. Check `wc -l extract/pairs.tsv` equals the number of distinct normalised keys plus one header line, and that no file is lost: the sum of `radarr_path` non-empty rows is 4620 and of `sonarr_path` non-empty rows is 4543.

```bash
awk -F'\t' 'NR>1 && $2!=""' extract/pairs.tsv | wc -l
awk -F'\t' 'NR>1 && $3!=""' extract/pairs.tsv | wc -l
```

Expected: `4620` and `4543`. Any other value is a pairing defect: stop and fix it in Task 2 with a test first.

- [ ] **Step 3: Inventory both trees at depth 3**

```bash
cd tools
uv run arrtools inventory --source ../source/radarr --depth 3 --out ../extract/inventory/dirs-radarr.tsv --limit 5
uv run arrtools inventory --source ../source/sonarr --depth 3 --out ../extract/inventory/dirs-sonarr.tsv --limit 5
cd ..
sort -t$'\t' -k4,4nr extract/inventory/dirs-radarr.tsv | head -8
```

Expected: both exit 0; the `sort` shows the largest Radarr directories by estimated tokens. Sizes are a `CHARS_PER_TOKEN` estimate (bytes / 4), not a tokenizer count.

- [ ] **Step 4: Write the pilot scope**

`extract/pilot-scope.txt`:

```
# Pilot cluster: what makes a release acceptable (design section 5)
src/NzbDrone.Core/Qualities
src/NzbDrone.Core/Profiles
src/NzbDrone.Core/CustomFormats
src/NzbDrone.Core/DecisionEngine
src/NzbDrone.Core.Test/DecisionEngineTests
src/NzbDrone.Core.Test/CustomFormats
```

Check that each directory exists in both snapshots:

```bash
for d in $(grep -v '^#' extract/pilot-scope.txt); do printf '%s radarr=%s sonarr=%s\n' "$d" "$(find source/radarr/$d -type f 2>/dev/null | wc -l)" "$(find source/sonarr/$d -type f 2>/dev/null | wc -l)"; done
```

Expected: every directory has files on at least one side (the design expects about 284 files in total). A directory with 0 on both sides is a scope error: correct the path from the inventory, not by guessing.

- [ ] **Step 5: Check the run configuration**

```bash
cd tools && uv run arrtools check-config --config ../run.toml --caps pilot; cd ..
```

Expected: exit 0, and the output shows `file_calls=300` and `directory_calls=30` for `pilot`. These are the figures the author confirmed on 2026-10-18.

- [ ] **Step 6: Plan the pilot calls against the caps**

```bash
cd tools
uv run arrtools plan-calls --pairs ../extract/pairs.tsv --scope ../extract/pilot-scope.txt --config ../run.toml --caps pilot \
  --radarr ../source/radarr --sonarr ../source/sonarr --limit 0 | tee ../reports/plan-calls-pilot.txt
echo "exit=${PIPESTATUS[0]}"
cd ..
```

Expected: exit 0 with `file tier: N calls (cap 300)`, `directory tier: 7 calls (cap 30)` (six scope directories plus one reconciliation call), and the per-class count of in-scope pairs. If the exit is 1, follow the stop rule above. Retries count against the caps and the plan counts units only, so a file tier at or near 300 leaves no headroom for repairs: say so in the report.

- [ ] **Step 7: Write the stage 0 report and the reuse findings**

Generate `reports/stage0.md` from the files the earlier steps wrote, so every figure is a command's output and none is typed:

```bash
mkdir -p reports
{
  echo "# Stage 0: Radarr and Sonarr"; echo
  echo "> oracle: none; weaker evidence. This report rests on file listings and sizes only."; echo
  echo "## Pins"; echo
  jq -r 'to_entries[] | select(.key != "tools") | "- \(.key): \(.value.sha), \(.value.dirty | length) uncommitted entries in the source repository (recorded, not exported)"' pins.json; echo
  echo "## Pairing (arrtools: normalised paths, 10-line floor)"; echo
  awk -F'\t' 'NR>1 {c[$4]++} END {for (k in c) printf "- %s: %d\n", k, c[k]}' extract/pairs.tsv | sort
  echo "- files listed for radarr: $(awk -F'\t' 'NR>1 && $2!=""' extract/pairs.tsv | wc -l); for sonarr: $(awk -F'\t' 'NR>1 && $3!=""' extract/pairs.tsv | wc -l)"
  echo; echo "One-off shell pre-measure on raw paths, for comparison (not from arrtools): 2,335 shared paths, 877 byte-identical, 944 identical after name normalisation, 894 near, 497 far."; echo
  for repo in radarr sonarr; do
    echo "## Inventory: $repo, largest directories (estimated tokens = bytes / 4, not a tokenizer count)"; echo
    echo '```'; head -1 "extract/inventory/dirs-$repo.tsv"; tail -n +2 "extract/inventory/dirs-$repo.tsv" | sort -t$'\t' -k4,4nr | head -8; echo '```'; echo
  done
  echo "## Pilot call plan (caps set: pilot)"; echo
  echo '```'; cat reports/plan-calls-pilot.txt; echo '```'; echo
  echo "## Not claimed"; echo
  echo "- Nothing here says the pilot scope is the right cluster, only that it exists in both trees."
  echo "- Sizes are estimates; no tokenizer was run, and no model was called."
  echo "- The pairing classes compare text after name normalisation; they do not prove behavioural equivalence."
  echo "- The call plan counts extraction units, not retries; retries count against the same caps."
} > reports/stage0.md
```

Then add by hand, under a final heading "## Findings", one line per surprise from Steps 1 to 6 (a pairing collision, a scope directory that is empty on one side, a plan over or near a cap), or the single line `none`.

`reports/reuse-findings.md`:

```markdown
# What the pipeline reused from Plan 1 (rrtools), and where it did not fit

Reused unchanged, by import from the pinned commit: `Issue`, `Severity`, `load_rules` (as a generic JSONL loader),
`validate_record` (rule records), `check_cites`, `check_record`, `check_set`, `STACK_PATTERNS`, `list_files`, the CLI
helpers `_emit`, `_common`, `_log`, and `verify-citations` (run as shipped on the extracted rules). Plan 1's
`snapshot.sh` ran through `tools/rrscript` at the pinned commit.

Did not fit, and was worked around in `arrtools` (nothing in `rrtools` was edited):
- `inventory.sh` knows only `apps/*` and `packages/*`; Radarr and Sonarr have neither. Replaced by `arrtools inventory`.
- `lint_record` reads only `title`, `given`, `when` and `then`; entity and concept text needed its own call over
  `STACK_PATTERNS` (`lint_entity`, `stack_leaks`).
- `load_rules` is named for rules but is a generic JSONL loader; reused as is for entities and for id-only record scans.
- `check_set` resolves `depends_on` within one file, so rule dependencies across the Radarr and Sonarr files are not
  checked by it.
- The `_`-prefixed CLI helpers are private to `rrtools`; importing them couples `arrtools` to its internals. Flag for
  Plan 4 whether to promote them.

## Findings from the real run

(Task 13 appends one line per surprise from Steps 1 to 6, or the single line `none`.)
```

- [ ] **Step 8: Commit**

```bash
git add pins.json extract reports
git commit -m "chore(extract): pin Radarr and Sonarr snapshots; pair, inventory and plan the pilot calls" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

- [ ] **Step 9: Optional live smoke test of both CLIs (manual, non-gating)**

Run only if the author asks for it: it spends two tiny real calls (one Codex `gpt-6-luna`, one Claude `haiku`) and is the only step in this plan that calls a model. It checks the CLI contract recorded in Task 6 against the installed CLIs; nothing else depends on it.

```bash
cd tools && uv run python - <<'PY'
from arrtools.config import TierConfig
from arrtools.runner import RunRequest, make_runner

schema = {"type": "object", "properties": {"answer": {"type": "integer"}}, "required": ["answer"], "additionalProperties": False}
for tier in (TierConfig("codex", "gpt-6-luna"), TierConfig("claude", "haiku")):
    result = make_runner(tier).run(RunRequest("Reply with the answer 4.", schema, 120))
    print(tier.runner, result.output, [i.code for i in result.issues])
PY
```

Expected: each line prints `{'answer': 4}` and `[]`. A `runner.*` code means the CLI contract drifted: record it in `reports/stage0.md` under "Findings" and fix `runner.py` with a test first.

Task 13 is complete when Steps 1 to 8 are done and the report is committed. Present `reports/stage0.md` and `reports/plan-calls-pilot.txt` to the author; Plan 3 (the pilot run) is written only after they have read them.
