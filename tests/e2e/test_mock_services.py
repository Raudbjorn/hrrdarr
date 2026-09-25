#!/usr/bin/env python3
"""Protocol-level regression tests for the offline E2E mock services."""
from __future__ import annotations

import base64
import hashlib
import json
import os
import select
import socket
import subprocess
import sys
import time
import unittest
from pathlib import Path
from urllib.error import HTTPError
from urllib.parse import parse_qs, urlencode, urlsplit
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parents[2]
SERVER = ROOT / "tests/e2e/mock-services/server.py"
HTTP_PORT = 19003
SMTP_PORT = 19004


def b64decode(value: str) -> bytes:
    return base64.urlsafe_b64decode(value + "=" * (-len(value) % 4))


def rsa_signature_is_valid(token: str, key: dict[str, str]) -> bool:
    header, payload, signature = token.split(".")
    modulus = int.from_bytes(b64decode(key["n"]), "big")
    exponent = int.from_bytes(b64decode(key["e"]), "big")
    width = len(b64decode(key["n"]))
    recovered = pow(int.from_bytes(b64decode(signature), "big"), exponent, modulus).to_bytes(width, "big")
    digest_info = bytes.fromhex("3031300d060960864801650304020105000420") + hashlib.sha256(f"{header}.{payload}".encode()).digest()
    return recovered == b"\x00\x01" + b"\xff" * (width - len(digest_info) - 3) + b"\x00" + digest_info


class MockServicesProtocolTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        env = os.environ | {"MOCK_HTTP_PORT": str(HTTP_PORT), "MOCK_SMTP_PORT": str(SMTP_PORT)}
        cls.server = subprocess.Popen([sys.executable, str(SERVER)], cwd=ROOT, env=env)
        deadline = time.monotonic() + 10
        while True:
            try:
                with socket.create_connection(("127.0.0.1", HTTP_PORT), timeout=0.2):
                    break
            except OSError:
                if time.monotonic() >= deadline:
                    cls.server.kill()
                    raise RuntimeError("mock HTTP service did not start")
                time.sleep(0.05)

    @classmethod
    def tearDownClass(cls):
        cls.server.terminate()
        cls.server.wait(timeout=5)

    def request(self, path: str, data: dict[str, str] | None = None):
        request = Request(
            f"http://127.0.0.1:{HTTP_PORT}{path}",
            data=urlencode(data).encode() if data is not None else None,
            method="POST" if data is not None else "GET",
        )
        try:
            with urlopen(request, timeout=3) as response:
                return response.status, response.headers, response.read()
        except HTTPError as error:
            return error.code, error.headers, error.read()

    def test_representative_provider_fixtures_use_registered_public_protocol_routes(self):
        fixtures = {json.loads(path.read_text())["provider"]: json.loads(path.read_text()) for path in (ROOT / "tests/parity/fixtures").glob("provider-*.json")}
        qbit = fixtures["provider:download-client:qbittorrent"]
        request = qbit["request"]
        status, _, body = self.request(request["path"], {request["body"]["form"]: request["body"]["value"], "category": request["body"]["category"]})
        self.assertEqual((request["method"], qbit["response"]["status"], qbit["response"]["body"]), ("POST", status, body.decode()))
        sab = fixtures["provider:download-client:sabnzbd"]
        status, _, body = self.request(sab["request"]["path"] + "?" + urlencode(sab["request"]["query"]))
        self.assertEqual(sab["response"]["status"], status)
        self.assertEqual(sab["response"]["body"], json.loads(body))
        for provider in ("provider:indexer:torznab", "provider:indexer:newznab"):
            fixture = fixtures[provider]
            status, _, body = self.request(fixture["request"]["path"] + "?" + urlencode(fixture["request"]["query"]))
            self.assertEqual(fixture["response"]["status"], status)
            self.assertIn(b"<rss", body)
            self.assertIn(b"xmlns:newznab=\"http://www.newznab.com/DTD/2010/feeds/attributes/\"", body)
            self.assertIn(b"<enclosure url=", body)
            self.assertIn(b'name=\"size\" value=\"1048576\"', body)
            self.assertIn(b'name=\"seeders\" value=\"42\"', body)

    def test_torznab_and_newznab_validate_operation_and_api_key(self):
        for endpoint in ("/torznab/api", "/newznab/api"):
            status, _, body = self.request(f"{endpoint}?t=caps&apikey=fixture-api-key")
            self.assertEqual(200, status)
            self.assertIn(b"<caps>", body)

            status, _, body = self.request(f"{endpoint}?t=search&q=example&apikey=fixture-api-key")
            self.assertEqual(200, status)
            self.assertIn(b"<rss", body)
            self.assertIn(b"example", body)

            status, _, body = self.request(f"{endpoint}?t=search&apikey=fixture-api-key")
            self.assertEqual(400, status)
            self.assertIn(b"missing required query parameter: q", body)

            status, _, body = self.request(f"{endpoint}?t=unsupported&apikey=fixture-api-key")
            self.assertEqual(400, status)
            self.assertIn(b"unsupported operation", body)

            status, _, body = self.request(f"{endpoint}?t=caps")
            self.assertEqual(401, status)
            self.assertIn(b"invalid api key", body)

            status, _, body = self.request(f"{endpoint}?t=caps&apikey=wrong-key")
            self.assertEqual(401, status)
            self.assertIn(b"invalid api key", body)

    def test_oidc_discovery_jwks_and_token_are_consistent_and_verifiable(self):
        status, _, body = self.request("/.well-known/openid-configuration")
        self.assertEqual(200, status)
        discovery = json.loads(body)
        issuer = f"http://localhost:{HTTP_PORT}"
        self.assertEqual(issuer, discovery["issuer"])
        self.assertEqual(f"{issuer}/oidc/authorize", discovery["authorization_endpoint"])
        self.assertEqual(f"{issuer}/oidc/token", discovery["token_endpoint"])
        self.assertEqual(f"{issuer}/oidc/jwks", discovery["jwks_uri"])
        self.assertEqual(["public"], discovery["subject_types_supported"])
        self.assertEqual(["RS256"], discovery["id_token_signing_alg_values_supported"])
        self.assertEqual(["authorization_code"], discovery["grant_types_supported"])
        self.assertEqual(["code"], discovery["response_types_supported"])

        status, _, body = self.request("/oidc/jwks")
        self.assertEqual(200, status)
        key = json.loads(body)["keys"][0]
        self.assertEqual("RSA", key["kty"])
        self.assertEqual("RS256", key["alg"])
        self.assertTrue(key["kid"])
        self.assertTrue(key["n"])
        self.assertTrue(key["e"])
        self.assertGreaterEqual(int.from_bytes(b64decode(key["n"]), "big").bit_length(), 2048)

        status, _, body = self.request("/oidc/token", {"grant_type": "authorization_code", "code": "fixture-code"})
        self.assertEqual(200, status)
        token = json.loads(body)["access_token"]
        header, payload, _ = token.split(".")
        self.assertEqual(key["kid"], json.loads(b64decode(header))["kid"])
        self.assertTrue(rsa_signature_is_valid(token, key))
        claims = json.loads(b64decode(payload))
        self.assertEqual(issuer, claims["iss"])
        self.assertEqual("fixture-client", claims["aud"])

        status, _, body = self.request("/oidc/token", {"grant_type": "password"})
        self.assertEqual(400, status)
        self.assertIn(b"unsupported_grant_type", body)

    def test_smtp_data_requires_a_dot_terminated_message(self):
        with socket.create_connection(("127.0.0.1", SMTP_PORT), timeout=3) as client:
            file = client.makefile("rwb", buffering=0)
            self.assertTrue(file.readline().startswith(b"220"))
            for command, expected in ((b"EHLO test\r\n", b"250"), (b"MAIL FROM:<a@test>\r\n", b"250"), (b"RCPT TO:<b@test>\r\n", b"250"), (b"DATA\r\n", b"354")):
                file.write(command)
                self.assertTrue(file.readline().startswith(expected))
            file.write(b"first line\r\n")
            self.assertEqual([], select.select([client], [], [], 0.15)[0])
            file.write(b".\r\n")
            self.assertTrue(file.readline().startswith(b"250"))


    def test_oidc_authorize_redirects_with_a_code_and_preserves_state(self):
        request = (
            "GET /oidc/authorize?client_id=fixture-client&redirect_uri=http%3A%2F%2Fcallback.invalid%2Fdone&state=fixture-state HTTP/1.1\r\n"
            "Host: localhost\r\nConnection: close\r\n\r\n"
        ).encode()
        with socket.create_connection(("127.0.0.1", HTTP_PORT), timeout=3) as client:
            client.sendall(request)
            response = client.recv(4096)
        self.assertIn(b" 302 ", response)
        self.assertIn(b"Location: http://callback.invalid/done?code=fixture-code&state=fixture-state", response)

if __name__ == "__main__":
    unittest.main()
