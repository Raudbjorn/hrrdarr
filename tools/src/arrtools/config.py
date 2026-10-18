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
TOP_LEVEL_KEYS = ("tiers", "caps")
TIER_FIELDS = ("runner", "model")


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
        if name not in REQUIRED_TIERS:
            bad(f"tier {name!r} is not a known tier; allowed: {list(REQUIRED_TIERS)}")
            continue
        if isinstance(body, Mapping):
            for field in sorted(set(body) - set(TIER_FIELDS)):
                bad(f"tier {name}: unknown field {field!r}; allowed: {list(TIER_FIELDS)}")
        runner = body.get("runner") if isinstance(body, Mapping) else None
        model = body.get("model") if isinstance(body, Mapping) else None
        if not isinstance(runner, str) or runner not in RUNNERS:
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

    for key in sorted(set(raw) - set(TOP_LEVEL_KEYS)):
        bad(f"unknown top-level key {key!r}; allowed: {list(TOP_LEVEL_KEYS)}")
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
