# Pipeline Tooling and Stage 0 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build and test the deterministic tools the extraction pipeline depends on (snapshot, rule-record schema, citation verifier, reports, stage 0 inventory and slice-partition checker), then run stage 0 on Reactive-Resume so the author can confirm the slice map.

**Architecture:** Two shell scripts (`snapshot.sh`, `inventory.sh`, each under 70 lines) and one uv-managed Python package (`rrtools`) under `tools/`. Every check is a pure function that returns `list[Issue]` (errors as values, never exceptions for bad input); a thin argparse CLI composes them and sets the exit code. The package never calls an LLM.

**Tech Stack:** bash + jq, Python >= 3.13 via uv, `jsonschema`, pytest, repomix 1.18.1, Understand-Anything 2.9.7 (run as a Claude Code skill, outside this plan's code).

**Spec:** `docs/superpowers/specs/2026-10-17-rr-reimplementation-process-design.md` (sections 4, 5, 7, 8, 15). The Open Design overlay spec (`2026-10-17-od-overlay-design.md`) is **not** implemented here; it is Plan 3.

**Not in this plan:** the pilot (stages 1-4 on slice S1a) is Plan 2; the overlay cut checker and overlay verifier additions are Plan 3.

All paths are relative to `~/dev/rr-reimpl/` unless stated. Run Python commands from `tools/`.

## Global Constraints

- Source is pinned to Reactive-Resume commit `ef0c187eb4748dc25c72500a0641c23d889aab12`, exported with `git archive`. The RR repository is never modified.
- Citations are `path:line@ef0c187eb`. A cite's `quote` must appear verbatim (whitespace-normalized) inside the cited line range and span at most 3 lines.
- Verdict rules: `keep` only if `confidence == "confirmed"` and `intent == "intended"` and not `stack_incidental`; `discard` only if `stack_incidental` or the slice is `platform` (S7).
- Rule text (`title`, `given`, `when`, `then`) is linted for HTTP verbs, status codes, route paths and framework names unless `stack_incidental` is true.
- The verifier is deterministic and uses no LLM. Hard failures are checks 1-6 of spec section 8. Test coverage and uncited files are **reports, not gates**.
- Linux only. Personal data (`/home/svnbjrn/Downloads/rx.json`) never enters the repository; `private/` is gitignored.
- Author conventions: shell scripts under 70 LOC; Python via uv with type hints; errors as values; structured log lines carrying a run correlation id; named constants with units; bounded resources (file-size cap); no secrets in code.
- Commit messages follow Conventional Commits and end with the trailer `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`.

## Review Focus

Inputs the spec implies but no happy-path test exercises, most likely to bite first. Each has a pinning test in the task that owns the code.

1. **Hostile or messy `rules.jsonl`:** CRLF endings, blank lines, U+2028 inside a JSON string, a truncated last line. Expected: parse errors report their line number; nothing crashes or is dropped silently. (Task 2)
2. **Cite paths that escape the snapshot:** `../x`, absolute paths, a symlink pointing outside, a NUL byte. Expected: `cite.path-escape` or `cite.path-invalid`, never a read outside `source/`. (Task 3)
3. **Text differences across 55 locales and platforms:** NFC vs NFD, tabs vs spaces, CRLF sources, U+2028 inside a source line shifting line numbers. Expected: verbatim match still works and line numbers match an editor's. (Task 3)
4. **A rules file that passes by being empty:** zero records, or all-blank lines. Expected: `jsonl.empty` fails the run. (Tasks 2 and 7)
5. **Range edges:** file with no trailing newline, cite of the last line, `end` past EOF, `end < start`. Expected: last line works; the others give `cite.range`. (Task 3)

---

### Task 1: Workspace scaffold and snapshot tool

**Files:**
- Create: `PROCESS.md`
- Create: `tools/pyproject.toml`, `tools/src/rrtools/__init__.py`, `tools/tests/test_smoke.py`
- Create: `tools/snapshot.sh`, `tools/tests/test_snapshot.py`
- Create: `extract/.gitkeep`, `spec/.gitkeep`, `decisions/.gitkeep`, `oracle/.gitkeep`, `target/.gitkeep`
- Modify: `.gitignore`

**Interfaces:**
- Produces: `tools/snapshot.sh <name> <repo> <rev> <dest> <pins.json>`: exports `<repo>@<rev>` to `<dest>` and writes `pins.json[<name>] = {repo, sha, dirty[], archived_at}`. Exit 0 on success, 1 on any refusal.
- Produces: the `rrtools` package (importable, `rrtools.__version__ == "0.1.0"`) and the `uv run pytest -q` command used by every later task.

- [ ] **Step 1: Write the scaffold and the failing smoke test**

`tools/pyproject.toml`:

```toml
[project]
name = "rrtools"
version = "0.1.0"
description = "Verification and reporting tools for the RR re-implementation pipeline"
requires-python = ">=3.13"
dependencies = ["jsonschema>=4.23"]

[project.scripts]
rrtools = "rrtools.cli:main"

[dependency-groups]
dev = ["pytest>=8"]

[build-system]
requires = ["hatchling"]
build-backend = "hatchling.build"

[tool.hatch.build.targets.wheel]
packages = ["src/rrtools"]

[tool.pytest.ini_options]
testpaths = ["tests"]
pythonpath = ["tests"]
```

`tools/src/rrtools/__init__.py` (empty file for now).

`tools/tests/test_smoke.py`:

```python
import rrtools


def test_package_is_importable_and_versioned() -> None:
    assert rrtools.__version__ == "0.1.0"
```

`PROCESS.md`:

```markdown
# RR re-implementation workspace

- Specs: `docs/superpowers/specs/` (process spec and the Open Design overlay spec)
- Plans: `docs/superpowers/plans/`
- Tools: `tools/` (uv project `rrtools`; `snapshot.sh`, `inventory.sh`)
- Tests: `cd tools && uv run pytest -q`
- Pins: `pins.json`, written by `tools/snapshot.sh`
- Private fixtures: `private/` (gitignored, never committed)
```

Append to `.gitignore`:

```
.venv/
__pycache__/
.pytest_cache/
extract/inventory/packs/
extract/graph/
```

Create the empty directories with a placeholder: `for d in extract spec decisions oracle target; do mkdir -p $d && touch $d/.gitkeep; done`.

- [ ] **Step 2: Run the test to verify it fails**

Run: `cd tools && uv sync && uv run pytest tests/test_smoke.py -q`
Expected: FAIL with `AttributeError: module 'rrtools' has no attribute '__version__'`

- [ ] **Step 3: Implement**

`tools/src/rrtools/__init__.py`:

```python
__version__ = "0.1.0"
```

- [ ] **Step 4: Run the test to verify it passes**

Run: `cd tools && uv run pytest tests/test_smoke.py -q`
Expected: `1 passed`

- [ ] **Step 5: Write the failing snapshot tests**

`tools/tests/test_snapshot.py`:

```python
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
```

- [ ] **Step 6: Run the snapshot tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_snapshot.py -q`
Expected: FAIL; the script does not exist yet, so `bash` exits 127 (`assert 127 == 0` in the first test).

- [ ] **Step 7: Implement `tools/snapshot.sh`**

```bash
#!/usr/bin/env bash
# snapshot.sh <name> <repo> <rev> <dest> <pins.json>
# Export <repo>@<rev> to <dest> with git archive (no .git, no working-tree state) and record the pin.
set -euo pipefail

name=${1:?name} repo=${2:?repo} rev=${3:?rev} dest=${4:?dest} pins=${5:?pins.json}

if [ -n "$(ls -A "$dest" 2>/dev/null)" ]; then
  echo "snapshot: refusing to overwrite non-empty $dest" >&2
  exit 1
fi
sha=$(git -C "$repo" rev-parse --verify --quiet "${rev}^{commit}") || {
  echo "snapshot: unknown revision '$rev' in $repo" >&2
  exit 1
}
# local state is recorded, never exported or read
dirty=$(git -C "$repo" status --porcelain | jq -R . | jq -s .)

mkdir -p "$dest"
git -C "$repo" archive --format=tar "$sha" | tar -x -C "$dest"

want=$(git -C "$repo" ls-tree -r --name-only "$sha" | wc -l)
got=$(find "$dest" \( -type f -o -type l \) | wc -l)
if [ "$want" != "$got" ]; then
  echo "snapshot: file count mismatch (tree $want, exported $got); check export-ignore, then remove $dest" >&2
  exit 1
fi

[ -f "$pins" ] || echo '{}' > "$pins"
entry=$(jq -n --arg repo "$(cd "$repo" && pwd -P)" --arg sha "$sha" --argjson dirty "$dirty" \
  --arg at "$(date -u +%Y-%m-%dT%H:%M:%SZ)" '{repo: $repo, sha: $sha, dirty: $dirty, archived_at: $at}')
tmp=$(mktemp)
jq --arg n "$name" --argjson e "$entry" '.[$n] = $e' "$pins" > "$tmp" && mv "$tmp" "$pins"
echo "snapshot: $name = $sha -> $dest ($got files)"
```

Run: `chmod +x tools/snapshot.sh`

- [ ] **Step 8: Run all tests to verify they pass**

Run: `cd tools && uv run pytest -q`
Expected: `7 passed` (1 smoke + 6 snapshot)

- [ ] **Step 9: Take the real RR snapshot**

Run from `~/dev/rr-reimpl`:

```bash
git -C ~/dev/Reactive-Resume cat-file -t ef0c187eb4748dc25c72500a0641c23d889aab12
bash tools/snapshot.sh rr ~/dev/Reactive-Resume ef0c187eb4748dc25c72500a0641c23d889aab12 source pins.json
jq '.rr | {sha, dirty}' pins.json
```

Expected: `commit`; then `snapshot: rr = ef0c187eb4748dc25c72500a0641c23d889aab12 -> source (2024 files)`; then the pinned sha and a `dirty` array. RR currently shows `?? .caliber/` from the earlier Caliber setup; that is expected and is recorded, not exported. If the file count differs from 2024, stop and investigate before continuing: it means the tree at the pin is not what the spec was written against.

- [ ] **Step 10: Commit**

```bash
git add PROCESS.md pins.json .gitignore extract spec decisions oracle target tools
git commit -m "feat(tools): scaffold workspace and pinned snapshot tool" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 2: Rule-record schema, JSONL loader and schema validation

**Files:**
- Create: `tools/src/rrtools/issues.py`, `tools/src/rrtools/records.py`, `tools/src/rrtools/schema.py`, `tools/src/rrtools/rule.schema.json`
- Create: `tools/tests/helpers.py`, `tools/tests/test_schema.py`, `tools/tests/test_records.py`

**Interfaces:**
- Produces `rrtools.issues`: `Severity(StrEnum)` with `ERROR`, `REPORT`; `Issue(code: str, message: str, rule_id: str | None = None, line: int | None = None, severity: Severity = Severity.ERROR)` (frozen dataclass).
- Produces `rrtools.records`: `Loaded(line: int, data: dict[str, Any])` (frozen dataclass); `load_rules(path: Path) -> tuple[list[Loaded], list[Issue]]`.
- Produces `rrtools.schema`: `validate_record(record: Mapping[str, Any], *, line: int | None = None) -> list[Issue]`.
- Produces test helpers: `make_rule(**overrides) -> dict[str, Any]` (a valid record), `write_jsonl(path, rules)`.

- [ ] **Step 1: Write the helpers and failing tests**

`tools/tests/helpers.py`:

```python
import json
from collections.abc import Iterable, Mapping
from pathlib import Path
from typing import Any


def make_rule(**overrides: Any) -> dict[str, Any]:
    """A valid, citation-bearing record. Tests override only the field under test."""
    rule: dict[str, Any] = {
        "id": "RES-001",
        "kind": "invariant",
        "title": "Slug must be unique per user",
        "given": "a user already owns a resume with slug 'cv'",
        "when": "the user creates another resume with slug 'cv'",
        "then": "creation is rejected",
        "cites": [{"path": "a.ts", "start": 1, "end": 2, "quote": "export const a = 1;"}],
        "origin": "code",
        "confidence": "confirmed",
        "intent": "intended",
        "stack_incidental": False,
        "verdict": "keep",
        "verdict_reason": "core invariant",
        "depends_on": [],
        "oracle": [],
        "question": None,
    }
    rule.update(overrides)
    return rule


def write_jsonl(path: Path, rules: Iterable[Mapping[str, Any]]) -> None:
    path.write_text("".join(json.dumps(r, ensure_ascii=False) + "\n" for r in rules), encoding="utf-8")
```

`tools/tests/test_schema.py`:

```python
import pytest
from helpers import make_rule

from rrtools.schema import validate_record

REQUIRED = [
    "id", "kind", "title", "given", "when", "then", "cites", "origin",
    "confidence", "intent", "stack_incidental", "verdict", "verdict_reason",
    "depends_on", "oracle", "question",
]


def test_valid_record_has_no_issues() -> None:
    assert validate_record(make_rule()) == []


@pytest.mark.parametrize("field", REQUIRED)
def test_missing_required_field_is_reported(field: str) -> None:
    rule = make_rule()
    del rule[field]
    issues = validate_record(rule)
    assert [i.code for i in issues] == ["schema.invalid"]
    assert field in issues[0].message


@pytest.mark.parametrize(
    ("field", "value"),
    [
        ("kind", "rule"), ("origin", "vibes"), ("confidence", "sure"), ("intent", "maybe"),
        ("verdict", "approve"), ("id", "res-1"), ("id", "RES-1"), ("stack_incidental", "no"),
    ],
)
def test_bad_value_is_reported(field: str, value: object) -> None:
    issues = validate_record(make_rule(**{field: value}))
    assert issues
    assert {i.code for i in issues} == {"schema.invalid"}


def test_unknown_field_is_rejected() -> None:
    issues = validate_record(make_rule(layer="core"))
    assert issues and "layer" in issues[0].message


@pytest.mark.parametrize("bad", [{"path": "a.ts", "start": 0, "end": 1, "quote": "x"},
                                 {"path": "a.ts", "start": 1, "end": 1},
                                 {"path": "", "start": 1, "end": 1, "quote": "x"}])
def test_malformed_cite_is_reported(bad: dict[str, object]) -> None:
    assert validate_record(make_rule(cites=[bad]))


@pytest.mark.parametrize("question", [None, "Is the slug case-sensitive?"])
def test_question_may_be_null_or_text(question: str | None) -> None:
    assert validate_record(make_rule(question=question)) == []


def test_non_string_id_gives_no_rule_id() -> None:
    issues = validate_record(make_rule(id=5))
    assert issues and issues[0].rule_id is None


def test_rule_id_and_line_are_attached() -> None:
    issues = validate_record(make_rule(kind="nope"), line=7)
    assert issues[0].rule_id == "RES-001"
    assert issues[0].line == 7
```

`tools/tests/test_records.py`:

```python
import json
from pathlib import Path

from helpers import make_rule, write_jsonl

from rrtools.records import load_rules


def test_loads_records_with_line_numbers(tmp_path: Path) -> None:
    path = tmp_path / "rules.jsonl"
    write_jsonl(path, [make_rule(id="RES-001"), make_rule(id="RES-002")])
    loaded, issues = load_rules(path)
    assert issues == []
    assert [item.line for item in loaded] == [1, 2]
    assert loaded[1].data["id"] == "RES-002"


def test_blank_lines_and_crlf_are_tolerated(tmp_path: Path) -> None:
    line = json.dumps(make_rule())
    path = tmp_path / "rules.jsonl"
    path.write_bytes(f"{line}\r\n\r\n{line}\r\n\n".encode())
    loaded, issues = load_rules(path)
    assert issues == []
    assert [item.line for item in loaded] == [1, 3]


def test_u2028_inside_a_string_does_not_split_the_record(tmp_path: Path) -> None:
    path = tmp_path / "rules.jsonl"
    path.write_text(json.dumps(make_rule(title="a\u2028b"), ensure_ascii=False) + "\n", encoding="utf-8")
    loaded, issues = load_rules(path)
    assert issues == []
    assert loaded[0].data["title"] == "a\u2028b"


def test_truncated_line_is_reported_with_its_line_number(tmp_path: Path) -> None:
    path = tmp_path / "rules.jsonl"
    path.write_text(json.dumps(make_rule()) + '\n{"id": "RES-002", "kind"\n', encoding="utf-8")
    loaded, issues = load_rules(path)
    assert len(loaded) == 1
    assert [(i.code, i.line) for i in issues] == [("jsonl.parse", 2)]


def test_non_object_line_is_reported(tmp_path: Path) -> None:
    path = tmp_path / "rules.jsonl"
    path.write_text("[1, 2]\n", encoding="utf-8")
    loaded, issues = load_rules(path)
    assert loaded == []
    assert [(i.code, i.line) for i in issues] == [("jsonl.not-object", 1)]


def test_empty_or_all_blank_file_is_an_error(tmp_path: Path) -> None:
    for content in ("", "\n\n  \n"):
        path = tmp_path / "rules.jsonl"
        path.write_text(content, encoding="utf-8")
        loaded, issues = load_rules(path)
        assert loaded == []
        assert [i.code for i in issues] == ["jsonl.empty"]


def test_missing_file_is_an_issue_not_an_exception(tmp_path: Path) -> None:
    loaded, issues = load_rules(tmp_path / "nope.jsonl")
    assert loaded == []
    assert [i.code for i in issues] == ["io.read"]


def test_invalid_utf8_is_an_issue(tmp_path: Path) -> None:
    path = tmp_path / "rules.jsonl"
    path.write_bytes(b"\xff\xfe\n")
    _, issues = load_rules(path)
    assert [i.code for i in issues] == ["io.read"]
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_schema.py tests/test_records.py -q`
Expected: FAIL at collection with `ModuleNotFoundError: No module named 'rrtools.schema'` (and `rrtools.records`).

- [ ] **Step 3: Implement**

`tools/src/rrtools/issues.py`:

```python
"""Issue values returned by every check. Checks return issues; they do not raise for bad input."""

from dataclasses import dataclass
from enum import StrEnum


class Severity(StrEnum):
    ERROR = "error"  # hard gate: the run fails
    REPORT = "report"  # informational: counted, never fails the run


@dataclass(frozen=True)
class Issue:
    code: str
    message: str
    rule_id: str | None = None
    line: int | None = None  # 1-based line in rules.jsonl
    severity: Severity = Severity.ERROR
```

`tools/src/rrtools/records.py`:

```python
"""Load rules.jsonl into records, reporting malformed input as issues."""

import json
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from rrtools.issues import Issue


@dataclass(frozen=True)
class Loaded:
    line: int
    data: dict[str, Any]


def load_rules(path: Path) -> tuple[list[Loaded], list[Issue]]:
    try:
        text = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        return [], [Issue("io.read", f"cannot read {path}: {exc}")]

    loaded: list[Loaded] = []
    issues: list[Issue] = []
    # split on \n only: str.splitlines also splits on U+2028, which json.dumps(ensure_ascii=False) can emit
    for number, raw in enumerate(text.split("\n"), start=1):
        raw = raw.rstrip("\r")
        if not raw.strip():
            continue
        try:
            data = json.loads(raw)
        except json.JSONDecodeError as exc:
            issues.append(Issue("jsonl.parse", f"invalid JSON: {exc.msg} (column {exc.colno})", line=number))
            continue
        if not isinstance(data, dict):
            issues.append(Issue("jsonl.not-object", f"expected a JSON object, got {type(data).__name__}", line=number))
            continue
        loaded.append(Loaded(line=number, data=data))

    if not loaded and not issues:
        issues.append(Issue("jsonl.empty", f"{path} contains no rule records"))
    return loaded, issues
```

`tools/src/rrtools/rule.schema.json`:

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "https://rr-reimpl.local/rule.schema.json",
  "title": "Extracted rule record",
  "type": "object",
  "additionalProperties": false,
  "required": [
    "id", "kind", "title", "given", "when", "then", "cites", "origin", "confidence",
    "intent", "stack_incidental", "verdict", "verdict_reason", "depends_on", "oracle", "question"
  ],
  "properties": {
    "id": {"type": "string", "pattern": "^[A-Z][A-Z0-9]{1,5}-[0-9]{3,}$"},
    "kind": {"enum": ["invariant", "command", "query", "state-transition", "default", "validation", "side-effect"]},
    "title": {"type": "string", "minLength": 1},
    "given": {"type": "string", "minLength": 1},
    "when": {"type": "string", "minLength": 1},
    "then": {"type": "string", "minLength": 1},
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
    "depends_on": {"type": "array", "items": {"type": "string"}},
    "oracle": {"type": "array", "items": {"type": "string"}},
    "question": {"type": ["string", "null"]}
  }
}
```

`tools/src/rrtools/schema.py`:

```python
"""Validate rule records against rule.schema.json (spec section 7)."""

