"""Headless model runners. The prompt goes on stdin; output is schema-constrained JSON; failures are Issues."""

import json
import os
import signal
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
KILL_REAP_TIMEOUT_S = 5  # seconds to wait for a SIGKILLed CLI to be reaped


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


def _stop_group(proc: subprocess.Popen[bytes]) -> None:
    """SIGKILL the CLI's process group (the CLI leads its own session), then reap the direct child."""
    try:
        os.killpg(proc.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass  # the group is already empty
    try:
        proc.wait(timeout=KILL_REAP_TIMEOUT_S)
    except subprocess.TimeoutExpired:
        pass  # not reapable in time; the caller still reports the outcome


def _execute(argv: Sequence[str], request: RunRequest) -> tuple[subprocess.CompletedProcess[str] | None, Issue | None]:
    prompt = request.prompt.encode("utf-8")
    # Temporary files, not pipes: a grandchild holding inherited descriptors cannot delay the wait for the CLI.
    with tempfile.TemporaryFile() as stdout, tempfile.TemporaryFile() as stderr:
        try:
            proc = subprocess.Popen(
                list(argv), stdin=subprocess.PIPE, stdout=stdout, stderr=stderr, start_new_session=True
            )
        except FileNotFoundError:
            return None, Issue("runner.missing-exe", f"executable not found: {argv[0]}")
        except OSError as exc:
            return None, Issue("runner.missing-exe", f"cannot start {argv[0]}: {exc}")
        timed_out = False
        try:
            proc.communicate(input=prompt, timeout=request.timeout_s)
        except subprocess.TimeoutExpired:
            timed_out = True
        finally:
            _stop_group(proc)  # also after a normal exit, so no grandchild outlives the call
        if timed_out:
            return None, Issue("runner.timeout", f"{argv[0]} exceeded {request.timeout_s}s")
        stdout.seek(0)
        stderr.seek(0)
        done = subprocess.CompletedProcess(
            list(argv),
            proc.returncode,
            stdout.read().decode("utf-8", errors="replace"),
            stderr.read().decode("utf-8", errors="replace"),
        )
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
        return _fail(Issue("runner.bad-request-schema", f"the request schema is invalid: {exc.message}"))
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
            return _fail(Issue("runner.bad-request-schema", f"the request schema is invalid: {exc.message}"))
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
                text = out_path.read_text(encoding="utf-8", errors="replace")
            except OSError:
                return _fail(Issue("runner.output", "codex exited 0 but wrote no last-message file"))
        try:
            value = json.loads(text)
        except (ValueError, RecursionError) as exc:  # huge ints raise ValueError; deep nesting, RecursionError
            return _fail(Issue("runner.output", f"codex output is not JSON: {exc}"))
        return _check_output(value, request.schema)


@dataclass(frozen=True)
class ClaudeRunner:
    model: str
    executable: str = "claude"

    def run(self, request: RunRequest) -> RunResult:
        try:
            Draft202012Validator.check_schema(request.schema)
        except SchemaError as exc:
            return _fail(Issue("runner.bad-request-schema", f"the request schema is invalid: {exc.message}"))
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
        except (ValueError, RecursionError) as exc:  # huge ints raise ValueError; deep nesting, RecursionError
            return _fail(Issue("runner.output", f"claude stdout is not JSON: {exc}"))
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
