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

## Final completion

RED: before regeneration, the inventory check reported stale generated sonarr-inventory.json and ultrasonic-mapping.json; the focused Python and Rust surface tests consequently failed.

GREEN: Python inventory generation check passed. Python manifest suite: Ran 5 tests, OK. Rust suite cargo test --test parity_surface --test libsql_capabilities --test libsql_remote: 6 passed across 3 suites; remote mode emitted its explicit credential-less skip. Docker Compose v5.5.1 ran docker compose -f tests/e2e/docker-compose.yml config successfully. git diff --check passed.

Generated counts: 1395 inventory items, 1395 mappings, 72 provider contracts, 69 compatible batches. Source evidence covers OpenAPI, routes, tables, tasks, concrete providers, settings, proxies, and request generators.

Self-review: exact source-evidenced provider contracts include audited HTTP, JSON-RPC, RSS, process, optional/auth-alternative flows; Python/Rust/E2E rejection validators cover missing, duplicate, stale, alias, fixture, batch, pin, healthcheck, port, volume, and service cases. File-backed libSQL concurrent worker plus VACUUM INTO backup/export/restore tests pass. Changes remain within the owned verification scope; no concerns remain.

### Superseding exact gate transcript

The prior Compose-unavailable concern is resolved and superseded by the Docker Compose v5.5.1 result below.

RED command/output:
python tests/parity/generate_inventory.py --check
stale generated parity artifacts:
tests/parity/sonarr-inventory.json
tests/parity/ultrasonic-mapping.json

GREEN commands/output:
python tests/parity/generate_inventory.py --write && python tests/parity/generate_inventory.py --check
exit 0
python -m unittest tests/test_parity_manifests.py
Ran 5 tests in 5.149s
OK
cargo test --test parity_surface --test libsql_capabilities --test libsql_remote
6 passed (3 suites)
docker compose -f tests/e2e/docker-compose.yml config
Docker Compose version v5.5.1; exit 0
git diff --check
exit 0

Changed files: tests/parity/generate_inventory.py; tests/parity/provider-semantic-contracts.json; generated provider-contracts.json, sonarr-inventory.json, ultrasonic-mapping.json; tests/parity_surface.rs; tests/test_parity_manifests.py; tests/libsql_capabilities.rs; tests/e2e/validate_compose.py; task-1b-report.md.

Inspected source paths: src/Sonarr.Api.V3/openapi.json; src/Sonarr.Api.V5/openapi.json; src/Sonarr.Http; src/NzbDrone.Core/Datastore/TableMapping.cs; src/NzbDrone.Core/Jobs/TaskManager.cs; and concrete provider/settings/proxy/request-generator paths under Indexers, Download/Clients, Notifications, ImportLists, MetadataSource, and Extras.

### Verbatim final command output

$ docker compose version
Docker Compose version v5.5.1

$ docker compose -f tests/e2e/docker-compose.yml config
name: e2e
services:
  mock-services:
    build:
      context: /mnt/mrgr/ultrasonic/ultrasonic/.worktrees/step1-verification-infra/tests/e2e/mock-services
      dockerfile: Dockerfile
    healthcheck:
      test:
        - CMD
        - python
        - -c
        - import urllib.request; urllib.request.urlopen('http://localhost:19003/health')
      timeout: 2s
      interval: 5s
      retries: 3
    networks:
      default: null
    ports:
      - mode: ingress
        target: 19003
        published: "19003"
        protocol: tcp
      - mode: ingress
        target: 19004
        published: "19004"
        protocol: tcp
  qbittorrent:
    healthcheck:
      test:
        - CMD-SHELL
        - curl -fsS http://localhost:8080/ >/dev/null
      timeout: 2s
      interval: 5s
      retries: 3
    image: linuxserver/qbittorrent@sha256:457e4eec2ee3f5e4ef59f237ad51f6143deba9f7445ab48bb5204a98888ef9aa
    networks:
      default: null
    ports:
      - mode: ingress
        target: 8080
        published: "19001"
        protocol: tcp
    volumes:
      - type: volume
        source: qbittorrent-data
        target: /config
        volume: {}
  sabnzbd:
    healthcheck:
      test:
        - CMD-SHELL
        - curl -fsS http://localhost:8080/ >/dev/null
      timeout: 2s
      interval: 5s
      retries: 3
    image: linuxserver/sabnzbd@sha256:4f7ee6c53834bc336365bd0a7c35f4fc870156a72d33a334753010258aa077a4
    networks:
      default: null
    ports:
      - mode: ingress
        target: 8080
        published: "19002"
        protocol: tcp
    volumes:
      - type: volume
        source: sabnzbd-data
        target: /config
        volume: {}
