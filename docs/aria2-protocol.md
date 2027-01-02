# Aria2 protocol

Aria2 is a torrent download client for TV and movies. It talks to the JSON-RPC endpoint (`<endpoint>`, typically `http://host:6800/jsonrpc`) through the same bounded provider transport as the other clients, as the fourth wire on the shared label-torrent engine described in [deluge-protocol.md](deluge-protocol.md) (`src/providers/label_client.rs`; this wire is `src/providers/label_client/aria2.rs`).

Protocol source: aria2's published RPC manual (`aria2.getVersion`, `getGlobalOption`, `tellActive|tellWaiting|tellStopped|tellStatus`, `addUri`, `addTorrent`, `pause`, `unpause`, `remove`, `removeDownloadResult`, `changePosition`, the `token:<secret>` leading parameter and string-typed numbers). The mocks in `tests/providers_suite/aria2_protocol.rs`, `tests/providers_suite/aria2_automation.rs` and `frontend/tests/aria2-provider-browser.mjs` are written from that description. None of this is evidence from a live-client run.

Requirements: `src/NzbDrone.Core/Download/Clients/Aria2/` in Sonarr `5c6c271fdabaf3f6dda17511672f1f2ad7596ec5` and Radarr `6aaf5d3880c5a8bf090c00e437ac3b313c8f2425`. The implementation is independent of both.

## Configuration

`ProviderSettings::Aria2 { endpoint, tv, movies }`, stored by migration file 0072 (registry row only; the scope triggers and unique label index came with 0069, and 0075 reinstalls the trigger set with every lane's implementations).

- `endpoint` is the full JSON-RPC URL; nothing is appended.
- Each scope is the shared `TorrentLabelScope`. aria2 has no labels, so `category` names a subfolder of aria2's own download directory (1-64 of lowercase letters, digits, `.`, `_`, `-`; the complete names `.` and `..` are forbidden; TV and movie values must differ), and an optional `directory` overrides that path with an explicit non-overlapping remote directory. Migration file 0076 adds the directory-component guard for Aria2 and Download Station. `recent_priority`/`older_priority` (`first` moves a new download to the queue front), `add_paused` and `tags` behave as for the other clients.
- Credentials are optional and are only `{"kind":"api_key"}`, the RPC secret sent as the leading `token:<secret>` parameter. `username_password` is rejected. The secret is redacted from projected strings.

Before upgrading to migration file 0076, correct any existing Aria2 or Download Station category equal to `.` or `..` using the previous version. The migration refuses those unsafe values transactionally and retains the pre-upgrade backup; it does not choose a replacement directory or leave an invalid provider inaccessible in the new API.

## Ownership

A domain lists only BitTorrent downloads directly under `<aria2 default dir>/<label>` (`aria2.getGlobalOption`). HTTP/FTP jobs, removed results and replaced metadata stubs are excluded. The health output root includes the label. The full info hash must resolve to a single 16-hex-digit GID in that directory. A foreign location or two different GIDs for the requested hash is a scope conflict. Before reading files or sending a control, `tellStatus` must still report the same GID, info hash and directory. A folder name is not a receipt.

## Test

`POST /api/v1/providers/{id}/test` and `test-draft` require aria2 **1.34.0 or newer** with BitTorrent enabled, read its absolute download directory and list each configured domain. Test never adds anything. `Unauthorized` (aria2 answers HTTP 400) is `authentication`.

## Status mapping

`active` with all bytes present is `completed` (seeding), otherwise `downloading`. `waiting` is `queued`; a zero-size active or waiting magnet is `queued` / `metadata`. `paused` remains paused unless the data is complete. `complete` requires all bytes present; `error` is `failed` / `error`. Share ratio is uploaded bytes divided by total length. No seed duration is inferred. File paths must be beneath `dir` and remain relative to it at handoff.

Waiting and stopped downloads are enumerated in pages of 1,000, within a shared limit of 8,192 raw entries across all statuses and domains. Exceeding that limit returns `response_too_large`; an incomplete listing never establishes that a submission is absent.

### Queue churn

aria2 gives no snapshot: active, waiting and stopped downloads are three requests and the last two are read by offset. A download can therefore be missed although it exists, either because an earlier entry left (or moved behind) the offset between two windows, or because it moved from waiting to active after the active list was read. The wire handles this with the `tell*` results alone, without extra RPC calls:

- A GID that appears twice in one pass proves the queue moved under the pagination, so that pass is discarded.
- A pass that does not contain the wanted info hash is trusted only when the **next pass lists exactly the same GIDs in the same order**. A hidden download shows up in the rescan and changes the sequence; an unrelated change is simply absorbed by one more pass.
- At most four passes are made per lookup (each still bounded by the 8,192-row limit and the operation deadline). If no pass settles, the lookup fails with the retryable `listing_unstable` error (`QbitError::Unstable`), which reconciliation retries on its existing schedule and never maps to `not_observed`. A found download needs a single pass: presence is observed, not inferred. The same duplicate-GID check applies to plain listings, which are retried and fail as `listing_unstable` rather than return a shifted inventory. Controls resolve GIDs through the same lookup.

What this establishes, and what it does not: two consecutive internally consistent passes with identical GID order are strong evidence, not an atomic snapshot. Changes that leave the ordered GID sequence identical across both passes cannot be seen from the listings (a target hidden by a shift in both passes while every row that was read stays the same, which GID uniqueness makes implausible but not impossible). Absence is therefore "the two scans agree", not proof against a live, rapidly changing queue.

## Submission

After a lookup by info hash, `addUri` (magnet) or `addTorrent` (base64 `.torrent`) sends `dir` (the configured `directory` override or `<default>/<label>`), `pause=true` if configured, optional `seed-ratio` and `seed-time` (minutes) strings when per-torrent seed limits apply, and position `0` in the same request for `first` priority. Confirmation requires the returned GID or the unique `followedBy` child of its matching metadata stub. A lost reply is reconciled by the receipt's hash and scope. Finding it there makes the receipt `observed`, so it is imported (see [receipt recovery](rss.md)). It never authorizes another add.

## Controls

Activity offers pause/resume for eligible active jobs and remove-keep for an imported or failed job with a matching receipt and refresh. The wire stops active jobs with `remove` before clearing their result; finished results use only `removeDownloadResult`. Queue position changes (`changePosition`) are limited to waiting or paused jobs. Deleting data over RPC and post-import relabelling are unsupported.

## Not claimed

- Churn regressions inject removals, moves, list transitions and non-settling churn between mock requests. A read and a mutation are not an atomic operation on the server. The GID is pinned per operation, not stored as the durable submission identity.
- Live aria2 compatibility was not exercised. Every observation comes from owned mocks on 127.0.0.1; no installed aria2c was contacted. Field names, string typing and the `Unauthorized` error come from the RPC manual, not a live run.
- WebSocket and XML-RPC transports, per-file selection and post-add mutation of seeding limits are unsupported.
- Migration file `0072` is ordered by the applicable history in `src/db/mod.rs`; its filename prefix is not a universal schema version.
