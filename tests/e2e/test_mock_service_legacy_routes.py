from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import time
import unittest
from pathlib import Path
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parents[2]
SERVER = ROOT / "tests/e2e/mock-services/server.py"
PORT = 19013


class RetainedMockServiceRoutesTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.server = subprocess.Popen([sys.executable, str(SERVER)], cwd=ROOT, env=os.environ | {"MOCK_HTTP_PORT": str(PORT), "MOCK_SMTP_PORT": "19014"})
        for _ in range(100):
            try:
                with socket.create_connection(("127.0.0.1", PORT), timeout=.1):
                    return
            except OSError:
                time.sleep(.05)
        raise RuntimeError("mock service did not start")

    @classmethod
    def tearDownClass(cls):
        cls.server.terminate(); cls.server.wait(timeout=5)

    def test_import_metadata_and_webhook_protocols_remain_available(self):
        with urlopen(f"http://127.0.0.1:{PORT}/import-list") as response:
            self.assertEqual("fixture-series", json.loads(response.read())["series"][0]["title"])
        with urlopen(f"http://127.0.0.1:{PORT}/metadata?id=1") as response:
            self.assertEqual(1, json.loads(response.read())["id"])
        request = Request(f"http://127.0.0.1:{PORT}/webhook", data=b'{"event":"grab"}', headers={"Content-Type": "application/json"}, method="POST")
        with urlopen(request) as response:
            self.assertTrue(json.loads(response.read())["accepted"])

    def test_fault_delay_and_disconnect_remain_available(self):
        started = time.monotonic()
        with urlopen(f"http://127.0.0.1:{PORT}/fault/delay?milliseconds=25") as response:
            self.assertEqual(200, response.status)
        self.assertGreaterEqual(time.monotonic() - started, .02)
        with socket.create_connection(("127.0.0.1", PORT), timeout=2) as client:
            client.sendall(b"GET /fault/disconnect HTTP/1.1\r\nHost: localhost\r\n\r\n")
            self.assertEqual(b"", client.recv(1))


if __name__ == "__main__":
    unittest.main()