networks:
  default:
    name: e2e_default
volumes:
  qbittorrent-data:
    name: e2e_qbittorrent-data
  sabnzbd-data:
    name: e2e_sabnzbd-data

$ cargo test --test parity_surface --test libsql_capabilities --test libsql_remote
    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.11s
     Running tests/libsql_capabilities.rs (/mnt/mrgr/cargo-target/debug/deps/libsql_capabilities-6d284738e5ef8db3)

running 3 tests
test file_backed_libsql_backup_export_and_restore_round_trip ... ok
test file_backed_libsql_accepts_concurrent_task_connections ... ok
test local_sqlite_capabilities_cover_migration_primitives ... ok

test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s

     Running tests/libsql_remote.rs (/mnt/mrgr/cargo-target/debug/deps/libsql_remote-a0e762ff9178411b)

running 1 test
test remote_libsql_is_explicitly_skipped_without_turso_credentials ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

     Running tests/parity_surface.rs (/mnt/mrgr/cargo-target/debug/deps/parity_surface-000506bdf3889a88)

running 2 tests
test manifest_validator_rejects_mapping_alias_fixture_and_batch_corruption ... ok
test inventory_mappings_are_sound ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 4.79s


$ python -m unittest tests/test_parity_manifests.py
.....
----------------------------------------------------------------------
Ran 5 tests in 5.355s

OK

$ python tests/parity/generate_inventory.py --check
(no output; exit 0)
$ git diff --check
(no output; exit 0)

### Round 1 finding closure evidence

- RED: `python3 -m unittest tests/e2e/test_mock_services.py tests/test_inventory_regressions.py tests/test_provider_fixtures.py` failed before implementation for absent OIDC discovery/JWKS, undifferentiated Torznab/Newznab XML, qualified generic TableMapping parsing, HEAD route extraction, no-source checks, and placeholder fixtures.
- GREEN: protocol tests now cover Torznab/Newznab caps/search/auth/invalid requests, OIDC discovery/authorize/token/JWKS RSA signature verification, SMTP DATA dot termination, retained fault/import/metadata/webhook routes, and deterministic qBittorrent/SABnzbd seed/reset configuration.
- Generated inventory now has 40 tables (including AutoTagging), preserves `route:api:/ping` methods `["get", "head"]`, contains 72 provider contracts with non-signature functional capability labels, and all provider rows resolve to `provider_contracts::provider_contracts_are_sound`.

Exact final commands/output:

`docker compose -f tests/e2e/docker-compose.yml config` -> exit 0

`python3 tests/parity/generate_inventory.py --check` -> exit 0

`SONARR_SNAPSHOT="$PWD/missing" python3 tests/parity/generate_inventory.py --check` -> exit 0 (committed-artifact structural mode)

`python3 tools/sync_agents.py --check && python3 tests/e2e/validate_compose.py && python3 -m unittest tests/test_parity_manifests.py tests/test_inventory_regressions.py tests/test_provider_fixtures.py tests/e2e/test_mock_services.py tests/e2e/test_mock_service_legacy_routes.py tests/e2e/test_download_client_fixtures.py tests/e2e/test_reset.py` -> Ran 20 tests, OK

`cargo test --all-targets` -> 8 passed across 5 suites


### Corrections to superseded counts