import json
from collections.abc import Iterable, Mapping
from functools import cache
from importlib.resources import files
from typing import Any

from jsonschema import Draft202012Validator

from rrtools.issues import Issue


@cache
def _validator() -> Draft202012Validator:
    schema = json.loads(files("rrtools").joinpath("rule.schema.json").read_text(encoding="utf-8"))
    Draft202012Validator.check_schema(schema)
    return Draft202012Validator(schema)


def _where(path: Iterable[object]) -> str:
    return "/".join(str(part) for part in path) or "<root>"


def validate_record(record: Mapping[str, Any], *, line: int | None = None) -> list[Issue]:
    raw_id = record.get("id")
    rule_id = raw_id if isinstance(raw_id, str) else None
    errors = sorted(
        _validator().iter_errors(dict(record)),
        key=lambda e: ([str(p) for p in e.absolute_path], e.message),
    )
    return [
        Issue("schema.invalid", f"{_where(e.absolute_path)}: {e.message}", rule_id=rule_id, line=line)
        for e in errors
    ]
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd tools && uv run pytest -q`
Expected: all pass (smoke, snapshot, schema, records). If `test_blank_lines_and_crlf_are_tolerated` fails on line numbers, the loader is mis-numbering blank lines; fix the loader, not the test.

- [ ] **Step 5: Commit**

```bash
git add tools
git commit -m "feat(tools): add rule-record schema, JSONL loader and validation" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 3: Citation checks

**Files:**
- Create: `tools/src/rrtools/citations.py`, `tools/tests/test_citations.py`

**Interfaces:**
- Consumes: `Issue` from `rrtools.issues`.
- Produces: `check_cites(rule: Mapping[str, Any], source_root: Path) -> list[Issue]`. Assumes `rule` already passed `validate_record`. Issue codes: `cite.quote-too-long`, `cite.quote-empty`, `cite.path-escape`, `cite.path-invalid`, `cite.missing-file`, `cite.too-large`, `cite.unreadable`, `cite.not-utf8`, `cite.range`, `cite.quote-mismatch`.
- Produces constants `MAX_QUOTE_LINES = 3` and `MAX_SOURCE_BYTES` (bytes), plus `normalize(text) -> str` and `source_lines(text) -> list[str]`.

- [ ] **Step 1: Write the failing tests**

`tools/tests/test_citations.py`:

