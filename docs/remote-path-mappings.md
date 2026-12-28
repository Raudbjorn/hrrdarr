# Remote path mappings

Native TV and movie configuration is independent. The same host and remote prefix
can map to different local directories in each domain.

- `GET /api/v1/{media}/remote-path-mappings?limit=50&offset=0` lists mappings (maximum 100).
- `POST /api/v1/{media}/remote-path-mappings` accepts `host`, `remote_path`, and `local_path`.
- `GET /api/v1/{media}/remote-path-mappings/{id}` returns one mapping.
- `PUT /api/v1/{media}/remote-path-mappings/{id}` accepts the full configuration plus its current `revision`.
- `DELETE /api/v1/{media}/remote-path-mappings/{id}?revision=1` deletes configuration only.
- `POST /api/v1/{media}/remote-path-mappings/lookup` reads the exact saved configuration after applying the same normalization as a write. It accepts the creation fields and returns the current mapping and revision or 404. It does not probe the filesystem or fall back to a parent mapping.
- `POST /api/v1/{media}/remote-path-mappings/resolve` accepts `host`, `path`, and `direction` (`remote_to_local` or `local_to_remote`).

Here `{media}` is `tv` or `movies`. Responses include native IDs and revisions.
Updates increment revision. Within one library and host, each remote directory
and each local directory must be unique after normalization. A second remote
directory pointing to the same local directory would make reverse translation
ambiguous. Creates and updates that collide in either direction return 409, as do
stale updates/deletes. Wrong-domain detail returns 404; malformed inputs and unknown
fields/query options return 400. Bodies are capped at 16 KiB and serialized responses
at 1 MiB. This is a native API, not V3 wire compatibility.

In **Providers → Remote path mappings**, select **TV mappings** or **Movie mappings**
before editing. If an acknowledgement is lost, use **Check mapping outcome**.
This reads the saved configuration without resending the write. An update must
match the same ID and next revision, even when the draft only changed separators.
A deletion is checked by looking up the original ID in the selected library.

Hosts are canonical DNS/IDNA or IP addresses, compared without case; ports, schemes,
credentials and URL paths are rejected. Paths are bounded to 4096 UTF-8 bytes.
Remote paths support absolute POSIX paths, Windows drive roots, UNC roots, and mixed
Windows separators. A create or update with a relative remote directory is refused with
`invalid_mapping_remote_path`: clients report absolute paths, so it could never match.
Relative rows saved by earlier versions or copied from a snapshot stay readable and removable
and still apply to reverse translation; forward translation leaves relative inputs unchanged. Traversal, control characters, drive-relative paths and Windows
alternate-data-stream/device syntax are rejected. Repeated/trailing separators are
normalized. POSIX comparison is case-sensitive; Windows comparison uses componentwise
Unicode lowercase, preserving original suffix bytes. Exact .NET invariant casing
for every Unicode character is not claimed.

Matching requires a complete component prefix, so `/downloads` does not match
`/downloads2`. The **lowest native ID wins**, in both directions; this deliberately
implements first-match ordering rather than longest-prefix ordering. No match returns
the original input unchanged, including empty input. Resolution reads at most 1000
mappings per host/domain and fails explicitly above that bound.
If an older installation has duplicate local prefixes on the same host in one library,
reverse translation of that prefix returns 409. Edit or remove the duplicate;
unambiguous remote-to-local lookups remain available.

Local paths are dedicated absolute POSIX directories, excluding `/` and Linux system
paths `/bin`, `/boot`, `/lib`, `/sbin`, `/proc`, `/usr/bin` and their descendants.
Native create/update verifies existence using bounded descriptor-relative no-follow
traversal; it does not require writability, enumerate children, or create a probe.
The shared filesystem worker pool retains its permit until a timed-out kernel call
actually ends. Unavailable directories, timeout and worker saturation return 422.
A saved mapping is configuration, not evidence that a mount remains available.

