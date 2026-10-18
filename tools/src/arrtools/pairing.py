"""Pair Radarr and Sonarr files before any model call (design section 3, step 2)."""

import argparse
import csv
import difflib
import hashlib
import io
import uuid
from collections import Counter
from collections.abc import Sequence
from dataclasses import dataclass
from enum import StrEnum
from pathlib import Path
from typing import Any

from rrtools.cli import _common, _emit, _log
from rrtools.issues import Issue, Severity
from rrtools.slices import list_files

BOM = "\N{ZERO WIDTH NO-BREAK SPACE}"
PRODUCT_NAMES = (("Radarr", "X"), ("radarr", "x"), ("RADARR", "X"), ("Sonarr", "X"), ("sonarr", "x"), ("SONARR", "X"))
MAX_PAIR_BYTES = 2 * 1024 * 1024  # bytes; larger or non-UTF-8 files are compared by hash only
HASH_CHUNK_BYTES = 64 * 1024  # bytes read per step when hashing an over-cap file; bounds memory
NEAR_MAX_RATIO = 0.20  # share of differing lines at or below which a pair is near
MIN_FAR_DIFF_LINES = 10  # fewer differing lines than this is never far (small-file noise)
TSV_HEADER = ["key", "radarr_path", "sonarr_path", "class", "diff_lines", "total_lines"]


class PairClass(StrEnum):
    SAME = "same"
    NEAR = "near"
    FAR = "far"
    RADARR_ONLY = "radarr-only"
    SONARR_ONLY = "sonarr-only"
    UNREADABLE = "unreadable"


@dataclass(frozen=True)
class Pair:
    key: str
    radarr_path: str  # "" when the file exists only in Sonarr
    sonarr_path: str  # "" when the file exists only in Radarr
    cls: PairClass
    diff_lines: int
    total_lines: int


def normalize_names(text: str) -> str:
    for old, new in PRODUCT_NAMES:
        text = text.replace(old, new)
    return text


def normalize_text(text: str) -> str:
    text = text.removeprefix(BOM)
    return normalize_names(text.replace("\r\n", "\n").replace("\r", "\n"))


def _by_hash(left: bytes, right: bytes) -> tuple[PairClass, int, int]:
    same = hashlib.sha256(left).digest() == hashlib.sha256(right).digest()
    return (PairClass.SAME if same else PairClass.FAR), 0, 0


def _changed_lines(left: list[str], right: list[str]) -> int:
    matcher = difflib.SequenceMatcher(None, left, right, autojunk=False)
    return sum((i2 - i1) + (j2 - j1) for tag, i1, i2, j1, j2 in matcher.get_opcodes() if tag != "equal")


def classify(radarr: bytes, sonarr: bytes) -> tuple[PairClass, int, int]:
    if len(radarr) > MAX_PAIR_BYTES or len(sonarr) > MAX_PAIR_BYTES:
        return _by_hash(radarr, sonarr)
    try:
        left_text, right_text = radarr.decode("utf-8"), sonarr.decode("utf-8")
    except UnicodeDecodeError:
        return _by_hash(radarr, sonarr)
    left, right = normalize_text(left_text).split("\n"), normalize_text(right_text).split("\n")
    total = len(left) + len(right)
    if left == right:
        return PairClass.SAME, 0, total
    changed = _changed_lines(left, right)
    if changed / total <= NEAR_MAX_RATIO or changed < MIN_FAR_DIFF_LINES:
        return PairClass.NEAR, changed, total
    return PairClass.FAR, changed, total


def _index(files: Sequence[str], side: str) -> tuple[dict[str, str], list[Issue]]:
    index: dict[str, str] = {}
    issues: list[Issue] = []
    for path in files:  # list_files is sorted, so collisions resolve the same way on every run
        key = normalize_names(path)
        if key in index:
            number = 2
            while f"{key}#{number}" in index:
                number += 1
            # both files are kept, so the collision is information, not a failure
            issues.append(
                Issue(
                    "pair.key-collision",
                    f"{side}: {path} and {index[key]} normalise to {key}; kept as {key}#{number}",
                    severity=Severity.REPORT,
                )
            )
            key = f"{key}#{number}"
        index[key] = path
    return index, issues


def _resolve(root: Path, rel: str) -> tuple[Path | None, Issue | None]:
    try:
        target = (root / rel).resolve()
        if not target.is_relative_to(root.resolve()) or not target.is_file():
            return None, Issue("pair.unreadable", f"{rel}: not a regular file inside the snapshot")
        return target, None
    except OSError as exc:
        return None, Issue("pair.unreadable", f"{rel}: {exc}")


def _digest_file(path: Path) -> bytes:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        while chunk := handle.read(HASH_CHUNK_BYTES):
            digest.update(chunk)
    return digest.digest()


def _compare_files(left: Path, right: Path) -> tuple[PairClass, int, int]:
    # stat before reading: an over-cap file is hashed in chunks, never read whole
    if max(left.stat().st_size, right.stat().st_size) > MAX_PAIR_BYTES:
        same = _digest_file(left) == _digest_file(right)
        return (PairClass.SAME if same else PairClass.FAR), 0, 0
    return classify(left.read_bytes(), right.read_bytes())


