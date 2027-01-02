# Download Station protocol

Synology Download Station is a torrent download client for TV and movies. The adapter in `src/providers/label_client/downloadstation.rs` uses DSM's Web API through the bounded provider transport and the shared [label-torrent engine](deluge-protocol.md).

Protocol source: Synology's Download Station Web API guide (`SYNO.API.Auth`, `SYNO.API.Info`, `SYNO.DownloadStation.Info`, `SYNO.DownloadStation.Task`, the `additional=detail,transfer,file` expansions and numeric errors). The mocks in `tests/providers_suite/downloadstation_protocol.rs`, `tests/providers_suite/downloadstation_automation.rs` and `frontend/tests/downloadstation-provider-browser.mjs` are independent fixtures, not evidence from a live DSM run.

Requirements: `src/NzbDrone.Core/Download/Clients/DownloadStation/` in Sonarr `5c6c271fdabaf3f6dda17511672f1f2ad7596ec5` and Radarr `6aaf5d3880c5a8bf090c00e437ac3b313c8f2425`. The implementation is independent of both.

## Ownership

A BitTorrent task needs both `<default destination>/<label>/<info hash>` and the same hash in `additional.detail.uri`, either from a magnet or the uploaded filename `hrrdarr-<hash>.torrent`. Only `type=bt` participates. A moved task, a legacy upload named `release.torrent` or a DSM that does not echo the filename cannot grant ownership based on its folder. A known hash still blocks a second submission. A truncated inventory, duplicate task ID or ambiguous hash never authorizes an add or a control.

The importer sees `/<destination>` as the save path. The scoped health root is `/<default destination>/<label>`. Before a file read or control, `getinfo` must return exactly one BitTorrent task with the same ID, destination and source hash as the scoped listing. Task IDs cannot contain list separators.

