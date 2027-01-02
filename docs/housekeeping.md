# Worker maintenance

The local command worker owns one schedule per operation across both libraries.
The System tasks panel reads the persisted deadlines and individual receipts at
`/api/v1/system/tasks`. Each operation can also be run or cancelled by a signed-in operator.

| Task key | Period | Scope |
| --- | --- | --- |
| `housekeeping` | 24 hours | Detached TV file records, retired movie metadata, empty collections, unused tags, orphaned history/blocklist/pending/metadata/sidecars, CF-profile consistency, unreferenced/corrupt artwork covers, clean-title recomputation, expired auth/OIDC/OAuth records, and extended command/event/log retention |
| `trim-commands` | 5 minutes | Eligible terminal command rows and expired Wanted admission receipts |
| `clear-cache` | 5 minutes | Expired unselected search offers and import-list confirmation previews |

## Scheduling and recovery

Migration `0156_maintenance_schedules.sql` keeps recurrence in `maintenance_schedules`.
The worker initializes missing deadlines ten seconds after first startup. Existing
deadlines survive restart and eviction of old receipts. When a deadline is past,
one pass covers all missed intervals. Each tick claims at most one pass and returns
to the usual command loop. Maintenance can run when all 1024 ordinary work slots
are occupied. A unique active receipt per task and an immediate transaction around
the shared claim serialize the three operations.