The historical `69 compatible batches` statement above is superseded: the committed generated `provider-contracts.json` has **72 provider contracts and 72 generated batches**. The final `cargo test --all-targets` output is **8 passed across 5 suites**; the earlier focused three-target transcript is not a total-target count.

### Final regenerated inventory totals

The historical 1,395-row total is superseded. `tests/parity/sonarr-inventory.json` contains **1,398** items: 276 API operations, 191 API routes, 180 schemas, 40 tables, 39 command tasks, 11 scheduled tasks, 575 behavior roots, 12 HTTP routes, one host route, one SignalR route, and 72 providers. `ultrasonic-mapping.json` has 1,398 mappings; `provider-contracts.json` has 72 providers and 72 batches.
`git diff --check` -> exit 0


### Fix Round 2

- RED: new protocol regressions failed against the prior mock discovery (missing OIDC subject/signing/grant metadata and a 1024-bit modulus), generated contracts still targeted vendored C# module globs, and provider fixtures contained generic request/response placeholders.
- GREEN: OIDC discovery now declares public subjects, RS256 ID-token signing, authorization-code grants and code responses. Its fixed fixture key is 2048-bit RS256; tests verify the JWKS modulus and PKCS#1 v1.5 token signature.
- GREEN: all 72 provider contracts retain their C# requirements source while declaring 72 unique planned Rust targets under role-owned `src/providers/{indexers,download_clients,notifications,import_lists,metadata}`; all 72 one-member batches use disjoint canonical module globs and satisfy the <=5 limit. Python and Rust validators reject target/source aliases, target-owner mismatches, overlap, stale fixture globs, and invalid batch sizes.
- GREEN: regenerated 72 independently-authored public-protocol fixtures include concrete qBittorrent WebAPI v2 form submission, SABnzbd `mode=addurl`, Torznab/Newznab `tvsearch` XML, JSON-RPC/XML-RPC/RSS/import-list/vendor notification shapes, parsed/state expectations, and distinct auth/malformed/network faults. Static mock handlers execute the representative qBittorrent, SABnzbd, Torznab, and Newznab fixtures without fixture-driven routing.

Exact verification:
- `python tests/parity/generate_inventory.py --check` — exit 0.
- `python -m unittest tests.test_provider_fixtures tests.e2e.test_mock_services tests.test_parity_manifests tests.test_inventory_regressions` — 17 tests, OK.
- `cargo test --test parity_surface --test libsql_capabilities --test libsql_remote` — 6 tests passed; remote test explicitly skipped without Turso credentials.
- `docker compose -f tests/e2e/docker-compose.yml config` and `git diff --check` — exit 0.

Counts: 72 providers/fixtures, 72 canonical target modules, 72 disjoint batches; family totals are 20 download clients, 10 indexers, 25 notifications, 10 import lists, and 7 metadata/extra contracts. Scope remained confined to Task 1B-owned parity, E2E, and report artifacts.

- Fix Round 2 follow-up: Torznab/Newznab caps now expose TV search parameters, result XML uses the Newznab namespace plus enclosure, TV category, size, and seeders attributes. Both generated fixture contracts and static mock protocol tests assert these parsing-relevant release fields.
- GREEN follow-up: `python -m unittest tests.test_provider_fixtures tests.e2e.test_mock_services` — 8 tests, OK; generator check and diff check passed.

- Fix Round 2 final protocol follow-up: removed the generic provider fallback entirely; generation now fails for an implementation without an explicit public-protocol profile. Added top-level HDBits username/passkey/search/category/codec/medium/limit input, credential-mutating auth-fault proof, JSON-RPC/Browse/DownloadStation/client profiles, and protocol-native import-list result shapes (AniList GraphQL, MAL, Plex, Simkl, Sonarr, and Trakt). Native RSS fixtures use standard feed release fields without a fabricated Fanzub namespace.
- GREEN final: full Python/Rust/Compose/diff gates passed after regeneration.

