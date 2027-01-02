"""Checks for report parsing and the distinction between inventory and behavior."""

import json
import sys
import tempfile
import unittest
from unittest.mock import patch
from pathlib import Path

import verify_release as runner


class ReportTests(unittest.TestCase):
    def test_tracker_separates_issue_closure_from_runtime_evidence(self) -> None:
        body = "\n".join(f"- [x] **P{2 if n > 910 else 1}** #{n}" for n in range(888, 914))
        data = {f"i{n}": {"state": "CLOSED", "stateReason": "COMPLETED", "url": str(n)}
                for n in range(888, 914)}
        data["main"] = {"target": {"oid": "abcd"}}
        data["i888"]["stateReason"] = "NOT_PLANNED"
        data["i913"]["state"] = "OPEN"
        report = runner.tracker_report(body, data, "")
        self.assertEqual([i["issue"] for i in report["blocking_issues"]], [888])
        self.assertEqual([i["issue"] for i in report["other_incomplete"]], [913])
        self.assertEqual(report["parity"], "unverified")
        with self.assertRaises(ValueError):
            runner.tracker_report(body.split("\n", 1)[1], data, "")

    def test_tracker_additions_and_concurrent_edits(self) -> None:
        body = "\n".join(f"- [x] **P1** #{n}" for n in range(888, 914))
        linked = "- [ ] **P1**  [#930](https://github.com/Raudbjorn/hrrdarr/issues/930)"
        self.assertEqual(runner.tracker_children(body + "\n" + linked)[930], ("P1", True))
        # A complete baseline cannot mask a malformed new blocker.
        self.assertEqual(len(runner.tracker_children(body + "\n- Earlier fixes (`#880`)")), 26)
        for bad in ("## Added work\n- P1 #915", "1. #915", "- [ ] **P3** #915", "- [ ] P1 #915", linked.replace("/930)", "/931)")):
            with self.assertRaises(ValueError):
                runner.tracker_children(body + "\n" + bad)
        added = "\n### Localization\n- [ ] **P2** #915"
        # A subheading inherits the gate until the next sibling section.
        for heading in ("## Localization", "### Localization", "## I18N\n### Translations"):
            rows = runner.tracker_children(body + f"\n{heading}\n- [ ] **P2** #915\n## Other\n- [ ] **P2** #916")
            self.assertTrue(rows[915][1])
            self.assertFalse(rows[916][1])
        reply = json.dumps({"data": {"repository": {"main": {"target": {"oid": "abc"}}}}})
        with patch.object(runner, "capture", side_effect=[body, reply, "", body + added]):
            with self.assertRaisesRegex(ValueError, "Tracker changed"):
                runner.check_tracker()

    def test_serial_child_diagnostics_do_not_split_a_rust_result(self) -> None:
        case = runner.SCENARIOS["scn.004"][0]
        script = (
            f"print('test {case} ... ', end='', flush=True);"
            "import sys; print('child ready', file=sys.stderr, flush=True);"
            "print('ok')"
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            log = root / "rust.log"
            code = runner.run([sys.executable, "-c", script], root, log, {}, 10)
            self.assertEqual(code, 0)
            self.assertEqual(
                runner.observations(log)["scenarios"]["scn.004"][case], "ok"
            )
            self.assertEqual(
                (root / "rust.stderr.log").read_text().strip(), "child ready"
            )

    def test_navigation_checks_use_the_binary_built_for_each_profile(self) -> None:
        # An unassigned release step would silently exercise target/debug/hrrdarr.
        for steps, profile in [
            (runner.INSTALLED, "debug"),
            (runner.RELEASE, "release"),
        ]:
            checks = [
                name for name, cmd in steps if "installed-navigation-browser" in cmd
            ]
            self.assertEqual(len(checks), 1)
            self.assertEqual(runner.installed_profile(checks[0]), profile)

    def test_preserves_existing_assessments_for_each_applicable_domain(self) -> None:
        ledger = (runner.ROOT / "docs/parity-ledger.md").read_text()
        native = runner.native_register(ledger)
        for domain in ("TV", "Movie"):
            self.assertTrue(all(f"scn.{n:03}" in native[domain] for n in range(1, 9)))
        # A dash means this requirement belongs to only one application.
        self.assertIn("fnd.007", native["TV"])
        self.assertNotIn("fnd.007", native["Movie"])
        self.assertIn("fnd.008", native["Movie"])
        self.assertNotIn("fnd.008", native["TV"])
        with self.assertRaisesRegex(ValueError, "Incomplete"):
            runner.native_register(ledger.replace("| scn.008 |", "| omitted |"))

    def test_reconciles_cited_checks_without_promoting_or_crossing_domains(
        self,
    ) -> None:
        ledger = (runner.ROOT / "docs/parity-ledger.md").read_text()
        check = "import_api::initial_import_http_both_domains_modes_and_preservation"
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "rust.log"
            log.write_text(f"test {check} ... ok\n")
            evidence = runner.native_evidence(ledger, log)
        lines = ledger.splitlines()
        for domain, statuses in runner.native_register(ledger).items():
            self.assertEqual(set(evidence[domain]), set(statuses))
            for key, entry in evidence[domain].items():
                for number in entry["ledger_lines"]:
                    self.assertTrue(lines[number - 1].startswith(f"| {key} |"))
        # Preserve the whole citation so equal filenames from different trees stay distinct.
        # Reasoning: fnd.001 was updated from the stale flat path tests/import_api.rs to the
        # real integration suite path tests/system_suite/import_api.rs; verify_release.py still
        # resolves the test name via Path(path).name ("import_api") while preserving the full key.
        citation = "tests/system_suite/import_api.rs::initial_import_http_both_domains_modes_and_preservation"
        self.assertEqual(evidence["TV"]["fnd.001"]["cited_tests"][citation], "ok")
        self.assertNotIn("fnd.001", evidence["Movie"])
        self.assertIn("unmatched", evidence["TV"]["fnd.002"]["cited_tests"].values())

    def test_unit_and_bare_citations_remain_visible_even_without_a_unique_result(
        self,
    ) -> None:
        ledger = (
            "## December domain crosswalks\n"
            "| job.008 | Refresh | TV | S | 2 | Partial | `src/db/mod.rs::history` | "
            "`worker.rs::shared`, `worker.rs::missing`, `src/db/legacy.rs::absent` |\n"
        )
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "rust.log"
            log.write_text(
                "test db::tests::history ... ok\n"
                "test first::worker::tests::shared ... ok\n"
                "test second::worker::shared ... FAILED\n"
            )
            checks = runner.native_evidence(ledger, log)["TV"]["job.008"]["cited_tests"]
        self.assertEqual(
            checks,
            {
                "src/db/mod.rs::history": "ok",
                "worker.rs::shared": "ambiguous",
                "worker.rs::missing": "unmatched",
                "src/db/legacy.rs::absent": "unmatched",
            },
        )

    def test_missing_ignored_and_failed_scenario_checks_are_distinct(self) -> None:
        self.assertEqual(set(runner.SCENARIOS), {f"scn.{n:03}" for n in range(1, 9)})
        cases = runner.SCENARIOS["scn.001"]
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "rust.log"
            log.write_text(
                f"test {cases[0]} ... ok\n"
                f"test {cases[1]} ... ignored, opt in\n"
                f"test {cases[2]} ... FAILED\n"
                f"test {cases[4]} ... ignored, opt in\n"
                f"test {cases[4]} ... ok\n"
                "test unrelated ... ok\n"
            )
            rows = runner.observations(log)["scenarios"]
        self.assertEqual(
            list(rows["scn.001"].values())[:4], ["ok", "ignored", "FAILED", "missing"]
        )
        # A second target cannot supply a pass for an ignored case with the same name.
        self.assertEqual(rows["scn.001"][cases[4]], "ambiguous")
        self.assertEqual(set(rows["scn.008"].values()), {"missing"})

    def test_collects_failed_ignored_and_omitted_operations(self) -> None:
        # Reasoning: 226/228 OpenAPI manifest routes plus intentional id-less PUT /api/v3/series
        # and PUT /api/v3/movie from b97348aa (#400); /ping is public (200) per 7afc9695 while
        # /api stays scoped to the application's own API key (401).
        clients = [
            {
                "application": "Sonarr",
                "mounted": 227,
                "missing": [],
                "feed": 200,
                "siblingFeed": 401,
            },
            {
                "application": "Radarr",
                "mounted": 229,
                "missing": [],
                "feed": 200,
                "siblingFeed": 401,
            },
        ]
        # A count without its binding and sibling-denial evidence is insufficient.
        self.assertFalse(runner.complete_inventory(clients))
        for client in clients:
            client.update(
                bindings=[f"GET /api/v3/test/{n}" for n in range(client["mounted"])],
                siblingDenied=client["mounted"],
                base=["api", "ping"],
                siblingBase=[401, 200],
            )
        self.assertTrue(runner.complete_inventory(clients))
        clients[0]["siblingBase"][0] = 200
        self.assertFalse(runner.complete_inventory(clients))
        clients[0]["siblingBase"][0] = 401
        clients[0]["siblingBase"][1] = 401
        self.assertFalse(runner.complete_inventory(clients))
        clients[0]["siblingBase"][1] = 200
        clients[1]["siblingDenied"] -= 1
        self.assertFalse(runner.complete_inventory(clients))
        clients[1]["siblingDenied"] += 1
        self.assertFalse(runner.complete_inventory(clients[:1]))
        clients[1]["feed"] = 404
        self.assertFalse(runner.complete_inventory(clients))
        clients[1]["feed"] = 200
        # A successful subscription alone cannot prove application isolation.
        clients[0]["siblingFeed"] = 200
        self.assertFalse(runner.complete_inventory(clients))
        del clients[0]["siblingFeed"]
        self.assertFalse(runner.complete_inventory(clients))
        clients[0]["siblingFeed"] = 401
        clients[0]["mounted"] = 226
        clients[0]["missing"] = ["GET /api/v3/series"]
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "run.log"
            log.write_text(
                "test casefold ... ignored, opt in\n"
                "test result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out\n"
                "test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n"
                + "".join(runner.INVENTORY + json.dumps(row) + "\n" for row in clients)
            )
            report = runner.observations(log)
        self.assertEqual(
            (report["passed"], report["failed"], report["ignored"]), (3, 1, 1)
        )
        self.assertEqual(report["ignored_tests"], ["casefold"])
        self.assertEqual(report["clients"], clients)
        self.assertFalse(runner.complete_inventory(report["clients"]))

    def test_non_callable_and_platform_exemptions_govern_native_gap(self) -> None:
        ledger = (runner.ROOT / "docs/parity-ledger.md").read_text()
        # Removing or unblocking cmd.027 violates the non-callable exemption invariant.
        with self.assertRaisesRegex(ValueError, "Non-callable exemption"):
            runner.native_register(
                ledger.replace(
                    "| cmd.027 | Folder rename declaration only | Movie | R `MediaFiles/Commands/RenameMovieFolderCommand.cs` → no handler | 5 | Blocked |",
                    "| cmd.027 | Folder rename declaration only | Movie | R `MediaFiles/Commands/RenameMovieFolderCommand.cs` → no handler | 5 | Partial |",
                )
            )

        native = {
            "TV": {"fnd.001": "Verified", "hc.005": "Partial"},
            "Movie": {"fnd.008": "Verified", "cmd.027": "Blocked", "hc.005": "Partial"},
        }
        passing_evidence = {
            "TV": {
                "hc.005": {
                    "ledger_lines": [1],
                    "cited_tests": {
                        "src/health/deployment.rs::update_age_is_strict_and_permission_errors_are_ordered": "ok"
                    },
                }
            },
            "Movie": {
                "hc.005": {
                    "ledger_lines": [2],
                    "cited_tests": {
                        "src/health/deployment.rs::update_age_is_strict_and_permission_errors_are_ordered": "ok"
                    },
                }
            },
        }
        # Before Rust evidence is collected, hc.005 is not yet exempted.
        gap, native_ex, plat_ex = runner.evaluate_native_gaps(
            native, evidence=None, host_os="Linux"
        )
        self.assertTrue(gap)
        self.assertEqual(
            native_ex, [{"domain": "Movie", "id": "cmd.027", "status": "Blocked"}]
        )
        self.assertEqual(plat_ex, [])

        # On Linux with passing cited Rust evidence for hc.005, both exemptions clear native_gap.
        gap, native_ex, plat_ex = runner.evaluate_native_gaps(
            native, evidence=passing_evidence, host_os="Linux"
        )
        self.assertFalse(gap)
        self.assertEqual(len(native_ex), 1)
        self.assertEqual({(e["domain"], e["id"]) for e in plat_ex}, {("TV", "hc.005"), ("Movie", "hc.005")})

        # On macOS (Darwin), hc.005 is not exempted and keeps native_gap True.
        gap, _, plat_ex = runner.evaluate_native_gaps(
            native, evidence=passing_evidence, host_os="Darwin"
        )
        self.assertTrue(gap)
        self.assertEqual(plat_ex, [])

        # An unmatched or failing cited test prevents platform exemption on Linux.
        failing_evidence = {
            "TV": {
                "hc.005": {
                    "ledger_lines": [1],
                    "cited_tests": {
                        "src/health/deployment.rs::update_age_is_strict_and_permission_errors_are_ordered": "FAILED"
                    },
                }
            },
            "Movie": {"hc.005": {"ledger_lines": [2], "cited_tests": {}}},
        }
        gap, _, plat_ex = runner.evaluate_native_gaps(
            native, evidence=failing_evidence, host_os="Linux"
        )
        self.assertTrue(gap)
        self.assertEqual(plat_ex, [])
