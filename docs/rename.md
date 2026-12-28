# File and folder renaming (cmd.011, cmd.012, api.044)

Renaming plans from stored file facts and the current naming configuration, previews the
result read-only, and executes through a durable command. TV and movies share the machinery
but have separate typed targets: `series_ids` / `movie_ids` are never interchangeable.

## Planning

* TV (`src/naming/plan.rs`): each physical episode file is named from the complete set of linked
  episodes (`render_episode_set`, configured multi-episode style, standard/daily/anime pattern by
  series type). The file is placed in the series folder, in the season folder when the series'
  `season_folder` setting is on and a season/specials format exists. An unknown `season_folder`
  (never assigned) or a missing format keeps the file in its current directory. Files without a
  linked episode are reported `unavailable`.
* Movies: `src/naming/movie_preview.rs::compute` (the same code behind the movie preview) names
  the file; the destination is the movie folder.
* Folders: `series_folder_format` / `movie_folder_format` rendered to one path component in the
  same parent directory.
* Rename disabled: names are cleaned from the original release title or current name, as the
  movie preview already did.
* Collisions: duplicate destinations among selected files and a destination that is another
  tracked file are `blocked` in the plan. TV and folder previews additionally probe the disk
  read-only (missing source, existing destination, symlinked or out-of-root components). The
  movie file preview keeps its verified no-occupancy contract; execution re-checks everything.

## HTTP

* `GET /api/v1/tv/rename-preview?series_id=N[&season=S]` or `?series_ids=1,2,...` (<= 50)
* `GET /api/v1/{tv|movies}/rename-folder-preview?series_ids=` / `?movie_ids=`
* `GET /api/v1/movies/rename-preview?movie_ids=` (existing)
* `POST /api/v1/rename/commands`, `GET /api/v1/rename/commands[/{id}]`, `POST .../{id}/cancel`.
  Names: `rename_files` (one owner, 1..200 file IDs), `rename_series`, `rename_movie`,
  `rename_series_folder`, `rename_movie_folder`. `expected_naming_revision` fences against
  configuration changes after the preview (409 at admission, `failed/naming_revision_changed`
  at run). One active command per owner (409 `command_conflict`).
* `GET /api/v1/rename/events` lists the durable rename events.

## Execution and recovery

The command runs on the single command worker under the process-wide import/deletion permit
(`import_busy` retries). Per file: re-plan from current facts, refuse on destination/source
problems, journal intent (`rename_items`, state `planned`, with identity and SHA-256 of the media file
and each sidecar), move with `renameat2(RENAME_NOREPLACE)` through descriptor-relative,
no-symlink directory walks (`src/rename/fsops.rs`, built on the recycle-bin/importer
primitives), then commit the new path, journal state, event row and counters in one
transaction. Sidecars (same stem followed by `.`, extensions srt ass ssa sub idx sup vtt nfo xml
jpg jpeg png tbn, not tracked as media) move with the media file. A failure attempts to roll the
whole group back. If rollback cannot restore the layout, the item stays `planned` with
`rollback_incomplete`, remains protected from history pruning, and stops that command attempt.
If a database constraint refuses the new paths, the group is rolled back the same way with
`library_state_conflict`, and the log names the constraint (`event=rename_commit_refused`). Other
storage errors are retried from the journal. A replaced episode file's retired record follows its
series folder. The series preview reports a correctly named file that is missing on disk as
`source_missing`, not as unchanged.
After a crash the journal row's true state is read back from disk: all pairs at source or already
moved roll forward; anomalies attempt rollback and become `rolled_back` only once restoration
succeeds. Recovery runs at worker start and before each command, including terminal predecessors
for the same TV/movie owners. Startup waits at most 45 seconds for rename recovery.
The worker revisits planned rows even if their command has already ended. It tries one row,
gives other work a turn, and continues in ID order. It waits 30 seconds before each new pass.
During these turns each verification read renews the idle deadline. A stalled blocking operation
keeps its filesystem permit until it exits.
Cross-device moves are refused (`EXDEV` -> `cross_device`), never copied. Case-only renames (names
that differ only by case, same directory) have three paths: when no entry answers to the new name it
is an ordinary `RENAME_NOREPLACE` rename; when a distinct entry already has the new spelling it is
refused (`destination_exists`); and when the new spelling resolves to the very same entry (a
case-folding directory) the entry is renamed in two steps through a parked name, because on such a
directory `renameat(old, new)` is a same-inode no-op that returns success without changing the
stored spelling. The parked name `.hrrdarr-case-<dev>-<ino>` (hex, from the journalled identity)
lets journal recovery tell the interrupted state apart: neither spelling resolves, the parked entry
has the recorded identity, and recovery completes it (roll forward) or returns it to the original
spelling (rollback). If the restoring rename itself cannot complete (for example while the
filesystem stays unwritable), the item stays `planned` with `rollback_incomplete` and remains
eligible for automatic reconciliation once the filesystem recovers. A rollback that finds the
original spelling in place flushes the directory before `rolled_back` is recorded. Two distinct
entries sharing an inode remain a conflict. When both path lookups return the recorded identity,
recovery uses the directory entry's exact spelling to distinguish source from destination. Cancel
stops before the next item; finished renames
stay. The worker uses a 45-second idle deadline for rename verification. Reading another
chunk of a file resets that deadline. A single digest still has a 30-minute limit and
a 256 GiB size limit. If the worker stops, a pending blocking read retains the file
permit until it returns. The verifier then stops before reading another chunk.