Download Station rejects task creation when the destination does not exist (task error 403 "Destination does not exist"), so the wire creates `<default destination>/<label>/<info hash>` first. See [Destination folders](#destination-folders). The mocks model that rejection; they do not establish real-NAS behavior.

## Configuration

`ProviderSettings::Downloadstation { endpoint, tv, movies }`, stored by migration file 0074 (registry row only; the scope triggers and unique label index came with 0069, and 0075 reinstalls the combined trigger set).

- `endpoint` is DSM's base URL, for example `https://nas.example:5001`. Use HTTPS: credentials are sent in the login form.
- Each scope is the shared `TorrentLabelScope`; `category` is the folder name below the default destination (1-64 of lowercase letters, digits, `.`, `_`, `-`; the complete names `.` and `..` are forbidden; TV and movie values must differ), and an optional `directory` overrides the shared-folder parent (`tvDirectory`/`movieDirectory` on V3; non-overlapping across TV and movies). `add_paused` pauses the task after it is created. `recent_priority`/`older_priority` are stored but not applied.
- Credentials are required and are only `{"kind":"username_password"}`; `api_key` is rejected. User name, password and the session id are redacted from projected strings. Accounts that require a second factor (OTP) cannot be used and fail as `authentication`.

## Session and Test

Every operation logs in (`SYNO.API.Auth` version 6) and, whether it succeeded or not, logs out afterwards through the engine's `Wire::finish` hook, so sessions do not accumulate on the NAS. All calls are form POSTs without a query string, so secrets never appear in URLs or access logs. Login error codes 400-410 and session errors (105-107, 119, 120) map to `authentication`; task id 404 is `not_found`.

Torrent operations discover `SYNO.DownloadStation.Task` via `/webapi/query.cgi` (`SYNO.API.Info`, `query`) after login. The advertised range must include **version 2**; the returned relative CGI path must stay under `/webapi/` on the same endpoint. Task calls, including multipart uploads, use that path and version. This is distinct from `SYNO.DownloadStation2.Task` and from the separate NZB client's API.

`POST /api/v1/providers/{id}/test` and `test-draft` also read `getinfo` (`version_string` is the application version), require a safe `getconfig` default destination and list tasks for each domain. Test never creates anything.

## Status mapping

`waiting` is queued unless the full file is present. `paused` remains paused unless complete. `error` is failed. `hash_checking`, `extracting` and `finishing` do not authorize import; `seeding` and `finished` require complete byte counts. A size-zero download is awaiting metadata. Transfer rates supply the ETA and uploaded/downloaded byte ratio, not a seed duration. File names must be relative to the destination; `priority: skip` is unwanted.

## Submission

After a lookup by info hash, `create` sends a magnet `uri` or multipart `file`, the destination (`<custom directory or default/label>/<info hash>`), and optional per-torrent `seeding_ratio` (integer percentage) and `seeding_interval` (minutes). The wire waits up to 15 polls, 200 ms apart, for one matching task. If the creation reply includes a task ID it must agree before a configured pause. A failed pause or a lost create reply is an unknown outcome. Recovery finds the hash and source marker without submitting again. Finding them in scope makes the receipt `observed`, so it is imported (see [receipt recovery](rss.md)).

## Destination folders

Before the task is created (after the lookup-by-hash that finds an existing download, and before the add counts as dispatched) the wire calls File Station: `POST /webapi/entry.cgi` with `api=SYNO.FileStation.CreateFolder`, `version=2`, `method=create`, `folder_path=/<default destination>/<label>`, `name=<info hash>` and `force_parent=true`. `force_parent` creates the missing label folder and makes an already existing folder a success, so repeating the call after an interrupted or ambiguous attempt is harmless and never touches a sibling folder. Magnet and uploaded-torrent submissions use the same destination.

- **Path safety.** The label is validated at configuration time and the hash must be a valid info hash; the default destination read from the NAS is re-checked segment by segment. An empty, `.`/`..`, control-character, backslash or reserved-character segment is refused (`invalid_request`) before any File Station call. A reply that names a folder other than the requested one is refused (`invalid_response`).
- **Failure mapping** (all before the add, so the submission is a definite non-submission and no task exists): API, method or version absent (102-104) is `unsupported`; permission failures (105, 403-405, 407) and a rejected session (106, 107, 119, 120) are `authentication`; any other code (408 missing share, 414-420 name/path problems, 1100/1101, a full or read-only volume) and malformed replies are an invalid response; transport errors and timeouts are the usual transport outcomes. None of them is reported as a submission.
- **Retries.** A lost folder reply leaves at most an empty folder. A new wire attempt checks the hash again and repeats only the idempotent folder call before creating the task. RSS legacy fixed-client selections still settle conservatively as unconfirmed on any failure; they are never reported as accepted.
- **Requirements on the NAS.** The account needs File Station access with write permission on the default destination's shared folder, and the shared folder must exist. The session is the one created with `session=DownloadStation`; this wire does not log in a second time for File Station.

## Controls

Activity offers pause/resume for eligible active tasks and remove-keep for an imported or failed task. The task API must acknowledge the exact ID without a per-task error, followed by a verifying read. Removal uses `delete` with `force_complete=false`. Queue priority (including stored `first` selections), deleting downloaded data and post-import relabelling are unsupported.

## Not claimed

- Folder provisioning was verified only against owned mocks that model shared-folder existence, `force_parent`, the documented File Station error codes and the task-creation 403. The File Station API name, version, path, parameters, the error-code table and the assumption that a `session=DownloadStation` session may call File Station come from Synology's documentation as understood here, not from a live DSM run; they were not checked on hardware, and `SYNO.API.Info` discovery of the folder API path is not performed. An account lacking File Station permission is reported as `authentication`, which does not distinguish it from bad credentials.
- A file or folder that already exists at `<label>/<hash>` (for example a partial earlier download) is reused as is; nothing validates or cleans its contents.

- Live DSM compatibility was not exercised. Every observation comes from owned mocks on 127.0.0.1 over plain HTTP; no NAS was contacted. API names, parameters, `additional` shapes, status strings (DSM may report numeric statuses on newer versions, which would map to `unknown`), error codes and the destination semantics (relative to shared folders) come from the documentation, not a live run.
- The save path reported to the importer is the shared-folder path with a leading slash (for example `/downloads/tv/<hash>`); mapping it to the host's real volume path is the job of a remote path mapping. The real volume path is not read from DSM.
- Two-factor accounts, `SYNO.DownloadStation2.Task` and queue placement are not supported by this adapter. Authentication, Download Station Info and File Station use their documented fixed paths.
- Migration file `0074` is ordered by the registry in `src/db/mod.rs`; its filename prefix is not the schema version.
