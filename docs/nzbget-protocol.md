# NZBGet protocol

NZBGet is a Usenet download client for TV and movies. It talks to NZBGet's JSON-RPC API (`POST <endpoint>/jsonrpc`) through the same bounded provider transport as qBittorrent, SABnzbd and Transmission. It shares the Usenet path with SABnzbd: protocol-aware client selection, the durable submission journal, RSS claims, download refresh snapshots, completed-download processing, remote path mapping and import.

Protocol sources: NZBGet's [append](https://nzbget.com/documentation/api/append/) and [editqueue](https://nzbget.com/documentation/api/editqueue/) references, [12.0 RPC contract](https://github.com/nzbget/nzbget/blob/v12.0/XmlRpc.cpp), [queue cleanup](https://github.com/nzbget/nzbget/blob/develop/daemon/queue/QueueEditor.cpp) and [history cleanup](https://github.com/nzbgetcom/nzbget/blob/develop/daemon/queue/HistoryCoordinator.cpp). The fixtures in `tests/providers_suite/nzbget_protocol.rs`, `tests/providers_suite/nzbget_automation.rs` and `frontend/tests/nzbget-provider-browser.mjs` are not live-client evidence.

Requirements: `src/NzbDrone.Core/Download/Clients/Nzbget/` at the [December Sonarr and Radarr pins](parity-ledger.md#december-scope-override). The implementation is independent of both.

## Configuration

`ProviderSettings::Nzbget { endpoint, tv, movies }` configures both domains independently.

- `upload_nzb` is off by default. Enable it for a domain to have hrrdarr fetch and validate each NZB and upload its bytes, rather than give the indexer URL to NZBGet. The NZB must be UTF-8 XML with a file and a nonempty segment, at most 1 MiB. Foreign redirects and invalid documents stop the grab before submission; there is no fallback to URL forwarding.

- `endpoint` is the NZBGet base URL, including any URL base, for example `http://nzbget.example:6789`. The client appends `/jsonrpc`.
- Each scope (`NzbgetScope`) has `category` (1-64 characters, trimmed, no control characters, `,`, `*`, `/`, `\`, `{` or `}`), `recent_priority` and `older_priority` (`very_low`, `low`, `normal`, `high`, `very_high`, `force`, sent as NZBGet's -100, -50, 0, 50, 100, 900), `add_paused` and optional eligibility `tags`. "Recent" uses the same thresholds as SABnzbd.
- TV and movie categories must differ case-insensitively (validation and the unique index `provider_nzbget_categories`).
- Storage: category, priorities and add-paused (`initial_state` `started`/`stopped`) live in `provider_scopes`. That table's existing CHECK limits priority columns to -100..2 and could not be altered without rebuilding the table, so priorities are stored as codes (very_low -100, low -1, normal 0, high 1, very_high 2, force -2) and mapped back by `NzbgetPriority::code`/`stored`. The API never exposes codes.
- Credentials are only `{"kind":"username_password"}` (HTTP basic authentication, NZBGet's ControlUsername/ControlPassword) or none; `api_key` is rejected. The username must not contain `:`. Credentials stay write-only and both values are redacted from projected strings.

## Calls and errors

Each call is `{"jsonrpc":"2.0","method","params","id"}`; a response `id`, when present, must echo the request's. An `error` object is `Rejected` without reflecting its text. HTTP 401/403 is `authentication` (502 from the API), 404 and 5xx are transport failures. Responses are bounded to 8 MiB; NZBGet has no paging, so a queue over 4096 jobs or a history over 8192 entries (or 8 MiB) fails closed rather than truncating.

## Test

`POST /api/v1/providers/{id}/test` and `test-draft`:

1. `version`: the number before the first `-` must be 12 or later (`UnsupportedVersion` otherwise). A `testing-...` build warns `testing_version`.
2. `config`: `KeepHistory` 0 is 422 `nzbget_keep_history_zero` and more than 25000 is `nzbget_keep_history_over_max`; each configured category must exist among `Category<N>.Name` (case-insensitive, N up to 99), else 422 `nzbget_category_missing`. Fewer than 2 days of history warns `short_history_retention`.
3. `status`, `listgroups` and `history` prove the credentials can read jobs within the size bounds.

The result is `NzbgetTest { nzbget_version, domains, warnings }`.

## Status mapping

Queue (`listgroups`, only jobs in this domain's category are returned; other categories still
contribute to queue-time estimates):

- Queue results are filtered to this domain's category, but other queued categories remain in the server-wide ETA calculation.
- Paused: global `DownloadPaused`, `Status` PAUSED, or all remaining bytes paused.
- QUEUED, or DOWNLOADING with no active downloads and bytes remaining: `queued`. DOWNLOADING and FETCHING: `downloading`.
- LOADING_PARS, VERIFYING_SOURCES, VERIFYING_REPAIRED: `downloading` / `verifying`; REPAIRING: `repairing`; UNPACKING: `extracting`; MOVING: `moving`; PP_QUEUED, RENAMING, POST_UNPACK_RENAMING, POST_DOWNLOAD_RENAMING, EXECUTING_SCRIPT, PP_FINISHED: `post_processing`. Any other status is `unknown`.
- ETA is the unpaused bytes of every group ahead in server queue order, including other categories, plus this job's, divided by `DownloadRate`; none when paused, when the rate is 0 or beyond a year. Sizes combine `...Lo`/`...Hi` into 64 bits (MB fields are a fallback). A URL still being fetched is shown as "(fetching NZB)", never as the locator.

History (`history`, category-filtered, `Kind` DUP records skipped):

- URL-kind history items never produced a downloadable NZB, so they are never importable. `UrlStatus` FAILURE (the URL fetch failed) and SCAN_FAILURE (fetched, but the file is not a proper NZB, usually an HTML error page) are `failed`; SCAN_SKIPPED (fetched, but the file was not an NZB and the scanner skipped it) is `warning`.
- A user deletion (`DeleteStatus` MANUAL) is omitted unless `MarkStatus` is BAD, which is `failed`.
- Otherwise the detail statuses are graded as NZBGet itself grades them (`NzbInfo::MakeTextStatus`), most severe first: `failed` for `ParStatus` FAILURE, `UnpackStatus` FAILURE, `MoveStatus` FAILURE, `MarkStatus` BAD or `DeleteStatus` HEALTH, DUPE, SCAN, COPY or BAD; `warning` for `ParStatus` MANUAL (damaged) or REPAIR_POSSIBLE (repairable), `UnpackStatus` SPACE (diagnostic `disk_full`) or PASSWORD (encrypted), `ScriptStatus` FAILURE (only the post-processing script failed) or another `DeleteStatus`; else `completed`. This differs from the references in that a later warning cannot hide an earlier failure and that the individual values carry NZBGet's own severities. Entries with no detail fields use the combined `Status` (`SUCCESS/...`, `WARNING/...`, `FAILURE/...`, `DELETED/...`).
- Only `completed` is importable. The output folder is `FinalDir` (else `DestDir`), widened to a folder named after the job, and goes through the shared remote path mapping and directory listing as for SABnzbd.

Remote identity is the SHA-1 of `nzbget-nzb:<NZBID>`; the NZBID is the same in queue and history.

## Submission identity and idempotency

`prepare` derives a deterministic token from provider, settings fingerprint, typed target and release URL (no network I/O) and names the job `<release title>.hrrdarr-<token>`. Submission:

1. Verify version, then that the category exists (an unknown category would land in the default destination).
2. Search queue and history for the token. Present in this domain: `AlreadyPresent`; present in another category: `ScopeConflict`. On version 12 a separate URL queue can still be fetching the NZB. A matching pending URL blocks a second submission but its provisional ID cannot confirm the download.
3. From version 13, `append` receives a filename, either the original URL or base64-encoded NZB bytes, the category, priority, add-to-top disabled, add-paused setting and duplicate options. Version 12 uses `appendurl` for URLs and `append` for bytes, with the payload after category, priority and add-to-top. `FORCE` disables NZBGet's own duplicate handling; hrrdarr checks the token.
4. A nonpositive result or false is a refusal. Success requires the exact marker and category in queue or history, plus the returned NZBID from version 13 onward. A version 12 boolean alone is not an identity. Missing or contradictory confirmation leaves the mutation uncertain and never triggers a second append.

Reconciliation searches by token and never resubmits; as for the other clients a lost response whose job is found becomes `observed` and is imported (see [receipt recovery](rss.md)), and repeated RSS for the release does not add it again.

## Controls

Queue actions require a current receipt, matching provider revision and refresh command. The adapter resolves one job by NZBID and category across both lists, edits it once, then checks both lists again. Version 12 edits use the queue `LastID` or history `ID`, not the receipt's NZBID. Before version 18 the request includes the legacy offset. A client-wide pause is not confirmation of an individual pause.

- Active jobs: `GroupPause`, `GroupResume` and protocol-level `GroupMoveTop`/`GroupMoveBottom`. Only an explicit request to delete data permits `GroupFinalDelete`. **Keep files is not available in the active queue**: `GroupDelete` also cleans up data, even though it keeps a history record.
- Imported jobs: **Remove and keep files** hides the completed job using `HistoryDelete`. It does not remove the imported library file. Deleting a completed download's files is unsupported.
- Failed jobs: `HistoryDelete` can clean up a failed download's directory. A delete request requires a confirmed PAR or unpack failure, disk cleanup enabled and a job-specific destination under the configured category root. An ambiguous path, conflicting final directory or a keep-files request is refused.
- Imported categories, seeding and per-file priorities do not apply. A missing acknowledgement or failed readback is not success. A confirmed removal verifies the client's job listing, not the remote filesystem.

## Protocol routing

Migration 0064 registers `nzbget | download_client | usenet` and replaces the scope shape, options and client-options triggers with an NZBGet branch. Newznab indexers may bind to it; Torznab indexers are rejected with `protocol_mismatch`. Default selection, RSS/search dispatch, refresh schedules, Activity, completed-download processing and the download-root/path health checks treat it like SABnzbd.

## Not claimed

- Live NZBGet compatibility was not exercised. Every observation comes from owned mocks written from the API reference on 127.0.0.1; no installed or default-port (6789) NZBGet was contacted.
- URL submission requires a stable NZBID and marker. A still-fetching URL with no matching marker cannot confirm a receipt. Versions before 12 are refused.
- Large histories (over 8 MiB or 8192 entries) fail refresh closed; there is no paging in NZBGet.
- Failed-download replacement searches are separate from NZBGet's `HistoryRedownload` command.
