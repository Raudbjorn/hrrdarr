"""Validate rule records against rule.schema.json (spec section 7)."""

import json
from collections.abc import Iterable, Mapping
from functools import cache
from importlib.resources import files
from typing import Any

from jsonschema import Draft202012Validator

from rrtools.issues import Issue


@cache
def _validator() -> Draft202012Validator:
    schema = json.loads(files("rrtools").joinpath("rule.schema.json").read_text(encoding="utf-8"))
    Draft202012Validator.check_schema(schema)
    return Draft202012Validator(schema)


def _where(path: Iterable[object]) -> str:
    return "/".join(str(part) for part in path) or "<root>"


def validate_record(record: Mapping[str, Any], *, line: int | None = None) -> list[Issue]:
    raw_id = record.get("id")
    rule_id = raw_id if isinstance(raw_id, str) else None
    errors = sorted(
        _validator().iter_errors(dict(record)),
        key=lambda e: ([str(p) for p in e.absolute_path], e.message),
    )
    return [
        Issue("schema.invalid", f"{_where(e.absolute_path)}: {e.message}", rule_id=rule_id, line=line)
        for e in errors
    ]
