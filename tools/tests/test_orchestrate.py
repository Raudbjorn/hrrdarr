import logging
from collections.abc import Sequence
from typing import Any, cast

import pytest
from rrtools.issues import Issue

from arrtools.config import Caps
from arrtools.orchestrate import Budget, Kind, estimate_tokens, guarded_call, run_with_repair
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


UNKNOWN_TIER = cast(Kind, "files")  # a typo a static checker would catch; the runtime must still fail closed


def test_an_unknown_tier_fails_closed_before_the_dry_run_check() -> None:
    fake = FakeRunner([GOOD])
    for b in (budget(execute=False), budget(execute=True)):
        result = guarded_call(fake, UNKNOWN_TIER, req(), b, RUN)
        assert [i.code for i in result.issues] == ["cap.unknown-tier"]
        assert b.used_file == 0 and b.used_directory == 0
    assert fake.requests == []


def test_charge_refuses_an_unknown_tier_and_counts_nothing() -> None:
    b = budget()
    assert b.charge(UNKNOWN_TIER) is False
    assert b.used_file == 0 and b.used_directory == 0 and b.used(UNKNOWN_TIER) == 0


def test_estimate_tokens_counts_utf8_bytes_like_the_inventory() -> None:
    assert estimate_tokens("\u4e2d" * 400) == 300  # 400 CJK characters are 1200 UTF-8 bytes


def test_estimate_tokens_does_not_raise_on_a_lone_surrogate() -> None:
    assert estimate_tokens("\ud800") == 1


def test_a_prompt_at_the_ceiling_is_called() -> None:
    fake, b = FakeRunner([GOOD]), budget(ceiling=10)
    assert guarded_call(fake, "file", req("x" * 40), b, RUN) is GOOD
    assert len(fake.requests) == 1 and b.used("file") == 1


def test_a_prompt_one_token_over_the_ceiling_is_refused_and_not_charged() -> None:
    fake, b = FakeRunner([GOOD]), budget(ceiling=10)
    result = guarded_call(fake, "file", req("x" * 41), b, RUN)
    assert [i.code for i in result.issues] == ["cap.input-too-large"]
    assert fake.requests == [] and b.used("file") == 0


def test_non_ascii_prompts_are_refused_on_their_utf8_size() -> None:
    text = "\u4e2d" * 400  # 1200 UTF-8 bytes, so 300 estimated tokens
    fake = FakeRunner([GOOD])
    refused = guarded_call(fake, "file", req(text), budget(ceiling=299), RUN)
    assert [i.code for i in refused.issues] == ["cap.input-too-large"] and fake.requests == []
    assert guarded_call(fake, "file", req(text), budget(ceiling=300), RUN) is GOOD


@pytest.mark.parametrize("code", ["runner.missing-exe", "runner.bad-request-schema"])
def test_a_deterministic_runner_failure_ends_the_repair_loop_at_once(code: str) -> None:
    fake = FakeRunner([RunResult(None, (Issue(code, "no model was reached"),))] * 3)
    b = budget(files=5)
    outcome = run_with_repair(fake, "file", lambda _: req(), passes, b, max_rounds=3, run_id=RUN)
    assert outcome.output is None and [i.code for i in outcome.issues] == [code]
    assert len(fake.requests) == 1 and b.used("file") == 1 and outcome.rounds == 1


def test_a_model_output_that_violates_the_schema_is_still_retried() -> None:
    fake = FakeRunner([RunResult(None, (Issue("runner.schema", "answer: not an integer"),))] * 3)
    b = budget(files=5)
    outcome = run_with_repair(fake, "file", lambda _: req(), passes, b, max_rounds=3, run_id=RUN)
    assert [i.code for i in outcome.issues] == ["runner.schema", "repair.exhausted"]
    assert len(fake.requests) == 3 and b.used("file") == 3


class CrashingRunner:
    def run(self, request: RunRequest) -> RunResult:
        raise OSError("no space left on device")


def test_a_runner_exception_becomes_a_terminal_crash_issue() -> None:
    b = budget()
    result = guarded_call(CrashingRunner(), "file", req(), b, RUN)
    assert result.output is None and [i.code for i in result.issues] == ["runner.crash"]
    assert b.used("file") == 1


def test_a_runner_crash_ends_the_repair_loop_after_one_charged_call() -> None:
    b = budget(files=5)
    outcome = run_with_repair(CrashingRunner(), "file", lambda _: req(), passes, b, max_rounds=3, run_id=RUN)
    assert outcome.output is None and [i.code for i in outcome.issues] == ["runner.crash"]
    assert b.used("file") == 1 and outcome.rounds == 1


def test_a_keyboard_interrupt_still_stops_the_run() -> None:
    class Interrupted:
        def run(self, request: RunRequest) -> RunResult:
            raise KeyboardInterrupt

    with pytest.raises(KeyboardInterrupt):
        guarded_call(Interrupted(), "file", req(), budget(), RUN)