```python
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
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_citations.py -q`
Expected: FAIL at collection with `ImportError: cannot import name 'citations' from 'rrtools'`.

- [ ] **Step 3: Implement**

`tools/src/rrtools/citations.py`:

```python
"""Check that each cite points at real, in-bounds, verbatim source text (spec section 8, checks 2-3)."""

import unicodedata
from collections.abc import Mapping
from pathlib import Path
from typing import Any

from rrtools.issues import Issue

MAX_QUOTE_LINES = 3
MAX_SOURCE_BYTES = 5 * 1024 * 1024  # bytes; larger files are refused so memory stays bounded


def normalize(text: str) -> str:
    """NFC-normalize and collapse all whitespace, so tabs, CRLF and NFD/NFC forms compare equal."""
    return " ".join(unicodedata.normalize("NFC", text).split())


def source_lines(text: str) -> list[str]:
    """Split on \\n, \\r\\n and \\r only, so numbering matches editors (str.splitlines also splits on U+2028)."""
    lines = text.replace("\r\n", "\n").replace("\r", "\n").split("\n")
    if lines and lines[-1] == "":
        lines.pop()
    return lines


def check_cites(rule: Mapping[str, Any], source_root: Path) -> list[Issue]:
    rule_id = rule.get("id")
    root = source_root.resolve()
    issues: list[Issue] = []
    for index, cite in enumerate(rule.get("cites", [])):
        issues.extend(_check_one(rule_id, index, cite, root))
    return issues


def _check_one(rule_id: str | None, index: int, cite: Mapping[str, Any], root: Path) -> list[Issue]:
    def fail(code: str, message: str) -> list[Issue]:
        return [Issue(code, f"cite[{index}] {cite['path']!r}: {message}", rule_id=rule_id)]

    quote: str = cite["quote"]
    if len(source_lines(quote)) > MAX_QUOTE_LINES:
        return fail("cite.quote-too-long", f"quote spans more than {MAX_QUOTE_LINES} lines")
    wanted = normalize(quote)
    if not wanted:
        return fail("cite.quote-empty", "quote is only whitespace")

    if "\x00" in cite["path"]:
        return fail("cite.path-invalid", "path contains a NUL byte")
    if Path(cite["path"]).is_absolute():
        return fail("cite.path-escape", "absolute paths are not allowed")
    try:
        target = (root / cite["path"]).resolve()
    except (ValueError, OSError):
        return fail("cite.path-invalid", "path cannot be resolved")
    if not target.is_relative_to(root):
        return fail("cite.path-escape", "path resolves outside the source snapshot")
    if not target.is_file():
        return fail("cite.missing-file", "file not found in snapshot")

    try:
        if target.stat().st_size > MAX_SOURCE_BYTES:
            return fail("cite.too-large", f"file exceeds {MAX_SOURCE_BYTES} bytes")
        text = target.read_text(encoding="utf-8")
    except UnicodeDecodeError:
        return fail("cite.not-utf8", "file is not valid UTF-8")
    except OSError as exc:
        return fail("cite.unreadable", str(exc))

    lines = source_lines(text)
    start, end = cite["start"], cite["end"]
    if end < start or end > len(lines):
        return fail("cite.range", f"lines {start}-{end} are outside the file ({len(lines)} lines)")
    window = normalize("\n".join(lines[start - 1 : end]))
    if wanted not in window:
        return fail("cite.quote-mismatch", f"quote not found in lines {start}-{end}")
    return []
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd tools && uv run pytest tests/test_citations.py -q`
Expected: `19 passed`. If `test_symlink_pointing_outside_is_an_escape` fails with `cite.missing-file`, `resolve()` is not following the link: check you resolve the joined path, not the string.

- [ ] **Step 5: Commit**

```bash
git add tools
git commit -m "feat(tools): add citation checks with path-escape and unicode handling" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 4: Record-level and set-level consistency checks

**Files:**
- Create: `tools/src/rrtools/consistency.py`, `tools/tests/test_consistency.py`

**Interfaces:**
- Consumes: `Issue` (Task 2), `Loaded` (Task 2).
- Produces: `check_record(rule: Mapping[str, Any], *, slice_name: str) -> list[Issue]` with codes `rule.no-cites`, `rule.question-required`, `rule.keep-ineligible`, `rule.discard-ineligible`.
- Produces: `check_set(loaded: Sequence[Loaded]) -> list[Issue]` with codes `set.duplicate-id`, `set.self-dependency`, `set.unresolved-dependency`.
- Produces constant `DISCARD_ALLOWED_SLICES = frozenset({"platform"})`.

- [ ] **Step 1: Write the failing tests**

`tools/tests/test_consistency.py`:

```python
import pytest
from helpers import make_rule

from rrtools.consistency import check_record, check_set
from rrtools.records import Loaded


def record_codes(slice_name: str = "resume-domain", **overrides: object) -> list[str]:
    return [i.code for i in check_record(make_rule(**overrides), slice_name=slice_name)]


def test_a_clean_keep_rule_passes() -> None:
    assert record_codes() == []


@pytest.mark.parametrize("confidence", ["confirmed", "inferred"])
def test_evidence_based_rules_need_a_cite(confidence: str) -> None:
    assert record_codes(confidence=confidence, cites=[], verdict="change") == ["rule.no-cites"]


def test_gap_rules_may_have_no_cites_but_need_a_question() -> None:
    assert record_codes(confidence="gap", cites=[], verdict="decide", question=None) == ["rule.question-required"]
    assert record_codes(confidence="gap", cites=[], verdict="decide", question="Is X intended?") == []


def test_decide_needs_a_question_even_when_confirmed() -> None:
    assert record_codes(verdict="decide", question="  ") == ["rule.question-required"]


@pytest.mark.parametrize(
    "override",
    [{"confidence": "inferred"}, {"intent": "incidental"}, {"intent": "unknown"}, {"stack_incidental": True}],
)
def test_keep_requires_confirmed_intended_and_not_stack_incidental(override: dict[str, object]) -> None:
    assert "rule.keep-ineligible" in record_codes(**override)


def test_discard_needs_stack_incidental_or_platform_slice() -> None:
    assert record_codes(verdict="discard") == ["rule.discard-ineligible"]
    assert record_codes(verdict="discard", stack_incidental=True) == []
    assert record_codes("platform", verdict="discard") == []


@pytest.mark.parametrize("verdict", ["change", "decide"])
def test_change_and_decide_are_always_proposable(verdict: str) -> None:
    assert record_codes(verdict=verdict, question="Why?") == []


def loaded(*rules: dict[str, object]) -> list[Loaded]:
    return [Loaded(line=n, data=r) for n, r in enumerate(rules, start=1)]


def test_clean_set_passes() -> None:
    items = loaded(make_rule(id="RES-001"), make_rule(id="RES-002", depends_on=["RES-001"]))
    assert check_set(items) == []


def test_duplicate_id_points_at_the_first_definition() -> None:
    issues = check_set(loaded(make_rule(id="RES-001"), make_rule(id="RES-001")))
    assert [(i.code, i.line) for i in issues] == [("set.duplicate-id", 2)]
    assert "line 1" in issues[0].message


def test_unresolved_and_self_dependencies() -> None:
    issues = check_set(loaded(make_rule(id="RES-001", depends_on=["RES-001", "RES-999"])))
    assert sorted(i.code for i in issues) == ["set.self-dependency", "set.unresolved-dependency"]
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_consistency.py -q`
Expected: FAIL at collection with `ModuleNotFoundError: No module named 'rrtools.consistency'`.

- [ ] **Step 3: Implement**

`tools/src/rrtools/consistency.py`:

```python
"""Record-level and set-level rules from spec sections 7 and 8 (checks 4-5 and the verdict rules)."""

from collections.abc import Mapping, Sequence
from typing import Any

from rrtools.issues import Issue
from rrtools.records import Loaded

DISCARD_ALLOWED_SLICES = frozenset({"platform"})  # S7 is classification-only (spec section 6)


def check_record(rule: Mapping[str, Any], *, slice_name: str) -> list[Issue]:
    rule_id = rule.get("id")
    issues: list[Issue] = []

    def add(code: str, message: str) -> None:
        issues.append(Issue(code, message, rule_id=rule_id))

    confidence, verdict = rule["confidence"], rule["verdict"]
    if confidence in ("confirmed", "inferred") and not rule["cites"]:
        add("rule.no-cites", f"{confidence} rules need at least one cite")
    if (confidence == "gap" or verdict == "decide") and not (rule["question"] or "").strip():
        add("rule.question-required", "gap and decide rules need a question for the author")
    keep_ok = confidence == "confirmed" and rule["intent"] == "intended" and not rule["stack_incidental"]
    if verdict == "keep" and not keep_ok:
        add("rule.keep-ineligible", "keep requires confirmed + intended + not stack_incidental")
    if verdict == "discard" and not (rule["stack_incidental"] or slice_name in DISCARD_ALLOWED_SLICES):
        add(
            "rule.discard-ineligible",
            f"discard requires stack_incidental or a slice in {sorted(DISCARD_ALLOWED_SLICES)}",
        )
    return issues


def check_set(loaded: Sequence[Loaded]) -> list[Issue]:
    issues: list[Issue] = []
    first_line: dict[str, int] = {}
    for item in loaded:
        rule_id = item.data["id"]
        if rule_id in first_line:
            message = f"{rule_id} is already defined on line {first_line[rule_id]}"
            issues.append(Issue("set.duplicate-id", message, rule_id=rule_id, line=item.line))
        else:
            first_line[rule_id] = item.line
    for item in loaded:
        rule_id = item.data["id"]
        for dep in item.data["depends_on"]:
            if dep == rule_id:
                issues.append(Issue("set.self-dependency", f"{rule_id} depends on itself", rule_id=rule_id, line=item.line))
            elif dep not in first_line:
                message = f"{rule_id} depends on {dep}, which is not defined in this file"
                issues.append(Issue("set.unresolved-dependency", message, rule_id=rule_id, line=item.line))
    return issues
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd tools && uv run pytest tests/test_consistency.py -q`
Expected: `15 passed`

- [ ] **Step 5: Commit**

```bash
git add tools
git commit -m "feat(tools): add verdict and set consistency checks" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 5: Domain-term lint

**Files:**
- Create: `tools/src/rrtools/domain_lint.py`, `tools/tests/test_domain_lint.py`

**Interfaces:**
- Consumes: `Issue` (Task 2).
- Produces: `lint_record(rule: Mapping[str, Any]) -> list[Issue]`, code `lint.stack-term`. Skips records with `stack_incidental: true`. Checks the fields `title`, `given`, `when`, `then`.

- [ ] **Step 1: Write the failing tests**

`tools/tests/test_domain_lint.py`:

```python
import pytest
from helpers import make_rule

from rrtools.domain_lint import lint_record


def messages(**overrides: object) -> list[str]:
    return [i.message for i in lint_record(make_rule(**overrides))]


def test_domain_phrasing_passes() -> None:
    assert lint_record(make_rule(title="Creating a resume with a taken slug fails")) == []


def test_spec_example_post_returns_409_is_flagged() -> None:
    found = messages(then="POST returns 409")
    assert any("http-verb" in m for m in found)
    assert any("http-status" in m for m in found)


@pytest.mark.parametrize(
    ("field", "text", "kind"),
    [
        ("then", "HTTP 409 is sent back", "http-status"),
        ("then", "the status code 404 is shown", "http-status"),
        ("when", "the client calls /api/rpc/resume/create", "route-path"),
        ("given", "the oRPC procedure is protected", "framework"),
        ("title", "React renders the list", "framework"),
        ("then", "Drizzle rejects the insert", "framework"),
    ],
)
def test_stack_terms_are_flagged_per_field(field: str, text: str, kind: str) -> None:
    found = messages(**{field: text})
    assert any(kind in m and field in m for m in found)


@pytest.mark.parametrize("text", ["returns 100 items", "Delete the resume", "reads and/or writes the file"])
def test_ordinary_prose_is_not_flagged(text: str) -> None:
    assert lint_record(make_rule(then=text)) == []


def test_stack_incidental_records_are_skipped() -> None:
    assert lint_record(make_rule(then="POST returns 409 via oRPC", stack_incidental=True)) == []


def test_issue_carries_the_rule_id() -> None:
    assert lint_record(make_rule(then="POST returns 409"))[0].rule_id == "RES-001"
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_domain_lint.py -q`
Expected: FAIL at collection with `ModuleNotFoundError: No module named 'rrtools.domain_lint'`.

