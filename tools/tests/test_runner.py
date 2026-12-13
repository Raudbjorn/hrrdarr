import json
import os
import signal
import time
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
    codex = CodexRunner("m", make_stub(tmp_path, monkeypatch, "codex", CODEX_STUB))
    claude = ClaudeRunner("m", make_stub(tmp_path, monkeypatch, "claude", CLAUDE_STUB))
    for runner in (codex, claude):
        result = runner.run(bad)
        assert result.output is None and [i.code for i in result.issues] == ["runner.bad-request-schema"]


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


PLAYBACK_STUB = r"""#!/usr/bin/env bash
cat > "$STUB_DIR/stdin.txt"
out=""
while [ $# -gt 0 ]; do [ "$1" = "-o" ] && out=$2; shift; done
[ -n "$out" ] && cp "$STUB_DIR/last.bin" "$out"
cat "$STUB_DIR/stdout.bin"
cat "$STUB_DIR/stderr.bin" >&2
exit "${STUB_EXIT:-0}"
"""

CODEX_RECORD_STUB = r"""#!/usr/bin/env bash
printf '%s\0' "$@" > "$STUB_DIR/argv.bin"
cat > "$STUB_DIR/stdin.txt"
out=""
schema=""
workdir=""
while [ $# -gt 0 ]; do
  case "$1" in
    -o) out=$2 ;;
    --output-schema) schema=$2 ;;
    -C) workdir=$2 ;;
  esac
  shift
done
cp "$schema" "$STUB_DIR/schema.json"
ls -A "$workdir" > "$STUB_DIR/workdir-listing.txt" 2>&1
printf '%s' '{"answer":4}' > "$out"
"""

CLAUDE_RECORD_STUB = r"""#!/usr/bin/env bash
printf '%s\0' "$@" > "$STUB_DIR/argv.bin"
cat > "$STUB_DIR/stdin.txt"
printf '%s' '{"type":"result","subtype":"success","is_error":false,"structured_output":{"answer":4}}'
"""

GRANDCHILD_OK_STUB = r"""#!/usr/bin/env bash
cat > /dev/null
sleep 30 &
echo $! > "$STUB_DIR/grandchild.pid"
printf '%s' '{"type":"result","subtype":"success","is_error":false,"structured_output":{"answer":4}}'
"""

GRANDCHILD_HANG_STUB = r"""#!/usr/bin/env bash
cat > /dev/null
echo $$ > "$STUB_DIR/cli.pid"
sleep 30 &
echo $! > "$STUB_DIR/grandchild.pid"
wait
"""

HUGE_INT_JSON = b"1" * 5000  # past the 4300-digit int-string limit: json.loads raises ValueError
DEEP_JSON = b"[" * 200000  # past the recursion limit: json.loads raises RecursionError
RETURN_BEFORE_TIMEOUT_S = 5  # a finished run must return well inside its 10 s timeout
SIGNAL_SETTLE_S = 2  # SIGKILL is delivered asynchronously; the group gets this long to exit


def make_playback(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    *,
    stdout: bytes = b"",
    stderr: bytes = b"",
    last: bytes = b"",
    exit_code: int = 0,
) -> str:
    (tmp_path / "stdout.bin").write_bytes(stdout)
    (tmp_path / "stderr.bin").write_bytes(stderr)
    (tmp_path / "last.bin").write_bytes(last)
    monkeypatch.setenv("STUB_EXIT", str(exit_code))
    return make_stub(tmp_path, monkeypatch, "cli", PLAYBACK_STUB)


def recorded_argv(tmp_path: Path) -> list[str]:
    # the stubs record "$@": a NUL after each arg keeps empty ones, and argv[0] is not recorded
    return (tmp_path / "argv.bin").read_bytes().decode("utf-8").split("\0")[:-1]


def recorded_pids(tmp_path: Path) -> list[int]:
    return [int(path.read_text(encoding="utf-8")) for path in tmp_path.glob("*.pid")]


def is_alive(pid: int) -> bool:
    try:
        stat = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8")
    except FileNotFoundError:
        return False
    return stat.rsplit(")", 1)[1].split()[0] != "Z"  # a zombie has exited; only its parent has not reaped it


def dead_within(pids: list[int], timeout_s: float) -> bool:
    deadline = time.monotonic() + timeout_s
    while any(is_alive(pid) for pid in pids):
        if time.monotonic() > deadline:
            return False
        time.sleep(0.05)
    return True


def kill_recorded(tmp_path: Path) -> None:
    for pid in recorded_pids(tmp_path):
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass


@pytest.mark.parametrize(
    "stdout",
    [b"\xff\xfe{}", b'{"is_error": false, "structured_output": ' + HUGE_INT_JSON + b"}", DEEP_JSON],
    ids=["non-utf8", "huge-int", "deep-nesting"],
)
def test_claude_malformed_stdout_is_an_output_issue(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, stdout: bytes
) -> None:
    result = ClaudeRunner("m", make_playback(tmp_path, monkeypatch, stdout=stdout)).run(request())
    assert result.output is None and [i.code for i in result.issues] == ["runner.output"]


