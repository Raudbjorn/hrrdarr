# Flood protocol

Flood is a web front end for rTorrent, qBittorrent, Transmission or Deluge. It is a torrent download client for TV and movies here and talks to Flood's REST API (`<endpoint>/api/...`) through the same bounded provider transport as the other clients, as the fifth wire on the shared label-torrent engine described in [deluge-protocol.md](deluge-protocol.md) (`src/providers/label_client.rs`; this wire is `src/providers/label_client/flood.rs`).

The independent fixtures in `tests/providers_suite/flood_protocol.rs`, `tests/providers_suite/flood_automation.rs` and `frontend/tests/flood-provider-browser.mjs` model the REST API, not a live client. Requirements: `src/NzbDrone.Core/Download/Clients/Flood/` in Sonarr `5c6c271fdabaf3f6dda17511672f1f2ad7596ec5` and Radarr `6aaf5d3880c5a8bf090c00e437ac3b313c8f2425`.

## Configuration

`ProviderSettings::Flood { endpoint, tv, movies }`, stored by migration file 0073 (registry row only; the scope triggers and unique label index came with 0069, and 0075 reinstalls the trigger set with every lane's implementations).

- `endpoint` is Flood's base URL including any URL base, for example `http://flood.example:3000`.
- Each scope has one primary active tag (`category`), optional `extra_tags` (up to 16 additional active tags), optional `imported_category` plus `extra_imported_tags` (up to 16 additional post-import tags), optional `directory` (Flood `destination`, non-overlapping across domains), and optional `additional_tags` (dynamic metadata tag codes `0..=6` resolved at grab time for TV and movies). Use distinct active/imported primary names across both domains (1–64 lowercase letters, digits, `.`, `_`, `-`). The scope's numeric `tags` are local eligibility filters, not remote Flood tags.
- TV's start-on-add is the inverse of `add_paused`; movies use `add_paused` directly. Both default to starting the transfer. Leave `recent_priority` and `older_priority` at `last`: Flood does not expose portable first-in-queue placement for this integration.
- Credentials are optional and are only `{"kind":"username_password"}`; `api_key` is rejected. Without credentials Flood must run with authentication disabled. The user name, password and the issued session token are redacted from projected strings.

## Session and Test

With credentials, each operation posts them to `/api/auth/authenticate` and sends the returned `jwt` cookie on every request; 400/401/403 is `authentication`. `POST /api/v1/providers/{id}/test` and `POST /api/v1/providers/test-draft` authenticate, require `isConnected: true` from `connection-test` (Flood up but disconnected from its client is a connection failure), read `directoryDefault` from `client/settings` and list the torrents. The reported version is the fixed text `Flood REST API` because Flood publishes none. Test never adds anything.

## Ownership and status

`GET /api/torrents` supplies the hash, tags and client state. All configured active tags (`category` plus `extra_tags`) must be present, compared case-insensitively. When all configured post-import tags (`imported_category` plus `extra_imported_tags`) are also present alongside the active tags, the job appears under `imported_category`. Primary exclusion markers are each domain's `category` and `imported_category`: a detached primary `imported_category` without its active tags, or a mixture of TV and movie primary markers (`category` or `imported_category`), grants neither domain access, whereas supplemental tags (`extra_tags`, `extra_imported_tags`) may be shared across domains and only tighten membership within their own scope. Dynamic `additional_tags` are bounded to 256 UTF-8 bytes and any generated tag colliding with a configured scope or import marker is filtered out before submission so metadata tags cannot alter ownership or import state.

Checking and metadata waits are queued, errors are warnings and stopped downloads are paused. `complete` or `seeding` counts as complete even when skipped files leave `bytesDone` below `sizeBytes`. The ratio is reported by Flood. Where available, `dateFinished` (Flood 4.5+) gives elapsed seconds since completion, **not** measured time uploading. Missing, zero or future timestamps do not invent a duration.

For each wanted file, join the reported `directory` and its relative `GET /api/torrents/{hash}/contents` path. This preserves nested paths and custom locations without adding a second torrent folder. Priority zero means a skipped file.

## Submission

`POST /api/torrents/add-urls` (magnet) and `add-files` (base64 `.torrent`) carry `tags` (`[category, ...extra_tags, ...additional_tags]`, deduplicated case-insensitively up to 64 tags), `start: !add_paused`, and optional `destination` when `directory` is set. Flood v4.9.5 enforces strict add-request schemas without per-torrent seed-limit fields, so indexer seed criteria are omitted and release-mandated seed limits are refused before dispatch. The client waits for visibility (up to 15 polls, 200 ms apart). An existing hash without the active scope tags is a conflict, never permission to add it again. A lost reply is reconciled by hash and tag without another add; a match becomes `observed` and is imported (see [receipt recovery](rss.md)).

## Controls

Queue controls use `POST /api/torrents/stop`, `start` or `delete` with one hash. Only an explicit delete-files request sets `deleteData: true`. Priority changes are unsupported. Each supported action requires a verifying read.

After a tracked import with `imported_category` configured, the worker journals the handoff. Flood replaces the tag list, so the adapter reads the current tags, checks ownership again and sends `PATCH /api/torrents/tags` with the original tags plus the marker. At 64 tags it refuses to drop a tag to make room. The marker must appear alongside the active tag on readback. A repeat observation of the pair sends no second PATCH. This is not a compare-and-swap: a tag changed concurrently at Flood between read and write can still race.

## Not claimed

- Live Flood compatibility was not exercised. Every observation comes from owned mocks on 127.0.0.1; no installed Flood was contacted. Paths, JSON shapes (including the `directory` and `contents` path semantics for multi-file torrents and `destination`) and the cookie name come from the API description, not a live run. The behaviour of the different backends behind Flood is not distinguished.
- A seed-time observation or submitted seed limit does not authorize automatic deletion by hrrdarr.
- Migration file `0073` is ordered by the applicable history in `src/db/mod.rs`; its filename prefix is not a universal schema version.