def pair_trees(radarr_root: Path, sonarr_root: Path) -> tuple[list[Pair], list[Issue]]:
    radarr_files, sonarr_files = list_files(radarr_root), list_files(sonarr_root)
    for root, files in ((radarr_root, radarr_files), (sonarr_root, sonarr_files)):
        if not files:
            return [], [Issue("pair.no-files", f"no files under {root}; check the snapshot path")]
    radarr_index, issues = _index(radarr_files, "radarr")
    sonarr_index, more = _index(sonarr_files, "sonarr")
    issues += more
    pairs: list[Pair] = []
    for key in sorted(radarr_index.keys() | sonarr_index.keys()):
        radarr_path, sonarr_path = radarr_index.get(key, ""), sonarr_index.get(key, "")
        if not radarr_path:
            pairs.append(Pair(key, "", sonarr_path, PairClass.SONARR_ONLY, 0, 0))
            continue
        if not sonarr_path:
            pairs.append(Pair(key, radarr_path, "", PairClass.RADARR_ONLY, 0, 0))
            continue
        left, left_issue = _resolve(radarr_root, radarr_path)
        right, right_issue = _resolve(sonarr_root, sonarr_path)
        if left is None or right is None:
            issues += [issue for issue in (left_issue, right_issue) if issue]
            pairs.append(Pair(key, radarr_path, sonarr_path, PairClass.UNREADABLE, 0, 0))
            continue
        try:
            cls, changed, total = _compare_files(left, right)
        except OSError as exc:
            issues.append(Issue("pair.unreadable", f"{key}: {exc}"))
            pairs.append(Pair(key, radarr_path, sonarr_path, PairClass.UNREADABLE, 0, 0))
            continue
        pairs.append(Pair(key, radarr_path, sonarr_path, cls, changed, total))
    return pairs, issues


def write_pairs_tsv(pairs: Sequence[Pair], path: Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    temp = path.with_name(f"{path.name}.{uuid.uuid4().hex}.tmp")  # same directory, so the rename is atomic
    try:
        with temp.open("x", encoding="utf-8", newline="") as handle:
            writer = csv.writer(handle, delimiter="\t", lineterminator="\n")
            writer.writerow(TSV_HEADER)
            for p in pairs:
                writer.writerow([p.key, p.radarr_path, p.sonarr_path, p.cls.value, p.diff_lines, p.total_lines])
        temp.replace(path)
    finally:
        temp.unlink(missing_ok=True)  # already renamed on success; removes the partial file on failure


def read_pairs_tsv(path: Path) -> tuple[list[Pair], list[Issue]]:
    try:
        with path.open(encoding="utf-8", newline="") as handle:
            text = handle.read()
    except (OSError, UnicodeDecodeError) as exc:
        return [], [Issue("io.read", f"cannot read {path}: {exc}")]
    reader = csv.reader(io.StringIO(text, newline=""), delimiter="\t")  # only real record breaks split rows
    if next(reader, None) != TSV_HEADER:
        return [], [Issue("pair.tsv", f"{path}: expected header {TSV_HEADER}")]
    pairs: list[Pair] = []
    for row in reader:
        try:
            key, radarr_path, sonarr_path, cls, diff_lines, total_lines = row
            pairs.append(Pair(key, radarr_path, sonarr_path, PairClass(cls), int(diff_lines), int(total_lines)))
        except ValueError as exc:  # wrong column count, unknown class or non-integer count
            line = reader.line_num
            return [], [Issue("pair.tsv", f"{path} line {line}: {exc}", line=line)]
    return pairs, []


def _pair(args: argparse.Namespace) -> int:
    run_id = uuid.uuid4().hex[:8]
    _log(run_id, "pair.start", radarr=args.radarr, sonarr=args.sonarr)
    pairs, issues = pair_trees(args.radarr, args.sonarr)
    if pairs:
        try:
            write_pairs_tsv(pairs, args.out)
        except (OSError, ValueError) as exc:  # ValueError: a name that cannot be encoded as UTF-8
            issues.append(Issue("io.write", f"cannot write {args.out}: {exc}"))
    code = _emit(run_id, "pair", args.format, len(pairs), "pairs", issues, args.limit)
    if args.format == "text" and pairs:
        counts = Counter(p.cls.value for p in pairs)
        print("classes: " + " ".join(f"{c.value}={counts.get(c.value, 0)}" for c in PairClass))
    return code


def register(sub: Any) -> None:
    parser = sub.add_parser("pair", help="pair Radarr and Sonarr files by normalised path and classify each pair")
    parser.add_argument("--radarr", type=Path, required=True, help="Radarr snapshot root")
    parser.add_argument("--sonarr", type=Path, required=True, help="Sonarr snapshot root")
    parser.add_argument("--out", type=Path, required=True, help="pairs.tsv to write")
    _common(parser)
    parser.set_defaults(handler=_pair)