@pytest.mark.parametrize(
    "last", [b"\xff\xfe{}", HUGE_INT_JSON, DEEP_JSON], ids=["non-utf8", "huge-int", "deep-nesting"]
)
def test_codex_malformed_last_message_is_an_output_issue(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, last: bytes
) -> None:
    result = CodexRunner("m", make_playback(tmp_path, monkeypatch, last=last)).run(request())
    assert result.output is None and [i.code for i in result.issues] == ["runner.output"]
    assert "wrote no" not in result.issues[0].message  # the file was written; only its content is bad


def test_codex_ignores_non_utf8_stdout_and_reads_the_last_message(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    exe = make_playback(tmp_path, monkeypatch, stdout=b"\xff\xfe", last=b'{"answer":4}')
    assert CodexRunner("m", exe).run(request()) == RunResult({"answer": 4}, ())


@pytest.mark.parametrize("runner_cls", [CodexRunner, ClaudeRunner])
def test_non_utf8_stderr_on_a_failed_run_is_an_exit_issue(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, runner_cls: type[CodexRunner] | type[ClaudeRunner]
) -> None:
    result = runner_cls("m", make_playback(tmp_path, monkeypatch, stderr=b"\xff boom", exit_code=3)).run(request())
    assert result.output is None and [i.code for i in result.issues] == ["runner.exit"]
    assert "boom" in result.issues[0].message


def test_a_background_grandchild_does_not_turn_a_finished_run_into_a_timeout(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    exe = make_stub(tmp_path, monkeypatch, "claude", GRANDCHILD_OK_STUB)
    try:
        start = time.monotonic()
        result = ClaudeRunner("m", exe).run(request(timeout_s=10))
        elapsed_s = time.monotonic() - start
        assert result == RunResult({"answer": 4}, ())
        assert elapsed_s < RETURN_BEFORE_TIMEOUT_S
        assert len(recorded_pids(tmp_path)) == 1
        assert dead_within(recorded_pids(tmp_path), SIGNAL_SETTLE_S)
    finally:
        kill_recorded(tmp_path)


def test_a_timeout_leaves_no_process_of_the_cli_alive(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    exe = make_stub(tmp_path, monkeypatch, "claude", GRANDCHILD_HANG_STUB)
    try:
        # 5 s, not 2: the stub must have started both processes before the timeout fires, even on a loaded machine
        result = ClaudeRunner("m", exe).run(request(timeout_s=5))
        assert result.output is None and [i.code for i in result.issues] == ["runner.timeout"]
        assert len(recorded_pids(tmp_path)) == 2, "the stub had not started both processes before the timeout"
        assert dead_within(recorded_pids(tmp_path), SIGNAL_SETTLE_S)
    finally:
        kill_recorded(tmp_path)


def test_claude_argv_is_exactly_the_isolation_contract(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    exe = make_stub(tmp_path, monkeypatch, "claude", CLAUDE_RECORD_STUB)
    ClaudeRunner("haiku", exe).run(request())
    argv = recorded_argv(tmp_path)
    schema_text = argv[argv.index("--json-schema") + 1]
    assert json.loads(schema_text) == SCHEMA
    assert argv == [
        "-p", "--model", "haiku", "--json-schema", schema_text, "--no-session-persistence",
        "--output-format", "json", "--strict-mcp-config", "--disable-slash-commands",
        "--setting-sources", "", "--tools", "",
    ]


def test_codex_argv_is_exactly_the_isolation_contract(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    exe = make_stub(tmp_path, monkeypatch, "codex", CODEX_RECORD_STUB)
    CodexRunner("gpt-6-luna", exe).run(request())
    argv = recorded_argv(tmp_path)
    schema_path, workdir, out_path = (argv[argv.index(flag) + 1] for flag in ("--output-schema", "-C", "-o"))
    assert argv == [
        "exec", "-m", "gpt-6-luna", "--ignore-user-config", "--ignore-rules",
        "--output-schema", schema_path, "--ephemeral", "-s", "read-only", "--skip-git-repo-check",
        "-C", workdir, "-o", out_path, "-",
    ]


def test_codex_schema_file_is_the_request_schema_and_workdir_is_empty(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    exe = make_stub(tmp_path, monkeypatch, "codex", CODEX_RECORD_STUB)
    CodexRunner("m", exe).run(request())
    argv = recorded_argv(tmp_path)
    workdir = argv[argv.index("-C") + 1]
    assert json.loads((tmp_path / "schema.json").read_text(encoding="utf-8")) == SCHEMA
    assert (tmp_path / "workdir-listing.txt").read_text(encoding="utf-8") == ""  # ls of -C: exists and is empty
    assert Path(workdir).resolve() != Path.cwd()
