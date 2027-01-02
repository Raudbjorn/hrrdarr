# rTorrent protocol

rTorrent is a torrent download client for TV and movies. It talks XML-RPC over HTTP (`POST <endpoint>` with `Content-Type: text/xml`) to the web server that fronts rTorrent's SCGI socket (an nginx `scgi_pass` or ruTorrent's `/RPC2` mount) through the same bounded provider transport as the other clients. It is the second client on the shared label-torrent engine described in [deluge-protocol.md](deluge-protocol.md): ownership by label, the info-hash-reconciled never-double-submit flow, status mapping, completed-download facts and controls live in `src/providers/label_client.rs`; this client is only the `Wire` in `src/providers/label_client/rtorrent.rs`. No XML-RPC crate was added: requests are serialized by hand and responses parsed with the already-present `roxmltree` (DTDs refused, node count bounded, depth bounded).

`tests/providers_suite/rtorrent_protocol.rs`, `tests/providers_suite/rtorrent_automation.rs` and `frontend/tests/rtorrent-provider-browser.mjs` use owned loopback fixtures for rTorrent's published command interface. The [December reference pins](parity-ledger.md#december-scope-override) apply to `src/NzbDrone.Core/Download/Clients/rTorrent/` in both domains. Neither source inspection nor a fixture is a live-client run.

## Configuration

`ProviderSettings::Rtorrent { endpoint, tv, movies }`, stored by migration file 0070 (registry row only; the scope triggers and unique label index came with 0069, and 0075 reinstalls the trigger set with every lane's implementations).

- `endpoint` is the full XML-RPC URL, for example `http://rtorrent.example/RPC2`; nothing is appended.
- Each scope is the shared `TorrentLabelScope`: `category` (the label: 1-64 of lowercase letters, digits, `.`, `_`, `-`), `recent_priority`/`older_priority` (`very_low` -> `d.priority.set=0`, `low` -> `d.priority.set=1`, `last` -> normal `2`, `first` -> `d.priority.set=3`), `add_paused` and optional eligibility `tags`. TV and movie labels must differ.
- Optional `imported_category` changes the label after import. All active and imported labels must be distinct.
- Optional `directory` is the remote download root, not the local library root. Use a nonoverlapping absolute Unix path of at most 1024 bytes. Components must contain only ASCII letters, digits, dots, underscores and hyphens. Empty components, `.` and `..` are invalid. The restricted alphabet matters because rTorrent interprets load arguments as commands.
- Credentials are HTTP basic `{"kind":"username_password"}` for the web server in front of rTorrent, or none; `api_key` is rejected. Both values are redacted from projected strings and the username must not contain `:`.

## Test

`POST /api/v1/providers/{id}/test` and `test-draft` call `system.client_version` (0.9 or later; `unsupported` otherwise), read `directory.default` and list the torrents of each configured domain's label. The result is `LabelClientTest { client_version, domains, warnings }`. Labels are `d.custom1` values and need no declaration, so Test has nothing to create. A wrong path (404) is a connection failure, an HTML page or an XML document with a DTD is `InvalidResponse`, a fault is a rejection that is not reflected.

## Status mapping

`d.multicall2` reads the `main` view. Refresh keeps only the configured active and imported `d.custom1` labels and matching directories. Duplicate hashes cannot authorize a control. Hashing is queued; a nonempty `d.message` is a warning unless it begins `Tracker:`. A stopped magnet stays paused even before it has metadata. Started magnets without metadata are queued. A completed torrent remains completed after stopping. `d.ratio` is in thousandths. For a completed job with a usable `d.timestamp.finished`, `seeding_seconds` is elapsed wall time since completion, **not** an active-seeding stopwatch. A missing or future finish time does not establish a seed age.

The save path is `d.directory` and file paths are the unchanged relative `f.path` values from `f.multicall`. The [rTorrent command reference](https://rtorrent-docs.readthedocs.io/en/latest/cmd-ref.html#f-path) defines that pair: a multi-file root renamed through `d.directory_base.set` can differ from `d.name`, so the display name is never added to file paths.

## Submission

A hash already held without a label, outside the configured root or under another label is a conflict, not permission to load or relabel. Magnets use `load.start` or, when stopped, `load.normal`. Uploaded `.torrent` bytes use XML-RPC `base64` with `load.raw_start` or, when stopped, `load.raw`. The same call carries `d.custom1.set=<label>`, optional `d.directory.set=<directory>`, optional `d.priority.set=<0|1|3>`, and optional per-torrent `d.custom.set=seed_ratio,<permille>` and `d.custom.set=seed_time,<seconds>`. No follow-up start is sent for a stopped add. rTorrent loads asynchronously: the client polls for the hash up to 15 times, 200 ms apart. A lost acknowledgement or an unconfirmed load requires reconciliation, never a second submission.

## Controls

Pause (`d.stop`), resume (`d.start`), priority (`d.priority.set` 3 or 2) and remove-keep (`d.erase`) operate only on the owned hash. Deleting data is unsupported: XML-RPC erase alone does not delete the files, and hrrdarr does not run remote shell commands or delete mapped files on its behalf. After successful import, the journalled mark-imported action sends the hash and imported label as separate `d.custom1.set` parameters. The reply and a fresh listing must agree. An already imported torrent needs no second label write.

## Not claimed

- Live rTorrent compatibility was not exercised. Every observation comes from owned mocks written from the command reference on 127.0.0.1; no installed rTorrent, SCGI socket or ruTorrent was contacted. Method availability by version (`d.multicall2`, `load.raw_start`) is taken from the reference, not observed.
- Direct SCGI (without an HTTP front end) is not supported.
- Seed age and ratio are observations, not instructions to remove data. This adapter does not create ruTorrent views or relocate completed files.
- The label alphabet is the shared lowercase family rule even though ruTorrent allows more; existing labels with other characters cannot be configured.
- Migration file `0070` is ordered by the applicable history in `src/db/mod.rs`; its filename prefix is not a universal schema version.
