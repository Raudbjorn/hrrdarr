# Verifying one release revision

[Issue #139](https://github.com/Raudbjorn/hrrdarr/issues/139) covers eight scenarios with separate evidence for TV, movies, the native application and both V3 clients. The [parity ledger](parity-ledger.md#december-native-checks) records the current assessment of each requirement.

## Check the release blockers

Run `python3 -B tests/verify_release.py tracker` with GitHub CLI read access to
[the master tracker](https://github.com/Raudbjorn/hrrdarr/issues/914).
The command reads GitHub and writes JSON to stdout. It checks the README at the
reported main commit and groups incomplete children by the tracker's release criteria.
Issue state comes from GitHub. A checked box, an open pull request or an issue
closed as unplanned does not count as completion.

Exit code 1 with a report means a P0, P1 or localization requirement remains open.
A missing report means verification failed. A zero exit clears only the issue
check. P2 work remains in scope for full parity. Keep the WIP banner until all
three evidence checks in `requires_review` have passed on main. Record the tested
revision, both native domains, each V3 mount, Playwright and axe results, links
to published architecture-specific artifacts, and separate results for live
indexers, download clients and companion applications. Identify every loopback
fixture in the evidence.

## Browser checks in CI

[Release browser journeys](../.github/workflows/ci.yml) runs on pull requests, pushes to
`main` and manual dispatch. It builds the production UI and installs Chromium through
the Playwright CLI locked by `npm ci`. It runs `session` on the debug server, `manual-movie`
and `manual-tv`, `browser:smoke`, then `run-ui-fixture.mjs` for `scn007`, `library-editor`,
`library-filters` and `workspace-filters`. It rebuilds the server in release mode for
`release-session`. A nonzero exit fails the job. Screenshots stay on the runner.

This subset does not replace `full` or produce release evidence. Use the commands below
to run the complete checks against a clean revision.

## Run the checks

Use the [project toolchains](../README.md#verify), Python 3.11 or later, Git, tar, ffprobe and a [Playwright browser](library-ui.md#browser-toolchain). Choose a private evidence location outside the checkout with room for a complete Cargo build. Each invocation creates a new directory. Run from the root of the intended checkout.

```sh
proof=$(mktemp -d "$HOME/hrrdarr-proof.XXXXXXXX")
uv run --no-project tests/verify_release.py installed "$proof/installed"
```

The [runner](../tests/verify_release.py) archives the current commit. It ignores uncommitted product changes and checks that its own source matches the commit. The archive gets a new Cargo target, a lockfile install and a fresh Vite bundle. The temporary source and build directory is removed on exit. Keep the report, logs and Calendar and Activity screenshots private.

- `installed` builds the debug binary, runs administrator setup, recovery and [keyboard navigation](../frontend/tests/installed-navigation-browser.mjs), then runs the [installed automation journey](../frontend/tests/installed-automation-browser.mjs) twice. The first run selects a movie interactively and uses TV best-match search. The second reverses the roles. Only a debug build can acknowledge the controlled metadata fixture. Each run gets its own synthetic media, database and loopback peers.
- `full` runs those checks plus Rust formatting, all-target checks, Clippy correctness, generated API and Svelte checks, frontend tests, browser smoke, the full locked Rust suite and a release build. It runs the [connected browser fixture](../frontend/tests/run-ui-fixture.mjs) with the built bundle for Calendar, Activity, Wanted and library editing. The saved filter journeys use mocked API responses. Administrator, client and keyboard navigation checks run again on the release executable, followed by list cleanup and [update checks](../frontend/tests/system-updates-browser.mjs). The metadata override is never passed to that executable. Run this mode for release evidence.

Use Playwright’s managed Chromium install for native zoom. A headless shell override can ignore per-host zoom preferences. For the full run, use an executable tmpfs separate from `/dev/shm` as described in [Verify](../README.md#verify). Pick a disk-backed evidence parent with space for both Cargo profiles. Set `SONARR_V3_OPENAPI` and `RADARR_V3_OPENAPI` to local files at the [December pins](parity-ledger.md#december-scope-override) to compare the manifests directly. Without these files, the [Rust inventory tests](../tests/v3_contract/main.rs) check the pinned method/path digests offline.

```sh
RUST_TEST_THREADS=1 uv run --no-project tests/verify_release.py full "$proof/full"
```

Inspect `report.json` and the per-command logs together. The runner separates Rust test output in `rust.log` from compiler and child diagnostics in `rust.stderr.log` so a worker cannot interrupt a serial result line. The report records the revision, tool versions, binary and asset hashes, elapsed times, exit codes, observed Rust/frontend counts, ignored Rust cases and available per-application results. `native_ledger` preserves the assessment of every applicable ID by domain at that revision. Test counts never promote those entries. A failed step or a missing, ambiguous, ignored or failing required scenario test returns 1. A successful full run returns 2 while client inventory, native assessments or cross-device prerequisites still have gaps. An installed run can return 0 with recorded gaps. Always review the complete matrix before making a parity claim.

### Inspecting the evidence

The report includes SHA-256 digests for the binaries, frontend assets, SQL files and archived ledger. Read `native_evidence` alongside the copy of `parity-ledger.md` in the report directory. Each domain and ID links to its December row and, for shared checks, its historical reference. The runner preserves each explicit `file.rs::function` citation, including source paths and bare filenames, and looks for a unique Rust test result by module and function. `unmatched` means that exact name did not appear, and `ambiguous` means it appeared more than once. Empty mappings require manual review of the referenced evidence. A shared test name alone cannot establish either domain’s behavior.

`steps.rust.scenarios` lists selected Rust assertions by scenario. Read them together with the browser logs and `steps.session.clients` and `steps.release-session.clients`. The full suite leaves the opt-in casefold checks ignored. To run them separately on an eligible Linux host, use the same checkout and toolchain.

```sh
tests/support/with-casefold-dir.sh cargo test --locked --test commands_suite \
  rename_commands::real_casefold -- --ignored --test-threads=1 --nocapture
```

## Scenario matrix

On 2026-12-19 all 24 steps passed on [`12f4b5fbaf8b1670b1249cf4bb1fa229b5ff037a`](https://github.com/Raudbjorn/hrrdarr/commit/12f4b5fbaf8b1670b1249cf4bb1fa229b5ff037a). The squash merge [`136c5ef`](https://github.com/Raudbjorn/hrrdarr/commit/136c5eff0e7338d9ab02e9ce9a24c5025df37213) has the same Git tree. The counts below are the 68 required Rust cases within the full suite. Browser and installed checks are additional observations.

| Scenario | TV evidence | Movie evidence | Shared evidence |
| --- | --- | --- | --- |
| scn.001 (10/10) | Sonarr-only snapshot and prototype upgrade | Radarr-only snapshot and file-ID resolution | [Snapshot tests](../tests/persistence_suite/snapshot_import.rs) cover both import orders, colliding IDs, unsupported settings, missing files, reruns and rollback. The archived migration set produced the committed schema snapshot. |
| scn.002 (9/9) | Standard, daily, anime, special, scene, multi-episode and pack matches | Remakes, alternate titles, editions, release dates and explicit user selection | [Release decisions](../tests/commands_suite/release_decisions.rs) and [search](../tests/commands_suite/search_commands.rs) covered accepted and rejected releases. Installed lookups use synthetic titles and matching numeric catalog IDs. |
| scn.003 (8/8) | TV best-match and interactive search | Movie best-match and interactive search | Both installed runs discard acknowledgments. Checks included [RSS replay](../tests/commands_suite/rss_commands.rs), [cutoff and score decisions](../tests/commands_suite/release_decisions.rs), [blocklisting](../tests/commands_suite/blocklist_commands.rs) and a single replacement after failure. |
| scn.004 (6/6) | Category `tv`, own mapping, one submission and exact episode link | Category `movies`, own mapping, one submission and exact movie link | [Controlled peers](../frontend/tests/automation-fixture.mjs) hold both downloads on one client across restart. [Client comparisons](../frontend/tests/installed-clients.mjs) require no linked file before completion and matching native and scoped file IDs, owners, paths and sizes after import. The [NZBGet](../tests/providers_suite/nzbget_automation.rs) and [SABnzbd](../tests/providers_suite/sabnzbd_automation.rs) fixtures also simulate failed client acknowledgments after acceptance and check restart without resubmission. |
| scn.005 (11/11) | Shared episode links and equal file IDs | Movie edition and separate bytes | [Installed-host V3 tests](../tests/v3_contract/system/library.rs) inject a failed native history transaction after publication. The suite covered [transfer modes](../tests/system_suite/import_api.rs), [rename](../tests/commands_suite/rename_commands.rs), [recycle](../tests/commands_suite/upgrade_recycle.rs) and [deletion](../tests/library_suite/file_deletion.rs). |
| scn.006 (9/9) | Series list defaults, monitoring and exclusions | Movie defaults, collections and exclusions | Fixtures exercised [list sync](../tests/import_lists_suite/import_lists_api.rs), [search-on-add](../tests/import_lists_suite/import_lists_search.rs), [collection adoption](../tests/library_suite/collection_adoption.rs), [two-domain consent and refusal](../tests/import_lists_support/cleanup.rs) and [installed cleanup](../frontend/tests/import-list-cleanup-browser.mjs). No destructive live cleanup. |
| scn.007 (6/6) | Air dates, missing episodes, bulk edits and queue recovery | Cinema, digital and physical events, saved filters and queue recovery | The installed runs check keyboard navigation at desktop width, 390 pixels and 200% native zoom, a mobile wizard, receipts, History and lost replies. The [controlled calendar and Activity journey](../frontend/tests/scn007-browser.mjs) and [editor](../frontend/tests/library-editor-browser.mjs) passed using the [UI fixture](library-ui.md#runnable-isolated-browser-verification). |
| scn.008 (9/9) | Persistent Sonarr client and revoked test key | Persistent Radarr client and revoked test key | [Installed session](../frontend/tests/installed-session-browser.mjs) tests the native client, preferences, setup, restart and reset. The [backup and restore](../tests/persistence_suite/backup_restore.rs), [host](../tests/system_suite/host_api.rs) and [filesystem](../tests/system_suite/filesystem_api.rs) tests covered isolated restore, redaction and settings preservation. The release process ran one scheduled and two manual update checks. |

### Integrated run

The [run report](evidence/12f4b5f/report.json) retains the result of each command, both sets of client bindings, all scenario cases and the native assessments. It omits the host platform string and device numbers. Its line references point to the [ledger at the tested revision](https://github.com/Raudbjorn/hrrdarr/blob/12f4b5fbaf8b1670b1249cf4bb1fa229b5ff037a/docs/parity-ledger.md). The [command excerpts](evidence/12f4b5f/commands.txt) include Rust totals, the ignored cases, the casefold run and hashes of the private originals. The four browser fixture exits include fixture shutdown. Raw diagnostics and screenshots stay private.

The run started at 15:42 UTC on x86-64 Linux 7.3.0-rc5 with glibc 2.44, Rust and Cargo 1.98.1, Python 3.14.10, Node 26.12.0, npm 12.2.0, ffprobe 9.1 and Playwright 1.66.0 with managed Chromium 160.0.8195.19. Both pinned OpenAPI files were supplied. The private evidence parent had a Cargo configuration with `[profile.dev.package.libsql-ffi]` set to `opt-level = 2`. The executable temporary directory and `/dev/shm` were distinct tmpfs mounts.

```sh
CARGO_BUILD_JOBS=4 RUST_TEST_THREADS=2 uv run --no-project tests/verify_release.py full "$proof/optimized/acceptance"
```

- The runner recorded hashes for 162 migration SQL files, three frontend files and both executables. The release binary SHA-256 was `ab3b478ea563bdd0a7a3e3d7f1ecaf64df2824da5a197cd4b9510456c12ff301`. The archive's `target/debug/dump-schema` output matched `docs/architecture/schema.snapshot.sql` byte for byte.
- All seven runner tests, formatting, all-target checks, Clippy correctness, API generation, Svelte checks, production build, smoke checks and 358 frontend tests passed. The locked Rust suite had **1,705 passed, zero failed and three ignored**. Both ignored `rename_commands::real_casefold` tests passed separately on private casefold tmpfs using the archived test executable. The ignored `library_ui_fixture` ran separately for Calendar/Activity, library editing and both filter journeys.
- Earlier attempts exposed a skipped worker subprocess, stale historical schema and health pagination fixtures, legacy conversion failures and a race waiting for two NZBGet imports. The corrected run exercised all of them. The converter initializes move identities and disabled scene schedules in new conversions. It leaves previously converted copies unchanged.
- Both installations matched every method and path against the pins. The [client results](parity-ledger.md#installed-release-evidence) include separate base and feed checks. Both mixed automation journeys passed against the debug executable. The release executable also passed cleanup consent, deletion veto, recovery and update checks.

### Native reconciliation

The runner returned **2** solely for remaining native gaps. The following counts describe the archived ledger before the eight scenario rows were updated. No command failed. Every assessment linked back to its source row.

| Domain | Applicable | Verified | Partial | Missing | Blocked | Rows with named Rust citations | Exact passes / citations |
| --- | --- | --- | --- | --- | --- | --- | --- |
| TV | 272 | 31 | 225 | 15 | 1 | 103 | 244/254 |
| Movie | 276 | 30 | 230 | 14 | 2 | 102 | 247/256 |

The 19 unmatched citations represent ten distinct references. Seven functions passed under `search::downloaded::scan_tests`, `import::tests::recycle_cases` and `health::engine::tests`. The `search_commands::v3_releases` module had four passing tests. The browser fixture ran separately and `with_web_ui` is production code. Rows without named Rust cases retain their linked evidence and limitations. The API key length warning (`hc.001`, both domains) and the movie folder rename declaration (`cmd.027`) remain Blocked. No live services, physical devices, production upgrades or update installations were exercised.

## Reading the client evidence

For each application, the installed session compares the advertised V3 operations against the [ledger manifest](parity-ledger.md#december-client-contract-crosswalk). It checks the allowed methods on each advertised template and requires denial with the sibling application's fixture key. The report lists the bound method and path templates in `bindings` and any unadvertised operations in `missing`. A missing literal route can match a generic ID pattern, so only advertised templates count toward mounted coverage.

`GET /api`, `GET /ping` and each prefixed `/feed/v3/calendar/{Application}.ics` are recorded separately from the 454 V3 operations. The installed session requires each advertised calendar feed to return a complete calendar with HTTP 200 for its application and HTTP 401 for the sibling key. The report records those statuses in `feed` and `siblingFeed`. Earlier reports without the second result leave this check incomplete. Selected authorized reads validate the response shape, with positive file and catalog checks on populated databases in the automation runs. Route bindings and permission checks alone cannot establish payload, validation, mutation or provider equivalence.

The full run starts a fresh ignored UI fixture for each connected journey, separate from the Rust suite counts. Optional casefold checks and browser scripts outside the runner require separate invocation. It does not use live providers, test production storage or upgrade a real installation. A direct release-binary session and debug-only mock automation provide different evidence. Retain both results and document any remaining differences.