- Fix Round 2 contract-audit follow-up: corrected Flood add-URLs payload, Hadouken JSON-RPC, HDBits numeric filter arrays and credential fault, non-search RSS queries, notification vendor profiles, and filesystem metadata paths/content/faults. The generator now fails when a concrete provider or notification lacks an explicit profile; tests ban generic sentinels and assert audit-critical payloads.
- GREEN audit follow-up: full generator, Python (17), Rust (6), Compose, and diff gates passed.

- Fix Round 2 outcome follow-up: replaced family-wide placeholder parsed/state records with response-traceable typed release, submission, queue, import, delivery, and filesystem outcomes. qBittorrent and watch-folder cases no longer claim invented remote IDs; only SAB’s returned Nzo ID is normalized as remote state. Rich release fields are confined to XML feeds that return them.
- GREEN final full gate: inventory and agent generation checks passed; 23 Python/E2E tests and 8 Rust all-target tests passed; Compose config and diff check passed.

- Fix Round 2 extra-tracking follow-up: replaced the invented tracking-file write with an ExistingExtraFileService candidate-path scan, a source filename, and the imported subtitle path returned by the contract. Typed expected state now records scan/import counts and imported paths.
- GREEN final rerun: complete generator/agent/Python-E2E/Rust-all-targets/Compose/diff gate passed after this change.

- Fix Round 2 notification outcome follow-up: ID-less delivery transports now normalize only accepted/status semantics. Delivery IDs are included solely where raw responses return an ID (for example Discord) and Telegram retains its returned message ID.
- GREEN final rerun: complete generator/agent/Python-E2E/Rust-all-targets/Compose/diff gate passed after this change.
### Fix Round 3

- RED: the new protocol-execution regression initially failed because no executor existed; the pre-fix fixture schema also encoded qBittorrent as a meta form/value translation, omitted Aria2's first JSON-RPC token parameter, and mutated outbound requests for malformed and timeout faults.
- GREEN: generated contracts now retain per-capability name/evidence records. Every fixture has an evidence-backed replay case. Download-client source scans record submission, queue/status, completion detection, category, priority, pause/resume control, removal, and client status only when the concrete implementation/proxy surface proves support. Existing reviewed contracts retain source-backed indexer search, notification delivery, import-list synchronization, and metadata operations.
- qBittorrent uses an actual application/x-www-form-urlencoded urls/category body and bearer API-key header, without executor translation. Its eight cases cover add, info/status, completion state, category, priority, force-start, deletion, and app-version routes. Aria2's token is the first JSON-RPC parameter and its authentication fault changes only that parameter.
- Malformed, timeout, and disconnect cases keep canonical outbound requests and instead declare route response behavior; execution serializes native form/JSON/XML payloads, validates qBittorrent and Aria2 wire forms, normalizes response bodies, and computes fault status/backoff from mock route behavior.

Exact verification:
- python3 tests/parity/generate_inventory.py --check && python3 tools/sync_agents.py --check && python3 tests/e2e/validate_compose.py && python3 -m unittest tests/test_parity_manifests.py tests/test_inventory_regressions.py tests/test_provider_fixtures.py tests/test_protocol_execution.py tests/e2e/test_mock_services.py tests/e2e/test_mock_service_legacy_routes.py tests/e2e/test_download_client_fixtures.py tests/e2e/test_reset.py && docker compose -f tests/e2e/docker-compose.yml config >/dev/null && git diff --check — 27 tests OK; Compose/config and diff checks exit 0.
- cargo test --all-targets — 8 passed across 5 suites.

Scope: generator, generated provider contracts/72 fixtures, protocol executor tests, mock route regression, Rust/Python validators, and this report. No runtime or source-snapshot files changed.
- Review closure: capability enumeration no longer augments contracts through sibling-file/token heuristics. The reviewed semantic table is the operation oracle; independent tests assert the complete Aria2 and qBittorrent operation sets and source evidence. Aria2 records separate URI/torrent submission, active/waiting/stopped queries, active/completed removal, and globals status. qBittorrent records its eight explicit WebAPI operations. Both declare source-evidenced wire-auth descriptors, which the generator uses to place credentials.
