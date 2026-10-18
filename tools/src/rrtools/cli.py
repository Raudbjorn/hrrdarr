"""Command line entry point: rrtools verify-citations | render-rules."""

import argparse
import json
import logging
import sys
import uuid
from collections import Counter
from collections.abc import Sequence
from dataclasses import asdict, replace
from pathlib import Path
from typing import Any

from rrtools import citations, consistency, coverage, domain_lint, records, render, schema, seams, slices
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

    check = sub.add_parser("check-slices", help="check every snapshot file is in exactly one slice or ignored")
    check.add_argument("--source", type=Path, required=True, help="snapshot root")
    check.add_argument("--slices", type=Path, required=True, help="slice map, e.g. extract/slices.json")
    check.add_argument("--graph", type=Path, help="Understand-Anything knowledge-graph.json (cross-slice edge counts)")
    _common(check)
    check.set_defaults(handler=_check_slices)

    check_seams = sub.add_parser("check-seams", help="check the seam registry against the slice map")
    check_seams.add_argument("--seams", type=Path, required=True, help="registry, e.g. target/seams.md")
    check_seams.add_argument("--slices", type=Path, required=True, help="slice map, e.g. extract/slices.json")
    _common(check_seams)
    check_seams.set_defaults(handler=_check_seams)

    return parser


def main(argv: Sequence[str] | None = None) -> int:
    logging.basicConfig(stream=sys.stderr, level=logging.INFO, format="%(asctime)s %(levelname)s %(message)s")
    args = build_parser().parse_args(argv)
    return args.handler(args)
