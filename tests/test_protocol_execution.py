from __future__ import annotations

import json
import unittest
from pathlib import Path

from tests.parity.protocol_executor import execute_fixture

ROOT = Path(__file__).resolve().parents[1]


class ProtocolExecutionTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.providers = json.loads((ROOT / "tests/parity/provider-contracts.json").read_text())["providers"]
        cls.fixtures = {
            fixture["provider"]: fixture
            for fixture in (json.loads(path.read_text()) for path in (ROOT / "tests/parity/fixtures").glob("provider-*.json"))
        }

    def test_every_source_evidenced_capability_has_a_replayable_case(self):
        for provider in self.providers:
            with self.subTest(provider=provider["id"]):
                fixture = self.fixtures[provider["id"]]
                cases = fixture["cases"]
                self.assertEqual(set(provider["capabilities"]), {case["capability"] for case in cases})
                self.assertTrue(all(case["evidence"] for case in cases))
                self.assertTrue(all(case["request"]["encoding"] for case in cases))
    def test_download_capabilities_are_source_evidenced_when_supported(self):
        for provider in self.providers:
            if provider["family"] != "download_client":
                continue
            evidence = {entry["name"] for entry in provider["capability_evidence"]}
            self.assertEqual(set(provider["capabilities"]), evidence)
            self.assertTrue(any(capability.endswith("submission") or capability.startswith("submission-") for capability in evidence))

    def test_qbittorrent_and_aria2_authentication_use_real_wire_locations(self):
        qbit = self.fixtures["provider:download-client:qbittorrent"]
        submission = next(case for case in qbit["cases"] if case["capability"] == "submission")
        self.assertEqual("application/x-www-form-urlencoded", submission["request"]["encoding"])
        self.assertEqual({"urls", "category"}, set(submission["request"]["body"]))
        self.assertNotIn("form", submission["request"]["body"])
        aria = self.fixtures["provider:download-client:aria2"]
        request = next(case for case in aria["cases"] if case["capability"] == "submission-uri")["request"]
        self.assertEqual("token:fixture-secret", request["body"]["params"][0])
        auth_fault = next(fault for fault in aria["faults"] if fault["name"] == "authentication-rejected")
        self.assertEqual("token:invalid-secret", auth_fault["request"]["body"]["params"][0])
        self.assertEqual(request["body"]["params"][1:], auth_fault["request"]["body"]["params"][1:])
    def test_response_faults_do_not_mutate_outgoing_requests_and_all_cases_execute(self):
        response_faults = {"malformed-response", "malformed-json", "malformed-xml", "malformed-file", "network-timeout", "disconnect"}
        for provider in self.providers:
            fixture = self.fixtures[provider["id"]]
            canonical = fixture["request"]
            for fault in fixture["faults"]:
                with self.subTest(provider=provider["id"], fault=fault["name"]):
                    if fault["name"] in response_faults:
                        self.assertEqual(canonical, fault["request"])
                        self.assertIn("response_behavior", fault)
                        self.assertIn("backoff", fault)
                    outcome = execute_fixture(fixture, fault=fault)
                    self.assertEqual(fault["expected_status"], outcome["status"])
                    self.assertEqual(fault["backoff"], outcome["backoff"])
            for case in fixture["cases"]:
                with self.subTest(provider=provider["id"], capability=case["capability"]):
                    outcome = execute_fixture(fixture, case=case)
                    self.assertEqual(case["response"]["status"], outcome["status"])
                    self.assertEqual(case["expected"], outcome["outcome"])

    def test_independent_audited_operation_oracles_are_complete(self):
        expected = {
            "provider:download-client:aria2": {"submission-uri", "submission-torrent", "queue-active", "queue-waiting", "completion-history", "removal-active", "removal-completed", "client-status"},
            "provider:download-client:qbittorrent": {"submission", "queue-status", "completion-detection", "category", "priority", "pause-resume-control", "removal", "client-status"},
        }
        rows = {row["id"]: row for row in self.providers}
        for provider, capabilities in expected.items():
            with self.subTest(provider=provider):
                self.assertEqual(capabilities, set(rows[provider]["capabilities"]))
                self.assertEqual(capabilities, {case["capability"] for case in self.fixtures[provider]["cases"]})
                self.assertTrue(rows[provider]["wire_auth"]["evidence"])

if __name__ == "__main__":
    unittest.main()