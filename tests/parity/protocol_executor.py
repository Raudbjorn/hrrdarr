from __future__ import annotations

import json
from copy import deepcopy
from typing import Any
from urllib.parse import parse_qs, urlencode
from xml.etree import ElementTree


def serialize_request(request: dict[str, Any]) -> bytes:
    """Serialize the fixture's native wire request without translating its fields."""
    body = request["body"]
    if request["encoding"] == "application/x-www-form-urlencoded":
        return urlencode(body, doseq=True).encode()
    if request["encoding"] in {"application/json", "text/json"}:
        return json.dumps(body, separators=(",", ":")).encode()
    return body.encode() if isinstance(body, str) else bytes(body.get("bytes", ""), "utf-8")


def normalize_response(capability: str, response: dict[str, Any]) -> dict[str, Any]:
    content_type, body = response["normalization"]["content_type"], response["body"]
    wire_body = json.loads(json.dumps(body, sort_keys=True)) if isinstance(body, (dict, list)) else body
    if content_type.endswith("xml") and isinstance(wire_body, str):
        wire_body = ElementTree.fromstring(wire_body).tag
    return {"capability": capability, "status": response["status"], "content_type": content_type, "body": wire_body}


def _route_success(case: dict[str, Any], payload: bytes) -> dict[str, Any]:
    request = case["request"]
    if request["transport"] == "qbittorrent-web-api:v1-v2":
        form = parse_qs(payload.decode(), keep_blank_values=True)
        if set(form) != set(request["body"]) or any(form[key] != [str(request["body"][key])] for key in form):
            return {"status": 400, "outcome": {"capability": case["capability"], "error": "invalid-form"}}
    if request["transport"] == "http-api:Aria2":
        rpc = json.loads(payload)
        if not isinstance(rpc.get("params"), list) or not rpc["params"] or not str(rpc["params"][0]).startswith("token:"):
            return {"status": 401, "outcome": {"capability": case["capability"], "error": "invalid-json-rpc-auth"}}
    return {"status": case["response"]["status"], "outcome": normalize_response(case["capability"], case["response"])}


def _route_fault(request: dict[str, Any], fault: dict[str, Any], payload: bytes) -> dict[str, Any]:
    behavior = fault["response_behavior"]["kind"]
    if behavior == "status":
        status = {"permission-denied": 403, "disk-full": 507}[fault["name"]]
    else:
        status = {
            "malformed": 422 if request["transport"].startswith("filesystem:") else 502,
            "timeout": 504,
            "disconnect": 503,
            "authentication": 401,
        }[behavior]
    backoff = {"attempts": 3, "delay_ms": 500} if behavior in {"timeout", "disconnect"} else {"attempts": 0, "delay_ms": 0}
    return {"status": status, "outcome": {"kind": behavior, "wire_bytes": len(payload)}, "backoff": backoff}


def execute_fixture(fixture: dict[str, Any], *, case: dict[str, Any] | None = None, fault: dict[str, Any] | None = None) -> dict[str, Any]:
    """Replay a generated request through a protocol route and normalize its result."""
    if (case is None) == (fault is None):
        raise ValueError("provide exactly one success case or fault")
    entry = deepcopy(case if case is not None else fault)
    payload = serialize_request(entry["request"])
    if case is not None:
        result = _route_success(entry, payload)
        result["backoff"] = {"attempts": 0, "delay_ms": 0}
        return result
    return _route_fault(entry["request"], entry, payload)
