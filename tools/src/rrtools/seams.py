"""Seam registry (spec section 15.3): stable ids that overlays use to attach to the base."""

import re
from collections.abc import Iterable
from dataclasses import dataclass

from rrtools.issues import Issue
from rrtools.slices import SliceMap

HEADER = ["seam", "status", "attach points", "added by"]
STATUSES = frozenset({"proposed", "bound"})
SEAM_ID = re.compile(r"^SEAM-[A-Z0-9]+(?:-[A-Z0-9]+)*$")
SLICE_ID = re.compile(r"^S\d+[a-z]?$")
PREFIXES = ("port:", "screen:")


@dataclass(frozen=True)
class Seam:
    id: str
    status: str
    attach: tuple[str, ...]
    added_by: str
    line: int


def _cells(line: str) -> list[str]:
    return [cell.strip() for cell in line.strip().strip("|").split("|")]


def _valid_attach(token: str) -> bool:
    return bool(SLICE_ID.match(token)) or any(token.startswith(p) and len(token) > len(p) for p in PREFIXES)


def _row_problems(seam_id: str, status: str, attach: tuple[str, ...], added_by: str) -> list[tuple[str, str]]:
    problems: list[tuple[str, str]] = []
    if not SEAM_ID.match(seam_id):
        problems.append(("seams.bad-id", f"{seam_id!r} must look like SEAM-AREA-NAME"))
    if status not in STATUSES:
        problems.append(("seams.bad-status", f"{status!r} is not one of {sorted(STATUSES)}"))
    if not attach:
        problems.append(("seams.no-attach", f"{seam_id} has no attach points"))
    problems += [
        ("seams.bad-attach", f"{seam_id}: {token!r} is not a slice id, port:<name> or screen:<name>")
        for token in attach
        if not _valid_attach(token)
    ]
    if not added_by:
        problems.append(("seams.no-owner", f"{seam_id} has no 'added by'"))
    return problems


def parse_seams(text: str) -> tuple[list[Seam], list[Issue]]:
    seams: list[Seam] = []
    issues: list[Issue] = []
    first_line: dict[str, int] = {}
    header_done = False
    for number, line in enumerate(text.split("\n"), start=1):
        if not line.lstrip().startswith("|"):
            continue
        cells = _cells(line)
        if not header_done:
            header_done = True
            if [c.lower() for c in cells] != HEADER:
                issues.append(Issue("seams.header", f"expected columns {HEADER}, got {cells}", line=number))
            continue
        if all(cell and set(cell) <= set("-: ") for cell in cells):
            continue  # the |---|---| separator row
        if len(cells) != len(HEADER):
            issues.append(Issue("seams.columns", f"expected {len(HEADER)} columns, got {len(cells)}", line=number))
            continue
        seam_id, status, attach_raw, added_by = cells
        attach = tuple(token.strip() for token in attach_raw.split(",") if token.strip())
        problems = _row_problems(seam_id, status, attach, added_by)
        if seam_id in first_line:
            problems.append(("seams.duplicate-id", f"{seam_id} is already defined on line {first_line[seam_id]}"))
        first_line.setdefault(seam_id, number)
        issues += [Issue(code, message, line=number) for code, message in problems]
        if not problems:
            seams.append(Seam(seam_id, status, attach, added_by, number))
    if not seams and not issues:
        issues.append(Issue("seams.empty", "no seams found"))
    return seams, issues


def check_seam_slices(seams: Iterable[Seam], slice_map: SliceMap) -> list[Issue]:
    return [
        Issue("seams.unknown-slice", f"{seam.id} attaches to {token}, which is not a slice in the slice map", line=seam.line)
        for seam in seams
        for token in seam.attach
        if SLICE_ID.match(token) and token not in slice_map.slices
    ]
