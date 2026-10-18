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


@pytest.mark.parametrize("runner", [["codex"], {"name": "codex"}, 1])
def test_a_non_string_runner_is_reported_not_raised(runner: Any) -> None:
    config, issues = parse_config({**RAW, "tiers": {**TIERS, "file": {"runner": runner, "model": "m"}}})
    assert config is None
    assert [i.code for i in issues] == ["config.invalid"] and "file" in issues[0].message


def test_a_non_string_runner_exits_1_with_a_config_issue_and_no_traceback(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    original = REAL_RUN_TOML.read_text(encoding="utf-8")
    broken = original.replace('[tiers.file]\nrunner = "codex"', '[tiers.file]\nrunner = ["codex"]', 1)
    assert broken != original
    run_toml = tmp_path / "run.toml"
    run_toml.write_text(broken, encoding="utf-8")
    assert main(["check-config", "--config", str(run_toml), "--caps", "pilot"]) == 1
    assert "config.invalid" in capsys.readouterr().out


def test_an_unknown_top_level_key_is_rejected_so_no_budget_table_hides_in_the_file() -> None:
    config, issues = parse_config({**RAW, "budget": {"usd": 20}})
    assert config is None
    assert [i.code for i in issues] == ["config.invalid"] and "budget" in issues[0].message


def test_an_unknown_tier_name_is_rejected_so_a_typo_cannot_sit_unread() -> None:
    tiers = {**TIERS, "refute_dir": {"runner": "claude", "model": "opus"}}
    config, issues = parse_config({**RAW, "tiers": tiers})
    assert config is None
    assert [i.code for i in issues] == ["config.invalid"] and "refute_dir" in issues[0].message


def test_an_unknown_tier_field_is_rejected_so_no_dollar_figure_hides_in_a_tier() -> None:
    tier = {**TIERS["file"], "budget_usd": 20}
    config, issues = parse_config({**RAW, "tiers": {**TIERS, "file": tier}})
    assert config is None
    assert [i.code for i in issues] == ["config.invalid"] and "budget_usd" in issues[0].message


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


def test_the_real_run_toml_holds_the_confirmed_pilot_caps() -> None:
    config, issues = load_config(REAL_RUN_TOML)
    assert issues == [] and config is not None
    assert config.caps["pilot"] == Caps(
        file_calls=300, directory_calls=30, max_input_tokens_per_call=60000, max_repair_rounds=3, request_timeout_s=600
    )
    assert config.tiers == {
        "file": TierConfig("codex", "gpt-6-luna"),
        "directory": TierConfig("codex", "gpt-6-astra"),
        "refute_file": TierConfig("claude", "haiku"),
        "refute_directory": TierConfig("claude", "opus"),
    }
    assert main(["check-config", "--config", str(REAL_RUN_TOML), "--caps", "pilot"]) == 0


def test_cli_fails_on_an_unknown_caps_set(capsys: pytest.CaptureFixture[str]) -> None:
    assert main(["check-config", "--config", str(REAL_RUN_TOML), "--caps", "nope"]) == 1
    assert "config.invalid" in capsys.readouterr().out
