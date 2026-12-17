# Provider registration boundary

Provider settings are already represented by the Rust `ProviderSettings` enum in
`src/providers/mod.rs`, while protocol routing uses `Protocol::of_implementation`,
`LABEL_IMPLEMENTATIONS`, and `TrackerKind`. The database migration lineage also stores
provider implementation rows and validates scope shapes with SQL triggers.

## Why this is not yet zero-SQL

The scope triggers encode the shape rules for each implementation. Removing those literals
without a compatibility migration would allow existing databases to accept rows that older
runtime code cannot interpret, and changing the trigger bodies changes the checksummed
migration history. The safe boundary is therefore a future schema major version, not a
provider-only refactor.

## Current rule

- Add a provider implementation to the Rust enum/registry and its protocol routing first.
- Add focused TV and movie provider settings/selection tests.
- Add a numbered migration for every new `provider_implementations` registry row; add trigger
  changes in the same migration only when storage shape or constraints must change.
- Never edit a published migration or silently widen a trigger.
- Use `tools/check_migrations.py` to prevent new prefix collisions.

A future zero-SQL registration change must first introduce a data-driven scope validator,
prove fresh/upgrade/rollback compatibility, and retain the existing checksums. This document
is the explicit blocker rather than a speculative registry abstraction.