A manual request gets priority 1. The worker gives a scheduled pass priority 0.
A completed manual run resets only its own deadline, just like a scheduled
completion. This follows the default schedule-update behavior in the pinned
[Sonarr command](https://github.com/Sonarr/Sonarr/blob/5c6c271fdabaf3f6dda17511672f1f2ad7596ec5/src/NzbDrone.Core/Messaging/Commands/Command.cs)
and [Radarr command](https://github.com/Radarr/Radarr/blob/6aaf5d3880c5a8bf090c00e437ac3b313c8f2425/src/NzbDrone.Core/Messaging/Commands/Command.cs).
Withdrawing a manual request preserves the natural deadline. Stopping a scheduled
pass advances it by one period to avoid immediately restarting it.

Each batch holds one short immediate transaction, rechecks the running receipt,
applies bounded changes and records progress in the same commit. Cancellation
waits for that transaction and prevents any further batch from committing.
Completed batches stand. If a process stops mid-pass, startup reports the
interruption as a failure, keeps queued work and preserves the prior deadline.
A group failure rolls back its current batch and allows subsequent groups to run.
A full final batch, exhausted time budget or failed group schedules a follow-up
after 60 seconds. The five-second budget is checked between transactions. A slow
database operation can exceed that budget.

`system_task_passes` keeps all active receipts and the latest completion plus
1023 other terminal receipts across its task families. Migration preserves the
IDs, order and details of old command pruning receipts under `trim-commands`.
A completed legacy receipt can still be read by its original
`housekeeping/runs/{id}` path. Only the current owner can cancel active work.
Daily orphan maintenance starts with its own separate history.

## Daily orphan maintenance

The worker changes database records only. It never unlinks or scans media files.

- A TV file record is eligible only when no episode uses it. Shared episode
  files, snapshot references, import history and recovery handles are preserved.
  A pending move, rename, import, deletion or rescan can also keep it in place.
  The worker removes associated file metadata in the same transaction.
- Movie catalogs support intentional entries without library membership.
  Migration starts with an empty `maintenance_retired_movies` table.
  Removing a library movie marks the metadata ID for consideration. Reattachment
  clears the mark. A current movie, list item, collection membership, refresh
  identity or snapshot mapping prevents cleanup. Removing eligible metadata
  also retires its owned credits and alternate titles.
- Only identified empty collections with no policy, local edit, snapshot
  reference or pending search ownership are eligible. The collection repository
  records the retirement intent and invalidates collection health. Active
  collection refreshes defer both movie cleanup groups.
- **Unused tags**: removes unreferenced TV and movie tags only when no series,
  movie, delay/release profile, download client, indexer/provider scope, import
  list, notification, auto-tagging rule, collection, cleanup policy, or V3 list
  setting references them; the `retire_tag_id` trigger records deleted IDs.
- **Orphaned history, blocklist, pending, metadata, and sidecars**: removes
  orphaned `download_history`, `history_actions`, orphaned `blocklist_entries`
  (preserving intentionally empty TV episode sets), releases orphaned active
  native `download_failures`, deletes orphaned `pending_releases` and aged
  unreferenced terminal `rss_candidates`, cleans orphaned/blank translations,
  alternative titles, season posters, episode stills, movie credits, collection
  memberships, and orphaned sidecars (`subtitle_files`, `other_extra_files`,
  `imported_metadata_files`, `file_metadata`). Immutable audit tables keep
  their schema-enforced retention triggers.
- **Custom-format and profile consistency**: removes orphaned, cross-domain, or
  redundant zero-score `quality_profile_format_scores` rows and empty
  non-cutoff `quality_profile_groups`.
- **Unreferenced and corrupt artwork covers**: retires orphaned `artwork_sources`
  past retention, audits cached artwork files on disk (`audit_corrupt_cache`
  checks regular file status, byte length, SHA-256 digest, and raster container
  sniffing), and purges retired files via `purge_retired`.
- **Clean-title recomputation**: idempotently recomputes stale or NULL
  `clean_title` values (`series`, `series_translations`, `movie_metadata`,
  `movie_collections`, `movie_alternative_titles`, `movie_translations`) and
  `series_scene_aliases.normalized_alias`.
- **Expired auth/OIDC/OAuth records**: removes expired `administrator_sessions`
  (idle >30 days or age >180 days), expired `administrator_reset` tokens,
  expired `oidc_logout_jti` replay entries, and expired/stale terminal OAuth
  device-flow sessions.
- **Extended command, event, and log retention**: prunes aged terminal rows
  past retention (keeping `min_keep` newest) in `backup_commands`,
  `collection_refresh_commands`, `discovery_refresh_commands`,
  `series_file_delete_commands`, `health_commands`, `diagnostic_commands`,
  `import_list_runs`, `import_list_cycles`, `release_check_runs`,
  `system_task_passes`, and `system_events`, plus rotated disk log archives
  older than retention (`RotatingDir::prune_expired_archives`) without touching
  active log files.

Foreign keys and startup integrity checks reject missing parent records such
as a movie whose metadata is absent. This job cannot repair a corrupt database.
The three query files under `src/commands/housekeeping/` define eligibility.
The default batch covers at most 100 primary rows and the two movie groups use
at most four each to bound child cascades. A group stops after 20 batches.
Counts describe primary rows, excluding cascaded children.

## Cache expiration

The five-minute cache pass deletes expired, unselected offers of terminal
searches. It keeps the command, selected candidates and provenance intact. It also removes expired import-list confirmation previews
in both domains, including disabled lists. This has no effect on consent grants,
current previews, authentication credentials or list membership. Search admission
and startup retain their independent capacity and recovery checks.

## Command retention

`src/commands/housekeeping.rs` handles `commands`, `metadata_refresh_commands`,
`blocklist_clear_commands`, `rss_commands`, `search_commands`, `manual_import_commands`,
`quality_reset_commands`, `rescan_commands`, `recycle_bin_cleanup_commands` and
`rename_commands`. Health keeps its own 128 terminal commands.

The default policy requires a completion strictly older than 14 days and keeps
the newest 100 terminal rows per table and domain. This preserves the existing
native retention policy and the 30-minute offer lifetime. The five-minute period
controls when eligibility is checked. Rows must be `succeeded`, `failed`,
`cancelled` or, for rescans, `skipped`. The delete rechecks the terminal state.
Custom policies reject nonpositive batch sizes or counts and negative retention
or keep floors before changing a row.

The keep floor and the media domain are applied per `(table, media_type)`. `manual_import_commands`
has no domain column, so it is derived from the operation (`episode` is tv, `movie` is movies).
Series/episode/movie numeric ids are never compared, so equal ids in both domains cannot interfere.

The following references and horizons constrain deletion.

| Table | Protected while |
| --- | --- |
| `commands` | It is the `command_id` of a `download_refresh_snapshots` row (queue provenance). |
| `rss_commands` | A referencing `rss_candidates` row is `pending`, `prepared`, `submitting`, `reconciling` or `needs_attention`. Settled candidates keep their own dedup/receipt state and tolerate `ON DELETE SET NULL`, the same path as the existing delete endpoint. |
| `wanted_search_receipts` | Pruned only when `expires_at` has passed (7 days after creation). An unexpired receipt is never selected, whatever the state of its child commands. Targets cascade. Admission also sweeps up to 256 expired receipts. |
| `search_commands` | Any of its offers is selected, or unexpired. Expired unselected offers are deleted with the command (the `search_results` FK is `RESTRICT`). |
| `manual_import_commands` | The operation's `import_journal` phase is neither `preview` nor `complete`. |
| `rename_commands` | A related `rename_items` row is `planned`, or is `failed` with `error_code='rollback_incomplete'`. Other terminal rename commands are eligible under the retention policy. Deleting one cascades its item/target journal rows, while the separate `rename_events` outbox remains. |
| Other command tables | Their feature-specific triggers handle remaining child records, including native refresh batches and command targets. |

## Verification

`tests/commands_suite/housekeeping_commands.rs` exercises actual worker startup,
cache expiration, migration of existing receipts, protected history, failure
isolation and bounded transactions. `tests/persistence_suite/housekeeping_parity.rs`
covers all expanded daily housekeeping cleaners across both TV and Movie domains
(unused tags, orphaned history/blocklist/pending/metadata/sidecars, CF-profile
consistency, unreferenced and corrupt artwork audit/purge, idempotent clean-title
recomputation, expired auth/OIDC/OAuth records, and extended command/event/log
retention). The controlled clock tests in `src/commands/housekeeping/schedule_tests.rs`
cover the full shared queue, competing claims, cancellation between batches,
deadline recovery, missed intervals and orphan eligibility.

The existing command-history endpoints reject offsets above 1024. A table can
retain more entries than those endpoints can page through during the retention
window. Rename recovery has separate pagination for protected evidence.
