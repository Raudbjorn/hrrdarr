# Task 1B report

## Implementation
- Replaced curated inventory generation with deterministic standard-library parsing of V3/V5 OpenAPI, canonical API routes, explicit HTTP attribute/SignalR routes, TableMapping tables, command/scheduled-task declarations, required behavior roots, and concrete provider inheritance chains (including internal AniListImport and excluding open generic bases).
- Generated a complete one-to-one mapping with canonical owners and source/symbol evidence. Provider contracts derive settings (including inherited/override fields), transport/auth evidence, concrete capability declarations/values, fixtures, and protocol/auth-compatible batches.
- Completed mock HTTP/SMTP services, Compose health checks, image locks, and dual-Compose reset discovery. Expanded local libSQL checks for FK enforcement, rollback, JSON/RETURNING, fallback rebuild DDL, and shared file-backed connections; remote test retains explicit credential skip.

## RED/GREEN evidence
- RED: hardened Python manifests failed before the generator rewrite for broad protocol/auth classifications, placeholder mappings, and missing internal AniListImport.
- RED: expanded libSQL test exposed a live RETURNING-cursor lock and non-shared `:memory:` connections; corrected with cursor release and a file-backed database.
- GREEN: `python tests/parity/generate_inventory.py --check && python tests/test_parity_manifests.py` — 3 tests passed.
- GREEN: `cargo test --test parity_surface --test libsql_capabilities --test libsql_remote` — 4 tests passed; remote emits explicit credential skip without Turso variables.
- GREEN: `python -m py_compile tests/e2e/mock-services/server.py`, `sh -n tests/e2e/reset.sh`, and `git diff --check` passed.
- GREEN (YAML syntax/invariants only, not Compose): `/usr/bin/yq '.' tests/e2e/docker-compose.yml` exited 0.
- BLOCKED EXTERNALLY: `docker compose -f tests/e2e/docker-compose.yml config` exited 125 (`unknown shorthand flag: 'f'`), `docker-compose ... config` exited 127 (`command not found`), and `podman compose ... config` exited 127 (`/usr/bin/podman not found`). No software was installed.

## Generated counts and sources
- Inventory counts: 275 API operations, 191 API routes, 180 schemas, 39 tables, 39 command tasks, 11 scheduled tasks, 575 behavior roots, 72 providers, 11 HTTP routes, one host route, and one SignalR route. Provider counts: 10 indexers, 20 download clients, 25 notifications, 10 import lists, plus 7 metadata/extra contracts.
- Parsed inputs: `Sonarr.Api.V3/openapi.json`, `Sonarr.Api.V5/openapi.json`, `Sonarr.Http` auth/frontend routes, `NzbDrone.Host/Startup.cs`, `NzbDrone.Core/Datastore/TableMapping.cs`, `Jobs/TaskManager.cs`, provider implementations/settings, and required behavior roots.

## Scope/self-review
All changes are confined to owned tests/parity, E2E, libSQL tests, and this report. No schema/migration contract, runtime, registry, or frontend file was changed. Remaining concern is solely unavailable external Compose executable.
