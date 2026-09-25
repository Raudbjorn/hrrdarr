# Task 1A report

## Implementation summary

Added deterministic, machine-readable libSQL schema and Sonarr migration contracts. The schema contract contains 46 stores: all 40 registrations from Sonarr's TableMapping plus schema_migrations, worker_leases, sessions, operation_journal, event_outbox, and event_outbox_deliveries. Each record specifies ownership, purpose, typed nullable/default/identity columns, constraints, indexes, JSON envelopes, repository operations, forward migration order, rollback/create-copy-swap policy, and seeds. The migration map records the checked-in Sonarr schema version (233), all mapped tables, field references, conversion/publish/restart/rollback/orphan/staging policies.

## TDD evidence

RED 1: `python -m unittest tests/test_schema_contracts.py` failed with FileNotFoundError for missing `tests/parity/schema-contract.json`.

GREEN 1: after creating both manifests, the same command passed: 5 tests, OK.

RED 2: exact seed/version assertions failed for incomplete quality seeds and incorrect 2333 version.

GREEN 2: after freezing the 22 Quality IDs/values from `Quality.cs` and version 233, the test passed: 5 tests, OK.

RED 3: insertable-seed validation failed because the Any quality profile omitted required `format_items`.

GREEN 3 / final: `python -m unittest tests/test_schema_contracts.py && python -m json.tool tests/parity/schema-contract.json >/dev/null && python -m json.tool tests/parity/sonarr-migration-map.json >/dev/null && git diff --check` passed (5 tests, OK).

## Files changed

- `tests/parity/schema-contract.json`
- `tests/parity/sonarr-migration-map.json`
- `tests/test_schema_contracts.py`

## Sources inspected

- `.do-no-commit/Sonarr/src/NzbDrone.Core/Datastore/TableMapping.cs` (40 mapped registrations and ignored properties)
- `.do-no-commit/Sonarr/src/NzbDrone.Core/Datastore/Migration/233_quality_profile_quality_ranks.cs` (highest checked-in migration)
- `.do-no-commit/Sonarr/src/NzbDrone.Core/Datastore/Database.cs` (VersionInfo lookup)
- `.do-no-commit/Sonarr/src/NzbDrone.Core/Qualities/Quality.cs` (stable quality IDs/default definitions)
- `.do-no-commit/Sonarr/src/NzbDrone.Core/Profiles/Qualities/QualityProfileService.cs` (Any default profile)
- mapped model declarations across NzbDrone.Core (persisted properties / ignored runtime fields)

## Self-review

Validated JSON parsing, unique table IDs/names and map source names, all required internal tables, exact journal/outbox/file ownership invariants, versioned JSON envelopes, source version, complete seed values, seed insertability, migration-map target references, per-table field uniqueness, and diff whitespace.

## Concerns

The checked-in vendor snapshot is a requirements oracle only; no Sonarr implementation code was copied. Live Sonarr databases are intentionally unsupported outside discovered schema version 233 and fail before target writes by contract.


## Post-review correction

The initial commit was reopened after source-field review found generated placeholder mappings. The amended commit corrected Config, ScheduledTasks, Indexers, and EpisodeFiles, including explicit exact-field tests for Config and Indexers. The remaining mapped models still require the same physical-column audit before this work can be represented as fully complete.
## Completion audit — field-level correction

