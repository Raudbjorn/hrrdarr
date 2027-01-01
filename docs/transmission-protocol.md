# Transmission protocol

This provider is a torrent download client for TV and movies. It talks to Transmission's JSON RPC over HTTP polling, through the same bounded provider transport as qBittorrent and SABnzbd. It shares the torrent path with qBittorrent: `.torrent`/magnet resolution and info-hash identity, the durable submission journal, RSS hash claims, download refresh snapshots, completed-download processing and import.

Protocol source: Transmission's published RPC specification (`docs/rpc-spec.md` in the Transmission repository): the request envelope, the 409 session handshake, `session-get`, `torrent-get`, `torrent-add`, `torrent-set`, `torrent-start`/`torrent-stop`, `torrent-remove` and `queue-move-*`, and the status and error codes. The mocks in `tests/providers_suite/transmission_protocol.rs`, `tests/support/transmission_rpc.rs` and `frontend/tests/transmission-provider-browser.mjs` are written from that specification. None of this is evidence from a live-client run.

Requirements: `src/NzbDrone.Core/Download/Clients/Transmission/` in Sonarr `5c6c271fdabaf3f6dda17511672f1f2ad7596ec5` and Radarr `6aaf5d3880c5a8bf090c00e437ac3b313c8f2425`. Both require Transmission 2.40 or later. Both use labels for post-import categories from 4.0. The implementation and fixtures are independent of both.

## Configuration

`ProviderSettings::Transmission { endpoint, tv, movies }`, stored by migration 0062.

- `endpoint` is one URL: scheme (`https` when SSL is on), host, port and URL base, for example `http://transmission.example:9091/transmission`. The client appends `/rpc`. The editor shows Host, Port (default 9091), Use SSL and URL base (default `/transmission`) as separate fields, composes the URL and displays the resulting RPC URL; editing a saved provider parses the stored URL back into those fields.
- Each scope (`TransmissionScope`) has:
  - `placement`, one of:
    - `{"strategy":"category","category":"…"}`: 1–64 characters of `[A-Za-z0-9._-]`, not `.` or `..`. Torrents go to `<session download-dir>/<category>`; on Transmission 4.0+ with RPC 17+ the category is also the torrent's label.
    - `{"strategy":"directory","directory":"…"}`: an absolute POSIX or drive path on the Transmission host, at most 1024 bytes, without empty, `.` or `..` segments, `:` after the drive or control characters. No label is applied.
  - `imported_category` (optional): a second name with the same syntax, unique across both domains' active and imported categories, ignoring case. Requires category placement and Transmission 4.0+ with RPC 17+. A configured post-import label on an older server blocks Test, submission and controls. No directory fallback or file move. Directory placement and Vuze do not support this setting.
  - `recent_priority`, `older_priority`: `last` (queue order) or `first` (`queue-move-top` after the add). "Recent" uses the same thresholds as SABnzbd.
  - `add_paused`: the torrent is added stopped (`paused: true`).
  - `tags`: optional eligibility tags, as for the other clients.
- TV and movie placements must not collide: two categories must differ case-insensitively (enforced by the unique index `provider_torrent_labels`), and two directories must not be equal or nested (case- and separator-insensitive, enforced by the `provider_scope_directories` insert trigger and by settings validation). A category whose effective folder nests in the other domain's directory depends on the server's download-dir, so only Test can detect it (422 `transmission_domains_overlap`).
- Storage: the active category, priorities (0/1) and add-paused (`initial_state` `started`/`stopped`) live in `provider_scopes`. A directory placement lives in `provider_scope_directories` and an optional imported category in `download_scope_options`. Both are keyed by provider and domain and deleted with the scope.
- Credentials are only `{"kind":"username_password"}`, sent as HTTP basic authentication. The username must not contain `:`. `api_key` is rejected. Credentials stay write-only and both values are redacted from projected strings (names, version).

## RPC envelope and handshake

Every call is `POST <endpoint>/rpc` with `{"method","arguments","tag"}`, `Content-Type: application/json`. The reply must echo the tag and carry a non-empty `result`; anything other than `"success"` is `Rejected`, without reflecting the server's text.

