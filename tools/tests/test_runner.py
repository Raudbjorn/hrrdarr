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