Completed the reopened audit for all 40 \`TableMapping.Map\` registrations. Each migration mapping now records the mapped model, inherited base chain, exact source property/type/location, the exact registration location, explicit ignored and non-mappable properties, table-specific migration history, serializer conversion, and exact target column. The Series audit additionally preserves the migration-only physical columns \`LastDiskSync\` and \`NextAiring\`; \`AddOptions\` is persisted through its inherited \`IEmbeddedDocument\` contract. The sole documented target derivation remains normalized \`series.root_folder_id\` from \`Series.Path\`.

Source evidence: \`Datastore/TableMapping.cs\`, \`Datastore/Extensions/MappingExtensions.cs\`, \`Datastore/ModelBase.cs\`, \`Tv/MonitoringOptions.cs\`, \`ThingiProvider/ProviderDefinition.cs\`, \`ThingiProvider/Status/ProviderStatusBase.cs\`, \`Extras/Files/ExtraFile.cs\`, every mapped model declaration, \`Migration/001_initial_setup.cs\`, \`077_add_add_options_to_series.cs\`, \`188_postgres_update_timestamp_columns_to_with_timezone.cs\`, the table-specific migration files embedded in the map, and \`Migration/Framework/MigrationController.cs\`. \`Logs\` and \`UpdateHistory\` are correctly routed to the source log database (their \`LogDbUpgrade\` history), not the main database; only actual path-bearing stores use a path-remap policy; Config.Value is not serialized JSON.

### Completion RED → GREEN evidence

RED: \`python -m unittest tests/test_schema_contracts.py\` failed after the all-40 physical-source test required exact \`TableMapping.cs:<line>\` registration evidence, correct serialized names and seed fields, and normalized nullable episode-file ownership. A second RED run failed after physical-storage tests required the omitted Series AddOptions/LastDiskSync/NextAiring columns, no generic path remap on non-path stores, log-DB UpdateHistory routing, non-JSON Config.Value, and removal of id-only generated indexes.

GREEN/final: recorded those fields and exact source locations, rebuilt serializers from physical types, scoped path remaps, corrected log routing, and reconciled FK/index metadata. \`python -m unittest tests/test_schema_contracts.py\` passes (6 tests, OK); \`python -m json.tool tests/parity/schema-contract.json >/dev/null\`, \`python -m json.tool tests/parity/sonarr-migration-map.json >/dev/null\`, and \`git diff --check\` pass.

### Completion self-review

The tests hard-code exact persisted field sets, model types, and mapping exceptions for every source registration, reject missing/extra fields and placeholder/inferred names, require exact target-column coverage, validate every field/model/registration/migration source line against the vendor tree, and reject invalid JSON/FK/index metadata. There are no unresolved ambiguous source fields.
## Canonical mapping and DDL follow-up

Pinned a literal source-to-target mapping and complete target-column-name set for each of the 40 stores in the test oracle; manifest self-consistency alone can no longer make a changed target name or extra physical target column pass. The physical nullability authority is now migration DDL rather than C# model nullability where they disagree: DownloadHistory Protocol, IndexerId, DownloadClientId, Release, and Data are nullable exactly as declared in Migration/139_add_download_history.cs lines 21–25. Their DDL locations and override metadata are asserted against the vendor source. Final verification remains six passing tests plus parse and diff checks.
## Correction round evidence (current HEAD 7828b1f)

- **RED:** `python -m unittest tests/test_schema_contracts.py` failed for absent `event_outbox.idempotency_key`, absent prototype migration policy, Any `min_upgrade_format_score = 0`, and unqualified `AutoTag` registration.
- **GREEN:** `python -m unittest tests/test_schema_contracts.py` — 10 tests, OK. JSON parse and `git diff --check` remain required final gates.
- Added a 40-store TableMapping parser check; it reads real `Mapper.Entity<T>` registrations and preserves `AutoTagging.AutoTag`.
- Catalogued all 225 source migrations carrying `[Migration(n)]` (1–233 with source gaps); `000_database_engine_version_check.cs` is excluded because it is maintenance, not schema version 0.
- Prototype detection now fingerprints the pre-Step-1 Ultrasonic schema from `src/main.rs:98-100`: no `schema_migrations`, exact `series`/`episodes.file_path`/`operations` shape, rejecting partial or ambiguous databases before writes.
- Source evidence: `TableMapping.cs`, `Migration/001_initial_setup.cs`, `Migration/188_postgres_update_timestamp_columns_to_with_timezone.cs`, `Migration/193_add_import_list_items.cs`, `Migration/233_quality_profile_quality_ranks.cs`, and `QualityProfileService.cs` (Any profile score 1).
- The manifest now specifies staging/backfill/join validation, operations disposition, local retained-original recovery, remote no-live-switch publication, outbox idempotency, quality-profile dependent-FK remap, and an all-mapped-field conversion oracle with nullable-source preservation checks.
## Superseding report — physical DDL correction

This section retracts earlier claims that model-property locations, broad table history, or label-only scenarios established a fully executable physical DDL or migration fixture oracle. Those claims were overstated.

The active canonical oracle is semantic_execution_contract.ddl_field_oracle. It covers every mapped field with final type, nullability, default, lossless conversion, target conversion, and a table-scoped source migration location. The old model-derived source_ddl_oracle was removed, leaving one authority. Direct field definitions use the latest matching table-scoped FluentMigrator declaration; Create.TableForModel records retain their creation statement as the physical authority. Historical source table names Blacklist and Restrictions are explicitly recognized.

Corrected facts include Series AddOptions (077, nullable), TvMazeId (094, INTEGER/default 0), TmdbId (206, INTEGER/default 0), MalIds/AniListIds (217, TEXT/default []), PendingReleases.Reason (097, INTEGER/default 0), Episodes.UnverifiedSceneNumbering (092, INTEGER/default false), Indexers.Priority (143, INTEGER/not-null/default 25), and the non-strict SQLite DATETIME/NUMERIC affinities. Every nullable source field now has a nullable target; the focused test rejects nullable-to-non-null loss.

The 225 version records now include source-file SHA-256 evidence, the actual preceding discovered version, staged inputs, and staged outputs. The focused test verifies each source hash and executes the catalog transition record without assuming missing numeric source versions exist.

RED evidence: missing semantic_execution_contract, wrong Series source DDL/defaults, missing source hashes, placeholder version inputs, and lossy nullable target mappings each failed the focused unittest during this correction. GREEN evidence: python -m unittest tests/test_schema_contracts.py passes 11 tests after the canonical oracle, table-scoped provenance, gap-aware records, and nullable preservation changes.

Remaining concern: these are clean-room schema-contract fixtures only. No vendor implementation code was copied or executed.
## Superseding report — executable semantic migration data

This section supersedes the remaining label-only semantic claims. semantic_execution_contract now supplies one executable record set: per-field DDL provenance for every mapped source field; 225 source-hash-backed version delta transitions and fixtures; full quality seed scalar collision/remap cases; SQLite checkpoint/close/fsync/rename recovery steps; prototype EpisodeFile and legacy-operation backfill cases; and all 40 table-mapping policy scenarios.

The event outbox contract now compares event_type, canonical versioned JSON payload, and occurred_at. Its state machine covers first insertion, equivalent payload replay with only missing durable consumers inserted, and a conflicting event type rejected without mutation. Payload canonicalization is explicit: parse the versioned envelope, sort object keys, and serialize compact UTF-8 JSON.

The stdlib-only fixture executor now executes all 225 version transitions and every DDL-field copy. Its 12 source-schema fixtures each carry concrete input and expected output; the version-1 fixture applies the 224 later discovered migrations. It performs the outbox state machine and full-scalar seed collision remap, and materializes all 40 policy fixtures with path normalization/rejection, EpisodeFile join/missing-FK rejection, root remap/rejection, orphan report/no-write, staging, restart, and rollback branches.

Temporary SQLite databases and real files exercise WAL checkpoint/close, fsync, atomic rename, both rollback failures, and both restart outcomes: a valid renamed target finalizes, while a corrupt target restores the retained original. Prototype backfill creates EpisodeFile joins and complete operation-journal records with UUID, distinct idempotency key, versioned episode-id envelope, source/staging/destination paths, transfer mode, state, error, and finalized timestamp. Unsupported rows write a report and abort. This is independently authored test-fixture behavior, not copied vendor implementation.

RED evidence: the preserved focused test failed with KeyError: comparison_projection. The new executor test then failed before helpers existed and exposed a real SQLite checkpoint-before-commit lock; its targeted green run passed after committing before checkpoint. Concrete fixture tests also failed while fields were label-only. GREEN evidence: after adding the comparison projection, canonicalization rule, missing-consumer rule, state-machine cases, executable source fixtures, and durable executor, python -m unittest tests/test_schema_contracts.py runs 12 tests successfully.

No production or vendor implementation files changed; this remains a clean-room, proposal/test-only contract update.

Focused pre-commit gate: python -m unittest tests/test_schema_contracts.py && python -m json.tool tests/parity/schema-contract.json >/dev/null && python -m json.tool tests/parity/sonarr-migration-map.json >/dev/null && git diff --check — 12 tests, OK; both JSON manifests parse; no whitespace errors.
Focused post-commit gate for 1ca7b8e: python -m unittest tests/test_schema_contracts.py && python -m json.tool tests/parity/schema-contract.json >/dev/null && python -m json.tool tests/parity/sonarr-migration-map.json >/dev/null && git diff --check && git diff --cached --check — 12 tests, OK; both JSON manifests parse; no whitespace errors.
