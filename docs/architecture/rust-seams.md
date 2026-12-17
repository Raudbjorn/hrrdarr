# Rust module seam map

The root crate is not ready for a mechanical Cargo workspace extraction. `src/lib.rs`
exports most domain modules directly, and many routes share `db::Database`, provider settings,
`MediaTarget`, and common error/DTO types. The safe extraction order is therefore based on
dependency direction, not directory size.

## Current dependency layers

```text
main/api/v3
  ├─ library/catalog, providers, policies, commands
  ├─ search/grab, import/scan, backup/snapshots
  └─ health/host/diagnostics

commands/worker
  ├─ db + providers + policies
  ├─ search/grab + download processing
  └─ import/filesystem/recycle/rename

providers/import_lists/notifications/metadata
  ├─ provider settings/credentials/selection
  └─ db + typed media/policy values

library/episodes/media_files/collections
  ├─ db + typed TV/movie ownership
  └─ metadata/naming/policies

db/migrations
  └─ libSQL, filesystem locks, migration history
```

## Candidate extraction boundaries

1. **Domain values first:** `MediaTarget`, media-domain enums, release/quality policy values,
   and pure parsing/scoring helpers. This is the only plausible first crate because it can be
   made independent of libSQL and Axum, but current modules still import storage-facing types.
2. **Provider protocol crates second:** concrete wire clients can be isolated after their
   settings/credential interfaces stop importing API and migration details.
3. **Pipelines third:** commands/search/import require repositories, provider traits and
   filesystem recovery contracts; extracting them first would create cycles.
4. **API last:** Axum handlers currently construct and query nearly every subsystem.

## Blockers and guardrails

- `src/db/mod.rs` owns the migration array and is imported by most modules; do not move it
  without a repository interface and migration test fixture.
- `ProviderSettings` and provider scope SQL triggers are coupled by implementation slugs;
  a crate split must not create two registries.
- TV/movie typed targets are cross-cutting; an extracted crate must preserve domain-specific
  IDs and cannot expose a generic integer target.
- Integration tests under `tests/` exercise private module behavior through the root crate;
  workspace extraction would require an explicit test-support crate or public contract.

The recommended next step is a compiler-measured pilot extracting one pure parser/policy
module behind a new crate, with no behavior change. A full six-crate split is deferred until
that pilot proves the dependency direction and test-support shape.
