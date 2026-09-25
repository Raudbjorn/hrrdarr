#!/usr/bin/env python3
"""Deterministic offline protocol mocks used by the Step 1 E2E stack."""
from __future__ import annotations

import base64
import hashlib
import html
import json
import os
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from socketserver import ThreadingTCPServer, StreamRequestHandler
from threading import Thread
from urllib.parse import parse_qs, urlencode, urlsplit

API_KEY = os.environ.get("MOCK_API_KEY", "fixture-api-key")
HTTP_PORT = int(os.environ.get("MOCK_HTTP_PORT", "9003"))
SMTP_PORT = int(os.environ.get("MOCK_SMTP_PORT", "9004"))
ISSUER = os.environ.get("MOCK_PUBLIC_ISSUER", f"http://localhost:{HTTP_PORT}").rstrip("/")
CLIENT_ID = os.environ.get("MOCK_OIDC_CLIENT_ID", "fixture-client")
KEY_ID = "fixture-rsa-1"

# A fixture-only PKCS#1 RSA key.  It is intentionally public, deterministic,
# and is used solely to make local OIDC protocol tests independently verifiable.
PRIVATE_KEY_DER = base64.b64decode(
    "MIICXQIBAAKBgQC87j+Cr3hAnnolhLBRLXrYVrMXLUktG01B3oiRu8m7c0k2TIhE"
    "cqZ4sMNz6qGwUAGhzJyI79MFo27vP7HXq3aKB25DniPTYNR+y1M5oIj30WxTKJbr"
    "YSzDpzBN4W32xrJFCUWrsgLm1A2oqFIrtbvmGfNOY10AifPIPhfi1WuqbQIDAQAB"
    "AoGBALmNUCjchsEIJDSm3bfMcAL7G4beviij0Lupf/2JLjaAol3GympXI7ITANLe"
    "lJAh84hh+TbwOxMlkTU+HD8RsidrmkkNANcBf0Hd37wiJujc/qlf649v49L1lqej"
    "aADDQsqIAroDHZFnGUedTlnv90XU1O4XC+F3ilNE4U45JRChAkEA5HA/jc3Ec58r"
    "3W8N9DUK6aepYKZAwGrYpedGPvpgyDbMGDhQ1X25EpIMAwMaTRW34lREpMvUcUiL"
    "qtDnxHP6yQJBANO5ugpzPmsb9YqVT/Nh5tIHtBFp0G002eKP4X7vfJLxAMKDNvRu"
    "+7Xl8EtZnGQRAhKW4oc0+NbJFEW3oT6nYIUCQQDBOuHHhWLDmsR0DlhzVdrhQl1X"
    "z8m9+aNA0pzs8MWlFhUV960Iqcw/FSLr+VfqFJDy9e0KqRAOsxrRZtxlpOVhAkAk"
    "HXsxiyTrilJg+EUyA9Imo2/AxKbr6eb8sYRKbbl3KyrxAwbdvQyso3NQtxFpNEmB"
    "OEGdxJhpstUFa2RS1qQtAkAZYm3LlQfiupNHCOH9iWGU7aCSK4cys6vikCnj5UDr"
    "MHU0OKp7Jelq7ZEpqK8USGqxqKb4qqC61oPOTJoEIzY3"
)


def b64url(value: bytes) -> str:
    return base64.urlsafe_b64encode(value).rstrip(b"=").decode("ascii")


def der_length(value: bytes, position: int) -> tuple[int, int]:
    first = value[position]
    if first < 0x80:
        return first, position + 1
    width = first & 0x7F
    return int.from_bytes(value[position + 1 : position + 1 + width], "big"), position + 1 + width


