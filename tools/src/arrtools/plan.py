"""Plan the model calls for a scope and check them against the caps. Counting only; no cost is measured."""

import argparse
import math
import stat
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

    def size_of(root: Path, rel: str) -> int | None:
        if not rel or Path(rel).is_absolute():
            return None
        try:
            info = (root / rel).stat()
        except (OSError, ValueError):
            return None
        return info.st_size if stat.S_ISREG(info.st_mode) else None

    def tokens_of(unit: Unit) -> int | None:
        size = size_of(roots[unit.repo], unit.path)
        if size is None:
            return None
        if unit.partner is not None:
            partner = size_of(roots[other[unit.repo]], unit.partner)
            if partner is None:
                return None
            size += partner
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
