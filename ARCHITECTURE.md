# hrrdarr architecture

## Purpose

hrrdarr is one Rust/Axum service and one Svelte/Vite UI implementing two deliberately
separate media domains:

- **TV:** series → seasons → episodes → episode files; scene/standard/daily/anime and pack
  numbering remain TV-specific.
- **Movies:** movie/catalog metadata → movie files and collections; title/year/edition and
  release availability remain movie-specific.

A shared transport or workflow is valid only when its target, policy, storage constraints,
and tests preserve that distinction. Numeric IDs are never sufficient to identify a media
object; use `db::MediaTarget` or an equivalent typed target.

## Backend map

The root crate is currently the deployment boundary. `src/lib.rs` exposes the following
bounded areas; the directory split below is the intended navigation map without pretending
that Cargo boundaries already exist.

| Area | Main modules | Responsibility |
| --- | --- | --- |
| API and contracts | `api.rs`, `api_contract.rs`, `compat_v3/`, `main.rs` | Axum routing, wire DTOs, V3 domain routes, generated TypeScript types |
| Persistence | `db/`, `migrations/` | libSQL connection/storage, ordered migrations, constraints, snapshots and schema tests |
| Library catalog | `library/`, `library.rs`, `episodes.rs`, `collections/`, `collections.rs`, `credits.rs` | TV/movie ownership, browse/edit/refresh, collections and credits |
| Providers | `providers/`, `import_lists/`, `notifications/`, `metadata/` | Indexers, download clients, import lists, metadata and notification transports |
| Policies | `qualities.rs`, `quality_profiles.rs`, `custom_formats/`, `release_profiles.rs`, `delay_profiles.rs`, `revision_policy.rs`, `languages.rs`, `tags.rs`, `naming/` | Quality, language, scoring, release restrictions, delays, revisions, naming and tags |
| Search and acquisition | `search/`, `commands/search.rs`, `commands/rss.rs`, `commands/release_push.rs`, `wanted.rs` | Parse releases, decide eligibility, search/RSS, grab, push and wanted workflows |
| Queue and workers | `commands/`, `lifecycle.rs` | Durable commands, scheduling, retries, ownership, cancellation and background work |
| Import and files | `import/`, `media_files/`, `rename/`, `recycle_bin/`, `filesystem.rs`, `root_folders/`, `remote_paths.rs` | Scan/manual import, file associations, transfers, rename, recycle and path safety |
| Recovery and operations | `backup/`, `snapshots/`, `health/`, `health_detectors/`, `host.rs`, `diagnostics.rs` | Backup/restore, snapshot import, health, host settings and diagnostics |

## Request lifecycles

### Add → search/RSS → grab → download → import

1. API/V3 validates a typed TV or movie target and stores library policy.
2. A durable command records intent and owns a target; workers claim it with revision and
   capacity checks.
3. Providers return normalized release candidates. The policy engine applies monitoring,
   availability, quality, language, custom-format, delay, tag and revision rules.
4. A grab creates a durable receipt before external submission. Replays use the receipt and
   release identity to avoid duplicate submissions.
5. Download refresh observes client state and preserves uncertain outcomes rather than
   assuming a timeout means "not submitted".
6. Scan/manual import validates paths and ownership, stages filesystem work, commits file
   associations/history, then retires originals only after publication is proven.

### Snapshot import

1. Read an immutable Sonarr or Radarr backup with its dedicated adapter.
2. Validate schema history, source IDs, settings, secrets, relationships, paths and unknown
   records; produce a dry-run reconciliation report.
3. Remap source identities into typed local TV/movie targets without clearing existing data.
4. Commit relational rows and associations transactionally; filesystem effects are journaled
   separately and recoverable.
5. Reruns are idempotent and source databases/media remain unchanged.

### Backup and restore

Backups validate a consistent database snapshot, manifest, migration history, integrity and
credential inventory before publication. Restore validates the archive in staging, publishes
a pending marker atomically, and applies it at startup while retaining a recoverable original.
Database backups do not contain media bytes.

## Cross-cutting invariants

- TV and movie writes are domain-scoped; equal numeric IDs cannot cross domains.
- External calls never occur while holding a database transaction.
- A timeout or cancellation is an uncertain external outcome, not proof of non-execution.
- Secrets are redacted at their source and never enter API responses, logs or evidence.
- Migration changes are ordered, checksummed and tested on fresh, upgraded, rollback and
  reopen paths.
- Every behavior change needs focused runnable evidence; a generated type or rendered page
  alone is not workflow evidence.

## Navigation for contributors

Start with `src/lib.rs` and `src/api.rs`, then follow the route into the owning domain module.
Use `docs/api/` and `docs/protocols/` for wire contracts, `docs/domains/` for active behavior,
`docs/architecture/` for storage/operations, and `docs/parity/` for row-level scope. The
large legacy ledger remains the source of truth until its split is completed; do not create a
second status register.
