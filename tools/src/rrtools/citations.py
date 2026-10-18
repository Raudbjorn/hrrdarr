"""Check that each cite points at real, in-bounds, verbatim source text (spec section 8, checks 2-3)."""

import unicodedata
from collections.abc import Mapping
from pathlib import Path
from typing import Any

from rrtools.issues import Issue

MAX_QUOTE_LINES = 3
MAX_SOURCE_BYTES = 5 * 1024 * 1024  # bytes; larger files are refused so memory stays bounded


def normalize(text: str) -> str:
    """NFC-normalize and collapse all whitespace, so tabs, CRLF and NFD/NFC forms compare equal."""
    return " ".join(unicodedata.normalize("NFC", text).split())


def source_lines(text: str) -> list[str]:
    """Split on \\n, \\r\\n and \\r only, so numbering matches editors (str.splitlines also splits on U+2028)."""
    lines = text.replace("\r\n", "\n").replace("\r", "\n").split("\n")
    if lines and lines[-1] == "":
        lines.pop()
    return lines


def check_cites(rule: Mapping[str, Any], source_root: Path) -> list[Issue]:
    rule_id = rule.get("id")
    root = source_root.resolve()
    issues: list[Issue] = []
    for index, cite in enumerate(rule.get("cites", [])):
        issues.extend(_check_one(rule_id, index, cite, root))
    return issues


def _check_one(rule_id: str | None, index: int, cite: Mapping[str, Any], root: Path) -> list[Issue]:
    def fail(code: str, message: str) -> list[Issue]:
        return [Issue(code, f"cite[{index}] {cite['path']!r}: {message}", rule_id=rule_id)]

    quote: str = cite["quote"]
    if len(source_lines(quote)) > MAX_QUOTE_LINES:
        return fail("cite.quote-too-long", f"quote spans more than {MAX_QUOTE_LINES} lines")
    wanted = normalize(quote)
    if not wanted:
        return fail("cite.quote-empty", "quote is only whitespace")

    if "\x00" in cite["path"]:
        return fail("cite.path-invalid", "path contains a NUL byte")
    if Path(cite["path"]).is_absolute():
        return fail("cite.path-escape", "absolute paths are not allowed")
    try:
        target = (root / cite["path"]).resolve()
    except (ValueError, OSError):
        return fail("cite.path-invalid", "path cannot be resolved")
    if not target.is_relative_to(root):
        return fail("cite.path-escape", "path resolves outside the source snapshot")
    try:
        is_file = target.is_file()
    except OSError:  # e.g. a path component longer than the filesystem allows
        return fail("cite.path-invalid", "path cannot be inspected")
    if not is_file:
        return fail("cite.missing-file", "file not found in snapshot")

    try:
        if target.stat().st_size > MAX_SOURCE_BYTES:
            return fail("cite.too-large", f"file exceeds {MAX_SOURCE_BYTES} bytes")
        text = target.read_text(encoding="utf-8")
    except UnicodeDecodeError:
        return fail("cite.not-utf8", "file is not valid UTF-8")
    except OSError as exc:
        return fail("cite.unreadable", str(exc))

    lines = source_lines(text)
    start, end = cite["start"], cite["end"]
    if end < start or end > len(lines):
        return fail("cite.range", f"lines {start}-{end} are outside the file ({len(lines)} lines)")
    window = normalize("\n".join(lines[start - 1 : end]))
    if wanted not in window:
        return fail("cite.quote-mismatch", f"quote not found in lines {start}-{end}")
    return []
