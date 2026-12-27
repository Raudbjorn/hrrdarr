# SABnzbd protocol

This provider is a usenet download client for TV and movies. It talks to the SABnzbd JSON API over HTTP polling, through the same bounded provider transport as qBittorrent.

Protocol sources: [SABnzbd's API](https://github.com/sabnzbd/sabnzbd/blob/develop/sabnzbd/api.py) and its [4.5 reference](https://sabnzbd.org/wiki/configuration/4.5/api). The fixtures in `tests/providers_suite/sabnzbd_protocol.rs` and `tests/providers_suite/sabnzbd_automation.rs` use owned loopback servers, not a live installation.

Requirements: `src/NzbDrone.Core/Download/Clients/Sabnzbd/` at the [December Sonarr and Radarr pins](parity-ledger.md#december-scope-override), plus `RemoteEpisode.IsRecentEpisode` and `MovieMetadata.IsRecentMovie`. The implementation is independent of both.

## Configuration

- `endpoint` is the base URL, including scheme, host, port and any URL base (for example `http://host:8080/sabnzbd`). The client adds `/api` to it.
- Each scope has:
  - `category`: required. It must be 1–64 bytes and trimmed, must not be `*`, and must not contain control characters or any of `, * / \ { }`.
  - `recent_priority` and `older_priority`: one of `default` (-100), `paused` (-2), `low` (-1), `normal` (0), `high` (1) or `force` (2).
  - `upload_nzb`: off by default. Enable it to send the NZB itself, not the indexer's private download URL, to SABnzbd.
  - `tags`: optional eligibility tags, with the same semantics as qBittorrent.
- TV and movie categories must differ, compared case-insensitively. SABnzbd compares categories case-insensitively, so a shared category would let either domain see the other's jobs.
- Use the full API key, not the NZB-only key, or username/password if your server supports that login. The key uses the `apikey` query parameter. The alternative sends `ma_username` and `ma_password` as POST form fields, including on uploads, not as Basic auth or in the URL. Credentials are encrypted, write-only and redacted from displayed names. A server requiring an API key will reject the alternative; no fallback or credential discovery is attempted.
- "Recent" means one of:
  - an episode that aired within 14 days;
  - a movie with a physical or digital release within 21 days;
  - a movie that reached cinemas within 120 days.

  These thresholds are from the requirement references, not from the SABnzbd API.

## Test

`POST /api/v1/providers/{id}/test` and `test-draft` run these steps in order:

1. `version`. This call is unauthenticated. Releases older than 3.x are unsupported. A `develop` build is accepted with the `develop_version` warning.
2. `get_config`.
3. For each configured scope:
   - The category must exist. Otherwise the test fails with 422 `sabnzbd_category_missing`.
   - The category folder must not end in `*`, which disables job folders. Otherwise 422 `sabnzbd_job_folders_disabled`.
   - No TV, movie or date sorting, legacy (`misc.enable_*_sorting`) or 4.x `sorters`, may apply to the category. An empty category list counts as all categories. Otherwise 422 `sabnzbd_sorting_enabled`.
4. A scoped `queue` read, to prove that the key can read jobs.
5. History retention that may delete completed jobs within 14 days adds the `removes_completed_downloads` warning.

A wrong or missing key returns HTTP 502 with error code `authentication`, the same as other providers, and is stored as the failed observation. The client recognizes a wrong key from the plain-text `error: API Key Incorrect/Required` reply or from `{"status":false,"error":…}`.

## Submission identity and idempotency

SABnzbd assigns `nzo_id` at submission, so a lost response leaves no identifier to reconcile with. Preparation therefore derives a deterministic 40-hex token. The token is the first 40 hex characters of a SHA-256 over the provider UUID, the settings fingerprint (tags excluded), the typed `MediaTarget` and the NZB URL.

- The token is the journaled submission hash and the `rss_hash_claims` key.
- The job is submitted as `nzbname = "<sanitized title ≤180 B>.hrrdarr-<token>"`.
- The marker is removed from projected job names. It does remain in SABnzbd's on-disk job folder, and therefore in `original_file_path`.
- The remote identity is `sha1("sabnzbd-nzo:" + nzo_id)`, a fixed 40-hex value stored as `observed_hash`. The raw `nzo_id` is never stored.

Submission runs these steps in order:

1. `version`.
2. `get_cats`. The category must exist, or the error is `UnsupportedFeature`. No category is ever created, and a job is never sent to Default.
3. A marker lookup across queue and history. A match returns `AlreadyPresent`.
4. With URL submission, `addurl` passes the locator as `name`. With `upload_nzb`, hrrdarr fetches the signed locator without SAB credentials, validates up to 1 MiB of UTF-8 XML containing an NZB file and nonempty segment, and sends `addfile` with the `name` multipart file (`application/x-nzb`). Both forms supply `nzbname`, `cat` and `priority`. A failed fetch or validation stops before dispatch; no URL fallback occurs.
5. Exactly one `nzo_id` is required. Its queue or history entry must show both the configured category and exact marker.

Any failure after dispatch is `MutationUnknown`, except a definite authentication failure. It is never retried automatically. Reconciliation searches by marker. If the job turns up in the other domain's category, that is `ScopeConflict`, never "absent". Because the durable journal does not allow `reconciling → observed`, a lost response whose job is later found becomes `needs_attention` / `presence_unconfirmed`, and is not resubmitted.

## Refresh and completed handoff

- The client reads `queue` and `history` filtered by `cat`, each limited to 500 slots. A full queue page fails closed with `ResponseTooLarge`. Only the 500 most recent history entries in each category are observed, and older history is invisible. A slot whose category differs from the filter is `ScopeConflict`.
- Queue status mapping:
  - A global pause, unless the job's priority is Force, or a job's own `Paused` status gives `paused`.
  - `queued`, `grabbing` and `propagating` give `queued`.
  - `downloading`, `fetching`, `checking` and `quickcheck` give `downloading`.
  - `verifying`, `repairing`, `extracting`, `moving` and `running` give `downloading` with the matching diagnostic.
  - Anything else gives `unknown`.
- History status mapping:
  - `Completed` gives `completed`.
  - `Failed` with the exact message "Unpacking failed, write error or disk is full?" gives `warning` / `disk_full`. Other failures give `failed`.
  - Post-processing states give `downloading`.
  - `Deleted` is skipped.
- A job that appears in both queue and history while it moves between them is reported once, from the queue.
- Names that look like URLs, which SABnzbd shows while it fetches an NZB and may carry an indexer key, are projected as `(fetching NZB)`.
- The output of a completed job is its history `storage` path, widened to the enclosing folder named after the job. Only rooted POSIX, UNC or drive paths are accepted.
- SABnzbd does not list the files of completed jobs, so the output must be readable here: through a remote path mapping for the endpoint host, or at the same path when no mapping matches. Otherwise processing is blocked with `path_mapping_missing` (health `hc021_mapping_missing`). The mapped local output is enumerated on a blocking thread, bounded to 2048 files and depth 6, with symlinks and special files skipped. CDH/import then proceeds as for qBittorrent, for both domains.
- The health and status snapshot uses `misc.complete_dir`, falling back to `fullstatus.completedir` when the configured value is relative, joined with the category folder.

## Controls

Actions require an owned, current receipt. The adapter resolves one ID, checks it across categories, sends one command and verifies the result with a fresh queue and history read. Bulk selectors and comma-separated IDs are refused. A global pause does not confirm an individual pause. Missing acknowledgements or uncertain readbacks do not trigger automatic retries.

- Active queue: pause/resume or protocol-level single-job removal, explicitly setting `del_files` to keep or delete incomplete data.
- Imported completion: **Remove and keep files** archives the history entry (`archive=1`, `del_files=0`). `del_files` only targets incomplete data, so deletion of completed output is not offered.
- Failed history: remove the entry permanently (`archive=0`), with or without deleting incomplete data. In-progress post-processing is not treated as completed or failed history.
- A confirmed removal verifies the job listing, not the remote filesystem. There is no seeding or imported category for Usenet.

## Protocol routing

Migration 0059 adds `provider_implementations(implementation, kind, protocol)`, a write-once table:

| Implementation | Kind | Protocol |
| --- | --- | --- |
| torznab | indexer | torrent |
| newznab | indexer | usenet |
| qbittorrent | download_client | torrent |
| sabnzbd | download_client | usenet |

`providers.implementation` now references this table. Every trigger or view that previously named qBittorrent now selects `kind='download_client'` from it.

A grab or binding must use a client of the indexer's protocol:

- RSS and search admission triggers, `/api/v1/rss/commands`, `/api/v1/search/commands` and the RSS schedules reject an explicit mismatch with 409 `protocol_mismatch`.
- An indexer's stored client preference for the other protocol is kept rather than erased, like a disabled client preference. The `IndexerDownloadClient` health check, like the references', checks only presence and enablement, so it does not report the mismatch. Default selection rejects it at dispatch. Durable candidate error codes are a closed vocabulary, so the stored code is `unsupported_target`.
- Default selection considers only clients of the matching protocol.

To add a client:

1. Insert a registry row.
2. Replace the `provider_scope_shape_*` and options triggers.
3. Add a `ProviderSettings` variant and the dispatch arms in `providers::download` and `RefreshClient`.

No table rebuild is needed.

## Not supported

- The `files` endpoint, imported categories and deletion of completed output.
- Live SABnzbd compatibility, including whether a particular installation accepts username/password API login, was not exercised.