- [ ] **Step 3: Implement**

`tools/src/rrtools/domain_lint.py`:

```python
"""Keep rule text at domain-operation level (spec section 7): no HTTP, routes or framework names."""

import re
from collections.abc import Mapping
from typing import Any

from rrtools.issues import Issue

FIELDS = ("title", "given", "when", "then")
_STATUS = "200|201|202|204|301|302|304|400|401|403|404|405|409|410|413|415|422|429|500|502|503|504"

# (name, pattern). Verbs and framework names are case-sensitive on purpose: "Delete the resume" is prose.
# Known limit: "returns 404 results" is flagged. Reword it, or set stack_incidental.
STACK_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("http-verb", re.compile(r"\b(?:GET|POST|PUT|PATCH|DELETE)\b")),
    (
        "http-status",
        re.compile(
            rf"\bHTTP\s+(?:status\s+)?(?:{_STATUS})\b"
            rf"|\bstatus(?:\s+code)?\s*[:=]?\s*(?:{_STATUS})\b"
            rf"|\b(?:returns?|responds?(?:\s+with)?|yields?)\s+(?:an?\s+)?(?:{_STATUS})\b",
            re.IGNORECASE,
        ),
    ),
    ("route-path", re.compile(r"(?<![\w/])/(?:api|rpc|trpc)/[\w\-./{}:]*")),
    (
        "framework",
        re.compile(r"\b(?:oRPC|tRPC|useQuery|useMutation|Drizzle|TanStack|React|Hono|Better Auth|Zod|Vite|Redis)\b"),
    ),
)


def lint_record(rule: Mapping[str, Any]) -> list[Issue]:
    if rule.get("stack_incidental"):
        return []
    issues: list[Issue] = []
    for field in FIELDS:
        text = rule.get(field, "")
        for name, pattern in STACK_PATTERNS:
            match = pattern.search(text)
            if match:
                message = (
                    f"{field} contains {name} term {match.group(0)!r}; "
                    "rewrite in domain terms or set stack_incidental"
                )
                issues.append(Issue("lint.stack-term", message, rule_id=rule.get("id")))
    return issues
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd tools && uv run pytest tests/test_domain_lint.py -q`
Expected: `13 passed`

- [ ] **Step 5: Commit**

```bash
git add tools
git commit -m "feat(tools): lint rule text for stack terms" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 6: Coverage reports

**Files:**
- Create: `tools/src/rrtools/coverage.py`, `tools/tests/test_coverage.py`

**Interfaces:**
- Consumes: `Issue`, `Severity` (Task 2).
- Produces: `normalize_path(path: str) -> str`; `cited_paths(rules: Iterable[Mapping[str, Any]]) -> set[str]`; `unmapped_test_files(rules, test_files: Iterable[str], waived: Iterable[str]) -> list[Issue]` (code `coverage.test-unmapped`); `uncited_files(rules, slice_files: Iterable[str]) -> list[Issue]` (code `coverage.file-uncited`); `read_path_list(path: Path) -> tuple[list[str], list[Issue]]` (code `io.read` on failure). Coverage issues have `Severity.REPORT`.

- [ ] **Step 1: Write the failing tests**

`tools/tests/test_coverage.py`:

```python
from pathlib import Path

from helpers import make_rule

from rrtools.coverage import cited_paths, read_path_list, uncited_files, unmapped_test_files
from rrtools.issues import Severity


def cite(path: str) -> dict[str, object]:
    return {"path": path, "start": 1, "end": 1, "quote": "x"}


def test_cited_paths_are_normalized() -> None:
    assert cited_paths([make_rule(cites=[cite("./a/../b.ts"), cite("c.ts")])]) == {"b.ts", "c.ts"}


def test_unmapped_test_files_skip_cited_and_waived() -> None:
    rules = [make_rule(cites=[cite("a.test.ts")])]
    issues = unmapped_test_files(rules, ["./a.test.ts", "b.test.ts", "c.test.ts"], waived=["c.test.ts"])
    assert [i.message.split()[0] for i in issues] == ["b.test.ts"]
    assert {i.code for i in issues} == {"coverage.test-unmapped"}
    assert {i.severity for i in issues} == {Severity.REPORT}


def test_uncited_files_lists_the_gaps_sorted() -> None:
    rules = [make_rule(cites=[cite("src/a.ts")])]
    issues = uncited_files(rules, ["src/z.ts", "src/a.ts", "src/m.ts"])
    assert [i.message.split()[0] for i in issues] == ["src/m.ts", "src/z.ts"]
    assert {i.code for i in issues} == {"coverage.file-uncited"}


def test_read_path_list_skips_blanks_and_comments(tmp_path: Path) -> None:
    path = tmp_path / "list.txt"
    path.write_text("a.ts\n\n# a comment\n  b.ts  \n", encoding="utf-8")
    assert read_path_list(path) == (["a.ts", "b.ts"], [])


def test_read_path_list_missing_file_is_an_error_issue(tmp_path: Path) -> None:
    paths, issues = read_path_list(tmp_path / "nope.txt")
    assert paths == []
    assert [(i.code, i.severity) for i in issues] == [("io.read", Severity.ERROR)]
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_coverage.py -q`
Expected: FAIL at collection with `ModuleNotFoundError: No module named 'rrtools.coverage'`.

- [ ] **Step 3: Implement**

`tools/src/rrtools/coverage.py`:

```python
"""Completeness reports (spec section 8): report-only, they never fail a run."""

import os
from collections.abc import Iterable, Mapping
from pathlib import Path
from typing import Any

from rrtools.issues import Issue, Severity


def normalize_path(path: str) -> str:
    return os.path.normpath(path).replace("\\", "/")


def cited_paths(rules: Iterable[Mapping[str, Any]]) -> set[str]:
    return {normalize_path(cite["path"]) for rule in rules for cite in rule["cites"]}


def unmapped_test_files(
    rules: Iterable[Mapping[str, Any]], test_files: Iterable[str], waived: Iterable[str]
) -> list[Issue]:
    cited = cited_paths(rules)
    skip = {normalize_path(path) for path in waived}
    missing = sorted({normalize_path(path) for path in test_files} - cited - skip)
    return [
        Issue("coverage.test-unmapped", f"{path} is cited by no rule and not waived as not-behavioral", severity=Severity.REPORT)
        for path in missing
    ]


def uncited_files(rules: Iterable[Mapping[str, Any]], slice_files: Iterable[str]) -> list[Issue]:
    missing = sorted({normalize_path(path) for path in slice_files} - cited_paths(rules))
    return [
        Issue("coverage.file-uncited", f"{path} is in the slice but cited by no rule", severity=Severity.REPORT)
        for path in missing
    ]


def read_path_list(path: Path) -> tuple[list[str], list[Issue]]:
    try:
        text = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        return [], [Issue("io.read", f"cannot read {path}: {exc}")]
    lines = [line.strip() for line in text.splitlines()]
    return [line for line in lines if line and not line.startswith("#")], []
```

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd tools && uv run pytest tests/test_coverage.py -q`
Expected: `5 passed`

- [ ] **Step 5: Commit**

```bash
git add tools
git commit -m "feat(tools): add test-coverage and uncited-file reports" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 7: Markdown renderer, CLI and end-to-end verification

**Files:**
- Create: `tools/src/rrtools/render.py`, `tools/src/rrtools/cli.py`, `tools/verify-citations`
- Create: `tools/tests/test_render.py`, `tools/tests/test_cli.py`

**Interfaces:**
- Consumes: everything from Tasks 2-6.
- Produces: `render_rules_md(slice_name: str, rules: Sequence[Mapping[str, Any]]) -> str`.
- Produces: `main(argv: Sequence[str] | None = None) -> int` with subcommands `verify-citations <rules> --source DIR --slice NAME [--test-files F] [--slice-files F] [--waived F] [--format text|json] [--limit N]` and `render-rules <rules> --slice NAME --output FILE`. Exit codes: 0 success, 1 any ERROR issue, 2 usage error (argparse). `build_parser()` is public so Task 9 can register a third subcommand.
- Produces: `tools/verify-citations`, a wrapper for the first subcommand.

- [ ] **Step 1: Write the failing tests**

`tools/tests/test_render.py`:

```python
from helpers import make_rule

from rrtools.render import render_rules_md


def test_decide_rules_come_first_and_output_is_order_independent() -> None:
    rules = [
        make_rule(id="RES-002", verdict="keep"),
        make_rule(id="RES-001", verdict="decide", question="Is the slug case-sensitive?"),
    ]
    text = render_rules_md("resume-domain", rules)
    assert text.index("RES-001") < text.index("RES-002")
    assert text == render_rules_md("resume-domain", list(reversed(rules)))


def test_header_counts_and_slice_name() -> None:
    text = render_rules_md("resume-domain", [make_rule(id="RES-001"), make_rule(id="RES-002", verdict="change")])
    assert text.startswith("# Rules: resume-domain")
    assert "2 rules (decide: 0, change: 1, keep: 1, discard: 0)" in text


def test_question_cites_and_given_when_then_are_rendered() -> None:
    text = render_rules_md("s", [make_rule(verdict="decide", question="Why?")])
    assert "> Question: Why?" in text
    assert "`a.ts:1-2`" in text
    assert "**Given** a user already owns a resume" in text
    assert "**Then** creation is rejected" in text
```

`tools/tests/test_cli.py`:

```python
import json
import logging
from pathlib import Path

import pytest
from helpers import make_rule, write_jsonl

from rrtools.cli import main

CITE_A = {"path": "a.ts", "start": 1, "end": 1, "quote": "line one"}


@pytest.fixture
def workspace(tmp_path: Path) -> Path:
    source = tmp_path / "source"
    source.mkdir()
    (source / "a.ts").write_text("line one\nexport const a = 1;\n", encoding="utf-8")
    write_jsonl(tmp_path / "rules.jsonl", [make_rule(id="RES-001"), make_rule(id="RES-002", cites=[CITE_A])])
    return tmp_path


def verify(workspace: Path, *extra: str) -> int:
    argv = ["verify-citations", str(workspace / "rules.jsonl"), "--source", str(workspace / "source"),
            "--slice", "resume-domain", *extra]
    return main(argv)