- A 409 must carry `X-Transmission-Session-Id` (captured as at most 128 visible ASCII bytes). The call is resent once with that id. The specification states that the server did not run the method when it answers 409, so resending is safe even for `torrent-add`. A second 409 within the same call, a repeated identical id or more than 8 rotations per operation is `InvalidResponse`. Each operation starts without a session id.
- 401/403 is `authentication` (HTTP 502 from the API), as for the other providers.
- 404 (wrong URL base) and 5xx are transport failures.
- Version gate: `session-get` must report a parseable application `version` of at least 2.40, `rpc-version` of at least 14 and, when present, `rpc-version-minimum` no higher than 17. Labels are neither requested nor sent unless both Transmission 4.0+ and RPC 17+ are reported. Vuze's RPC plugin is a separate path-only client; its RPC level never enables labels.

## Test

`POST /api/v1/providers/{id}/test` and `test-draft`:

1. `session-get` (version gate, `download-dir`, `dht-enabled`, `download-queue-enabled`).
2. Ownership is resolved for each scope. A category scope needs a usable absolute `download-dir`; otherwise 422 `transmission_download_dir_invalid`. Effective locations that nest across domains give 422 `transmission_domains_overlap`.
3. `torrent-get` of every torrent's `id`, `hashString`, `downloadDir` (and `labels`) proves the credentials can read torrents. A torrent claimed by both domains is also `transmission_domains_overlap`.

The result is `TransmissionTest { transmission_version, rpc_version, domains, labels_supported, warnings }`. Warnings: `labels_unsupported` (a category scope on a server older than 4.0, isolated by subfolder only) and `queue_disabled` (a scope uses `first` but the download queue is off).

## Ownership

A torrent must be inside the configured directory or the active category's subfolder, including after relabelling. A matching label never overrides a conflicting path. For category placements on label-capable servers, a labelled torrent must have exactly one configured lifecycle label, matched case-insensitively. Other tags are preserved. Unlabelled legacy torrents can match by subfolder only when no imported category is configured. A torrent claiming both categories or both domains is a `ScopeConflict`.

## Submission identity and idempotency

Transmission identifies torrents by info-hash, so submissions use the same identity as qBittorrent: `prepare` resolves a `.torrent` URL to bytes (or reads the magnet) and derives the v1 info-hash; a source without a v1 hash is `UnsupportedFeature`. The journaled `SubmissionIdentity` is tokenized over target, hash, settings fingerprint and payload SHA-256, and the hash is the `rss_hash_claims` key.

Submission runs these steps in order:

1. Check the prepared payload's SHA-256.
2. `session-get`, then look up the hash. If it is present in this domain's active category or explicit directory the result is `AlreadyPresent`; if it is imported, unowned or in the other domain, `ScopeConflict`. Nothing is added.
3. A trackerless magnet while DHT is disabled is `Rejected` before dispatch.
4. `torrent-add` with `filename` (magnet) or `metainfo` (base64), `download-dir`, `paused` and, for category placements on supported servers, `labels`. A `torrent-duplicate` reply (or the legacy "duplicate torrent" failure) returns `AlreadyPresent` or `ScopeConflict` with no follow-up mutations.
5. Follow-ups: `torrent-set` for seed ratio (`seedRatioLimit`, mode 1) and seed idle minutes (`seedIdleLimit`, mode 1) when the indexer requests them, and `queue-move-top` when the applicable priority is `first`. Transmission has no elapsed seed-time limit; an idle limit is not a guarantee of total seed time.
6. Verify the torrent by hash: placement, paused state, seed values, queue position 0 when moved, and the label.

An authentication failure before `torrent-add` is a definite non-submission. Any failure after `torrent-add` was dispatched is `MutationUnknown` and is never retried automatically. Reconciliation looks the hash up again; it never resubmits. A lost response whose torrent is later found in scope becomes `observed` and is imported (see [receipt recovery](rss.md)). A `torrent-duplicate` reply never does: it settles as `preexisting_download`, even if the following lookup fails. Repeated RSS for the same release is suppressed by the hash claim.

