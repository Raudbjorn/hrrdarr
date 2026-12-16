# Verifying one release revision

[Issue #139](https://github.com/Raudbjorn/hrrdarr/issues/139) stays open until all eight scenarios have independent evidence for TV, movies, the native application and both V3 clients. The [parity ledger](parity-ledger.md#december-native-checks) records the current assessment of each requirement.

## Run the checks

Use the [project toolchains](../README.md#verify), Python 3.11 or later, Git, tar, ffprobe and a [Playwright browser](library-ui.md#browser-toolchain). Choose a private evidence location outside the checkout with room for a complete Cargo build. Each invocation creates a new directory. Run from the root of the intended checkout.

```sh
proof=$(mktemp -d "$HOME/hrrdarr-proof.XXXXXXXX")
uv run --no-project tests/verify_release.py installed "$proof/installed"
```

The [runner](../tests/verify_release.py) archives the current commit. It ignores uncommitted product changes and checks that its own source matches the commit. The archive gets a new Cargo target, a lockfile install and a fresh Vite bundle. The temporary source and build directory is removed on exit. Keep the report and logs private.

- `installed` builds the debug binary, runs administrator setup, recovery and [keyboard navigation](../frontend/tests/installed-navigation-browser.mjs), then runs the [installed automation journey](../frontend/tests/installed-automation-browser.mjs) twice. The first run selects a movie interactively and uses TV best-match search. The second reverses the roles. Only a debug build can acknowledge the controlled metadata fixture. Each run gets its own synthetic media, database and loopback peers.
- `full` runs those checks plus Rust formatting, all-target checks, generated API and Svelte checks, frontend tests, browser smoke, the full locked Rust suite and a release build. It repeats administrator, client and keyboard navigation checks on the release executable. The metadata override is never passed to that executable. Run this mode for release evidence.

For the full run, use an executable temporary filesystem separate from `/dev/shm` as described in [Verify](../README.md#verify). Pick a disk-backed evidence parent with space for both Cargo profiles. Set `SONARR_V3_OPENAPI` and `RADARR_V3_OPENAPI` to local files at the [December pins](parity-ledger.md#december-scope-override) to compare the manifests directly. Without these files, the [Rust inventory tests](../tests/v3_contract/main.rs) check the pinned method/path digests offline.

```sh
RUST_TEST_THREADS=1 uv run --no-project tests/verify_release.py full "$proof/full"
```

Inspect `report.json` and the per-command logs together. The report records the revision, tool versions, binary and asset hashes, elapsed times, exit codes, observed Rust/frontend counts, ignored Rust cases and available per-application results. `native_ledger` preserves the assessment of every applicable ID by domain at that revision. Test counts never promote those entries. A failed step returns 1. A successful full run returns 2 while client inventory or native assessments still have gaps. An installed run can return 0 with recorded gaps. Always review the complete matrix before making a parity claim.

## Scenario matrix

Each row is a separate verification obligation. The referenced tests are runnable targets. Record their actual results for the release revision before closing the row.

| Scenario | TV evidence | Movie evidence | Shared evidence and remaining checks |
| --- | --- | --- | --- |
| scn.001 | Sonarr-only snapshot and prototype upgrade | Radarr-only snapshot and file-ID resolution | [Snapshot tests](../tests/snapshot_import.rs) cover both import orders, colliding IDs, unsupported settings, missing files, reruns and rollback. Recheck with the release migrations. |
| scn.002 | Standard, daily, anime, special, scene, multi-episode and pack matches | Remakes, alternate titles, editions, release dates and explicit user selection | [Release decisions](../tests/release_decisions.rs) and [search](../tests/search_commands.rs) need independent positive and rejection cases. Installed lookups use synthetic titles and matching numeric catalog IDs. |
| scn.003 | TV best-match and interactive search | Movie best-match and interactive search | Both installed runs discard acknowledgments. Also verify [RSS replay](../tests/rss_commands.rs), [cutoff and score decisions](../tests/release_decisions.rs), [blocklisting](../tests/blocklist_commands.rs) and a single replacement after failure. |
| scn.004 | Category `tv`, own mapping, one submission and exact episode link | Category `movies`, own mapping, one submission and exact movie link | [Controlled peers](../frontend/tests/automation-fixture.mjs) hold both downloads on one client across restart. [Client comparisons](../frontend/tests/installed-clients.mjs) require no linked file before completion and matching native and scoped file IDs, owners, paths and sizes after import. Check dropped client responses separately from a lost browser response. |
| scn.005 | Shared episode links and equal file IDs | Movie edition and separate bytes | [Installed-host V3 tests](../tests/v3_contract/system/library.rs) inject a failed native history transaction after publication. Also run [transfer modes](../tests/import_api.rs), [rename](../tests/rename_commands.rs), [recycle](../tests/upgrade_recycle.rs) and [deletion](../tests/file_deletion.rs). Record filesystem types, cross-device behavior, sidecars and opt-in casefold results separately. |
| scn.006 | Series list defaults, monitoring and exclusions | Movie defaults, collections and exclusions | Check [list sync](../tests/import_lists_api.rs), [search-on-add](../tests/import_lists_search.rs), [collection adoption](../tests/collection_adoption.rs) and [cleanup consent](../frontend/tests/import-list-cleanup-browser.mjs). No destructive live cleanup. |
| scn.007 | Air dates, missing episodes, bulk edits and queue recovery | Cinema, digital and physical events, saved filters and queue recovery | The installed runs check keyboard navigation at desktop width, 390 pixels and 200% native zoom, a mobile wizard, receipts, History and lost replies. Also run the [controlled calendar and Activity journey](../frontend/tests/scn007-browser.mjs) and [editor](../frontend/tests/library-editor-browser.mjs) using the [UI fixture](library-ui.md#runnable-isolated-browser-verification). |
| scn.008 | Persistent Sonarr client and revoked test key | Persistent Radarr client and revoked test key | [Installed session](../frontend/tests/installed-session-browser.mjs) tests the native client, preferences, setup, restart and reset. Follow [backup and restore](../tests/backup_restore.rs), [host](../tests/host_api.rs) and [filesystem](../tests/filesystem_api.rs) evidence through isolated restore, redaction, updates and settings preservation. |

## Reading the client evidence

For each application, the installed session compares the advertised V3 operations against the [ledger manifest](parity-ledger.md#december-client-contract-crosswalk). It checks the allowed methods on each advertised template and requires denial with the sibling application's fixture key. The report lists the unadvertised operations individually. A missing literal route can match a generic ID pattern, so only advertised templates count toward mounted coverage.

`GET /api`, `GET /ping` and each prefixed `/feed/v3/calendar/{Application}.ics` are recorded separately from the 454 V3 operations. The installed session requires each advertised calendar feed to return a complete calendar with HTTP 200 for its application and HTTP 401 for the sibling key. The report records those statuses in `feed` and `siblingFeed`. Earlier reports without the second result leave this check incomplete. Selected authorized reads validate the response shape, with positive file and catalog checks on populated databases in the automation runs. Route bindings and permission checks alone cannot establish payload, validation, mutation or provider equivalence.

The runner excludes the ignored UI fixture, optional filesystem tests and other standalone browser scripts unless invoked separately. It does not use live providers, test production storage or upgrade a real installation. A direct release-binary session and debug-only mock automation provide different evidence. Retain both results and document any remaining differences.