A run handles at most 1000 items (`bounded`); rerunning continues, since renamed files then
plan as unchanged.

Folder destinations are checked against both declared series and movie paths, including equal
paths and ancestor/descendant overlaps at directory boundaries. An absent destination directory
does not make a declared path available. The commit transaction repeats this check; a newly
claimed destination causes the existing journal recovery path to roll the move back. Equal
numeric movie and series IDs remain distinct owners.

## Historical failed journals (`failed` / `rollback_incomplete`)

Older binaries could settle an unrestorable group as `failed` with `rollback_incomplete` and
count it in `items_failed` while the media sat at its new (or partly moved) path and the
database still named the old path. Current code keeps such an item `planned`, but the historical
rows are not selected by automatic recovery. They stay retained by housekeeping and are repaired
only by an explicit request. Other failed items are refused as `not_legacy`.

The same route accepts older `planned` rows with no error or `rollback_incomplete` when neither
the media nor any sidecar has a recorded proof. A matching device and inode for every entry is
required. Confirm the files before applying recovery. The request records their current contents
and directory identities, which cannot prove what the files contained before the upgrade.
Startup and dry runs never create those proofs. Once recorded, they cannot be replaced by
another recovery request. These rows were never counted as failed, so both actions leave
`items_failed` unchanged.

* `GET /api/v1/rename/legacy-recovery[?media_type=tv|movies&limit=1..25&offset=]` is a read-only
  inventory (one assessment per row, nothing is written).
* `POST /api/v1/rename/legacy-recovery` with `{"dry_run": bool, "item_ids": [1..25 distinct]}`
  assesses the selected rows and, only when `dry_run` is `false` (required, no default), applies the
  admitted ones. An unknown item ID is 404 `rename_item_not_found` before anything is written.
  A five-second HTTP timeout or disconnect can leave an accepted selection running. The server
  keeps file ownership while it verifies the bytes and records the result. Verification progress
  renews a 45-second idle deadline. Check inventory and command details before trying again.
  A process restart interrupts unfinished admission. Already committed decisions survive.

Each assessed item reports its typed owner (`media_type` + `owner_id`; a series and a movie with
the same number stay distinct), the original and new path, the media identity (device/inode),
every sidecar with its identity, the observed `layout` (`at_source`, `moved`, `partial`,
`conflict`, `unreadable`), the owning command's `items_failed`, the `items_failed_delta` the
transition would make, and either an `action` or a `refusal`:

| Layout | Action / outcome |
| --- | --- |
| `moved` or `partial` | `roll_forward`: reopen as `planned` and decrement `items_failed` once for a previously failed item. The worker's existing journal recovery then moves any remaining pair and commits the database path, the rename event and `items_renamed` (or, if that forward move fails and rollback restores the layout, settles `rolled_back` and counts the failure again). |
| `at_source` | `settle_restored`: the original layout is verified intact, so the row becomes `rolled_back` / `legacy_rollback_verified` without any media change. The failure counter stays unchanged. |
| `conflict`, `unreadable` | Refused (`layout_conflict`, `layout_unreadable` with the filesystem code in `layout_error`): an unrelated file at the old name, changed identity, a symlink or an unreadable path. Nothing is written; remove the obstacle and ask again. |

