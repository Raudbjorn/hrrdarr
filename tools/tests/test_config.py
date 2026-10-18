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
