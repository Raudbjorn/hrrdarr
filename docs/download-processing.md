# Owned completed-download processing

Completed Download Handling defaults on per media domain and provisions persisted processing authority plus a 60-second inherited refresh schedule for each enabled qBittorrent scope. The domain master switch gates every per-client override. Existing explicit disabled policies/schedules stay disabled on upgrade; historical absent schedules inherit the new default because a prior deletion cannot be distinguished from never configuring one. New schedule deletions retain suppression so reconciliation cannot recreate them. See [backend settings contract](completed-download-handling.md).

`GET/PUT /api/v1/download-processing/policies/{provider_id}/{media_type}` retains revision compare-and-swap and an explicit transfer mode; `/inherit` resets the override. Both PUT bodies require `revision` (required-nullable: `null` only when no policy is stored); omitting it is a 400, not a null compare-and-swap. `desired_enabled` is read from `cdh_scope_authority`, so a disabled provider or master-off reads false. Read the current revision after provider creation. This workflow never removes client downloads or changes their category.

`mode_override` is the transfer saved for this client: `copy`, `hardlink`, `move` or `null`. `mode` is the one in effect. In both PUT bodies `mode` is required-nullable, and `null` follows the default: a torrent is hardlinked, or copied when `use_hardlinks` is off in the [import policy](import-policy.md), and the download of a Usenet client is moved. A Usenet watch folder follows the rule for torrents, because another program owns its files. Only a Usenet client accepts `move`, because moving a torrent's files stops it from seeding; others get `400 move_requires_usenet`. A hardlink is tried once before the import is recorded. If the filesystem refuses it, the file is copied. By default, a move applies only to files of the job folder that hrrdarr named for this download (`<title>.hrrdarr-<token>`; Download Station uses the token alone). Files anywhere else are copied, because the client reports the path. A saved `move` applies to every path. A move becomes a copy when the source folder is not writable, or is sticky and the file belongs to another user. `import_mode` on a processing record is the transfer that was used. A move removes the source only after the library is committed, and an interrupted move resumes from its journal. Season packs follow the same rules through their scan, file by file. On upgrade, a mode someone saved is kept. An inherited policy with `copy` cannot always be told apart from the old built-in default. A torrent client then follows the new default. A Usenet client does so only if its policy was never changed; otherwise it keeps `copy`, so an upgrade does not start removing files that someone chose to keep.

Within each client and domain, a refresh records failures before queuing completions in the same transaction. Only completions matching a trusted receipt's client UUID, tracking revision, domain and remote download ID can enter automatic processing. A later completed status cannot revive a failed receipt. Unassociated, pre-existing and uncertain submissions cannot import. `POST /api/v1/download-processing` admits up to 100 unique receipt UUIDs atomically. It accepts the captured provider revision, domain and receipt IDs; repeated requests retain the same receipt and operation.

Bulk client edits reconcile all saved scopes in the same transaction, including inherited, explicit and suppressed schedules. Queue reports a schedule stopped by a provider change. Migration 0181 requests startup reconciliation for schedules carrying that error.

A bulk eligibility-tag edit still increments the provider revision for concurrent editors. For receipts already observed at the time of each edit, a contiguous run of tag-only bulk edits preserves tracking across those revisions. The original submission and attempt revisions remain unchanged. Any intervening non-tag save ends that continuity. Prior edits cannot be inferred from an old database. Already queued imports remain subject to their captured policy revision.

The shared worker obtains fresh scoped torrent details and validates selected completed files. A filename must match the receipt's current singleton episode or movie title/year and pass the current quality profile, size and upgrade rules. Multiple acceptable files are an explicit ambiguity, not an instruction to choose the largest. This applies to receipts for one episode or movie. This is filename and file-identity assessment, not codec or media-content probing.