Other refusals: `journal_invalid` (identity or sidecar JSON does not parse), `owner_missing`,
`database_path_changed` (the file/series/movie row no longer names the old path), `owner_busy`
(a queued, running or retrying rename command targets the owner), `unsettled_journal` (another
planned journal overlaps the same file or folder), `counter_inconsistent` (`items_failed` is
already 0 for a failed item that needs its count decremented).

The transition is one Immediate transaction that is repeated against the database facts inside
that transaction. It touches no media; filesystem effects stay with the single command worker
under the import/deletion permit, which finishes reopened journals at its next start or before
the next rename command for the same owner. Because the row can leave the legacy class only once,
rerunning or retrying after an interruption cannot decrement a counter twice, drop a journal or
duplicate an event. A reopened `planned` journal is protected from history pruning like any
current recovery handle; once it settles as `committed` or `rolled_back` it no longer pins its
command and is pruned normally, while unresolved legacy rows still pin theirs.

## OnRename seam

Each committed rename inserts an immutable `rename_events` row (`event_type='rename'`, `kind`
file/folder, domain-typed owner, old/new path, sidecar count, `dispatched_at` NULL) in the same
transaction, then calls observers registered with
`rename::events::register_observer` (trait `RenameObserver`). A consumer reads
`events::pending` and calls `events::mark_dispatched`. No notification delivery exists here.

## Not claimed

* Historical `failed`/`rollback_incomplete` journals are repaired only by the explicit request
  above ([issue #63](https://github.com/Raudbjorn/hrrdarr/issues/63)); nothing reopens them
  automatically. Verified with owned fixture databases and files built to the old on-disk shape;
  a binary from before the fix was not run to produce them, and evidence that older binaries
  already deleted (pruned failed rows) cannot be reconstructed. The command history status of
  an affected command (`failed`/`items_failed`) is not rewritten when its item is recovered; only the
  counters and the journal row change. No production library or case-insensitive filesystem was
  exercised.
* Cross-device refusal is mapped from `EXDEV` and unit-checked by code mapping only; no real
  second filesystem was exercised.
* Case-insensitive behavior was exercised on one real filesystem only: Linux 7.3.0-rc5 tmpfs
  mounted with `casefold`, with `chattr +F` on the library directory, inside a private user and
  mount namespace (`tests/support/with-casefold-dir.sh`; no root, no host mount). The tests
  `real_casefold_*` in `tests/rename_commands.rs` are `#[ignore]`d and fail with `UNSUPPORTED`
  when `HRRDARR_CASEFOLD_DIR` is not provisioned or its capability probe fails (alias lookup
  resolves the same inode, enumeration keeps one spelling, a second spelling cannot be linked).
  They cover forward and reverse case-only file+sidecar and folder renames for TV and movies,
  retries, and journal recovery after the intent, after the filesystem rename, between the two
  steps, and a rollback that starts from a parked entry. ext4/f2fs casefold, vfat/exFAT/NTFS,
  network filesystems, Unicode normalization differences and macOS were not exercised, nor was a
  crash at an arbitrary instruction: interruptions are the on-disk states a crash would leave,
  built by the test, not a killed process.
* Journalled moves are atomic renames, not cross-device copies. Regular media and sidecar
  bytes are checked against recorded digests, and directory generations guard path reuse.
  A planned row without proof cannot authorize a move. Eligible legacy items require
  explicit reauthorization; read-only inventory never grants it.
* Empty source folders are not removed; other tables holding paths under a renamed folder (for
  example scan inventories, historical import destinations) are not rewritten.
* Rename events are not in `/api/v1/history`; the notifications lane consumes the outbox.
* One rename failed once in the browser script on first run and passed on three reruns
  (cause not established; observed-once).
* Source-faithful Sonarr/Radarr runtime equivalence, V3 wire shapes, scene/absolute edge cases
  beyond the renderer's tested grammar, and extra-file tracking tables are not claimed.
* The command pool admits `rename_commands`. Migration files and execution positions depend on
  the validated history lineage; `src/db/mod.rs` defines the accepted prefixes and upgrade paths.