def private_key_numbers(value: bytes) -> tuple[int, int, int]:
    if value[0] != 0x30:
        raise ValueError("fixture key must be a DER sequence")
    length, position = der_length(value, 1)
    end = position + length
    integers: list[int] = []
    while position < end:
        if value[position] != 0x02:
            raise ValueError("fixture key must contain DER integers")
        length, position = der_length(value, position + 1)
        integers.append(int.from_bytes(value[position : position + length], "big"))
        position += length
    if len(integers) < 4:
        raise ValueError("fixture key is incomplete")
    return integers[1], integers[2], integers[3]


RSA_N, RSA_E, RSA_D = private_key_numbers(PRIVATE_KEY_DER)
RSA_N_BYTES = RSA_N.to_bytes((RSA_N.bit_length() + 7) // 8, "big")
RSA_E_BYTES = RSA_E.to_bytes((RSA_E.bit_length() + 7) // 8, "big")


def signed_token() -> str:
    header = b64url(json.dumps({"alg": "RS256", "kid": KEY_ID, "typ": "JWT"}, separators=(",", ":")).encode())
    claims = b64url(
        json.dumps(
            {"aud": CLIENT_ID, "exp": 4102444800, "iat": 1700000000, "iss": ISSUER, "sub": "fixture-user"},
            separators=(",", ":"),
            sort_keys=True,
        ).encode()
    )
    signing_input = f"{header}.{claims}".encode()
    digest_info = bytes.fromhex("3031300d060960864801650304020105000420") + hashlib.sha256(signing_input).digest()
    encoded_message = b"\x00\x01" + b"\xff" * (len(RSA_N_BYTES) - len(digest_info) - 3) + b"\x00" + digest_info
    signature = pow(int.from_bytes(encoded_message, "big"), RSA_D, RSA_N).to_bytes(len(RSA_N_BYTES), "big")
    return f"{header}.{claims}.{b64url(signature)}"


def xml_error(code: int, message: str) -> bytes:
    return f'<?xml version="1.0"?><error code="{code}" description="{html.escape(message, quote=True)}"/>'.encode()


def xml_caps(name: str) -> bytes:
    return (
        '<?xml version="1.0"?><caps><server title="%s fixture" type="%s"/>'
        '<searching><search available="yes" supportedParams="q"/></searching></caps>' % (name, name)
    ).encode()


def xml_search(name: str, query: str) -> bytes:
    title = html.escape(f"{name} fixture result for {query}", quote=True)
    return (
        '<?xml version="1.0"?><rss version="2.0"><channel><title>%s</title>'
        '<item><title>%s</title><guid isPermaLink="false">fixture-%s</guid></item>'
        '</channel></rss>' % (title, title, html.escape(query, quote=True))
    ).encode()


class Smtp(StreamRequestHandler):
    def handle(self):
        self.wfile.write(b"220 mock SMTP\r\n")
        in_data = False
        for line in self.rfile:
            if in_data:
                if line == b".\r\n":
                    in_data = False
                    self.wfile.write(b"250 queued\r\n")
                continue
            command = line.upper()
            if command.startswith(b"DATA"):
                in_data = True
                self.wfile.write(b"354 end data with <CR><LF>.<CR><LF>\r\n")
            elif command.startswith(b"QUIT"):
                self.wfile.write(b"221 bye\r\n")
                return
            else:
                self.wfile.write(b"250 queued\r\n")


class Handler(BaseHTTPRequestHandler):
    server_version = "UltrasonicFixture/1"

    def log_message(self, *_args):
        pass

    def respond(self, status: int, body: bytes, content_type: str = "application/json"):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def json(self, status: int, body: object):
        self.respond(status, json.dumps(body, sort_keys=True, separators=(",", ":")).encode())

    def query(self) -> dict[str, list[str]]:
        return parse_qs(urlsplit(self.path).query, keep_blank_values=True)

    def nzbx(self, name: str):
        query = self.query()
        if query.get("apikey", [None])[0] != API_KEY:
            self.respond(401, xml_error(100, "invalid api key"), "application/xml")
            return
        operation = query.get("t", [""])[0]
        if operation == "caps":
            self.respond(200, xml_caps(name), "application/xml")
            return
        if operation in {"search", "tvsearch"}:
            term = query.get("q", [""])[0]
            if not term:
                self.respond(400, xml_error(200, "missing required query parameter: q"), "application/xml")
                return
            self.respond(200, xml_search(name, term), "application/xml")
            return
        self.respond(400, xml_error(201, f"unsupported operation: {operation or 'missing'}"), "application/xml")

    def do_GET(self):
        path = urlsplit(self.path).path
        if path == "/fault/error":
            self.json(503, {"error": "synthetic"})
        elif path == "/fault/delay":
            milliseconds = int(self.query().get("milliseconds", ["100"])[0])
            time.sleep(max(0, min(milliseconds, 1000)) / 1000)
            self.json(200, {"delayed": milliseconds})
        elif path == "/fault/disconnect":
            self.close_connection = True
            return
        elif path == "/import-list":
            self.json(200, {"series": [{"id": 1, "title": "fixture-series"}]})
        elif path == "/metadata":
            identifier = int(self.query().get("id", ["1"])[0])
            self.json(200, {"id": identifier, "title": "fixture-series", "artwork": ["poster"]})
        elif path == "/health":
            self.json(200, {"status": "ok"})
        elif path == "/torznab/api":
            self.nzbx("torznab")
        elif path == "/newznab/api":
            self.nzbx("newznab")
        elif path == "/.well-known/openid-configuration":
            self.json(200, {
                "authorization_endpoint": f"{ISSUER}/oidc/authorize",
                "issuer": ISSUER,
                "jwks_uri": f"{ISSUER}/oidc/jwks",
                "response_types_supported": ["code"],
                "token_endpoint": f"{ISSUER}/oidc/token",
            })
        elif path == "/oidc/jwks":
            self.json(200, {"keys": [{"alg": "RS256", "e": b64url(RSA_E_BYTES), "kid": KEY_ID, "kty": "RSA", "n": b64url(RSA_N_BYTES), "use": "sig"}]})
        elif path == "/oidc/authorize":
            query = self.query()
            redirect_uri = query.get("redirect_uri", [""])[0]
            if query.get("client_id", [""])[0] != CLIENT_ID or not redirect_uri:
                self.json(400, {"error": "invalid_request"})
                return
            params = {"code": "fixture-code"}
            if query.get("state", [""])[0]:
                params["state"] = query["state"][0]
            separator = "&" if "?" in redirect_uri else "?"
            self.send_response(302)
            self.send_header("Location", f"{redirect_uri}{separator}{urlencode(params)}")
            self.end_headers()
        else:
            self.json(404, {"error": "not_found"})

    def do_POST(self):
        path = urlsplit(self.path).path
        size = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(size)
        if path == "/webhook":
            try:
                event = json.loads(body or b"{}")
            except json.JSONDecodeError:
                self.json(400, {"error": "invalid_json"})
            else:
                self.json(202, {"accepted": True, "event": event.get("event")})
            return
        form = parse_qs(body.decode(), keep_blank_values=True)
        if path != "/oidc/token":
            self.json(404, {"error": "not_found"})
        elif form.get("grant_type", [""])[0] != "authorization_code":
            self.json(400, {"error": "unsupported_grant_type"})
        elif form.get("code", [""])[0] != "fixture-code":
            self.json(400, {"error": "invalid_grant"})
        elif form.get("client_id", [CLIENT_ID])[0] != CLIENT_ID:
            self.json(400, {"error": "invalid_client"})
        else:
            token = signed_token()
            self.json(200, {"access_token": token, "expires_in": 3600, "id_token": token, "token_type": "Bearer"})


def main():
    http = ThreadingHTTPServer(("0.0.0.0", HTTP_PORT), Handler)
    smtp = ThreadingTCPServer(("0.0.0.0", SMTP_PORT), Smtp)
    smtp.allow_reuse_address = True
    Thread(target=smtp.serve_forever, daemon=True).start()
    http.serve_forever()


if __name__ == "__main__":
    main()