def test_clean_run_exits_zero(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    assert verify(workspace) == 0
    assert "2 rules, 0 errors, 0 reports" in capsys.readouterr().out


def test_bad_quote_exits_one(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    bad = {**CITE_A, "quote": "not in the file"}
    write_jsonl(workspace / "rules.jsonl", [make_rule(cites=[bad])])
    assert verify(workspace) == 1
    assert "cite.quote-mismatch" in capsys.readouterr().out


def test_empty_rules_file_fails_instead_of_passing(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    (workspace / "rules.jsonl").write_text("", encoding="utf-8")
    assert verify(workspace) == 1
    assert "jsonl.empty" in capsys.readouterr().out


def test_malformed_line_is_reported_with_its_line_number(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    with (workspace / "rules.jsonl").open("a", encoding="utf-8") as handle:
        handle.write('{"id"\n')
    assert verify(workspace) == 1
    out = capsys.readouterr().out
    assert "jsonl.parse" in out and "-@3" in out


def test_stack_terms_fail_the_run(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    write_jsonl(workspace / "rules.jsonl", [make_rule(then="POST returns 409")])
    assert verify(workspace) == 1
    assert "lint.stack-term" in capsys.readouterr().out


def test_schema_failures_skip_the_semantic_checks(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    broken = make_rule(kind="nope", cites=[{**CITE_A, "path": "missing.ts"}])
    write_jsonl(workspace / "rules.jsonl", [broken])
    assert verify(workspace) == 1
    out = capsys.readouterr().out
    assert "schema.invalid" in out and "cite." not in out


def test_json_format_ends_with_a_summary(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    assert verify(workspace, "--format", "json") == 0
    last = json.loads(capsys.readouterr().out.strip().splitlines()[-1])
    assert last == {"summary": {"rules": 2, "errors": 0, "reports": 0}}


def test_coverage_reports_never_fail_the_run(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    tests = workspace / "tests.txt"
    tests.write_text("tests/x.test.ts\n", encoding="utf-8")
    assert verify(workspace, "--test-files", str(tests)) == 0
    assert "coverage.test-unmapped" in capsys.readouterr().out

    waived = workspace / "waived.txt"
    waived.write_text("tests/x.test.ts\n", encoding="utf-8")
    assert verify(workspace, "--test-files", str(tests), "--waived", str(waived)) == 0
    assert "coverage.test-unmapped" not in capsys.readouterr().out


def test_unreadable_list_is_an_error(workspace: Path, capsys: pytest.CaptureFixture[str]) -> None:
    assert verify(workspace, "--test-files", str(workspace / "nope.txt")) == 1
    assert "io.read" in capsys.readouterr().out


def test_run_id_is_logged(workspace: Path, caplog: pytest.LogCaptureFixture) -> None:
    caplog.set_level(logging.INFO, logger="rrtools")
    verify(workspace)
    assert "event=verify.start" in caplog.text and "run=" in caplog.text


def test_render_writes_markdown(workspace: Path) -> None:
    out = workspace / "rules.md"
    assert main(["render-rules", str(workspace / "rules.jsonl"), "--slice", "resume-domain", "--output", str(out)]) == 0
    assert out.read_text(encoding="utf-8").startswith("# Rules: resume-domain")


def test_render_refuses_invalid_records_and_writes_nothing(workspace: Path) -> None:
    write_jsonl(workspace / "rules.jsonl", [make_rule(kind="nope")])
    out = workspace / "rules.md"
    assert main(["render-rules", str(workspace / "rules.jsonl"), "--slice", "s", "--output", str(out)]) == 1
    assert not out.exists()
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_render.py tests/test_cli.py -q`
Expected: FAIL at collection with `ModuleNotFoundError: No module named 'rrtools.render'`.

- [ ] **Step 3: Implement the renderer**

`tools/src/rrtools/render.py`:

```python
"""Render rules.jsonl as reviewable markdown (spec section 4: spec/<slice>/rules.md)."""

from collections.abc import Mapping, Sequence
from typing import Any

VERDICT_ORDER = ("decide", "change", "keep", "discard")  # what the author must act on comes first


def render_rules_md(slice_name: str, rules: Sequence[Mapping[str, Any]]) -> str:
    ordered = sorted(rules, key=lambda r: (VERDICT_ORDER.index(r["verdict"]), r["id"]))
    counts = ", ".join(f"{v}: {sum(1 for r in rules if r['verdict'] == v)}" for v in VERDICT_ORDER)
    out = [f"# Rules: {slice_name}", "", f"{len(rules)} rules ({counts})", ""]
    for r in ordered:
        flags = f"`{r['kind']}` | confidence **{r['confidence']}** | intent **{r['intent']}** | verdict **{r['verdict']}**"
        if r["stack_incidental"]:
            flags += " | stack-incidental"
        out += [f"### {r['id']} - {r['title']}", "", flags, ""]
        out += [f"- **Given** {r['given']}", f"- **When** {r['when']}", f"- **Then** {r['then']}", ""]
        out += [f"- cite `{c['path']}:{c['start']}-{c['end']}`" for c in r["cites"]]
        if r["question"]:
            out += ["", f"> Question: {r['question']}"]
        out.append("")
    return "\n".join(out).rstrip() + "\n"
```

- [ ] **Step 4: Implement the CLI**

`tools/src/rrtools/cli.py`:

```python
"""Command line entry point: rrtools verify-citations | render-rules."""

import argparse
import json
import logging
import sys
import uuid
from collections.abc import Sequence
from dataclasses import asdict, replace
from pathlib import Path
from typing import Any

from rrtools import citations, consistency, coverage, domain_lint, records, render, schema
from rrtools.issues import Issue, Severity

EXIT_OK = 0
EXIT_FAIL = 1
DEFAULT_TEXT_LIMIT = 200  # issues printed in text mode; --limit 0 prints all

log = logging.getLogger("rrtools")


def _log(run_id: str, event: str, **fields: object) -> None:
    pairs = " ".join(f"{key}={value}" for key, value in fields.items())
    log.info("run=%s event=%s %s", run_id, event, pairs)


def _emit(run_id: str, event: str, fmt: str, count: int, unit: str, issues: Sequence[Issue], limit: int) -> int:
    ordered = sorted(issues, key=lambda i: (i.severity is not Severity.ERROR, i.line or 0, i.code, i.message))
    errors = sum(1 for i in issues if i.severity is Severity.ERROR)
    reports = len(issues) - errors
    if fmt == "json":
        for issue in ordered:
            print(json.dumps(asdict(issue)))
        print(json.dumps({"summary": {unit: count, "errors": errors, "reports": reports}}))
    else:
        shown = ordered if limit == 0 else ordered[:limit]
        for i in shown:
            where = f"{i.rule_id or '-'}@{i.line or '-'}"
            print(f"{i.severity.value.upper():6} {i.code:26} {where:14} {i.message}")
        if len(shown) < len(ordered):
            print(f"... {len(ordered) - len(shown)} more (use --limit 0)")
        print(f"{count} {unit}, {errors} errors, {reports} reports")
    _log(run_id, f"{event}.done", **{unit: count}, errors=errors, reports=reports)
    return EXIT_FAIL if errors else EXIT_OK


def _coverage_issues(args: argparse.Namespace, rules: Sequence[dict[str, Any]]) -> list[Issue]:
    issues: list[Issue] = []
    waived: list[str] = []
    if args.waived:
        waived, problems = coverage.read_path_list(args.waived)
        issues += problems
    if args.test_files:
        tests, problems = coverage.read_path_list(args.test_files)
        issues += problems
        issues += coverage.unmapped_test_files(rules, tests, waived)
    if args.slice_files:
        files, problems = coverage.read_path_list(args.slice_files)
        issues += problems
        issues += coverage.uncited_files(rules, files)
    return issues


def _verify(args: argparse.Namespace) -> int:
    run_id = uuid.uuid4().hex[:8]
    _log(run_id, "verify.start", rules=args.rules, source=args.source, slice=args.slice)
    loaded, issues = records.load_rules(args.rules)
    valid: list[records.Loaded] = []
    for item in loaded:
        problems = schema.validate_record(item.data, line=item.line)
        issues += problems
        if not problems:
            valid.append(item)
    for item in valid:
        found = [
            *citations.check_cites(item.data, args.source),
            *consistency.check_record(item.data, slice_name=args.slice),
            *domain_lint.lint_record(item.data),
        ]
        issues += [replace(issue, line=item.line) for issue in found]
    issues += consistency.check_set(valid)
    issues += _coverage_issues(args, [item.data for item in valid])
    return _emit(run_id, "verify", args.format, len(loaded), "rules", issues, args.limit)


def _render(args: argparse.Namespace) -> int:
    run_id = uuid.uuid4().hex[:8]
    loaded, issues = records.load_rules(args.rules)
    for item in loaded:
        issues += schema.validate_record(item.data, line=item.line)
    if issues:
        return _emit(run_id, "render", args.format, len(loaded), "rules", issues, args.limit)
    args.output.write_text(render.render_rules_md(args.slice, [item.data for item in loaded]), encoding="utf-8")
    _log(run_id, "render.written", output=args.output, rules=len(loaded))
    return EXIT_OK


def _common(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("--format", choices=("text", "json"), default="text")
    parser.add_argument("--limit", type=int, default=DEFAULT_TEXT_LIMIT, help="max issues in text mode; 0 = all")


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="rrtools")
    sub = parser.add_subparsers(dest="command", required=True)

    verify = sub.add_parser("verify-citations", help="check rules.jsonl against the source snapshot")
    verify.add_argument("rules", type=Path)
    verify.add_argument("--source", type=Path, required=True, help="snapshot root that cites are relative to")
    verify.add_argument("--slice", required=True, help="slice name ('platform' for S7)")
    verify.add_argument("--test-files", type=Path, help="newline list of the slice's test files (report only)")
    verify.add_argument("--slice-files", type=Path, help="newline list of the slice's source files (report only)")
    verify.add_argument("--waived", type=Path, help="newline list of test files marked not-behavioral")
    _common(verify)
    verify.set_defaults(handler=_verify)

    render_cmd = sub.add_parser("render-rules", help="render rules.jsonl to markdown")
    render_cmd.add_argument("rules", type=Path)
    render_cmd.add_argument("--slice", required=True)
    render_cmd.add_argument("--output", type=Path, required=True)
    _common(render_cmd)
    render_cmd.set_defaults(handler=_render)

    return parser


def main(argv: Sequence[str] | None = None) -> int:
    logging.basicConfig(stream=sys.stderr, level=logging.INFO, format="%(asctime)s %(levelname)s %(message)s")
    args = build_parser().parse_args(argv)
    return args.handler(args)
```

`tools/verify-citations`:

```bash
#!/usr/bin/env bash
# verify-citations <rules.jsonl> --source DIR --slice NAME [...]   (see: rrtools verify-citations --help)
exec uv run --project "$(dirname "$(readlink -f "$0")")" rrtools verify-citations "$@"
```

Run: `chmod +x tools/verify-citations`

- [ ] **Step 5: Run the whole suite to verify it passes**

Run: `cd tools && uv run pytest -q`
Expected: all pass. If `test_run_id_is_logged` fails because `caplog.text` is empty, the logger name is wrong: it must be `"rrtools"`.

- [ ] **Step 6: Smoke-test the wrapper outside pytest**

Run from `~/dev/rr-reimpl`:

```bash
mkdir -p /tmp/rr-smoke/source && printf 'line one\nexport const a = 1;\n' > /tmp/rr-smoke/source/a.ts
printf '%s\n' '{"id":"RES-001","kind":"invariant","title":"t","given":"g","when":"w","then":"t","cites":[{"path":"a.ts","start":1,"end":2,"quote":"export const a = 1;"}],"origin":"code","confidence":"confirmed","intent":"intended","stack_incidental":false,"verdict":"keep","verdict_reason":"r","depends_on":[],"oracle":[],"question":null}' > /tmp/rr-smoke/rules.jsonl
tools/verify-citations /tmp/rr-smoke/rules.jsonl --source /tmp/rr-smoke/source --slice smoke; echo "exit=$?"
```

Expected: `1 rules, 0 errors, 0 reports` and `exit=0`, with a `run=... event=verify.start` line on stderr. Then `rm -rf /tmp/rr-smoke`.

- [ ] **Step 7: Commit**

```bash
git add tools
git commit -m "feat(tools): add rules renderer, CLI and verify-citations wrapper" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 8: Stage 0 token inventory

**Files:**
- Create: `tools/inventory.sh`, `tools/tests/test_inventory.py`
- Create (generated, committed): `extract/inventory/token-counts.tsv`

**Interfaces:**
- Consumes: the `source/` snapshot from Task 1; `repomix` on `PATH`.
- Produces: `tools/inventory.sh <source_dir> <out_dir>` writes `<out_dir>/token-counts.tsv` with header `package<TAB>files<TAB>tokens_full<TAB>tokens_compressed`, one row per directory under `apps/` and `packages/`, and packs under `<out_dir>/packs/` (gitignored). Exit 0 if every package packed, 1 otherwise (failed rows read `ERR`).

- [ ] **Step 1: Write the failing tests**

`tools/tests/test_inventory.py`:

```python
import os
import subprocess
from pathlib import Path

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
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_inventory.py -q`
Expected: FAIL; `inventory.sh` does not exist, so the first test errors (`bash: ...inventory.sh: No such file` / missing `token-counts.tsv`).

- [ ] **Step 3: Implement `tools/inventory.sh`**

```bash
#!/usr/bin/env bash
# inventory.sh <source_dir> <out_dir>
# Per-package repomix token counts (full and --compress) -> <out_dir>/token-counts.tsv; packs in <out_dir>/packs/.
set -uo pipefail

src=$(cd "${1:?source_dir}" && pwd -P)
out=${2:?out_dir}
mkdir -p "$out/packs"
packs=$(cd "$out/packs" && pwd -P)
tsv="$out/token-counts.tsv"
# translation catalogs and static assets are data, not behavior
ignore='**/locales/**,**/public/**,**/*.po,**/pnpm-lock.yaml'

strip_ansi() { sed -E 's/\x1b\[[0-9;?]*[A-Za-z]//g'; }
field() { sed -n "s/.*$1: *\([0-9,]*\) $2.*/\1/p" | tail -1 | tr -d ,; }

# pack <pkg> <outfile> [repomix flags...] -> prints "<files> <tokens>"; fails if repomix fails or output is unparseable
pack() {
  local pkg=$1 file=$2 log files tokens
  shift 2
  log=$(repomix "$src" --include "$pkg/**" --ignore "$ignore" --style markdown --no-file-summary "$@" -o "$file" 2>&1 | strip_ansi) || return 1
  files=$(printf '%s\n' "$log" | field "Total Files" files)
  tokens=$(printf '%s\n' "$log" | field "Total Tokens" tokens)
  [ -n "$files" ] && [ -n "$tokens" ] || return 1
  echo "$files $tokens"
}

printf 'package\tfiles\ttokens_full\ttokens_compressed\n' > "$tsv"
fail=0
for dir in "$src"/apps/* "$src"/packages/*; do
  [ -d "$dir" ] || continue
  pkg=${dir#"$src"/}
  name=${pkg//\//__}
  if full=$(pack "$pkg" "$packs/$name.full.md") && comp=$(pack "$pkg" "$packs/$name.compressed.md" --compress); then
    printf '%s\t%s\t%s\t%s\n' "$pkg" "${full% *}" "${full#* }" "${comp#* }" >> "$tsv"
  else
    printf '%s\tERR\tERR\tERR\n' "$pkg" >> "$tsv"
    fail=1
  fi
done
exit "$fail"
```

Run: `chmod +x tools/inventory.sh`

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd tools && uv run pytest tests/test_inventory.py -q`
Expected: `3 passed`

- [ ] **Step 5: Run it on the real snapshot**

Run from `~/dev/rr-reimpl`:

```bash
bash tools/inventory.sh source extract/inventory; echo "exit=$?"
column -t -s$'\t' extract/inventory/token-counts.tsv
awk -F'\t' 'NR>1 && $3!="ERR"{f+=$3;c+=$4} END{print "total tokens: full",f,"compressed",c}' extract/inventory/token-counts.tsv
```

Expected: `exit=0`; 20 data rows (`apps/server`, `apps/web`, and the 18 directories under `packages/`); a `total tokens` line. My unmeasured estimate for the full total is above 1 million tokens. **A different number is a finding to record in `slice-map.md` (Task 9), not a failure.** If any row reads `ERR`, run `repomix source --include "<pkg>/**" --style markdown -o /tmp/x.md` by hand for that package and read the error before continuing.

- [ ] **Step 6: Commit**

```bash
git add tools extract/inventory/token-counts.tsv
git commit -m "feat(tools): add stage 0 token inventory and run it on the RR snapshot" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 9: Slice-partition checker, draft slice map, and the stage 0 gate

**Files:**
- Create: `tools/src/rrtools/slices.py`, `tools/tests/test_slices.py`
- Modify: `tools/src/rrtools/cli.py` (register `check-slices`)
- Create: `extract/slices.json`, `extract/slice-map.md`

**Interfaces:**
- Consumes: `Issue`, `Severity` (Task 2); `build_parser`, `_emit`, `_common`, `_log` in `cli.py` (Task 7).
- Produces `rrtools.slices`: `SliceDef`, `SliceMap` (methods `claimers(path)`, `owners(path)`, `owner_of(path)`); `parse_slice_map(raw) -> tuple[SliceMap | None, list[Issue]]`; `load_slice_map(path)`; `list_files(root) -> list[str]`; `check_partition(files, slice_map) -> tuple[list[Issue], Counter[str]]`; `load_graph(path)`; `cross_slice_edges(graph, slice_map, root) -> dict[tuple[str, str], int]`. Codes: `slices.config`, `slices.unassigned`, `slices.multi-assigned`, `slices.dead-pattern` (REPORT), `io.read`.
- Semantics: a file's owners are the slices that include it and do not exclude it. A file no slice claims falls back to `ignored` (the glob needs a written reason). More than one owning slice is an error. A file with no owner is an error.
- Produces CLI: `rrtools check-slices --source DIR --slices FILE [--graph FILE] [--format text|json] [--limit N]`.

- [ ] **Step 1: Write the failing tests**

`tools/tests/test_slices.py`:

```python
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
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_slices.py -q`
Expected: FAIL at collection with `ModuleNotFoundError: No module named 'rrtools.slices'`.

- [ ] **Step 3: Implement `tools/src/rrtools/slices.py`**

```python
"""Stage 0 partition check (spec section 5): every snapshot file is in exactly one slice, or falls to 'ignored'."""

import json
import os
from collections import Counter
from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path, PurePosixPath
from typing import Any

from rrtools.issues import Issue, Severity

SKIP_DIRS = frozenset({".git", ".ua", ".understand-anything", "node_modules"})
IGNORED_OWNER = "<ignored>"
UNASSIGNED = "<unassigned>"
CONFLICT = "<conflict>"
GRAPH_EDGE_TYPES = frozenset({"imports", "calls", "depends_on"})
MAX_GRAPH_BYTES = 200 * 1024 * 1024  # bytes; a larger graph file is refused


def _matches(path: str, patterns: Iterable[str]) -> bool:
    posix = PurePosixPath(path)
    return any(posix.full_match(pattern) for pattern in patterns)


@dataclass(frozen=True)
class SliceDef:
    include: tuple[str, ...]
    exclude: tuple[str, ...] = ()


@dataclass(frozen=True)
class SliceMap:
    slices: dict[str, SliceDef]
    ignored: dict[str, str]  # glob -> reason; the fallback bucket for files no slice claims

    def claimers(self, path: str) -> list[str]:
        return [n for n, d in self.slices.items() if _matches(path, d.include) and not _matches(path, d.exclude)]

    def owners(self, path: str) -> list[str]:
        claimed = self.claimers(path)
        if claimed:
            return claimed
        return [IGNORED_OWNER] if _matches(path, self.ignored) else []

    def owner_of(self, path: str) -> str | None:
        owners = self.owners(path)
        return owners[0] if len(owners) == 1 and owners[0] != IGNORED_OWNER else None


def _is_str_list(value: object) -> bool:
    return isinstance(value, list) and all(isinstance(item, str) for item in value)


def parse_slice_map(raw: Mapping[str, Any]) -> tuple[SliceMap | None, list[Issue]]:
    issues: list[Issue] = []

    def bad(message: str) -> None:
        issues.append(Issue("slices.config", message))

    slices_raw = raw.get("slices")
    ignored_raw = raw.get("ignored", {})
    if not isinstance(slices_raw, dict) or not slices_raw:
        bad("'slices' must be a non-empty object")
        return None, issues
    if not isinstance(ignored_raw, dict):
        bad("'ignored' must be an object of glob -> reason")
        return None, issues

    slices: dict[str, SliceDef] = {}
    for name, body in slices_raw.items():
        include = body.get("include") if isinstance(body, dict) else None
        exclude = body.get("exclude", []) if isinstance(body, dict) else None
        if not _is_str_list(include) or not include:
            bad(f"slice {name}: 'include' must be a non-empty list of globs")
        elif not _is_str_list(exclude):
            bad(f"slice {name}: 'exclude' must be a list of globs")
        else:
            slices[name] = SliceDef(tuple(include), tuple(exclude))
    for pattern, reason in ignored_raw.items():
        if not isinstance(reason, str) or not reason.strip():
            bad(f"ignored {pattern!r}: a non-empty reason is required")
    if issues:
        return None, issues
    return SliceMap(slices, dict(ignored_raw)), []


def load_slice_map(path: Path) -> tuple[SliceMap | None, list[Issue]]:
    try:
        raw = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
        return None, [Issue("io.read", f"cannot read slice map {path}: {exc}")]
    if not isinstance(raw, dict):
        return None, [Issue("slices.config", "slice map must be a JSON object")]
    return parse_slice_map(raw)


def list_files(root: Path) -> list[str]:
    found: list[str] = []
    for current, dirs, files in os.walk(root):
        dirs[:] = sorted(d for d in dirs if d not in SKIP_DIRS)
        base = Path(current).relative_to(root)
        found.extend((base / name).as_posix() for name in files)
    return sorted(found)


def check_partition(files: Sequence[str], slice_map: SliceMap) -> tuple[list[Issue], Counter[str]]:
    issues: list[Issue] = []
    counts: Counter[str] = Counter()
    unclaimed: list[str] = []
    for path in files:
        if not slice_map.claimers(path):
            unclaimed.append(path)
        owners = slice_map.owners(path)
        if not owners:
            counts[UNASSIGNED] += 1
            issues.append(Issue("slices.unassigned", f"{path} belongs to no slice and matches no ignored pattern"))
        elif len(owners) > 1:
            counts[CONFLICT] += 1
            issues.append(Issue("slices.multi-assigned", f"{path} is claimed by {', '.join(owners)}"))
        else:
            counts[owners[0]] += 1
    issues += _dead_patterns(files, unclaimed, slice_map)
    return issues, counts


def _dead_patterns(files: Sequence[str], unclaimed: Sequence[str], slice_map: SliceMap) -> list[Issue]:
    issues: list[Issue] = []
    for name, definition in slice_map.slices.items():
        for pattern in definition.include:
            if not _matches_any(files, pattern):
                message = f"slice {name}: include {pattern!r} matches no file"
                issues.append(Issue("slices.dead-pattern", message, severity=Severity.REPORT))
    for pattern in slice_map.ignored:
        if not _matches_any(unclaimed, pattern):
            message = f"ignored {pattern!r} matches no file that a slice leaves unclaimed"
            issues.append(Issue("slices.dead-pattern", message, severity=Severity.REPORT))
    return issues


def _matches_any(paths: Iterable[str], pattern: str) -> bool:
    return any(PurePosixPath(path).full_match(pattern) for path in paths)


def load_graph(path: Path) -> tuple[dict[str, Any] | None, list[Issue]]:
    try:
        if path.stat().st_size > MAX_GRAPH_BYTES:
            return None, [Issue("io.read", f"graph {path} exceeds {MAX_GRAPH_BYTES} bytes")]
        raw = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
        return None, [Issue("io.read", f"cannot read graph {path}: {exc}")]
    if not isinstance(raw, dict):
        return None, [Issue("io.read", f"graph {path} is not a JSON object")]
    return raw, []


def _relative(file_path: str, root: Path) -> str | None:
    path = Path(file_path)
    if path.is_absolute():
        try:
            path = path.relative_to(root)
        except ValueError:
            return None
    return PurePosixPath(os.path.normpath(path.as_posix())).as_posix()


def cross_slice_edges(graph: Mapping[str, Any], slice_map: SliceMap, root: Path) -> dict[tuple[str, str], int]:
    paths = {n["id"]: n["filePath"] for n in graph.get("nodes", []) if n.get("id") and n.get("filePath")}
    counts: Counter[tuple[str, str]] = Counter()
    for edge in graph.get("edges", []):
        if edge.get("type") not in GRAPH_EDGE_TYPES:
            continue
        source, target = paths.get(edge.get("source")), paths.get(edge.get("target"))
        if not source or not target:
            continue
        a, b = _relative(source, root), _relative(target, root)
        src_slice = slice_map.owner_of(a) if a else None
        dst_slice = slice_map.owner_of(b) if b else None
        if src_slice and dst_slice and src_slice != dst_slice:
            counts[(src_slice, dst_slice)] += 1
    return dict(counts)
```

- [ ] **Step 4: Register `check-slices` in `tools/src/rrtools/cli.py`**

Three edits.

(a) Replace the imports block's first two import lines:

```python
from collections.abc import Sequence
```
with
```python
from collections import Counter
from collections.abc import Sequence
```
and replace
```python
from rrtools import citations, consistency, coverage, domain_lint, records, render, schema
```
with
```python
from rrtools import citations, consistency, coverage, domain_lint, records, render, schema, slices
```

(b) Insert this function directly above `def _common(`:

```python
def _check_slices(args: argparse.Namespace) -> int:
    run_id = uuid.uuid4().hex[:8]
    _log(run_id, "slices.start", source=args.source, slices=args.slices)
    slice_map, issues = slices.load_slice_map(args.slices)
    files: list[str] = []
    counts: Counter[str] = Counter()
    edges: dict[tuple[str, str], int] = {}
    if slice_map is not None:
        files = slices.list_files(args.source)
        found, counts = slices.check_partition(files, slice_map)
        issues += found
        if args.graph:
            graph, problems = slices.load_graph(args.graph)
            issues += problems
            if graph is not None:
                edges = slices.cross_slice_edges(graph, slice_map, args.source.resolve())
    code = _emit(run_id, "slices", args.format, len(files), "files", issues, args.limit)
    if args.format == "text":
        print("slice counts:")
        for name, number in sorted(counts.items()):
            print(f"  {name:14} {number}")
        if edges:
            print("cross-slice edges (source -> target: count):")
            for (source, target), number in sorted(edges.items(), key=lambda item: -item[1]):
                print(f"  {source} -> {target}: {number}")
    return code
```

(c) Insert this block in `build_parser()` immediately before `return parser`:

```python
    check = sub.add_parser("check-slices", help="check every snapshot file is in exactly one slice or ignored")
    check.add_argument("--source", type=Path, required=True, help="snapshot root")
    check.add_argument("--slices", type=Path, required=True, help="slice map, e.g. extract/slices.json")
    check.add_argument("--graph", type=Path, help="Understand-Anything knowledge-graph.json (cross-slice edge counts)")
    _common(check)
    check.set_defaults(handler=_check_slices)

```

- [ ] **Step 5: Run the whole suite to verify it passes**

Run: `cd tools && uv run pytest -q`
Expected: all pass. If `test_double_star_matches_nested_paths` fails, `PurePosixPath.full_match` does not treat `**` the way this plan assumes on your Python build: check `python --version` is >= 3.13, then fix `_matches` rather than loosening the test.

- [ ] **Step 6: Write the draft slice map for RR**

`extract/slices.json`:

```json
{
  "slices": {
    "S1a": {
      "include": [
        "packages/schema/src/resume/**",
        "packages/schema/src/icons.ts",
        "packages/resume/src/*.ts",
        "packages/api/src/features/resume/**",
        "packages/db/src/schema/resume.ts"
      ],
      "exclude": ["packages/resume/src/cover-letter*"]
    },
    "S1b": {"include": ["packages/resume/src/stylesheet/**"]},
    "S1c": {"include": ["packages/resume/src/ats/**", "packages/resume/src/ats-pdf/**"]},
    "S2": {
      "include": [
        "packages/pdf/**",
        "packages/fonts/**",
        "packages/schema/src/templates.ts",
        "tests/e2e/specs/pdf-text.spec.ts"
      ]
    },
    "S3": {
      "include": [
        "packages/import/**",
        "packages/docx/**",
        "packages/odt/**",
        "tests/e2e/specs/json-export-import.spec.ts"
      ]
    },
    "S4": {
      "include": [
        "packages/schema/src/cover-letter/**",
        "packages/schema/src/applications/**",
        "packages/schema/src/career.ts",
        "packages/resume/src/cover-letter*",
        "packages/api/src/features/cover-letters/**",
        "packages/api/src/features/career/**",
        "packages/api/src/features/applications/**",
        "packages/api/src/features/statistics/**",
        "packages/db/src/schema/career.ts",
        "packages/db/src/schema/cover-letter.ts",
        "packages/db/src/schema/applications.ts",
        "tests/e2e/specs/career.spec.ts",
        "tests/e2e/specs/job-saving.spec.ts"
      ]
    },
    "S5": {
      "include": [
        "packages/ai/**",
        "packages/mcp/**",
        "packages/dsh-plugin/**",
        "packages/api/src/features/agent/**",
        "packages/api/src/features/ai/**",
        "packages/api/src/features/ai-providers/**",
        "packages/api/src/features/web-access/**",
        "packages/api/src/features/mcp/**",
        "packages/db/src/schema/agent.ts",
        "packages/db/src/schema/web-access.ts",
        "tests/e2e/specs/assistant.spec.ts",
        "tests/e2e/specs/web-access.spec.ts"
      ]
    },
    "S6": {
      "include": [
        "apps/web/src/**",
        "apps/web/DESIGN.md",
        "apps/web/PRODUCT.md",
        "packages/ui/**",
        "tests/e2e/specs/builder-save-navigation.spec.ts",
        "tests/e2e/specs/section-editing.spec.ts"
      ]
    },
    "S7": {
      "include": [
        "apps/server/**",
        "packages/auth/**",
        "packages/env/**",
        "packages/email/**",
        "packages/db/**",
        "packages/api/**",
        "packages/utils/**",
        "packages/config/**",
        "tests/e2e/fixtures/**",
        "tests/e2e/specs/auth.spec.ts",
        "tests/e2e/specs/guest.spec.ts",
        "tests/e2e/specs/oauth-consent.spec.ts",
        "tests/e2e/specs/public-sharing.spec.ts",
        "tests/e2e/specs/share-history.spec.ts",
        "tests/e2e/specs/sharing-password.spec.ts"
      ],
      "exclude": [
        "packages/api/src/features/resume/**",
        "packages/api/src/features/cover-letters/**",
        "packages/api/src/features/career/**",
        "packages/api/src/features/applications/**",
        "packages/api/src/features/statistics/**",
        "packages/api/src/features/agent/**",
        "packages/api/src/features/ai/**",
        "packages/api/src/features/ai-providers/**",
        "packages/api/src/features/web-access/**",
        "packages/api/src/features/mcp/**",
        "packages/db/src/schema/resume.ts",
        "packages/db/src/schema/career.ts",
        "packages/db/src/schema/cover-letter.ts",
        "packages/db/src/schema/applications.ts",
        "packages/db/src/schema/agent.ts",
        "packages/db/src/schema/web-access.ts"
      ]
    }
  },
  "ignored": {
    "*": "root-level config and docs (package.json, Dockerfile, README, lockfile, ...)",
    "packages/*/*": "package-level config in packages split across slices (package.json, tsconfig.json, turbo.json)",
    "apps/*/*": "app-level config (package.json, tsconfig.json, vite and vitest config, index.html)",
    "apps/web/locales/**": "translation catalogs: data, not behavior (stage 1 uses one source locale)",
    "apps/web/public/**": "static assets and template previews",
    "docs/**": "documentation; cited as origin:docs, not extracted as source",
    "migrations/**": "SQL history; summarized by pg_dump in stage 1",
    "cloudron/**": "deployment packaging",
    "plugins/**": "agent plugin packaging; not reviewed at draft time, confirm at the gate",
    "tooling/**": "dev-only scripts, not runtime (RR CLAUDE.md ownership map)",
    "tests/e2e/*.md": "e2e documentation",
    ".github/**": "CI workflows",
    ".vscode/**": "editor configuration"
  }
}
```

- [ ] **Step 7: Iterate the partition until it is clean**

Run from `~/dev/rr-reimpl`:

```bash
cd tools && uv run rrtools check-slices --source ../source --slices ../extract/slices.json --limit 0; echo "exit=$?"
```

Expected on the first run: `exit=1` with some `slices.unassigned` lines for directories this draft did not anticipate. For each unassigned path, add it to exactly one slice's `include` (if it is behavior) or to `ignored` with a written reason (if it is not), then rerun. Repeat until the output ends with `0 errors` and `exit=0`. `slices.dead-pattern` lines are reports: remove a dead glob if it is clearly a typo, otherwise leave it and mention it in `slice-map.md`. Do not loosen a glob to `**` to silence an error; each assignment is a judgment the author will review.

- [ ] **Step 8: Build the knowledge graph (optional but recommended)**

Invoke the `understand-anything:understand` skill with these arguments:

```
/home/svnbjrn/dev/rr-reimpl/source --exclude "apps/web/locales/*,apps/web/public/*,docs/*,migrations/*,pnpm-lock.yaml"
```

Expected: `source/.ua/knowledge-graph.json` (or `source/.understand-anything/` if that directory already exists). The run is a multi-agent job over about 2,000 files; if it looks unexpectedly long or costly, stop it and record "graph not run: <reason>" in `slice-map.md` instead, because the partition check does not depend on it. After it finishes:

```bash
mkdir -p extract/graph && cp source/.ua/knowledge-graph.json extract/graph/knowledge-graph.json
cd tools && uv run rrtools check-slices --source ../source --slices ../extract/slices.json --graph ../extract/graph/knowledge-graph.json --limit 0
```

Expected: the same clean partition, plus a `cross-slice edges` table sorted by count. `extract/graph/` is gitignored.

- [ ] **Step 9: Write `extract/slice-map.md`**

Fill every field from the outputs of Steps 5, 7 and 8. Do not leave a field empty: write "not run: <reason>" where a step was skipped.

```markdown
# Slice map: Reactive-Resume @ ef0c187eb (draft for the stage 0 gate)

Snapshot: 2024 files at `ef0c187eb4748dc25c72500a0641c23d889aab12`.
Token inventory: `extract/inventory/token-counts.tsv`; total full <N> tokens, compressed <N> (the pre-run estimate was > 1M).

## Partition (from `rrtools check-slices`)

| Slice | Files | Route |
|---|---|---|
| S1a | <n> | spec, thin |
| S1b | <n> | port |
| S1c | <n> | port |
| S2 | <n> | port |
| S3 | <n> | port |
| S4 | <n> | spec |
| S5 | <n> | spec |
| S6 | <n> | spec |
| S7 | <n> | spec, classify only |
| ignored | <n> | n/a |

## Cross-slice coupling (top 15 edges by count)

<paste the table from Step 8, or "graph not run: <reason>">

## Review items for the author

1. **S1 split.** `packages/resume` hides a stylesheet engine (S1b), an ATS analyzer (S1c) and patch/proposals (S1a). The draft encodes the split; confirm or reject it.
2. **`plugins/` (root).** Parked in `ignored` without review. State what it is: <one line after reading `plugins/reactive-resume`>.
3. **`packages/dsh-plugin`.** Placed in S5 (AI). Confirm.
4. **`packages/api/src/features/{documents,storage,flags,auth}`.** Fall to S7 by default. `documents` may be export/render plumbing for S2 or S3: <finding>.
5. **e2e specs.** Assigned by filename to the slice they exercise (14 specs). Confirm none spans two slices.
6. **Largest coupling.** <one sentence naming the heaviest cross-slice edge and what it implies for build order>.
7. **Dead patterns.** <list from the checker, or "none">.
```

- [ ] **Step 10: Final verification and commit**

Run: `cd tools && uv run pytest -q`
Expected: all tests pass (record the exact count in the commit body).

```bash
git add tools extract/slices.json extract/slice-map.md
git commit -m "feat(tools): add slice-partition checker and draft RR slice map" -m "Stage 0 output awaiting author confirmation." -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

- [ ] **Step 11: Continue to Task 10**

Do not stop at the gate yet. Task 10 adds the seam registry, which is checked against this slice map; the stage 0 gate is Task 10, Step 9.

---

### Task 10: Seam registry, its checker, and the stage 0 gate

Spec section 5 (as amended by section 15.3) makes `target/seams.md` a stage 0 output. This task creates it with the ten seams proposed in the Open Design overlay spec, adds a checker, and ends with the author's gate. Every seam stays `proposed`: binding to ports needs the stage 5 target architecture, which does not exist yet. What this task verifies is that every slice a seam attaches to exists in the confirmed slice map.

**Files:**
- Create: `tools/src/rrtools/seams.py`, `tools/tests/test_seams.py`
- Modify: `tools/src/rrtools/cli.py` (register `check-seams`)
- Create: `target/seams.md`

**Interfaces:**
- Consumes: `Issue` (Task 2); `SliceMap` and `load_slice_map` (Task 9); `_emit`, `_common`, `_log`, `build_parser` (Task 7).
- Produces `rrtools.seams`: `Seam(id, status, attach, added_by, line)`; `parse_seams(text: str) -> tuple[list[Seam], list[Issue]]`; `check_seam_slices(seams, slice_map) -> list[Issue]`. Codes: `seams.header`, `seams.columns`, `seams.bad-id`, `seams.bad-status`, `seams.no-attach`, `seams.bad-attach`, `seams.no-owner`, `seams.duplicate-id`, `seams.empty`, `seams.unknown-slice`.
- Produces CLI: `rrtools check-seams --seams FILE --slices FILE`.
- Registry format: a markdown table with columns `Seam | Status | Attach points | Added by`. Attach points are comma-separated slice ids (`S5`, `S1a`), `port:<name>` or `screen:<name>`. Status is `proposed` or `bound`. Plan 3 extends this file; do not change the column set.

- [ ] **Step 1: Write the failing tests**

`tools/tests/test_seams.py`:

```python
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
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd tools && uv run pytest tests/test_seams.py -q`
Expected: FAIL at collection with `ModuleNotFoundError: No module named 'rrtools.seams'`.

- [ ] **Step 3: Implement `tools/src/rrtools/seams.py`**

```python
"""Seam registry (spec section 15.3): stable ids that overlays use to attach to the base."""

import re
from collections.abc import Iterable
from dataclasses import dataclass

from rrtools.issues import Issue
from rrtools.slices import SliceMap

HEADER = ["seam", "status", "attach points", "added by"]
STATUSES = frozenset({"proposed", "bound"})
SEAM_ID = re.compile(r"^SEAM-[A-Z0-9]+(?:-[A-Z0-9]+)*$")
SLICE_ID = re.compile(r"^S\d+[a-z]?$")
PREFIXES = ("port:", "screen:")


@dataclass(frozen=True)
class Seam:
    id: str
    status: str
    attach: tuple[str, ...]
    added_by: str
    line: int


def _cells(line: str) -> list[str]:
    return [cell.strip() for cell in line.strip().strip("|").split("|")]


def _valid_attach(token: str) -> bool:
    return bool(SLICE_ID.match(token)) or any(token.startswith(p) and len(token) > len(p) for p in PREFIXES)


def _row_problems(seam_id: str, status: str, attach: tuple[str, ...], added_by: str) -> list[tuple[str, str]]:
    problems: list[tuple[str, str]] = []
    if not SEAM_ID.match(seam_id):
        problems.append(("seams.bad-id", f"{seam_id!r} must look like SEAM-AREA-NAME"))
    if status not in STATUSES:
        problems.append(("seams.bad-status", f"{status!r} is not one of {sorted(STATUSES)}"))
    if not attach:
        problems.append(("seams.no-attach", f"{seam_id} has no attach points"))
    problems += [
        ("seams.bad-attach", f"{seam_id}: {token!r} is not a slice id, port:<name> or screen:<name>")
        for token in attach
        if not _valid_attach(token)
    ]
    if not added_by:
        problems.append(("seams.no-owner", f"{seam_id} has no 'added by'"))
    return problems


def parse_seams(text: str) -> tuple[list[Seam], list[Issue]]:
    seams: list[Seam] = []
    issues: list[Issue] = []
    first_line: dict[str, int] = {}
    header_done = False
    for number, line in enumerate(text.split("\n"), start=1):
        if not line.lstrip().startswith("|"):
            continue
        cells = _cells(line)
        if not header_done:
            header_done = True
            if [c.lower() for c in cells] != HEADER:
                issues.append(Issue("seams.header", f"expected columns {HEADER}, got {cells}", line=number))
            continue
        if all(cell and set(cell) <= set("-: ") for cell in cells):
            continue  # the |---|---| separator row
        if len(cells) != len(HEADER):
            issues.append(Issue("seams.columns", f"expected {len(HEADER)} columns, got {len(cells)}", line=number))
            continue
        seam_id, status, attach_raw, added_by = cells
        attach = tuple(token.strip() for token in attach_raw.split(",") if token.strip())
        problems = _row_problems(seam_id, status, attach, added_by)
        if seam_id in first_line:
            problems.append(("seams.duplicate-id", f"{seam_id} is already defined on line {first_line[seam_id]}"))
        first_line.setdefault(seam_id, number)
        issues += [Issue(code, message, line=number) for code, message in problems]
        if not problems:
            seams.append(Seam(seam_id, status, attach, added_by, number))
    if not seams and not issues:
        issues.append(Issue("seams.empty", "no seams found"))
    return seams, issues


def check_seam_slices(seams: Iterable[Seam], slice_map: SliceMap) -> list[Issue]:
    return [
        Issue("seams.unknown-slice", f"{seam.id} attaches to {token}, which is not a slice in the slice map", line=seam.line)
        for seam in seams
        for token in seam.attach
        if SLICE_ID.match(token) and token not in slice_map.slices
    ]
```

- [ ] **Step 4: Register `check-seams` in `tools/src/rrtools/cli.py`**

(a) Extend the package import line:

```python
from rrtools import citations, consistency, coverage, domain_lint, records, render, schema, slices
```
becomes
```python
from rrtools import citations, consistency, coverage, domain_lint, records, render, schema, seams, slices
```

(b) Insert above `def _common(`:

```python
def _check_seams(args: argparse.Namespace) -> int:
    run_id = uuid.uuid4().hex[:8]
    _log(run_id, "seams.start", seams=args.seams, slices=args.slices)
    slice_map, issues = slices.load_slice_map(args.slices)
    found: list[seams.Seam] = []
    try:
        text = args.seams.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        issues.append(Issue("io.read", f"cannot read {args.seams}: {exc}"))
    else:
        found, problems = seams.parse_seams(text)
        issues += problems
        if slice_map is not None:
            issues += seams.check_seam_slices(found, slice_map)
    return _emit(run_id, "seams", args.format, len(found), "seams", issues, args.limit)
```

(c) Insert in `build_parser()` immediately before `return parser`:

```python
    check_seams = sub.add_parser("check-seams", help="check the seam registry against the slice map")
    check_seams.add_argument("--seams", type=Path, required=True, help="registry, e.g. target/seams.md")
    check_seams.add_argument("--slices", type=Path, required=True, help="slice map, e.g. extract/slices.json")
    _common(check_seams)
    check_seams.set_defaults(handler=_check_seams)

```

- [ ] **Step 5: Run the whole suite to verify it passes**

Run: `cd tools && uv run pytest -q`
Expected: all pass. If `test_a_registry_with_no_seams_is_an_error` fails for the `row("")` case, remember that a header-only table must yield `seams.empty`, not a header error.

- [ ] **Step 6: Write `target/seams.md`**

```markdown
# Seam registry

Stable ids that overlay specs use to attach to the base (process spec, section 15.3). Overlays refer to base entities
only by seam id, so renumbering or splitting slices changes this file and nothing else. Status is `proposed` until
the stage 5 target architecture defines the ports a seam names; slice attach points are checked by
`rrtools check-seams`.

| Seam | Status | Attach points | Added by |
|---|---|---|---|
| SEAM-AI-PROVIDER-PORT | proposed | S5, port:ai-provider | od-overlay |
| SEAM-ASSISTANT-PANEL | proposed | S6 | od-overlay |
| SEAM-DOC-COMPOSE | proposed | S4, S1a | od-overlay |
| SEAM-SKILL-REGISTRY | proposed | S5, port:skill-registry | od-overlay |
| SEAM-CRITIQUE | proposed | S5, S6, S1c | od-overlay |
| SEAM-LINT-CHECKS | proposed | S1a, S2 | od-overlay |
| SEAM-TYPOGRAPHY | proposed | S1b, S2, S6 | od-overlay |
| SEAM-IMAGE-PORT | proposed | S2, port:image-generator, port:storage | od-overlay |
| SEAM-EXPORT | proposed | S3 | od-overlay |
| SEAM-ORIGINALITY | proposed | S1a, S1b, S1c, S2, S5 | od-overlay |
```

- [ ] **Step 7: Check it against the slice map**

Run from `~/dev/rr-reimpl`:

```bash
cd tools && uv run rrtools check-seams --seams ../target/seams.md --slices ../extract/slices.json; echo "exit=$?"
```

Expected: `10 seams, 0 errors, 0 reports` and `exit=0`. A `seams.unknown-slice` error means the draft slice map and the OD spec disagree about a slice id (for example, the author renamed S1a). Fix whichever side is wrong and note it in `extract/slice-map.md`.

- [ ] **Step 8: Final verification and commit**

Run: `cd tools && uv run pytest -q`
Expected: all tests pass; record the exact count in the commit body.

```bash
git add tools target/seams.md
git commit -m "feat(tools): add seam registry and checker for stage 0" -m "Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

- [ ] **Step 9: Stage 0 gate**

Stop. Ask the author to read `extract/slice-map.md` and `target/seams.md` and confirm or amend the slice boundaries, especially review items 1-6 in the slice map. Do not start Plan 2 (the S1a pilot) until they have. Record their decisions by editing `extract/slices.json`, `extract/slice-map.md` and `target/seams.md`, rerunning `check-slices` (Task 9, Step 7) and `check-seams` (Step 7 above) until both are clean, and committing.
