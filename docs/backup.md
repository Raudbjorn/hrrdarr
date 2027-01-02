# Backup and restore

Migration file `0081_backups.sql` (after `0080_library_root_health.sql`; runner position 81 on published main, 83 on the import-list history, or 87 on the legacy history)
adds the backup policy singleton `backup_settings` and durable `Backup` command table.
The accepted histories are described in [import-lists.md](import-lists.md#migration-numbering).
Archives record the actual database ledger; restore validates that exact history, including when
different supported histories share a version number. Archives live on disk; the database stores policy and command history.
Incompatible older migration histories are rejected before writes; they require a separately
validated upgrade/recovery path, not renumbering recorded migrations or deleting database state.
The UI is System → Backup (`#/system/backup`).

Backups cover the **local** libSQL database only. With remote storage (`TURSO_DATABASE_URL`) every
backup/restore endpoint returns 503 `backup_local_only`; use the provider's own backup tooling.

## What a backup contains

| Included | Not included |
| --- | --- |
| The whole database: TV and movie libraries, files, history, commands, profiles, settings, provider, notification and import-list configuration | Media files, subtitles, sidecars, recycle-bin contents |
| Provider, notification and import-list credentials **as AEAD ciphertext**, exactly as stored | The credential key (`HRRDARR_PROVIDER_KEY`) or any other key material |
| The administrator's username and Argon2 password hash, and SHA-256 digests of application keys | External sign-in settings (environment only) |
| Sessions of an administrator who chose to stay signed in: SHA-256 digests and times, never the token. A restore deletes them | Other sign-in sessions (memory only) |
| `manifest.json` describing the archive | Environment configuration (bind address, allowed hosts, trusted networks, database path) |
| | External service state (download clients, indexers, notification targets), browser preferences |

A restore therefore needs the archive **and** the same `HRRDARR_PROVIDER_KEY` in the environment of
the restored instance. Without it the instance starts and the library is intact, but sealed
credentials cannot be used until the key is supplied (or credentials are re-entered).

## Archive format

`hrrdarr_backup_<YYYYMMDDTHHMMSSZ>_<8 hex>.zip` under `<folder>/{manual,scheduled,update}/`. It is
a standard deflate-compressed (method 8) ZIP archive that switches automatically to ZIP64 when any
entry size, central directory size, or offset reaches 4 GiB (up to a 64 GiB ceiling). Ordinary ZIP
tools can list and extract it, and the restore reader remains backward-compatible with legacy
stored (method 0, non-ZIP64) hrrdarr archives. Every archive holds exactly:

- `manifest.json`: `format` (1), `application`, `application_version`, `backup_type`,
  `created_at`, `backend` (`local-libsql`), `sqlite_version`, `schema_version`, the full
  `migrations` prefix (`version`, `name`, SHA-256 `checksum` of each migration's SQL),
  `files` (`database.db` size and SHA-256), `includes`, `excludes`, and `secrets`
  (`encrypted_credentials`, `key_included: false`, `key_source`).
  `encrypted_credentials` is the number of `providers`, `notifications`, `import_lists`,
  `import_list_oauth_connections` and `notification_oauth_connections` rows
  whose `credentials` column is non-NULL in the archived snapshot. A table absent from an older
  accepted history counts as zero; any other failure to read the count fails the backup
  (`snapshot_invalid`, logged as `event=backup_credential_inventory_failed`) instead of publishing
  a manifest that claims zero. Only counts are read; no credential value enters the manifest or
  the logs.
- `database.db`: a self-contained rollback-journal SQLite file.

The reader accepts only this strict layout: the two allow-listed entry names once each,
contiguous records, stored (method 0) or raw deflate (method 8), optional ZIP64 extra fields
(`0x0001`) and ZIP64 EOCD/locator records, CRC-32 and sizes cross-checked between local and
central records, and no encryption, data descriptors, unknown extra fields, or trailing data.
Decompression enforces exact declared uncompressed byte counts and compressed stream boundaries
to reject zip bombs and truncated or trailing streams. Entry names are compared with constants
and never used as paths, so archive paths cannot escape staging. Archives and databases beyond
the 64 GiB ceiling fail with `backup_too_large`.
`src/backup/archive.rs` implements the container. V3 uses Axum's multipart
feature to accept a single file from a form. Native uploads keep their raw body format.

## Provider-key recovery kit

Unencrypted database backups never include `HRRDARR_PROVIDER_KEY` (`manifest.secrets.key_included`
is always `false`). Operators can export and recover the provider key explicitly using a
passphrase-protected recovery kit sealed with Argon2id (64 MiB, 3 iterations, parallelism 1) and
AES-256-GCM bound to the key fingerprint and KDF parameters:

- `POST /api/v1/system/backups/recovery-kit/export`: accepts `{"passphrase": "..."}` (12 to 1024
  non-NUL bytes, non-blank), seals the configured `HRRDARR_PROVIDER_KEY` alongside non-secret
  database metadata (`database_name`, `backup_folder`, `encrypted_credentials`), and returns
  `{kit, encrypted_credentials}` with `Cache-Control: no-store`. Always requires an authenticated
  administrator session (plus `X-CSRF-Token` and same-origin `Origin`); API keys alone and
  unauthenticated API-only listeners receive 403 (`operator_authentication_required`), directing
  API-only deployments to the offline CLI. Plaintext keys and passphrases are never logged or
  returned.
- `POST /api/v1/system/backups/recovery-kit/verify`: requires an authenticated administrator
  session, decrypts a recovery kit with the supplied passphrase, checks whether its fingerprint
  matches the active instance key, and verifies that the recovered key unlocks every sealed row in
  `providers`, `notifications`, `import_lists`, `import_list_oauth_connections`, and
  `notification_oauth_connections` without returning or logging plaintext credentials or key bytes.
  Both export and verify share one process-wide Argon2id derivation permit (held until the blocking
  KDF finishes, even if the caller disconnects), returning 429 `recovery_kit_busy` under contention.
- Offline CLI `hrrdarr export-provider-key <output-kit.json> [--database <db>]`: reads
  `HRRDARR_PROVIDER_KEY` from the environment and the passphrase from `HRRDARR_RECOVERY_PASSPHRASE`
  (or stdin with terminal echo disabled on interactive Unix terminals), optionally verifies all
  sealed database credentials (including OAuth connections), and creates `<output-kit.json>` with
  mode `0600` (`O_CREAT | O_EXCL | O_NOFOLLOW`).
- Offline CLI `hrrdarr recover-provider-key <kit.json> [--env-out <env-file>] [--verify-db <db>]`:
  decrypts `<kit.json>` offline, optionally verifies all sealed credentials (including OAuth
  connections) in a restored database, and writes `HRRDARR_PROVIDER_KEY=<hex>` to `<env-file>`
  (`0600`, `O_EXCL | O_NOFOLLOW`) without printing the plaintext key or passphrase to stdout or
  stderr.

## Creating a backup

`POST /api/v1/system/backup-commands` with `{}` enqueues a manual backup (202). A scheduled backup
is enqueued by the command worker once per `interval_days` (1–7, default 7); the first slot is one
interval after the policy is first observed. At most one backup command is active (unique index),
so the command is independent of the shared 1024-row command pool; a request while one is active
returns the active command. Only completion of a started scheduled backup advances that
policy revision. A manual backup leaves a due slot pending.
`GET /api/v1/system/backup-commands[?limit&offset]` and
`/{id}` read history (latest 100 terminal rows retained).

The worker runs each backup inside one iteration:

1. Resolve the folder and refuse (`backup_folder_unsafe`) a folder that equals, contains or lies
   inside a root folder, series folder, movie folder or recycle bin of either domain, compared
   lexically and through resolved symlinks ([Folder aliases](#folder-aliases)). This runs before
   anything is created in the folder; a folder that cannot be resolved is
   `backup_folder_unavailable`.
2. Create a private (`0700`) unique staging directory `<folder>/.staging/<uuid>/`; stale staging
   directories older than a day are removed.
3. Refuse databases above the size bound, then `VACUUM main INTO` the staging file: one read
   transaction, so the copy is consistent while WAL writers continue. The SQL runs on a blocking
   thread and is interrupted at the run's time budget (35 s, below the worker's 45 s iteration).
4. Convert the copy to `journal_mode=DELETE`, then `integrity_check`, `foreign_key_check` and a
   migration-history check against this build, then count sealed credentials. Any failure
   discards it (`snapshot_invalid`).
5. Hash it, write the manifest and the archive into staging (`0600`), `fsync`, then re-read the
   archive through the same validator restores use (structure, CRCs, manifest, SHA-256).
6. Re-resolve the folder and every protected path read in step 1 (a protected symlink retargeted
   since step 1 is seen) under the shared alias-check slot, and refuse (`backup_folder_unsafe`) a
   folder that now aliases one. A recheck that cannot get the slot, or does not finish, within the
   budget fails the backup (`backup_timeout`) and is never followed by publication. Then publish
   by hard link (no-clobber; falls back to an existence-checked rename) into the type folder and
   `fsync` the directory. Staging is used and removed by its resolved location, on every path.
   A failure on the asynchronous path (or a cancelled backup) hands staging removal to the
   blocking pool without waiting for it, so a stalled backup mount cannot block the failing
   request; a removal lost at shutdown is swept later as stale staging (older than 24 hours).
7. Only then, and only for `scheduled` and `update` types, remove backups of the **same type**
   older than `retention_days` (1–90, default 28). Manual backups are only deleted explicitly.
   Files whose names are not generated backup names, and symlinks, are never listed or pruned.

`update` backups: when startup applies migrations, the runner's pre-migration snapshot directory
(`.hrrdarr-migration-<uuid>/`, retained as before) is also published as an `update` archive with
the old schema version. Failure is logged (`event=backup_failed`) and does not block startup.

Failed commands record one of `backup_folder_unavailable`, `backup_folder_unsafe`,
`backup_too_large`, `backup_timeout`, `snapshot_failed`, `snapshot_invalid`, `archive_failed`,
`publish_failed`, `storage_error` or `interrupted`. Nothing is published or pruned on failure. An
interrupted command is failed, not retried.

## Listing, download and delete

- `GET /api/v1/system/backups[?limit=1..100&offset&backup_type]` → `ApiPage<BackupFile>` sorted
  newest first over the full inventory (up to 100,000 matching generated regular archives;
  offsets through 100,000 are accepted). Larger inventories return 503
  `backup_inventory_too_large`, with no partial totals.
- `GET /api/v1/system/backups/{id}` → `{backup, manifest}`.
- `GET /api/v1/system/backups/{id}/download` streams the archive (`application/zip`,
  `Content-Disposition: attachment`, `Cache-Control: no-store`).
- `DELETE /api/v1/system/backups/{id}` removes one archive (204); the UI asks for confirmation.

`id` is the first 32 hex digits of SHA-256 over `<type>/<name>`. It must match `^[0-9a-f]{32}$`
(otherwise 400) and is resolved only against generated names of regular files inside the
folder (otherwise 404). Known-ID lookup uses constant memory and works independently of the
materialized listing cap. Clients never supply a path.

Inventory requests share one process-wide scan permit. The ten-second HTTP timeout includes
waiting for admission; each admitted scan has its own ten-second cooperative deadline.
The blocking scan retains the permit until it actually
finishes, even after an HTTP timeout or disconnect; subsequent scans cannot accumulate behind
an abandoned scan. An operating-system filesystem call that blocks cannot be forcibly stopped.
Retention scans also honor the existing backup deadline.

## Shared backups over V3

The Sonarr and Radarr mounts refer to the same local hrrdarr archives. Each
application has its own numeric IDs. List the current inventory on the intended
mount before issuing a write. The following routes are relative to
`/sonarr/api/v3` or `/radarr/api/v3`.

| Request | Response |
| --- | --- |
| `GET config/host/1` | The mount identity and shared `backupInterval`, `backupRetention` and `backupRevision`. |
| `PUT config/host/1` | Update the shared schedule. Both pinned controllers return HTTP 202 with a Location and updated projection. The Sonarr OpenAPI file lists 200. |
| `GET system/backup` | The shared inventory with mount-specific IDs, generated names, type, size and UTC time. Paths and native download handles are omitted. |
| `DELETE system/backup/{id}` | HTTP 200 with `{}` after explicit removal. The archive disappears from both inventories. |
| `POST system/backup/restore/{id}` | HTTP 200 with `{"restartRequired":true}` after successful staging. |
| `POST system/backup/restore/upload` | The same staging response for a validated upload. |

For a partial schedule edit, send the current `backupRevision` and at least one
of `backupInterval` (1 to 7 days) and `backupRetention` (1 to 90 days). A stale
revision returns 409 even when the other mount or native settings made the
change. Read the policy again before retrying. Full Sonarr and Radarr resources
without `backupRevision` use the revision current at save time, so they cannot
detect changes since the client last read the schedule. The folder and credentials
are blank in responses and ignored on input. Neither mount can change the folder,
listener, credentials or authentication policy. Both mounts can save the instance
name, log level and update channel with the schedule in one transaction. They
share the native settings and take effect on restart, subject to deployment
overrides. Both kinds of edit require operator
confirmation because shortening retention affects backups of both libraries.

When administrator sign-in is enabled, an archive holds the administrator's password hash, so
the native API does not let a native key alone download an archive or create, stage, upload,
cancel, delete or reconfigure backups: it receives 403. Use the signed-in session and its
`X-CSRF-Token` instead; writes also need `Origin`, as every session write does. A key sent
alongside the session also needs `Origin`, for downloads too. A native key alone can still list
archives, read backup command status and read restore status. API-only installations without
administrator sign-in have no session or keys, and these routes stay open to any client that can
reach the API, as the rest of it does.

The matching application key permits listing. Every write also requires a
signed-in administrator session, its `X-CSRF-Token` and an explicit same-origin
`Origin`. An application key alone receives 403. Missing or foreign application
keys receive 401. A numeric ID from the other mount receives 404. Inventory
and by-ID operations fail if there are over 1,000 archives. Use the paginated
native inventory for larger collections.

For deletion and restore by ID, send one `If-Match` header containing the
quoted `"type/name"` from the selected entry. The server requires that exact
archive as well as its numeric ID. A database restore can rewind ID assignment
while newer archives remain on disk. A write never allocates IDs. An unknown
ID gives 404, a missing precondition on an existing ID gives 428 and a stale
or wildcard precondition gives 412. Refresh the inventory and confirm the
selection again after any of these responses. Uploads have no existing target.

Upload a single file with a `.zip` filename in `multipart/form-data`. The
complete form, including its envelope, is limited to 64 MiB. Extra fields
and incomplete forms are rejected. The filename never supplies a disk path.
The same V3 endpoint also accepts the native raw ZIP media types and size
limit below. Both formats stream into private staging under the native
restore lock and validation deadline. These endpoints accept hrrdarr archives
only. For Sonarr and Radarr snapshots use the snapshot importer.

Read pending state and cancel a staged restore through the native controls
below. Staging never starts a restart. After startup, rotate any restored
application keys before reopening client access. An older database can bring
earlier credentials back into effect.

## Restore

- `POST /api/v1/system/backups/{id}/restore` stages a listed backup.
- `POST /api/v1/system/restore/upload` stages an uploaded archive sent as the raw request body
  (`Content-Type: application/zip` or `application/octet-stream`; anything else is 415). A
  declared length over the 64 GiB archive ceiling is refused before reading (413); the streamed
  body and extracted uncompressed database size are bounded independently.
- `GET /api/v1/system/restore` → `{pending}`; `DELETE /api/v1/system/restore` cancels (204/404).

Staging validates everything before anything is published: archive structure and CRCs, manifest
format/application/backend, `key_included: false`, the migration prefix (each name and checksum
must equal this build's; a newer `schema_version` is `backup_schema_unsupported`, a mismatch
`backup_history_mismatch`), the database's size and SHA-256 against the manifest
(`backup_checksum_mismatch`), then a **read-only** open of the extracted database for
`integrity_check`/`foreign_key_check` (`backup_integrity_failed`) and its own migration history
(newer rows are `backup_schema_unsupported`; its version must equal the manifest's). Other
structural problems are `backup_archive_invalid` (422). Older schemas are accepted and migrate at
the next startup (with the usual pre-migration and `update` backups).

A valid candidate is staged in a private `.<db>.restore-staging-<uuid>/` beside the database and
published by one directory rename to `.<db>.restore-pending/` (`database.db` + `restore.json`).
Only one restore can be pending (409 `restore_already_pending`). Live state is unchanged; the
response says `restart_required: true`.

### Applying at startup

Before the database is opened, startup consumes the pending marker:

1. Acquire the persistent `.<db>.restore-lock` before inspecting pending state, including when
   the live database is absent. A competing restore operation refuses to proceed. The same lock
   protects staging, status reads and cancellation; it must not be removed or renamed.
   Also refuse to replace a database held by a running application through its live database lock.
2. Re-hash the staged database against the marker. A mismatch, an unreadable marker or a missing
   staged database (before anything moved) quarantines the candidate as
   `.<db>.restore-rejected-<stamp>-<rand>/`, logs `event=backup_restore_rejected` and starts on
   the unchanged live database.
3. Record the name of `.<db>.restore-original-<stamp>-<rand>/` in the pending directory, create it, move
   the live database and its `-wal`/`-shm`/`-journal` companions into it, then rename the staged
   database into place, with directory `fsync`s between steps.
4. Write `restore-applied.json` into the original directory and remove the pending directory.
   Logs `event=backup_restore_applied original=<dir>`.

An interruption between steps resumes on the next start using the recorded original directory
(no second original is created); if the candidate was already installed, the live file must match
the recorded checksum or startup stops with instructions instead of opening an empty database.
An interrupted `original.partial` marker is discarded and rewritten before any live files move;
unexpected symlinks or nonregular marker files stop startup. The retention directory is created
only after publishing its marker, so interrupted marker writes do not accumulate unused directories.
The original directory is never removed automatically: it is the recoverable copy of the replaced
state. To roll back, stop every hrrdarr process using that database and keep it stopped throughout
the replacement. Move the current live database **and all its existing `-wal`, `-shm` and
`-journal` companions** to a separate recovery directory first. Then copy the retained original
as one consistent set: `database.db` becomes the configured `HRRDARR_DATABASE_PATH` (default
`hrrdarr.db`), and each retained `database.db-wal`, `database.db-shm` or `database.db-journal`
becomes that configured path plus the matching suffix. For example, `/data/library.db` requires
`database.db-wal` to become `/data/library.db-wal`. Leave absent original companions absent;
never mix them with companions produced by the restored database. Retain both recovery copies
until the rollback is verified, then restart hrrdarr. If an interrupted apply still has a pending
directory, move that entire directory aside while stopped before restarting, so it cannot reapply
the candidate over the rolled-back database. Leave the persistent restore lock file in place.

The restored database contains its own policy rows, so a restored `folder` setting points where the
source instance wrote backups; check it after restoring onto another host. The snapshot also
captures its own `Backup` command as `running`. Staging a restore settles that row before the marker
records the database digest: a listed archive's command becomes `succeeded` with the archive's name,
ID and size, and an uploaded archive's command is removed because no listed archive can be named. The
next scheduled backup is then due one interval after the restart if the archive was a scheduled one.
A `running` row in an `update` archive is a real interruption and is recovered as one.

## Settings

`GET`/`PUT /api/v1/system/backup-settings`: `{revision, folder, interval_days, retention_days}`
(revision compare-and-swap; `folder` is required, `null`/blank means `Backups` beside the database
file). The response adds `effective_folder` and `next_backup_at`. A folder must be absolute and
normalized (no `.`/`..`, control characters or backslashes, not `/`), must not overlap any library
path or recycle bin, lexically or through a symlink (409 `backup_folder_overlaps_library`), and is
created (`0700`) and probed with a temporary file before saving (422 `backup_folder_unwritable`,
also returned when the folder itself cannot be resolved: a symlink loop, a non-directory or
unreadable component). The overlap check runs before the folder is created or probed, again
(fully re-resolved) after the probe, and once more under the write lock: there every row is
compared lexically, but only library paths added since the previous pass are resolved, so the
lock waits on the filesystem only for those. A `null`/blank folder is stored as `NULL` (it keeps
following the database), but the default it selects now is checked for overlap the same way at
save time; it is not created or probed until a backup runs.
Changing the interval moves the next scheduled backup to one new interval from now.

### Folder aliases

The backup folder may itself be a symlink, or sit below one, as long as it does not reach a
protected path. Protected paths are every root folder, series folder and movie folder of either
domain and every configured recycle bin. Both the candidate folder and each protected path are
resolved component by component: each existing component is examined without following it, a
symlink (absolute, relative or dangling) is replaced by its target, `..` applies to the resolved
prefix, at most 40 symlinks are followed, and the first missing component and everything after it
are appended unchanged. A folder that does not exist yet therefore resolves to where creating it
would land, including through a symlinked parent. A dangling symlink also resolves to its target
for the overlap check, but creating a folder through it fails (`AlreadyExists`), so such a folder
is refused as unwritable at save time and as unavailable by a backup. The folder is refused when
its configured or resolved path equals, contains or lies inside the configured or resolved path of
any protected entry. A protected path that cannot be fully resolved (permission, loop) is compared
in its best-known form. Resolutions are never reused: every check, including both rechecks,
resolves the folder and each protected path again. A clean result that arrives after the
deadline is treated as a timeout. The settings check is bounded by the ten-second request deadline
(`backup_timeout`); the engine uses the backup's own budget, and stops waiting for a check at that
deadline even if the check itself is still running.

One resolution runs at a time per process, including a backup's pre-publication recheck. A
resolution stalled on a hung mount keeps that slot
until its filesystem call returns (it cannot be cancelled), even after its request has timed out.
Later settings saves wait for the slot until their deadline and then fail with 503
`backup_folder_check_busy`; backups that cannot get the slot within their budget fail with
`backup_timeout`. The deadline is checked before each path, not inside a single filesystem call.

Limits:

- Bind mounts and other mount aliases are not symlinks: the same directory reachable through two
  mount points is not detected, and neither is a network share that exposes the library under
  another path. Do not point the backup folder at a second mount of library storage.
- Resolution observes the filesystem at one instant. A symlink changed between the check and the
  filesystem call that uses it is not seen: settings saves check before the probe, after it and
  (for new library paths) under the write lock, and backups check before creating staging and again immediately before
  publishing, but a swap after the last check (or during staging) is not prevented. Staging is
  removed on failure.
- Library paths added while a backup runs are not rechecked before publication; the next backup
  sees them.

## Verification

`tests/backup_restore.rs` (real HTTP, scratch directories): manual and scheduled backups of a
database whose series/episode/movie and file IDs collide, manifest checksums checked with an
independent ZIP reader, ciphertext present and plaintext/key (hex and raw bytes) absent from the
archive bytes; import-list-only and mixed credential counts, and a snapshot whose list credentials
cannot be read failing without publishing; retention pruning only after success and never of
manual or foreign files; a mid-archive failure publishes and prunes nothing; settings path
validation, including symlink aliases of roots, series folders (inside and outside every root),
recycle bins and ancestors,
symlinked parents with nonexistent suffixes, dangling symlinks and roots registered through a
symlink (nothing written into them), a legitimate external symlinked folder, and a backup refusing
the same setting after it is re-pointed into the library, and a default (`null`) folder refused at
save time when it aliases a root; corrupt, truncated,
tampered, foreign-key-broken, newer-schema, history-mismatched, key-claiming, traversal and
oversized archives refused with no staged or live change; traversal-shaped ids and planted
symlinks refused; restore by id applied at restart with the original retained, interrupted-apply
resume and staged-tamper quarantine; an uploaded archive restored into an **isolated binary
instance** with a fresh data directory, read back over HTTP (series, movie, episode, provider);
and an upgrade that publishes an `update` backup which restores and re-migrates. Unit tests cover
the ZIP container, CRC-32, names, manifest prefix rules, the streamed upload bound, symlink
resolution (relative, absolute, dangling, loops, missing suffixes, a folder swap and a protected
symlink retarget seen by the recheck), a backup refused with `backup_folder_unsafe` when a protected
symlink is retargeted onto the folder just before publication, a stalled resolution that holds the
single slot while later checks report busy without starting another worker, a stalled
pre-publication recheck that holds the slot, makes a concurrent settings check busy, fails the
backup with `backup_timeout` at its budget and publishes nothing after it is released, and the
credential inventory on older schemas, unreadable tables and a recorded history whose table is
missing.
`frontend/tests/backup.test.mjs` covers pure helpers and client request shapes;
`frontend/tests/backup-browser.mjs` drives the page against the owned UI fixture.

Run `cargo test --locked --test v3_contract system::backups` for the
authenticated V3 checks. They apply a TV restore by ID and a movie restore
from a multipart upload to independent test databases and reopen both
libraries. `frontend/tests/installed-session-browser.mjs` also checks raw
uploads, cancellation and deletion on an installed scratch instance.

## Not claimed

- Restores were applied by restarting the process in tests, never by a supervisor or service
  manager; hrrdarr does not restart itself after staging.
- Provider-key recovery tests prove a key recovered from an encrypted recovery kit unlocks sealed
  `providers`, `notifications`, `import_lists`, `import_list_oauth_connections`, and
  `notification_oauth_connections` rows in a restored database, without making live outbound calls
  to external indexers, download clients, or notification targets.
- Backup authenticity: checksums detect corruption and inconsistent edits, but an attacker who can
  rewrite both the database and the manifest can produce an archive that validates. Database ZIP
  archives themselves remain unencrypted (protect the backup folder; `0700`/`0600` are applied to
  what hrrdarr creates, not to a pre-existing configured folder); only provider-key recovery kits
  are Argon2id + AES-256-GCM encrypted.
- Overlap checks follow symlinks but not bind mounts or other mount aliases, and cannot close the
  window between the last check and the filesystem call ([Folder aliases](#folder-aliases)).
  Download uses the listed path and follows a symlink swapped in after listing; the folder is
  assumed to be writable only by hrrdarr.
- Very large databases: the command's 35 s budget and physical `>4 GiB` disk I/O were not measured
  on real multi-gigabyte libraries (ZIP64 parsing beyond 4 GiB is verified via a synthetic virtual
  stream test alongside real forced-ZIP64 round-trip and restore tests).
- Disk-full, `fsync` failure and power loss were reasoned about, not injected; the resume path was
  tested by simulating the on-disk state of one interrupted step.
- Remote/Turso storage has no backup support. Multiple instances sharing one backup folder were not
  tested. Native uploads remain raw. V3 form uploads have a smaller size limit than the upstream controllers.
- No Sonarr/Radarr backup archive can be restored here; their snapshots use the snapshot importer.
