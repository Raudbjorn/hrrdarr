# Architecture references

Start with [`ARCHITECTURE.md`](../../ARCHITECTURE.md) for the bounded-context map and request lifecycles.

Active storage and operational contracts live here:

- [`storage-engine.md`](../storage-engine.md) — database topology and engine constraints
- [`settings-atomicity.md`](../settings-atomicity.md) — revisioned settings writes
- [`secrets-logging.md`](../secrets-logging.md) — redaction and secret boundaries
- [`security-advisories.md`](../security-advisories.md) — dependency/security status
- `schema.snapshot.sql` — generated canonical schema (added by Phase 2)

The existing files remain at their historical paths for link stability until a link-aware move is completed.
