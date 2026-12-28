# Deluge protocol

Deluge is a torrent download client for TV and movies. It talks to the Deluge Web UI's JSON-RPC (`POST <endpoint>/json`) through the same bounded provider transport as the other clients and shares the torrent path with qBittorrent and Transmission: protocol-aware client selection (Torznab indexers only), the durable submission journal, info-hash reconciliation, download refresh snapshots, completed-download processing, remote path mapping and import.

Deluge is the first client on the shared **label-torrent engine** (`src/providers/label_client.rs`). The engine owns ownership-by-label, the never-double-submit flow, status mapping, completed-download facts, output-root facts and controls; a protocol implements only the `Wire` trait (`src/providers/label_client/deluge.rs`). migration file 0069 prepares the scope triggers and the label unique index for the whole family (`deluge`, `rtorrent`, `utorrent`, `flood`, `aria2`, `downloadstation`), so later members add only a registry row.

`tests/providers_suite/deluge_protocol.rs`, `tests/providers_suite/deluge_automation.rs` and `frontend/tests/deluge-provider-browser.mjs` use owned loopback fixtures for Deluge's Web UI, core and Label plugin RPC. The [December reference pins](parity-ledger.md#december-scope-override) apply to `src/NzbDrone.Core/Download/Clients/Deluge/` in both domains. Neither source inspection nor a fixture is a live-client run.

## Configuration

`ProviderSettings::Deluge { endpoint, tv, movies }`. Each domain has its own settings.

- `endpoint` is the Web UI base URL, including any URL base, for example `http://deluge.example:8112`. The client appends `/json`.
- Each scope (`TorrentLabelScope`) has `category` (the Deluge label: 1-64 of lowercase letters, digits, `.`, `_`, `-`, the only characters the Label plugin accepts), `recent_priority` and `older_priority` (`last` or `first`; `first` moves a new torrent to the top of the queue), `add_paused` and optional eligibility `tags`.
- Optional `imported_category` is the label applied after a successful import. All active and imported labels must be distinct.
- Optional `directory` and `completed_directory` are absolute **remote** paths, not library folders. Use nonoverlapping directories without trailing separators, `.` or `..` components. Map the completed location into the correct library domain.
- Optional `seed_ratio_percent` is the ratio at which Deluge should stop, in hundredths (125 means 1.25, valid range 1–100000). It never requests removal of data. A higher minimum from the release or its indexer replaces it for that torrent; a Label rule that seeds longer than such a minimum is accepted.
- The credential is `{"kind":"api_key","api_key":"<Web UI password>"}`; Deluge's Web UI has no username and always requires a password, so a provider without credentials fails with `invalid_request`. `username_password` is rejected. The password and the session cookie are never projected.

## Session

Each operation logs in (`auth.login`), keeps only the `_session_id` cookie pair and replays it. A `false` login result is `authentication`; a JSON-RPC error with code 1 (expired session) is also `authentication`. The Web UI proxies one daemon: when `web.connected` is false the first host from `web.get_hosts` is attached with `web.connect`, and no known host is a connection failure. `daemon.get_version` (falling back to `daemon.info`) must report 1.3 or later (`UnsupportedVersion` otherwise). A missing `label.get_labels` method means the Label plugin is disabled.

## Test

`POST /api/v1/providers/{id}/test` and `test-draft` log in, check attachment and version, read the default download directory and the declared labels, and list each configured domain's label. The result is `LabelClientTest { client_version, domains, warnings }`. A disabled Label plugin is 422 `label_plugin_unavailable`. Test never creates a label or adds anything; missing labels are created by the first grab.

## Status mapping

Refresh reads `core.get_torrents_status` and keeps this domain's active and imported labels and configured paths. A magnet without metadata is queued. Allocating, checking and moving do not authorize import. An error is a warning, not a completion. A paused incomplete transfer stays paused. `is_finished` with a positive wanted size can establish completion even after Deluge has stopped seeding; a rounded progress percentage alone cannot. The queue includes the reported ratio and seeding seconds. File paths, progress and priorities come from `core.get_torrent_status` and remain relative to the reported `save_path`.

## Submission identity and idempotency

`prepare` resolves a magnet or fetches the `.torrent` and derives the v1 info hash (v2-only releases are `UnsupportedFeature`); the journal stores a tokenized identity (target, hash, settings fingerprint without eligibility tags, payload SHA-256), never the locator. Submission:

1. Connect and require the Label plugin.
2. Look the hash up. Present with this domain's label: `AlreadyPresent`; present under another label or unlabelled: `ScopeConflict`. Nothing is added.
3. Declare and re-read a missing label before adding. Failure here means the torrent was not submitted.
4. Submit once via `core.add_torrent_magnet` or `core.add_torrent_file`. Both use `add_paused`, `remove_at_ratio=false`, and the configured `download_location`, move-on-completion options and stop ratio.
5. Only after acknowledgement of this exact hash, check its location and label before `label.set_torrent`. Re-read the configured ratio and stop/remove flags after labelling, since plugin rules can override torrent options. `first` requests `core.queue_top`. Read back label, location and paused state.
6. A lost add reply is not permission to adopt an unlabelled torrent. A lost label reply can leave a matching labelled torrent, which reconciliation adopts and imports (see [receipt recovery](rss.md)). Neither case repeats the add.

## Controls

Pause, resume, queue priority and removal act on the owned hash only. `core.remove_torrent` receives the explicit keep/delete choice. After import, the journalled mark-imported action creates the configured label if needed, checks ownership again and calls `label.set_torrent`. A subsequent read must confirm the new label. An already imported torrent needs no second label write. Without an imported label the action is unsupported.

## Not claimed

- Live Deluge compatibility was not exercised. Every observation comes from owned mocks written from the RPC interface on 127.0.0.1; no installed or default-port (8112, 58846) Deluge was contacted.
- Deluge 1.3 and 2.x differences (for example `daemon.info`, the null reply for a duplicate magnet) were taken from the interface description, not observed.
- The Label plugin's own move-completed and auto-add rules are not read or managed; completed-download handling relies on the torrent's reported save path.
- The ratio is a provider-scope option, not a per-release time limit. No automatic data deletion or active seeding-time limit is implied.
- Migration file `0069` is ordered by the applicable history in `src/db/mod.rs`; its filename prefix is not a universal schema version.
