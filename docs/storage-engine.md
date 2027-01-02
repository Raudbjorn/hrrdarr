# Storage engine startup contract

`Database::open_local` and `Database::open_remote` inspect the connected engine before schema inspection, backups or migration. The five-second read-only preflight records `sqlite_version()` and sanitized `sqlite_source_id()` through `Database::storage_engine()`. A failed probe returns a downcastable `StorageCompatibilityError` with a fixed capability name and optional validated identity; raw remote errors/URLs/tokens are excluded. Modified amalgamation `alt1` identities are accepted; unrecognized source IDs become `unavailable` without rejecting an otherwise supported engine.

The SQL floor is SQLite 3.38.0 because persisted commands use `unixepoch()` ([3.38 release notes](https://www.sqlite.org/releaselog/3_38_0.html)). This includes the earlier `RETURNING` and `ALTER TABLE DROP COLUMN` syntax ([3.35 release notes](https://www.sqlite.org/releaselog/3_35_0.html)). A version alone is insufficient: startup executes structural JSON and UTC timestamp expressions used by application queries and migrations. Foreign-key enforcement and integrity checks remain mandatory through the existing connection/migration path. The guard does not create test tables or write data before the migration backup.

Local files switch to persistent WAL journal mode only after `open_local` has accepted the existing database: integrity/foreign-key checks and migration-history validation run first. A rejected rollback-journal database (unknown, tampered, empty, newer-build or unpublished draft history, or an unrecognized unversioned schema) therefore keeps identical bytes, including the header journal-mode bytes, and gains no `.hrrdarr-migration-*` backup or WAL sidecar. For an accepted file the switch happens before the pre-upgrade backup and any pending migration, so fresh files and rollback-journal upgrades migrate in WAL. An error from the `journal_mode` pragma fails startup before migrating; the migration stays pending, and the next start takes its pre-upgrade backup and returns it for update-archive publication. A pragma that succeeds but reports a mode other than `wal` (a filesystem without shared-memory support) does not fail startup: it logs `event=database_journal_mode_fallback` and the database runs in its previous journal mode, so a successful start does not by itself confirm WAL.

Local episode monitoring, membership edits, V3 ID allocation, command admission and list scheduling retry a busy `BEGIN IMMEDIATE` for up to five seconds. Waiting yields to the async runtime so another task can release the lock. A persistent lock on a V3 monitoring or membership write returns HTTP 503 with `Retry-After: 1`. The retry applies only before the transaction begins. It never replays a commit, command body, provider request or remote transaction.

The resolved libsql-ffi 0.9.30 builds its bundled engine (`build.rs` and `bundled/src/sqlite3.c`, SQLite 3.45.1 with a modified source ID). Updating a system SQLite package does not change that engine. The pinned Radarr native-Linux 3.9.0 package alarm therefore is not the hrrdarr mechanism; compatibility belongs to the actual engine reached by the driver.

Evidence:

- `tests/libsql_capabilities.rs`: actual bundled engine foreign keys, `RETURNING`, add/rename/drop DDL, transactional rollback and integrity.
- `tests/schema_migrations.rs`: actual application fresh/upgrade, migration rollback and ownership contracts, plus rejected rollback-journal histories left byte-identical through both `open_local` and a real binary startup, and fresh/rollback-journal upgrade paths ending in WAL.
- `tests/storage_engine.rs`: local startup identity and a recorded, owned loopback Hrana fixture exercised through **real `open_remote`**. It checks accepted SQL floor/modified identity, unsupported version, malformed identity, JSON failure with secret-bearing driver error, rejection before migration statements, and remote private-snapshot/media-ownership restrictions. The fixture executes ordinary SQL against an isolated migrated local DB and overrides only explicit engine-probe cases.

Run `cargo test --locked --test libsql_capabilities --test schema_migrations --test storage_engine`.

## Not claimed

The loopback protocol fixture is not a deployed remote libSQL/Turso engine or proof of its transaction, migration, backup, replication, filesystem-ownership or failure-recovery behavior. Version/JSON probes do not prove every SQL statement or every engine build correct; the bundled conformance tests cover their named operations. No HTTP health API, scheduled health task or health event delivery is added. Unmanaged remote pending migrations remain refused without a verified backup/recovery strategy; unmanaged remote storage still grants no local media ownership or private-snapshot permission. No dependencies, schema versions or persisted application state are introduced; opening a new local path may still create the database file before compatibility rejection.

## Managed remote libSQL

Use a dedicated database and a single trusted worker host. Configure `TURSO_DATABASE_URL`,
`TURSO_AUTH_TOKEN` and `HRRDARR_REMOTE_WORKER_FILE` together. The last setting names a
new private file in a persistent directory outside media roots. Use TLS off loopback.
An ordinary remote connection without the file continues to require an existing
schema and cannot operate the worker.

The Linux host syncs the private file and parent directory before binding the
UUID, machine ID and locked inode to a single remote owner under a write
transaction. A copied file or a connection without the configured identity
cannot reopen a managed database. Preserve the original inode and machine ID.
Replacing either requires operator recovery after fencing the original host.
Cloned machines with identical machine IDs and filesystem images are outside
this single-host model. There is no automatic lease expiry.

In containers, mount the host's stable, unique machine ID read-only with
`--mount type=bind,src=/etc/machine-id,dst=/etc/machine-id,readonly` and persist
the worker directory across container replacements. Never bake a common ID into
an image or generate a new one on each start.

Bootstrap and upgrade run the checksummed SQL on a private local staging copy
because Hrana rejects temporary tables. Upgrade and restore retain a verified
pre-change snapshot and manifest beside the identity. Remote publication uses
one immediate transaction. A lost commit acknowledgement requires checking the
database on restart. Keep independent provider backups. The worker identity
stays outside archives. Remote restore requires matching schema history.
Startup verifies the candidate checksum before taking the remote write transaction.
Administrator recovery requires a matching binding and never initializes the remote.
Startup moves a changed or incompatible candidate into a sibling
`.restore-rejected-` directory with a unique suffix and logs the reason.
It continues from the live database without applying the rejected candidate.
A hosted service's transaction limits, latency or storage quota may prevent this
workflow. Startup has a ten-minute budget and transfers scale with row count.
Use the ignored `managed_remote_lifecycle` persistence test with a local `sqld`
executable before qualifying a deployment.
