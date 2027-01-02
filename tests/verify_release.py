"""Run local verification from one committed tree. See docs/release-verification.md."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import re
import signal
import subprocess
import tempfile
import time
from collections.abc import Iterator
from contextlib import nullcontext
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
INVENTORY = "Installed inventory "
FILES = "Installed files "
RUST_RESULTS = re.compile(
    r"^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored;"
)
RUST_CASE = re.compile(r"^test (\S+) \.\.\. (ok|FAILED|ignored)\b")
TARGET = "hrrdarr"
# December ledger at efae14d. Additions remain visible, losses require review.
NATIVE_FLOOR = {"TV": 272, "Movie": 276}
# Unpaired source-only upstream declarations that cannot become callable parity
# requirements (kept Blocked in the ledger to preserve NATIVE_FLOOR traceability).
NON_CALLABLE_EXEMPTIONS = {("Movie", "cmd.027")}
# Platform-conditional checks: on hosts whose platform.system() differs from the
# required OS, exempt from native_gap only when every cited Rust test passes.
PLATFORM_EXEMPTIONS = {("TV", "hc.005"): "Darwin", ("Movie", "hc.005"): "Darwin"}
# Selected assertions in the full suite. Missing, renamed and ignored cases
# must stay distinguishable from a passing test in another target.
SCENARIOS = {
    "scn.001": [
        "db::convert_tests::full_history_converts_populated_state_without_touching_the_source",
        "db::indexer_breadth_tests::early_pr32_79_and_80_histories_convert_to_canonical_ledger_preserving_state_and_races",
        "db::removed_metadata_health_tests::removed_health_real45_upgrade_backup_late_failure_reopen",
        "db::indexer_policy_tests::indexer_policy_upgrade43_rollback_defaults_false_reopen_and_registry",
        "db::indexer_backoff_tests::indexer_backoff_upgrade49_rollback_and_reopen_preserve_existing_state",
        "schema_migrations::fresh_relations_enforce_domain_ownership_and_catalog_membership",
        "schema_migrations::prototype_upgrade_preserves_data_backups_restore_and_rerun_is_noop",
        "schema_migrations::each_migration_ddl_and_writes_rollback_on_failure",
        "snapshot_import::slice0_fresh_isolated_and_combined_imports_follow_actual_prototype_upgrade",
        "snapshot_import::both_snapshot_adapters_reconcile_without_data_loss_or_secret_disclosure",
    ],
    "scn.002": [
        "system::parse::diagnostic_parse_preserves_media_and_rejects_ambiguous_queries",
        "release_decisions::tv_numbering_corpus_keeps_scene_identity_pack_policy_and_movie_ownership_separate",
        "release_decisions::anime_scene_absolute_falls_back_to_plain_column_at_decision_time",
        "release_decisions::movie_remakes_require_consistent_ids_and_years_in_both_search_contexts",
        "release_decisions::edition_phrase_in_movie_title_prefers_the_longest_matching_identity",
        "release_decisions::both_domain_decisions_and_real_search_consumer",
        "release_decisions::selected_full_delay_uses_domain_revision_and_highest_allowed_quality",
        "search_commands::pack_release_links_its_episodes_and_is_submitted_once",
        "search_commands::wrong_category_and_movie_remake_never_reach_download_client",
    ],
    "scn.003": [
        "search_commands::v3_releases::interactive_offer_and_replay_are_scoped_to_the_requested_library",
        "search_commands::v3_releases::release_push_replays_one_background_receipt_per_domain",
        "rss_commands::rss_grabs_both_domains_and_replay_does_not_duplicate_submissions",
        "search_commands::automatic_and_interactive_search_preserve_context_targets_and_replay",
        "search_commands::custom_format_ranking_and_changed_offer_policy_reach_real_client_boundary",
        "blocklist_commands::domain_clear_is_explicit_durable_atomic_and_shares_existing_worker",
        "nzbget_automation::nzbget_failed_par_replays_once_and_imports_distinct_alternates",
        "sabnzbd_automation::failed_history_replays_once_and_only_authorized_domain_replaces",
    ],
    "scn.004": [
        "commands_api::process_ownership_rejects_competitor_and_recovers_killed_reads_in_both_domains",
        "rss_commands::interruptions::killed_worker_owns_preparation_and_reconciles_both_sides_of_add",
        "download_processing::real_add_rss_owned_completed_downloads_import_both_domains_once",
        "commands_api::durable_refresh_preserves_domains_retries_cancellation_schedules_and_restart",
        "nzbget_automation::lost_append_response_is_reconciled_without_a_second_submission",
        "sabnzbd_automation::lost_addurl_response_is_reconciled_without_a_second_submission",
    ],
    "scn.005": [
        "import::tests::recycle_upgrades_retire_originals_after_commit",
        "import::tests::same_path_replacements_preserve_originals_and_recover",
        "rename_commands::case_only_rename_and_movie_files_with_folder_rename",
        "import_api::initial_import_http_both_domains_modes_and_preservation",
        "import::tests::restart_recovers_publication_commit_and_cleanup_without_losing_sources",
        "rename_commands::rename_files_moves_media_and_sidecars_commits_db_and_event_then_is_idempotent",
        "rename_commands::library_moves_cross_device_copy_preserves_recovery_original",
        "recycle_bin::tests::cross_device_recycle_copies_verifies_and_removes_source_after_commit",
        "upgrade_recycle::scan_upgrades_recycle_each_original_once_in_both_domains_and_expire_by_cleanup",
        "file_deletion::recycle_both_domains_with_colliding_ids_keeps_bytes_layout_and_history",
        "system::library::published_files_are_hidden_until_native_import_recovery_commits",
    ],
    "scn.006": [
        "import_lists_api::cleanup::cleanup_requires_operator_and_two_complete_domain_unions",
        "import_lists_api::cleanup::cleanup_movie_retirement_keeps_local_media_and_catalog",
        "import_lists_api::cleanup::v3_log_only_reports_complete_absence_without_authorizing_cleanup",
        "library_api::movie_discovery_scopes_snapshots_and_commits_only_current_batches",
        "collection_adoption::transactional_adoption_defaults_intent_and_fenced_refresh",
        "import_lists_api::custom_list_sync_adds_series_with_defaults_tags_provenance_and_monitoring",
        "import_lists_api::movie_list_applies_availability_monitoring_and_exclusions_by_domain",
        "import_lists_search::list_searches_execute_for_both_domains_and_keep_background_policy_after_restart",
        "catalog::discovery::discovery_ids_and_cleanup_consent_survive_reopening_both_mounts",
    ],
    "scn.007": [
        "calendar_api::tv_window_monitoring_specials_tags_and_invalid_dates",
        "calendar_api::movie_release_types_are_separate_all_day_entries",
        "wanted_api::missing_and_cutoff_lists_classify_both_domains_without_writes",
        "library_api::saved_filters_are_complete_scoped_and_checked_before_pagination",
        "activity::sonarr_activity_reads",
        "activity::radarr_activity_reads",
    ],
    "scn.008": [
        "sonarr_operation_inventory",
        "radarr_operation_inventory",
        "backup_restore::uploaded_backup_restores_into_an_isolated_binary_instance_on_restart",
        "application_credentials::rotated_application_keys_remain_separate_across_restart_and_revoke",
        "filesystem_api::native_lookup_classification_and_both_media_inventories_use_only_scratch_paths",
        "runtime_logging::runtime_provider_and_background_diagnostics_exclude_secret_values",
        "system_updates::authenticated_checks_verify_both_artifacts_and_recover_without_installing",
        "system::backups::sonarr_restore_by_id_requires_operator_and_restores_both_libraries",
        "system::backups::radarr_restore_by_form_requires_operator_and_restores_both_libraries",
    ],
}
# Each group has its own log and exit status. Release builds cannot use the
# metadata fixture, so exercise them separately from the two debug journeys.
INSTALLED = [
    (
        "runner-tests",
        "python3 -B -m unittest discover -s tests -p test_verify_release.py",
    ),
    ("dependencies", "npm --prefix frontend ci"),
    ("bundle", "npm --prefix frontend run build"),
    ("debug", "cargo build --locked --bin hrrdarr"),
    ("session", "npm --prefix frontend run browser:installed"),
    ("navigation", "node frontend/tests/installed-navigation-browser.mjs"),
    ("manual-movie", "node frontend/tests/installed-automation-browser.mjs"),
    ("manual-tv", "node frontend/tests/installed-automation-browser.mjs --manual-tv"),
]
RELEASE = [
    ("format", "cargo fmt --check"),
    ("check", "cargo check --locked --all-targets"),
    ("clippy", "cargo clippy --locked --all-targets -- -D clippy::correctness"),
    ("generated-and-svelte", "npm --prefix frontend run check"),
    ("frontend", "npm --prefix frontend test"),
    ("smoke", "npm --prefix frontend run browser:smoke"),
    ("rust", "cargo test --locked --no-fail-fast"),
    ("calendar-activity", "node frontend/tests/run-ui-fixture.mjs scn007"),
    ("library-editor", "node frontend/tests/run-ui-fixture.mjs library-editor"),
    ("library-filters", "node frontend/tests/run-ui-fixture.mjs library-filters"),
    ("workspace-filters", "node frontend/tests/run-ui-fixture.mjs workspace-filters"),
    ("release", "cargo build --locked --release --bin hrrdarr"),
    ("release-session", "npm --prefix frontend run browser:installed"),
    ("release-navigation", "node frontend/tests/installed-navigation-browser.mjs"),
    ("release-cleanup", "node frontend/tests/import-list-cleanup-browser.mjs"),
    ("release-updates", "node frontend/tests/system-updates-browser.mjs"),
]


def installed_profile(name: str) -> str | None:
    if name.startswith("release-"):
        return "release"
    if name in {"session", "navigation", "manual-tv", "manual-movie"}:
        return "debug"
    return None


def digest(path: Path) -> str:
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def capture(*command: str) -> str:
    data = subprocess.check_output(command, cwd=ROOT, timeout=60, text=True)
    return data.strip()


def run(
    command: list[str], cwd: Path, log: Path, env: dict[str, str], timeout: int
) -> int:
    # With one test thread, child diagnostics can split libtest's name and result.
    errors = (
        log.with_suffix(".stderr.log").open("xb")
        if log.name == "rust.log"
        else nullcontext(subprocess.STDOUT)
    )
    with (
        errors as stderr,
        log.open("xb") as output,
        subprocess.Popen(
            command,
            cwd=cwd,
            env=env,
            stdout=output,
            stderr=stderr,
            stdin=subprocess.DEVNULL,
            start_new_session=True,
        ) as process,
    ):
        try:
            return process.wait(timeout=timeout)
        except (subprocess.TimeoutExpired, KeyboardInterrupt) as error:
            os.killpg(process.pid, signal.SIGKILL)
            if isinstance(error, KeyboardInterrupt):
                raise
            return 124


def observations(path: Path) -> dict:
    result: dict = {}
    cases = {case: "missing" for tests in SCENARIOS.values() for case in tests}
    with path.open(encoding="utf8", errors="replace") as source:
        for raw in source:
            line = raw.strip()
            if match := RUST_RESULTS.match(line):
                for label, count in zip(
                    ("passed", "failed", "ignored"), match.groups()
                ):
                    result[label] = result.get(label, 0) + int(count)
            elif match := RUST_CASE.match(line):
                case, status = match.groups()
                if case in cases:
                    cases[case] = status if cases[case] == "missing" else "ambiguous"
                if status == "ignored":
                    result.setdefault("ignored_tests", []).append(case)
            elif match := re.fullmatch(
                r"ℹ (pass|fail|skipped|cancelled|todo) (\d+)", line
            ):
                result[match[1]] = int(match[2])
            elif line.startswith(FILES):
                result.setdefault("files", []).append(
                    json.loads(line.removeprefix(FILES))
                )
            elif line.startswith(INVENTORY):
                result.setdefault("clients", []).append(
                    json.loads(line.removeprefix(INVENTORY))
                )
    if path.name == "rust.log":
        result["scenarios"] = {
            key: {case: cases[case] for case in tests}
            for key, tests in SCENARIOS.items()
        }
    return result


def complete_inventory(rows: list[dict]) -> bool:
    # Reasoning: mounted counts cover the 226 Sonarr / 228 Radarr OpenAPI manifest routes
    # plus the intentional id-less PUT /api/v3/series and PUT /api/v3/movie compatibility
    # endpoints added in b97348aa (#400); /ping is intentionally public per 7afc9695 while
    # /api stays scoped to each application's own API key (siblingBase == [401, 200]).
    return (
        len(rows) == 2
        and {row["application"]: row["mounted"] for row in rows}
        == {"Sonarr": 227, "Radarr": 229}
        and all(
            not row["missing"]
            and len(set(row.get("bindings", []))) == row["mounted"]
            and row.get("siblingDenied") == row["mounted"]
            and row.get("base") == ["api", "ping"]
            and row.get("siblingBase") == [401, 200]
            and row["feed"] == 200
            and row.get("siblingFeed") == 401
            for row in rows
        )
    )


def native_rows(ledger: str) -> Iterator[tuple[str, str, str, dict[int, str]]]:
    """Use December assessments and retain the cited historical row for shared IDs."""
    historical = {}
    section = "historical"
    for number, line in enumerate(ledger.splitlines(), 1):
        if line.startswith("## December native checks"):
            section = "shared"
        elif line.startswith("## December client contract crosswalk"):
            section = "client"
        elif line.startswith("## December domain crosswalks"):
            section = "domain"
        elif line.startswith("## Deferred work:"):
            break
        if section == "client" or not re.match(r"^\| [a-z]+\.\d+ \|", line):
            continue
        fields = [value.strip() for value in line.split("|")]
        key = fields[1]
        if section == "historical":
            historical[key] = (number, line)
            continue
        sources = {number: line}
        if section == "shared" and key in historical:
            sources.update([historical[key]])
        domains = (
            {"TV": fields[4], "Movie": fields[5]}
            if section == "shared"
            else {fields[3]: fields[6]}
        )
        for domain, status in domains.items():
            if status != "—":
                yield domain, key, status, sources


def native_register(ledger: str) -> dict[str, dict[str, str]]:
    """Keep pre-existing claims distinct from actual test observations."""
    rows: dict[str, dict[str, str]] = {"TV": {}, "Movie": {}}
    for domain, key, status, _ in native_rows(ledger):
        if key in rows[domain] or status not in {
            "Verified",
            "Missing",
            "Blocked",
            "Partial",
        }:
            raise ValueError(f"Unexpected ledger entry for {domain} {key}")
        rows[domain][key] = status
    # The matrix must not silently lose an entire domain or scenario group.
    for domain, inventory in rows.items():
        if len(inventory) < NATIVE_FLOOR[domain] or any(
            f"scn.{n:03}" not in inventory for n in range(1, 9)
        ):
            raise ValueError(f"Incomplete native ledger for {domain}")
    for domain, key in sorted(NON_CALLABLE_EXEMPTIONS):
        if rows[domain].get(key) != "Blocked":
            raise ValueError(
                f"Non-callable exemption {domain} {key} must remain present and Blocked"
            )
    return rows


def evaluate_native_gaps(
    native_ledger: dict[str, dict[str, str]],
    evidence: dict | None = None,
    host_os: str | None = None,
) -> tuple[bool, list[dict], list[dict]]:
    """Compute native_gap after explicit non-callable and platform exemptions."""
    current_os = platform.system() if host_os is None else host_os
    native_exemptions: list[dict] = []
    platform_exemptions: list[dict] = []
    gap = False
    for domain, rows in native_ledger.items():
        for key, status in rows.items():
            if status == "Verified":
                continue
            if (domain, key) in NON_CALLABLE_EXEMPTIONS and status == "Blocked":
                native_exemptions.append(
                    {"domain": domain, "id": key, "status": status}
                )
                continue
            required_os = PLATFORM_EXEMPTIONS.get((domain, key))
            if (
                required_os is not None
                and current_os != required_os
                and evidence is not None
            ):
                cited = evidence.get(domain, {}).get(key, {}).get("cited_tests", {})
                if cited and all(result == "ok" for result in cited.values()):
                    platform_exemptions.append(
                        {
                            "domain": domain,
                            "id": key,
                            "status": status,
                            "required_os": required_os,
                            "host_os": current_os,
                            "cited_tests": cited,
                        }
                    )
                    continue
            gap = True
    return gap, native_exemptions, platform_exemptions


def native_evidence(ledger: str, log: Path) -> dict:
    """Link each assessment to its source and named Rust checks, never infer coverage."""
    observed = {}
    with log.open(encoding="utf8", errors="replace") as source:
        for line in source:
            if match := RUST_CASE.match(line.strip()):
                name, status = match.groups()
                observed[name] = status if name not in observed else "ambiguous"

    evidence = {"TV": {}, "Movie": {}}
    for domain, key, _, sources in native_rows(ledger):
        checks = {}
        for row in sources.values():
            for citation in re.findall(r"`([\w./-]+\.rs::[\w:]+)`", row):
                path, test = citation.split(".rs::", 1)
                if path.startswith("tests/"):
                    names = [f"{Path(path).name}::{test}"]
                else:
                    module = (
                        path.removeprefix("src/")
                        .removesuffix("/mod")
                        .replace("/", "::")
                    )
                    names = [f"{module}::{test}", f"{module}::tests::{test}"]
                    if "/" not in path:
                        # A bare filename may occur in several modules.
                        suffixes = tuple(f"::{name}" for name in names)
                        names = [
                            name
                            for name in observed
                            if name in names or name.endswith(suffixes)
                        ]
                matches = [observed[name] for name in names if name in observed]
                checks[citation] = (
                    "ambiguous"
                    if len(matches) > 1
                    else matches[0]
                    if matches
                    else "unmatched"
                )
        evidence[domain][key] = {"ledger_lines": list(sources), "cited_tests": checks}
    return evidence


def verify(mode: str, destination: Path) -> int:
    revision = capture("git", "rev-parse", "HEAD")
    if capture("git", "diff", "--name-only", revision, "--", "tests/verify_release.py"):
        raise SystemExit(
            "The verification runner must match the revision being tested."
        )
    destination.mkdir(mode=0o700)
    ledger = capture("git", "show", revision + ":docs/parity-ledger.md")
    report = {
        "revision": revision,
        "mode": mode,
        "platform": platform.platform(),
        "rust_test_threads": os.environ.get("RUST_TEST_THREADS", "default"),
        "python": platform.python_version(),
        "started_utc": time.strftime("%FT%TZ", time.gmtime()),
        "tools": {
            tool: capture(tool, "--version")
            for tool in ("rustc", "cargo", "node", "npm")
        },
        "native_ledger": native_register(ledger),
        "steps": {},
        "artifacts": {},
        "parity": "unverified",
    }
    scratch = Path(tempfile.gettempdir())
    shm = Path("/dev/shm")
    report["devices"] = {
        "temporary": scratch.stat().st_dev,
        "shm": shm.stat().st_dev if shm.is_dir() else None,
    }
    report["cross_device_available"] = (
        shm.is_dir() and scratch.stat().st_dev != shm.stat().st_dev
    )
    report["tools"]["ffprobe"] = capture("ffprobe", "-version").splitlines()[0]
    (
        report["native_gap"],
        report["native_exemptions"],
        report["platform_exemptions"],
    ) = evaluate_native_gaps(report["native_ledger"])
    (destination / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    env = {
        k: os.environ[k]
        for k in (
            "HOME",
            "PATH",
            "LANG",
            "CARGO_HOME",
            "CARGO_BUILD_JOBS",
            "RUSTUP_HOME",
            "RUST_TEST_THREADS",
            "PLAYWRIGHT_EXECUTABLE",
            "PLAYWRIGHT_BROWSERS_PATH",
        )
        if k in os.environ
    }
    env.update(
        TMPDIR=str(scratch),
        CARGO_INCREMENTAL="0",
        CARGO_PROFILE_DEV_DEBUG="0",
        CARGO_PROFILE_TEST_DEBUG="0",
        CARGO_TERM_COLOR="never",
        PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD="1",
        RUSTC_WRAPPER="",
    )
    for key in ("SONARR_V3_OPENAPI", "RADARR_V3_OPENAPI"):
        if key in os.environ:
            spec = Path(os.environ[key]).resolve(strict=True)
            env[key] = str(spec)
            report["artifacts"][key] = digest(spec)
    failed = False
    inventory_gap = False
    with tempfile.TemporaryDirectory(dir=destination, prefix="source-") as temporary:
        work = Path(temporary)
        archive = work / "revision.tar"
        subprocess.run(
            ["git", "archive", "-o", archive, revision],
            cwd=ROOT,
            check=True,
            timeout=120,
        )
        subprocess.run(["tar", "-xf", archive], cwd=work, check=True, timeout=120)
        archive.unlink()
        # Preserve the exact row evidence beside the observations, including blocked work.
        ledger_path = destination / "parity-ledger.md"
        ledger_path.write_bytes((work / "docs/parity-ledger.md").read_bytes())
        report["artifacts"]["ledger"] = digest(ledger_path)
        report["artifacts"]["migrations"] = {
            str(p.relative_to(work / "migrations")): digest(p)
            for p in sorted((work / "migrations").rglob("*.sql"))
        }
        target = work / "target"
        env["CARGO_TARGET_DIR"] = str(target)
        for name, command in INSTALLED + (RELEASE if mode == "full" else []):
            print(name, command, flush=True)
            log = destination / f"{name}.log"
            start = time.monotonic()
            step_env = env.copy()
            if name == "calendar-activity":
                step_env["UI_SCREENSHOT_DIR"] = str(destination / "calendar-activity")
            if profile := installed_profile(name):
                step_env["HRRDARR_TEST_BINARY"] = str(target / profile / TARGET)
            code = run(
                command.split(),
                work,
                log,
                step_env,
                6 * 3600 if name == "rust" else 3600,
            )
            row = {
                "command": command,
                "exit": code,
                "seconds": round(time.monotonic() - start, 2),
                **observations(log),
            }
            report["steps"][name] = row
            if code == 0 and name in {"release", "debug"}:
                report["artifacts"][name] = digest(target / name / TARGET)
            if code == 0 and name == "bundle":
                dist = work / "frontend/dist"
                report["artifacts"]["bundle"] = {
                    str(p.relative_to(dist)): digest(p)
                    for p in sorted(dist.rglob("*"))
                    if p.is_file()
                }
            if name == "rust":
                report["native_evidence"] = native_evidence(ledger, log)
                (
                    report["native_gap"],
                    report["native_exemptions"],
                    report["platform_exemptions"],
                ) = evaluate_native_gaps(
                    report["native_ledger"], report["native_evidence"]
                )
                failed |= any(
                    status != "ok"
                    for cases in row["scenarios"].values()
                    for status in cases.values()
                )
            if name in {"session", "release-session"}:
                inventory_gap |= not complete_inventory(row.get("clients", []))
            if name in {"manual-tv", "manual-movie"}:
                row["both_domains"] = {
                    (entry["domain"], entry["imported"])
                    for entry in row.get("files", [])
                } == {
                    (domain, state)
                    for domain in ("tv", "movies")
                    for state in (False, True)
                }
                failed |= not row["both_domains"]
            failed |= code != 0
            report["inventory_gap"] = inventory_gap
            (destination / "report.json").write_text(
                json.dumps(report, indent=2) + "\n"
            )
            if code and name in {"dependencies", "debug", "bundle", "release"}:
                break  # Never launch an absent or failed build.
    if failed:
        print("One or more checks failed. Inspect the private report and logs.")
        return 1
    if inventory_gap or report["native_gap"] or not report["cross_device_available"]:
        print(
            "Coverage remains incomplete. Inspect report.json for native, filesystem and application gaps."
        )
        if mode == "full":
            return 2
    print(
        "Completed selected checks. Review scenario and provider evidence separately."
    )
    return 0


def tracker_children(body: str) -> dict[int, tuple[str, bool]]:
    """Reject unfamiliar rows instead of losing requirements to Markdown drift."""
    children = {}
    localization_levels: set[int] = set()
    workstreams = False
    for raw in body.splitlines():
        line = raw.strip()
        if heading := re.match(r"^(#{1,6})\s+", line):
            level = len(heading[1])
            if level <= 2:
                workstreams = line.startswith("## Workstream checklists")
            localization_levels = {n for n in localization_levels if n < level}
            if re.search(r"locali[sz]ation|i18n", line, re.I):
                localization_levels.add(level)
            continue
        if not line or line == "---":
            continue
        if not workstreams:
            # Prose cites earlier issues in backticks. Bare issue references in
            # list rows must still pass the full child grammar, even under new headings.
            item = re.match(r"^(?:[-*+]|\d+[.)])\s*(.*)", line)
            if not item or not re.search(r"^(?:\[|\*\*P\d)|(?<!`)#\d+|/issues/\d+", item[1]):
                continue
        match = re.fullmatch(
            r"[-*+]\s+\[[ xX]\]\s+\*\*(P[012])\*\*\s+"
            r"(?:#([1-9]\d*)|\[#([1-9]\d*)\]\(https://github.com/Raudbjorn/hrrdarr/issues/\3\))"
            r"(?:\s+.*)?", line)
        if not match:
            raise ValueError("Unrecognized #914 checklist row")
        priority, bare, linked = match.groups()
        number = int(bare or linked)
        if number in children:
            raise ValueError(f"Duplicate tracker entry #{number}")
        blocks = priority != "P2" or number == 888 or bool(localization_levels) or bool(
            re.search(r"\b(?:locali[sz]ation|i18n)\b", line, re.I))
        children[number] = (priority, blocks)
    if not set(range(888, 914)).issubset(children) or len(children) > 100:
        raise ValueError("Incomplete or oversized #914 inventory")
    return children


def tracker_report(body: str, repository: dict, readme: str) -> dict:
    """Report the issue gate separately from evidence that requires human review."""
    children = tracker_children(body)
    blocking, remaining = [], []
    for number, (priority, blocks) in sorted(children.items()):
        issue = repository[f"i{number}"]
        if issue["state"] != "CLOSED" or issue["stateReason"] != "COMPLETED":
            target = blocking if blocks else remaining
            target.append({"issue": number, "priority": priority, "url": issue["url"]})
    return {
        "main": repository["main"]["target"]["oid"],
        "tracker": 914,
        "children": len(children),
        "blocking_issues": blocking,
        "other_incomplete": remaining,
        "wip_banner": "Status: work in progress, not usable as a Sonarr/Radarr replacement." in readme,
        "parity": "unverified",
        "requires_review": [
            "TV and movie regression results, both V3 mounts and browser accessibility",
            "Ledger links and row evidence, including test_verify_release.py",
            "Published multi-architecture artifacts and live external service smoke results",
        ],
    }


def check_tracker() -> int:
    repo = "Raudbjorn/hrrdarr"
    command = ("gh", "issue", "view", "914", "--repo", repo, "--json", "body", "--jq", ".body")
    body = capture(*command)
    numbers = tracker_children(body)
    fields = " ".join(f"i{int(n)}: issue(number:{int(n)}){{state stateReason url}}" for n in numbers)
    query = ('{repository(owner:"Raudbjorn",name:"hrrdarr"){'
             'main:ref(qualifiedName:"refs/heads/main"){target{oid}} ' + fields + '}}')
    data = json.loads(capture("gh", "api", "graphql", "-f", "query=" + query))
    repository = data["data"]["repository"]
    revision = repository["main"]["target"]["oid"]
    readme = capture("gh", "api", f"repos/{repo}/contents/README.md?ref={revision}",
                     "-H", "Accept: application/vnd.github.raw+json")
    if capture(*command) != body:
        raise ValueError("Tracker changed during verification. Run again.")
    report = tracker_report(body, repository, readme)
    print(json.dumps(report, indent=2))
    return int(bool(report["blocking_issues"]))


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["installed", "full", "tracker"])
    parser.add_argument(
        "destination", type=Path, nargs="?", help="New private directory outside the checkout"
    )
    args = parser.parse_args()
    if args.mode == "tracker":
        if args.destination:
            parser.error("Tracker mode writes JSON to stdout.")
        raise SystemExit(check_tracker())
    if args.destination is None:
        parser.error("Choose a private evidence directory.")
    path = args.destination.resolve()
    if path.is_relative_to(ROOT):
        parser.error("Choose an evidence directory outside the checkout.")
    raise SystemExit(verify(args.mode, path))
