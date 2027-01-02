# uTorrent protocol

uTorrent is a torrent download client for TV and movies. It talks to the Web UI (`<endpoint>/token.html`, `<endpoint>/?token=...&list=1`, `<endpoint>/?token=...&action=...`) through the same bounded provider transport as the other clients, as the third wire on the shared label-torrent engine described in [deluge-protocol.md](deluge-protocol.md) (`src/providers/label_client.rs`; this wire is `src/providers/label_client/utorrent.rs`).

The independent fixtures in `tests/providers_suite/utorrent_protocol.rs`, `tests/providers_suite/utorrent_automation.rs` and `frontend/tests/utorrent-provider-browser.mjs` model the classic Web UI, not a live client. Requirements: `src/NzbDrone.Core/Download/Clients/uTorrent/` in Sonarr `5c6c271fdabaf3f6dda17511672f1f2ad7596ec5` and Radarr `6aaf5d3880c5a8bf090c00e437ac3b313c8f2425`.

## Configuration

`ProviderSettings::Utorrent { endpoint, tv, movies }`, stored by migration file 0071 (registry row only; the scope triggers and unique label index came with 0069, and 0075 reinstalls the trigger set with every lane's implementations).

- `endpoint` is the Web UI base including `/gui`, for example `http://utorrent.example:8080/gui`.
- Each scope has an active `category` and optional `imported_category` label. All labels must differ across TV and movies. Use 1–64 lowercase letters, digits, `.`, `_`, `-`. `recent_priority` and `older_priority` select `last` (normal placement) or `first` (move to the queue top). Numeric `tags` are local eligibility filters.
- `add_paused: false` starts a transfer, `true` stops it. For force-start set `utorrent_initial_state: "forced"` with `add_paused: false`; for a pause rather than stop use `"paused"` with `add_paused: true`.
- With an imported label, `completed_directory` can constrain the expected **remote** directory after uTorrent finishes moving the payload. Include the active label subfolder if uTorrent appends it. This does not change client-wide settings or request a move.
- Credentials are required and are only `{"kind":"username_password"}` (HTTP basic authentication); `api_key` is rejected and a provider without credentials fails with `invalid_request`. The user name must not contain `:`. Both values and the session token are redacted from projected strings.

## Session

Each operation fetches `token.html` with basic credentials, takes the token from the `id='token'` element (letters, digits, `-`, `_`, at most 128 bytes; anything else is `InvalidResponse`) and the `GUID` cookie, and sends both on every request. A 400/401/403 answer to a GUI request is `authentication` (an expired token or cookie). A wrong URL base is a connection failure. `list=1` must report build 25406 (3.0) or newer; earlier rows lack the required download path.

## Test

`POST /api/v1/providers/{id}/test` and `test-draft` perform the handshake, `list=1`, `getsettings` (default and completed download directories) and list each configured domain's label. The result is `LabelClientTest { client_version, domains, warnings }`. Test never adds or labels anything.

## Status mapping

Rows report progress and ratio in thousandths. Errors are warnings, and checking or waiting for magnet metadata is queued. Paused and stopped transfers are paused unless complete. Completion requires 1000 progress, zero bytes remaining, both the loaded and checked flags, and no error or check in progress. A queued transfer need not have started yet. Ownership compares labels case-insensitively.

The save path is the row's root download path; when it ends with the torrent's own name (a multi-file torrent's folder, or a single file) the parent is used. Names from `getfiles` have backslashes normalized; for a multi-file torrent they are relative to its own folder and are prefixed with the torrent name, a single-file torrent's name is used as is. Which of the two shapes a real uTorrent reports for the root path is taken from the API description, not observed.

## Submission

Look up the hash before adding. A hash under another label or no label is a conflict. After an acknowledged `add-url` (magnet) or multipart `add-file` (part `torrent_file`), wait for visibility (up to 15 polls, 200 ms apart). Only a newly visible unlabelled torrent receives initial settings: per-torrent `setprops` seed limits (`seed_override=1`, `seed_ratio=<permille>`, `seed_time=<seconds>`) are applied first when requested so an interrupted or failed write leaves the torrent unlabelled and unconfirmable during reconciliation, then `setprops s=label` is applied and verified, then `queuetop` if requested, then `start`, `forcestart`, `pause` or `stop`. These are separate calls, so the client can start transferring before a stop takes effect. A lost response does not authorize another add or adoption of an unlabelled torrent.

## Controls

Pause (`pause`), Resume (`unpause` then `start`), Priority (`queuetop`/`queuebottom`) and Remove (`remove`, or `removedata` for explicit file deletion) require a verifying read. A queue move must reach the requested end of the reported queue.

uTorrent controls relocation through `dir_completed_download_flag`, `dir_completed_download` and `dir_add_label`. The root reported for the individual torrent, not a guessed destination, supplies the import path. A configured completed root must match before import and post-import label changes. After a tracked import the worker journals the handoff, adds the new label, explicitly removes the old label with paired `setprops` properties and verifies the new label on the same hash.

## Not claimed

- No installed uTorrent or BitTorrent Web UI was contacted. Owned loopback fixtures model row positions, status bits and action names.
- The newer “uTorrent Web” (non-`/gui`) API and initiating remote moves are not supported.
- Migration file `0071` is ordered by the applicable history in `src/db/mod.rs`; its filename prefix is not a universal schema version.