## Refresh and completed handoff

- Refresh is two bounded reads per domain: list every torrent's `id`, `hashString`, `downloadDir` (and `labels`), at most 8192 torrents and 8 MiB; then read 24 state fields (plus `labels`) only for this domain's hashes, at most 1000. A torrent that moves between the two reads is reported by whichever domain owns it at the second read.
- Status mapping:
  - Metadata incomplete or size 0: `queued` with diagnostic `metadata` (`paused` when stopped).
  - Any nonzero error code or nonblank `errorString` takes precedence over completion and metadata: `warning` / `error`, not a permanent failure. `errorString` is never projected. An unresolved warning cannot trigger import or relabelling.
  - Check wait/check (1, 2): `queued`.
  - Stopped, seed wait or seeding (0, 5, 6) with complete data: `completed`.
  - Stopped otherwise: `paused`. Download wait (3): `queued`.
  - Downloading (4) and stalled: `warning` / `stalled`; otherwise `downloading`. Seed wait/seeding with incomplete data: `downloading`.
  - Any other code: `unknown` / `unknown_state`.
- A negative ETA is absent and a completed item reports 0. A negative ratio (`-1` unavailable, `-2` infinite) is 0. Queue snapshots include both active and imported labels. Explicit download queries select one with `imported` before pagination. Directory placements report an empty category.
- Completed handoff: `details` reads the torrent's `downloadDir`, `files` and `fileStats` (at most 4096 files, relative names only) and produces the same `DownloadDetails` as qBittorrent, so completed-download processing and import, remote path mappings and failure handling are shared for both domains.
- The health/status snapshot reports the domain's effective directory (`download-dir/category` or the explicit directory) and `removes_completed_downloads: false`: Transmission stops, but never removes, torrents that reach seed limits.

## Controls

Queue actions use a receipt, provider revision, domain and current observed command, not a caller-supplied torrent hash. Pause and resume use `torrent-stop` and `torrent-start`. Removal uses `torrent-remove`; keeping files sends `delete-local-data: false`, deleting sends `true`. A read by exact hash must confirm the requested state or absence. Remote absence alone cannot prove whether the client deleted files. The adapter also supports queue priority (`queue-move-top` / `queue-move-bottom`), but not per-file priorities.

With `imported_category` configured, a completed library import queues one `MarkImported` action. It checks completion, directory, hash and current label before sending `torrent-set` with the active label replaced and all other labels retained. A second read verifies the labels and unchanged directory. If the new label is already present, the exact read suffices without another mutation. A lost acknowledgement does not authorize an automatic replay; inspect a fresh observation. Relabelling does not remove the torrent, stop seeding or move files.

## Protocol routing

Migration 0062 registers `transmission | download_client | torrent` in `provider_implementations` and replaces the scope shape, options and client-options triggers with a Transmission branch. Torznab indexers may bind to it; Newznab indexers are rejected with `protocol_mismatch`. Default selection, RSS/search dispatch, refresh schedules, download refresh, Activity, completed-download processing and the download-root/path health checks treat it like any other torrent client.

## Not claimed

- Live Transmission compatibility was not exercised. Every observation comes from owned mocks written from the RPC specification on 127.0.0.1; no installed or default-port (9091) Transmission was contacted.
- Transmission 4.1's JSON-RPC 2.0 envelope and `rpc-version` 18+ semantics are not implemented; such a server is accepted only if it still serves the legacy envelope and reports `rpc-version-minimum` of 17 or lower. That compatibility is assumed from the specification, not observed.
- Vuze, older Transmission releases and explicit-directory placements do not support post-import labelling. No automatic seed-limit removal or data relocation is performed.
- Ownership on servers older than 4.0 relies only on download directories; a torrent moved by hand into an owned folder is treated as that domain's.
- The browser test does not exercise grabs: the mock only answers `session-get` and `torrent-get`. Grab, duplicate, lost-response and import behaviour is covered by the Rust automation and protocol tests against mocks.
