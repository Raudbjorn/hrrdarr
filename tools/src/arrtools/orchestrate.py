"""Guarded model calls: dry run by default, hard call caps, an input ceiling and a bounded repair loop."""

import math
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from typing import Any, Literal, get_args

from rrtools.cli import _log
from rrtools.issues import Issue

from arrtools.config import Caps
from arrtools.inventory import CHARS_PER_TOKEN
from arrtools.runner import Runner, RunRequest, RunResult

Kind = Literal["file", "directory"]
TIERS: tuple[str, ...] = get_args(Kind)
TERMINAL_PREFIXES = ("run.", "cap.")  # issues that end a repair loop at once; retrying cannot help
TERMINAL_CODES = ("runner.missing-exe", "runner.bad-request-schema", "runner.crash")  # exact codes; no retry helps


def estimate_tokens(text: str) -> int:
    """An estimate: UTF-8 bytes over CHARS_PER_TOKEN, the inventory's basis. Not a tokenizer count."""
    return math.ceil(len(text.encode("utf-8", errors="replace")) / CHARS_PER_TOKEN)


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
        if kind == "file":
            return self.used_file
        if kind == "directory":
            return self.used_directory
        return 0

    def charge(self, kind: Kind) -> bool:
        """Count one call if the tier has room; False and nothing counted at the cap or for an unknown tier."""
        if kind == "file":
            if self.used_file >= self.file_calls:
                return False
            self.used_file += 1
        elif kind == "directory":
            if self.used_directory >= self.directory_calls:
                return False
            self.used_directory += 1
        else:
            return False
        return True


def _refuse(code: str, message: str) -> RunResult:
    return RunResult(None, (Issue(code, message),))


def guarded_call(runner: Runner, kind: Kind, request: RunRequest, budget: Budget, run_id: str) -> RunResult:
    if kind not in TIERS:
        return _refuse("cap.unknown-tier", f"unknown tier: {kind!r}")
    if not budget.execute:
        return _refuse("run.dry-run", "dry run: pass --execute to call a model")
    tokens = estimate_tokens(request.prompt)
    if tokens > budget.max_input_tokens:
        return _refuse("cap.input-too-large", f"prompt is about {tokens} tokens, ceiling is {budget.max_input_tokens}")
    if not budget.charge(kind):
        return _refuse("cap.exceeded", f"{kind} tier call cap reached")
    _log(run_id, "call.start", kind=kind, tokens=tokens, used=budget.used(kind))
    try:
        result = runner.run(request)
    except Exception as exc:  # runners return Issues; a stray exception must not end an unattended run
        result = RunResult(None, (Issue("runner.crash", f"{type(exc).__name__}: {exc}"),))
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
            if any(issue.code.startswith(TERMINAL_PREFIXES) or issue.code in TERMINAL_CODES for issue in result.issues):
                return Outcome(None, result.issues, round_number)
            prior = list(result.issues)
            continue
        problems = validate(result.output)
        if not problems:
            return Outcome(result.output, (), round_number)
        prior = problems
    exhausted = Issue("repair.exhausted", f"{max_rounds} rounds without a passing output")
    return Outcome(None, (*prior, exhausted), max_rounds)