A receipt for several episodes, a season pack or a double episode, is handed to a tracked [downloaded-folder scan](downloaded-scan.md#tracked-requests). The scan imports each file on its own and settles the receipt: `imported` once every linked episode has its file, otherwise `blocked` with `import_failed` and `downloaded_scan_incomplete`. Its children say what happened to each file. Turning off completed-download handling for the client or the media type cancels the scan before its next file. So does any change of the remote path mappings for the client's host, because its path can then lead to another folder. A SABnzbd or NZBGet folder is scanned whole only if it is named after the job. In any other folder, loose files are not imported (`download_without_folder`). The scan uses the transfer in effect for the client: it moves a Usenet pack and hardlinks a torrent's files by default. A file that cannot be linked, or cannot be removed from its folder, is copied. It reads only what belongs to the download: a Usenet job folder, a watch folder, or the single top-level file or folder of a torrent. Other downloads can keep files in a torrent's folder, so the scan stores the selected video files the client listed and rejects any other as `not_in_download`. A torrent with several loose files stops with `download_without_folder`, and one with an unselected, unfinished video file with `download_partly_selected`. Both are `unsupported_download`. If a scan ends before it captures the receipt, the receipt is blocked with the scan's error code.

Before a replacement is journaled, singleton and downloaded-scan admission verify each original file. Each chunk read renews the worker's 45-second idle deadline. The 30-minute and 256 GiB limits still apply to each digest. An interrupted verifier stops at the next read.

When a title's own folder does not exist, the import creates it below the configured root folder that contains it. Downloaded-folder scans do the same. The root folder is never created. If it is missing, or is empty while the library has recorded files under it (an unmounted disk), the import stops with `hc021_root_missing_prepare`. A title outside every configured root also keeps that refusal. A later failure of the same import leaves the empty folder in place.

A matching host/domain path mapping translates every source. Without one, a loopback client can use an existing local path. Other hosts and missing local paths block with `path_mapping_missing`. The final transaction checks that the same mapping, or still none, applies. The validated basename is preserved under the target library root; unsupported destination collisions fail visibly. The importer rechecks current target, root, profile, policy and mapping before creating one durable operation and immutable receipt link. Network reads and file transfers occur outside database transactions. Cancellation is permitted only before this link exists.

`GET /api/v1/download-processing` supports provider/domain/status/receipt filters, a maximum 100-row page and offset 10000. Detail and cancellation use the receipt UUID. Rows expose typed targets, preflight round and lifetime attempts, static errors/reasons, operation phase and retained original-file recovery state. Requests have a five-second deadline and bounded bodies/responses. A timed-out write has an uncertain outcome: read the receipt before retrying.

Preflight and transient preparation failures share a three-attempt limit per authorized round. A retryable failure before linking waits two seconds, then four. The worker rechecks authorization and path mappings; it never adds the download again. Explicit retry of an unlinked blocked/cancelled row resets only the round count, preserving lifetime attempts. Interrupted linked imports always retain their operation identity. Long transfers run under the existing import lease and consume no additional preflight attempts. A durable import failure parks the row. Explicit resume records `resume_requested`; after acquiring the lease the importer atomically consumes it and clears the prior errors before starting. Duplicate requests while healthy work is active do not grant a later retry. Linked recovery remains possible after automation is disabled or provider configuration changes.

Startup and each worker turn recover at most 16 interrupted checks per processing recovery transaction. The ready index selects checks in retry order. Each recovered check leaves that state, so another restart can continue with the remaining checks. Queued receipts wait for their normal due time and scheduling turn. The worker revalidates authority before spending an attempt. A disabled or changed provider or policy parks the selected queued receipt as `processing_disabled` and may park adjacent due receipts in the same transaction, up to 16 total. Authorized queued work retains its counters and scheduling position. Scan reservations remain with their owning scan. Recovery of interrupted checks preserves the distinction between `provider_changed` and `processing_disabled`.

Replacement stages a fresh destination, commits association, quality facts and history atomically, then retains the old bytes as a recovery artifact (or retains a still-shared TV file). With a recycle bin configured, the artifact then moves into the bin before the import completes; `recycle_state` reports `complete` or `retained` ([recycle bin upgrades](recycle-bin.md#upgrades)). Processing becomes imported only after that operation completes. A completed linked history releases the target for a later valid upgrade; original hash claims and submission receipts remain retained. Native unified History records import facts, not a fabricated client removal or seeding-complete event.

A tracked scan also releases a target when its complete coverage credits every member to a completed import. A terminal scan status alone is insufficient. A different release must still satisfy upgrade policy and own a distinct hash.

Full completed-download handling remains partial: other clients, advanced numbering, comprehensive naming, failed-download replacement/blocklisting, client removal and all upstream monitoring behaviors remain required. The deprecated upstream check-finished command and monitored-processing inventory are requirements references, not claims of runtime parity.

See [manual import recovery](manual-import.md) for descriptor checks, the failed-operation latch, retained artifacts and the explicit recovery limitation around interruption before a retirement-directory checkpoint.

## Focused evidence

`tests/download_processing.rs` uses owned metadata/indexer/qBittorrent HTTP fixtures and scratch media. Real metadata Add creates equal numeric TV/movie IDs; RSS produces trusted receipts, completed refresh admits them, and copy/hardlink imports produce native history. The fixture exhausts exactly three transient detail-read failures without an import intent, then rejects wrong episode/year and multiple eligible files before intent, retains lifetime attempt counts across explicit retries, and ignores sample files. It follows both actual RSS upgrades through a late history-commit failure, parks both at publication, disables processing policies, shuts down the worker/API and releases all database handles before reopening. Explicit recovery retains the same operation IDs. It then fails retirement checkpoint persistence after the originals have been renamed, reopens both committed operations and resumes their existing cleanup. These are controlled checkpoint failures and orderly backend restarts, not abrupt process termination or power-loss tests. Assertions cover original association/bytes on failure, retained recovery bytes after success, hardlink inode identity, stable movie file ID, immutable hash claims and reopening the database without a second submission or import fact.

`search::downloaded::tests::downloaded_files_require_exact_target_quality_and_size` covers exact filename targeting, sample rejection, profile allow-list, size bounds, basename extraction and existing cutoff files. The existing release decision suite checks that the extracted shared quality evaluator retains its prior search behavior. These fixtures do not establish real-client compatibility, media codec validation, every filesystem or failure timing, or full automation parity.

Revision evidence is distinct from the settings revision counter. Newly parsed release observations store `{version, real, is_repack}` with their parser version. A marked downloaded filename must agree with that observation, including repack identity. An unmarked filename can inherit a frozen release observation because renaming may remove markers. Historical receipts without revision observations stay unknown; their titles are never reparsed to fabricate baseline facts. An unmarked file with such a receipt is blocked with `revision_unknown` before an owned journal is created. A retry requires independently observed revision evidence, such as an actual marked filename.

New owned provenance records the release/filename reconciliation and actual revision. Existing owned journals keep their validated factual revision; newly recognized contradictory filename markers stop uncommitted recovery without rewriting receipts, facts or sources. Current policy is rechecked before publication/commit using the durable RSS versus user-search origin. The explicit-search proper-age exception does not exempt repack group or anime group requirements. Completed retirement is not rejudged.

Explicit manual mapping retains its override semantics. Recognized filename revision markers are recorded; unmarked filenames remain unknown rather than acquiring an invented baseline. Existing snapshot null revisions likewise remain unknown. Factual revision drives Quality Full naming, while Quality Title remains the configured quality name.

## Failed downloads

SABnzbd and NZBGet report failures themselves. A torrent client never does: an error or a stalled torrent can still recover, so a torrent only counts as failed when you mark it.

In Providers, select a saved SABnzbd, NZBGet or torrent client. Each configured TV or movie scope has separate controls for blocking the failed title and automatically searching for an alternative. Both are on until you turn them off, and a saved choice survives later edits to the client. Enable observation or run a refresh to collect history.

Use `GET` and `PUT /api/v1/download-processing/failure-policies/{provider_id}/{media_type}` with `tv` or `movies`. Send the complete GET representation with the desired `retry` and `blocklist` booleans. Both `provider_revision` and the nullable policy `revision` must still match. A conflict requires a fresh read. Changes apply to future failures and invalidate outstanding search permission. `GET /api/v1/download-processing/failures/{provider_id}/{media_type}?offset=0` returns up to 25 failures per page with a typed target, receipt, title, timestamp, blocklist action and replacement admission state.

NZBGet requires consistent bad-release evidence from PAR, unpack, bad-mark or health history. Client-side fetch, script, disk and move errors, ordinary user deletions, ambiguous details and unknown summaries cannot request another download.

A successful refresh records terminal failed history only for a uniquely observed, unprocessed job on the same client and media scope. Paused jobs, disk-full warnings, unknown statuses, missing observations, timeouts and uncertain submissions cannot start replacement. The receipt itself remains observed. The separate failure row records the failure, title block and search intent atomically. A confirmed failure releases its episodes or movie at once, whatever the settings, so RSS and searches can take a different release. Admission creates one background search against the original indexer and client. The search still applies monitoring, availability, delay and quality rules. Admission does not establish that a candidate was found or downloaded. Even after a command is pruned its receipt cannot enqueue another replacement.

A one-way digest of the indexer GUID or locator excludes the same release across search request IDs. Earlier search receipts lacking this identity skip replacement. Blocking under a saved failure policy also rejects an exact title from other indexers for that library owner. A client without a saved policy blocks the title only at the indexer that supplied it, so that one indexer cannot suppress the releases of another. These native failure records are independent of imported snapshot blocklists. Clearing the blocklist, or removing a failed release from it, allows that release again. When the same release is grabbed again, its job passes to the new receipt; while the client still lists the old job, the grab is refused with `hash_conflict`. No external removal, file deletion or other client implementation is authorized by these controls.

### Manually reporting a bad download

In Client downloads, **Mark failed** appears for a completed SABnzbd or NZBGet job and for a torrent in any state, only while the receipt has no processing record or scan reservation. Review the current title block and replacement settings in the confirmation. The action permanently prevents normal import from that receipt and leaves the client job and its files in place. The failed receipt no longer reserves the target, also when automatic replacement is off.

`POST /api/v1/queue/mark-failed` requires the receipt ID, client ID and revision, media type, typed target, current queue snapshot command ID, nullable failure policy revision and explicit confirmation. A stale command, policy or provider, different target, ambiguous observation, active import, reserved scan or repeated submission cannot create a failure. Success returns the receipt ID. The provider history distinguishes manual reports from client-reported failures. Both use the same transactional failure record and replacement path.

### Recovering a reserved target

An episode or movie gets at most five automatic replacements from one indexer within 24 hours, so that an indexer offering only broken releases cannot use up the connection or the account. After a sixth failure in that time, the replacement is recorded as skipped and RSS refuses that indexer's releases for it with `failed_download_limit`. Other indexers keep their own limit. RSS and replacement searches also refuse a season pack when any episode it covers has reached the limit. Failures that a user already chose to retry or release do not count, and a user can still search and grab, also with **Grab now** on a delayed release.

A failed season pack gets one replacement search for each monitored episode it covers, up to 100. Episodes that are not monitored or have reached the limit are left out. The failure history links the first of these searches.

For a disabled or skipped replacement, open the saved client's failure history. **Search for replacement** requests one background search for a monitored and available target on the original indexer and client. Activity offers the same button on the failed row. The search preserves the failed release exclusion, existing title block, client job and files. It does not change the automatic settings.

`POST /api/v1/queue/recover-failure` accepts an `action` of `retry` or `release` (`release` only records the choice, because a failure already frees the target) and a confirmed `receipt` with the same fields as mark-failed. Use the latest `snapshot_command_id` as `receipt.command_id`. The current observation must still show the terminal client failure or manually rejected completion. A missing or ambiguous job, changed client or policy revision, stale snapshot, unknown release identity or competing claim prevents recovery. The operation and its optional search commit together. Repeat submissions return a conflict. Read the saved action, timestamp and optional command ID in failure history after an uncertain response.

## Getting the same release again

After a TV or movie import finishes, deleting all its library files lets you grab the same release again. For a season pack, deleting just one of several files does not release the download. If qBittorrent still lists the torrent, hrrdarr does not add a duplicate. Open the new receipt and choose to adopt the existing download if it is yours.

## Removing a download

Activity offers **Remove and keep files** and **Remove and delete files** for a tracked job until its import starts, and again after it is imported or has failed. What is offered depends on the client: Aria2, Download Station and rTorrent never delete files, and NZBGet drops a queued job only together with its files.

Removing a job before its import gives up that download:

- Its episode or movie can be downloaded again. The receipt can no longer be imported.
- **Block this release** adds it to the [blocklist](blocklist.md). Without it, searches may take the same release again.
- **Search for another release** starts one background search with the same indexer and client. It is skipped when the title is not monitored or not available, or when the indexer changed.
- History shows it with the failed downloads.

A season pack can be removed as well when its folder scan is over but not every episode was imported. Imported episodes stay in the library, and the others can be downloaded again. The same happens when the pack disappears from its client, when the client is deleted, or when you import the remaining episodes by hand.

An action works on the newest listing of the client. If a refresh arrives while you confirm, the action still goes out when the job is there and still allows it. Otherwise nothing is sent, and the row says so until you dismiss it.

These effects apply once the client confirms the removal. If its answer is lost, they apply when the next refresh no longer lists the job. The API is `POST /api/v1/queue/{receipt}/control` with `action` and the optional `blocklist` and `search`.

### Jobs deleted in the client

A tracked job that was deleted in the client, or lost with its history, stops holding its episode or movie when three refreshes in a row no longer list it and ten minutes have passed. Failed refreshes do not count. The failure history shows it as **No longer in the client**. The release is not blocked, and no search starts.

This also applies when the import was refused before it started. A job whose import has started keeps its title. SABnzbd reports only its 500 newest history entries for a category, and NZBVortex is asked for its 30 newest finished jobs, so nothing is released while that page is full.

### Editing or deleting a client

Downloads stay tracked when their client is edited. An import that the edit interrupts continues after the next refresh. After a new address or category, jobs that the client no longer lists are treated as deleted (above). A Usenet client numbers its own jobs, so a new address releases all its waiting downloads at once, and jobs on the new server are never taken for earlier ones. Deleting a client does the same. Imports that have started go on.

`GET /api/v1/providers/{id}/waiting-downloads` returns the `count` of downloads that hold a title and are not being imported. Providers shows it before saving a new address or category, and before deleting.

### Downloads that the import refuses

A finished download that cannot be imported stays in the client, and its row in Queue lists the reasons. You can:

- **Retry import** after correcting the cause.
- **Import anyway** when the profile refuses the file: its quality, language, format score, or that it does not improve on the existing file. The choice is kept for this download and shown on its receipt. The file must still belong to the title, and all file checks apply.
- **Remove** it, optionally blocking the release or searching for another one, as above.
- Import the file yourself, with Manual import or a folder scan. When every episode of the download, or its movie, was imported from a file or folder with the name of the download, the next refresh releases it and Queue shows it as imported. A file that you renamed first is not recognised.

The size limits of a profile apply when a release is chosen, not when it is imported, because the announced size often differs from that of the file. Manual import and folder scans don't check them either.

### From Sonarr and Radarr clients

`DELETE /api/v3/queue/{id}` and `DELETE /api/v3/queue/bulk` do the same for tools such as Decluttarr and Cleanuparr:

| Parameter | Effect |
| --- | --- |
| `removeFromClient` | On unless it is `false`. Removes the job and its files, or only the job when the client cannot delete files. `false` leaves it in the client and, without another action, ignores it in the queue. |
| `blocklist=true` | Blocks the release and searches for another one. |
| `skipRedownload=true` | Blocks the release without that search. |
| `changeCategory=true` | With `removeFromClient=false`, moves the job to the configured post-import category. Returns 400 if none is configured. Otherwise removal takes priority. |

The request succeeds once the action is saved. Removed jobs disappear on refresh. You can remove an unrelated job from a client listing, but cannot block it without a matching release. A release whose import has started cannot be blocked. A refused download leaves the whole bulk request undone. Blocking a pending release cancels it before submission without starting another search.