Create and update also refuse `/dev`, `/etc` and `/sys`, and return 422
`mapping_local_directory_protected` when the local directory is hrrdarr's data directory, or
is or lies inside a root folder, title folder or recycle bin of either library. Otherwise
completed downloads would be found, and imported from, inside the library. A directory that only
*contains* a library, such as a shared `/data` mount, is accepted. The check compares saved paths as
text when the mapping is written; a root folder added later does not change existing mappings.
Refused fields have their own codes (`invalid_mapping_host`, `invalid_mapping_remote_path`,
`invalid_mapping_local_path`), and every error carries a readable message.

## Provider and import boundary

`POST /api/v1/providers/{id}/path-preview` accepts `media_type` and `remote_path`.
It requires a download client with that scope, derives the host from its validated
endpoint, and resolves mappings in the same read transaction as provider configuration.
Local blackhole clients use `localhost` and require an in-scope, unchanged watch path.
It returns provider ID/revision, input/output, matched mapping ID/revision (or null),
and `lexical_only: true`. Disabled configurations can be previewed; no credentials,
network request, client submission or filesystem operation is involved.

The resulting path can be supplied to the existing typed manual-import preview.
That preview still enforces source identity, no-follow traversal, target ownership,
and destination constraints. Translation alone grants no filesystem authority.
This endpoint does not bypass durable client submissions. Automatic download processing
now consumes these mappings separately: it resolves each completed download's client path
remote-to-local. Loopback clients (localhost, 127.0.0.0/8 and ::1) may use an existing local
path directly. No identity mapping is needed. All other hosts require a mapping even when
the reported path also exists here. This prevents a remote client from selecting local files.
A missing mapping blocks the import with `path_mapping_missing` when direct use is unavailable.
The importer still validates readability, ownership and file identity.

The saved and draft tests for qBittorrent, SABnzbd and NZBGet return `unresolved_folders` pairs
with the media domain and the client folder, or null when the folder could not be determined.
Test probes the configured directory. A particular job may report a different path.
Queue and receipt views allow a manual retry. Saving a mapping checks the newest 100 eligible
path-blocked receipts in that domain and retries those for the same host.
Receipts held by a downloaded-folder
scan are left to that scan.
`path_mapping_changed` means the captured mapping failed revalidation while recording
a preparation failure. A newer revision can still match the same host and remote path
(`src/commands/processing.rs`; see `docs/download-processing.md`).

## Snapshot reconstruction

Supported Sonarr 233 and Radarr 206/242 snapshots reconstruct `RemotePathMappings`
offline in the existing import transaction. Missing local mounts do not prevent
configuration reconstruction. Unknown columns remain reported and privately archived.
Source IDs are application/fingerprint/table scoped. Rows are processed by ascending
source ID; native IDs preserve that order when first inserted into an empty destination.

Exact replay and exact configuration reconciliation do not overwrite destination
configuration. Local revisions, deleted/recreated mapped IDs, changed configuration,
or a duplicate normalized prefix in either direction cause whole-import conflicts. Existing overlapping
records outside the imported set also conflict conservatively. If an existing native
ID order reverses the relative source order of any forward or reverse overlapping
pair, import conflicts instead of silently changing precedence. Nonoverlapping existing
configuration is compatible. Native IDs are never reordered. Dry-run and late errors
roll back configuration, source mappings and archive records together.

## Evidence and limits

The December Sonarr `5c6c271` and Radarr `6aaf5d3` `RemotePathMappingService`
sources both use first-match translation. Rejecting duplicate local directories
is a native safety rule. Source inspection is not runtime equivalence.
`tests/policies_suite/remote_paths.rs` exercises scoped edits, normalized collisions, lost-save
recovery after reopen, Windows/UNC/Unicode paths, same-ID episode and movie copies
from one shared client configuration, and snapshot precedence/replay/rollback.
`frontend/tests/installed-automation-browser.mjs` exercises mapping edits and
lost replies in the installed Providers UI.

No live clients, production databases or media were used. These tests do not
establish Windows local filesystem support, every platform-specific system-folder
policy or V3 wire compatibility. Automatic consumption by download processing
is covered by that feature's own evidence. Mapping deletion never deletes media
or library rows.
