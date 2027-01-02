# System diagnostics

The authenticated host serves the System views below. The operator selects a release by version. Requests cannot choose
files or supply an installation path.

| View | Native route | Scope |
| --- | --- | --- |
| `#/system/status` | `GET /api/v1/system/status` | Process, runtime routes and declared library storage |
| `#/system/tasks` | `GET /api/v1/system/tasks` | Configured schedules and their command receipts |
| `#/system/events` | `GET /api/v1/system/events` | Startup, health transitions, download refresh, RSS, search, metadata refresh and import list sync |
| `#/system/logs/files` | `GET /api/v1/system/logs/application` | Current application export, `application.txt` |
| `#/system/logs/files/update` | `GET /api/v1/system/logs/update` | Startup version observations, `update.txt` |
| `#/system/updates` | `GET /api/v1/system/updates` | Current application version and recent startup observations |
| `#/system/updates` | `GET` and `POST /api/v1/system/updates/check` | Signed local or HTTPS release checks, launcher availability and installation history |
| `#/system/updates` | `POST /api/v1/system/updates/install` | Confirm the latest verified candidate |

## Status and tasks

Status groups up to 256 roots by filesystem device. It identifies unavailable
roots and flags truncated inventories. A failed refresh leaves prior readings
marked stale. Signed-in operators can filter the running host's API and feed
templates by method or path and inspect duplicate registrations. The native
probe stops before any handler runs. It excludes implicit HEAD and OPTIONS.
After changing routes, refresh the candidate list with
`python3 tools/native_routes.py` and verify it with `--check`.
Restart requires supervisor acknowledgement. Shutdown and accepted restarts
drain in-flight work. Sign back in after restart to inspect unresolved work.

The Tasks view reads the existing worker schedules, including enabled RSS,
download, list and recycle jobs, metadata passes, series mappings, collections,
health, housekeeping, backups and configured signed release checks. Times
come from the worker. A missing deadline can mean a run is active or there
has been no first tick. The list accepts `limit` from 1 to 100 and `offset`
from 0 to 1000000. Paths below are relative to `/api/v1/system/tasks`.

| Request | Result |
| --- | --- |
| `GET /{key}` | Current policy revision, interval, last run, deadline and latest command |
| `POST /{key}/run` | Send the current `{"revision":"..."}` after confirmation. A 202 includes the accepted command ID. |
| `GET /{key}/runs/{id}` | Read that exact run after reconnecting, even when a newer run exists. |
| `POST /{key}/runs/{id}/cancel` | Send `{}` for a cancellable run. Completed effects are preserved. |

Both writes require a signed-in administrator and tab proof. On 409, refresh
and review the new state. A lost acknowledgement without an ID leaves the
outcome unknown. The browser stores only the task key and command ID in the
tab and never replays a mutation automatically. An unavailable receipt cannot
confirm success. Lists and release checks cannot be cancelled. Backups,
collections and scene mapping support cancellation while queued. Recycle
cleanup also allows cancellation while waiting to retry. Maintenance stops
between committed batches. Each receipt includes priority, an optional integer
percentage and the current cancellation policy.

### Schedule ownership

The two applications share one instance of each system job. The table maps
the twelve scheduled declarations in each pinned application. Configured
schedules appear when their source is enabled. Manual, targeted and automatic
work use the same owners.

| Job | TV | Movie | Effect of manual execution |
| --- | --- | --- | --- |
| Download refresh | 1 min default | Per client, 1 min default | Advance only the matching client, domain and policy revision |
| RSS | Per schedule | Per schedule | Advance only the matching indexer and selection policy |
| Check import lists | 5 min | Shared | A full check advances the clock. A single list changes only its own freshness. |
| Trim commands | 5 min | Shared | Advance retention only |
| Clear expired cache | 5 min | Shared | Advance expiry only |
| Housekeeping | 24 h | Shared | Advance orphan cleanup only |
| Check health | 6 h | Shared | A full pass advances the clock. Scoped rechecks and startup alone do not. |
| Check for updates | 6 h | Shared | Advance on completion, including a failed verification |
| Library refresh | 12 h | 24 h | Full passes advance their own domain. A targeted refresh leaves the deadline intact. |
| Scene mapping or collections | 3 h per enabled series | 24 h for all collections | Advance after execution, with provider backoff where applicable |
| Recycle cleanup | 24 h | 24 h | Advance only the configured bin policy in the requested domain |
| Backup | 1 to 7 days | Shared | Only a scheduled backup moves the deadline |

Overdue intervals coalesce. Pending work keeps its identity across restarts.
A cancelled request that never started cannot masquerade as a completed pass.
Download, RSS, scheduled backup and recycle commands queued before migration
0159 lack the schedule revision that admitted them. They finish without changing
the current deadline. If it is overdue, the next tick can run that job once
more. New commands record their revision at admission.
See [maintenance](housekeeping.md) for retention and cancellation boundaries.
The manual-only diagnostic runs for four seconds, yields the worker between
ticks and resumes against its stored deadline. An unknown diagnostic name
settles as failed without executing it or returning the stored name to a client.

Active maintenance, metadata and mapping passes share a history of up to 1024
completed receipts. A mapping change retires its receipts. The list dispatcher
and diagnostic timer each keep 128 completed receipts. Release checks retain
32 sanitized receipts and their deadlines across restarts. Other jobs use their
own command history.

## Event search and log files

Event queries accept `level` (`trace`, `debug`, `info`, `warn`, `error`), `scope`
(`tv`, `movies`, `system`), `ascending`, `limit` (1 to 200, default 50) and
`offset` (default 0). The optional `search` text accepts up to 128 characters
without control characters. It matches literal substrings of the displayed
scope, source, level, subject or message, ignoring ASCII case, before paging.
Entries include structured `component`, `method`, `exception` and
`exception_type` context when available. Expand individual rows for source,
component, ID and UTC timestamp.

The two log catalogs (`application` and `update`) list real rotated disk log
files (`hrrdarr.txt`, `hrrdarr.0.txt`, ..., `hrrdarr.debug.txt`,
`hrrdarr.trace.txt`, and `update.txt`, `update.0.txt`, ...) when disk logging is
configured. For application logs, the bounded DB projection (`application.txt`)
remains listed alongside `hrrdarr*.txt` whenever logged DB event rows exist; for
update logs, the DB version-observation projection shares the `update.txt`
filename and serves as a fallback when no active disk `update.txt` file exists.
GET the catalog route followed by `/{filename}` to read or append `?download=true`
for an attachment. Filenames are validated against a strict allowlist; symlinks,
hard links, non-`0600` files, and traversal inputs are refused.

## Clearing a view

Each clear action requires administrator sign-in, tab proof and confirmation.
An application key cannot clear any projection. The events clear button only appears
without filters because it covers every page and domain. DELETE the events
or corresponding log catalog route with `{"through":123,"confirm":true}`,
using the latest `through` from that route. A new record prevents a stale
clear with HTTP 409. Refresh and review before retrying.

Clearing the `application` or `update` log catalog prunes the corresponding
rotated disk log files alongside the DB `logged` rows without touching backups,
command history, or the other stream. Clearing `events` clears event visibility
and in-memory structured entries without erasing disk files or backups.

## Storage and update boundaries

Each event of a command also keeps its `command_id`, its `error_code`, a `subject` (the
title, indexer, download client or list) and, for a title, its `library_id`. System →
Events shows them. The log files and the V3 log routes leave them out. A search that ends
with `no_eligible_release` is recorded as `info`: nothing failed, there was only nothing to
download yet. Events from before migration 0242 have none of these fields.

Migration `0128_system_events.sql` retains at most 4096 events and 64 startup
version observations. Transition triggers participate in the originating write
transaction. They store fixed categories, states, levels, scopes and
timestamps. The application renders messages from those codes. Startup capture
records the running package's numeric version without environment values or
raw host output. No previous history is reconstructed.

Migration 0177 omits routine automatic download refresh starts and successes
from Events and the downloadable log. Retries, failures, cancellations and
success after a retry remain visible. A successful poll also records recovery
if the previous retained success or failure for that client revision and
media domain was a failure. Manual activity, including a manual request
joined to an automatic refresh, remains visible from the request onward.
Command history and existing events are unchanged.

Updates are operator-managed. Observations record package versions seen at
startup, including repeats. They do not establish a release date, installation
time, current upstream version or an actual upgrade. External package manager logs
are outside the application.

## Signed local release checks

On an installation with administrator sign-in, **System → Updates** shows
the running version, startup history, channel, platform and the latest check.
A supported supervisor can install a verified newer version on request.
For other deployments, continue using the existing package manager or service
deployment process.

Checks are off by default. To opt in on GNU/Linux with a local database, an
operator supplies the source directory and public key, chooses a channel and restarts the service.

| Environment variable | Operator input |
| --- | --- |
| `HRRDARR_UPDATE_DIRECTORY` | Absolute path to a dedicated local directory. Keep it separate from the executable directory and database directory. Neither may contain the other. |
| `HRRDARR_UPDATE_CHANNEL` | Overrides General settings. Choose `stable` (default) or `preview`. |
| `HRRDARR_UPDATE_PUBLIC_KEY` | The publisher's 32-byte Ed25519 public key in 64 hexadecimal digits. Obtain and verify it independently of the release directory. Keep the signing key off this host. |

Mount a local, read-only directory whose contents are published together.
The check reads four fixed names. Symlinks, hard-linked files, special files
and empty artifacts are refused. A local check never makes a network request, writes
release files, runs candidate code or unpacks the archive.

| File | Format |
| --- | --- |
| `manifest.json` | At most 16 KiB of UTF-8 JSON as specified below |
| `manifest.sig` | 64 raw bytes of detached Ed25519 signature over the exact manifest bytes, including any final newline |
| `hrrdarr` | Candidate binary up to 512 MiB |
| `web.tar.gz` | Matching browser bundle up to 512 MiB |

The signed object accepts only these fields.

| Field | Value |
| --- | --- |
| `product`, `format` | String `hrrdarr` and integer `1` |
| `channel`, `target` | Configured channel and exact platform shown on the Updates page, for example `x86_64-unknown-linux-gnu` |
| `version` | Canonical numeric `major.minor.patch` string without leading zeroes, suffixes or metadata |
| `binary_sha256`, `web_sha256` | Each artifact's SHA-256 in 64 hexadecimal digits, computed over the original file bytes |
| `release_date` | RFC3339 timestamp, required for HTTPS and optional for local manifests |
| `changes` | Optional object containing `new` and `fixed` arrays, each with up to 64 nonblank lines of up to 512 characters |

### HTTPS release feed

To use HTTPS instead of a locally published directory, set
`HRRDARR_UPDATE_FEED` to a public HTTPS directory ending in a slash, for example
`https://github.com/Raudbjorn/hrrdarr/releases/latest/download/` once the first
signed stable release ships. Do not include credentials, query strings or
fragments. The V3 metadata exposes the binary URL. Keep the same independent
public key and channel. Make `HRRDARR_UPDATE_DIRECTORY` writable by the service.
The checker reserves a private `.hrrdarr-feed` cache inside that directory.
Allow space for two 512 MiB files and a temporary replacement. Never share
that cache between instances.

Each check fetches the manifest and signature first. All four asset names
are prefixed with the platform and a hyphen, for example
`aarch64-unknown-linux-gnu-manifest.json`. Downloads allow five HTTPS redirects,
a 10-second connect timeout and 180 seconds per file. A matching version
needs no remote payload download. Newer signed offers use cached files only
if their digests still match. A failed check disables installation.

A valid signature is required before decoding the manifest. Older versions
fail. A matching version reports current and a newer version reports available
only after both digests match. These observations apply to the bytes checked.
A signed candidate may still be incompatible, stale, or replaced later.
The check establishes neither publisher provenance beyond the operator's
key nor that this is the latest release. No production publisher is bundled.

### Operator API and log

The authenticated native route `/api/v1/system/updates/check` accepts GET to
read status and POST with JSON `{}` to request a check. Requests cannot change
the source. A configured POST returns 202. Poll GET while `checking` is true.
An unavailable source configuration returns 200 with `unsupported` and no
check. These routes are absent on hosts without administrator sign-in.

Both V3 check commands (`ApplicationUpdateCheck` and `ApplicationCheckUpdate`)
require operator rights, since even checking can download both artifacts.
A concurrent check invalidates a pending installation probe. Reload the offer
after the check settles.

Startup and six-hour checks share one slot with manual checks. An overlapping
request observes the existing work. Each completed attempt emits one
`release_check` outcome and adds one record to the 32-entry log under
**Recent checks since startup**. A failed check retains the reason and the
prior observation. Fix the local files and choose **Check for updates** to
retry. This process-local log resets on restart, independently of the
persistent startup observations and their downloadable export. The Tasks view
keeps separate durable receipts. Startup revalidates the signed files while
preserving a future deadline. A persisted result cannot authorize installation.

### Install a checked release

Both `/sonarr/api/v3/update` and `/radarr/api/v3/update` report the latest
verified offer and installed version. Local offers have no download URL.
With the application's key and V3 operator rights, POST
`{"name":"ApplicationUpdate","version":"1.2.3"}` to its `/api/v3/command`.
Omitting the version selects the newest checked offer. A completed command
acknowledges dispatch. Read installation history after restart for the outcome.

For native installation use an administrator session. The System page
requires the latest successful check to identify a newer release. Confirm its
version explicitly. Checks, including scheduled checks, never start an install.

Use a dedicated service account and start the original `hrrdarr` executable
with `--supervise`. Keep that entry point, its sibling `web/` and the
`.hrrdarr-updates/` directory together. The launcher owns one local installation
and one database. Continue to start the original launcher after every upgrade.

| Requirement | Supported layout |
| --- | --- |
| Service | GNU/Linux, loopback listener, installed UI, administrator sign-in, a configured source and trusted publisher key |
| Application | Service-owned directory containing `hrrdarr` and `web/`. Allow the service to create directories and execute files there. |
| Data | Set `HRRDARR_DATABASE_PATH` to the absolute path of a persistent local database. Use a singly linked, service-owned file with mode 0600. Resolve pending restores first. |
| Separation | Keep application, data and release trees disjoint. The service owns the application and data directories with no group or other writes. Use real paths with no symlink components. Keep application files away from libraries, recycle bins and backup folders. Avoid bind-mount aliases, which path checks cannot detect. |
| Space | Allow for a staged binary and browser bundle, rollback snapshot, replacement database, any migration snapshots and the normal update archive. |

The signed binary must implement this launcher's trial protocol and report the
signed package version. The operator's key authorizes executable code. Verify the
publisher and the distribution process independently. The launcher provides no
sandbox for a compromised publisher.

Package the browser build as a single gzip-compressed tar. Include just
`index.html` and flat, content-hashed files in `assets/`, optionally inside a
single `web/` directory. For example, after building the frontend, run
`tar --format=ustar -czf web.tar.gz -C frontend/dist index.html assets`.
The installer rejects links, duplicate names, extra entries, nonregular files,
extended headers, invalid checksums and trailing payloads. Limits are 4,096
records, paths of 255 bytes, 1 MiB for the index and 512 MiB for the full
uncompressed tar stream. The index must reference nonempty JS and CSS assets.

For the native API use the current administrator session, its tab proof and
same-origin headers. POST `{"version":"1.2.3"}` to
`/api/v1/system/updates/install`, substituting the exact offered version.
An application key alone cannot authorize this operation. A 202 response
acknowledges the request. If the connection drops, read status after signing
back in before deciding whether to retry. A 409 calls for another check of
the candidate, target, permissions or pending restore.

### Progress and recovery

1. The worker records the request, stops taking new work and drains in-flight
   requests and workers. It rechecks the signed manifest, copies both artifacts
   into an unpublished directory, and verifies the staged bytes. A rejection
   keeps the prior installation active.
2. The worker creates a self-contained database snapshot beside the live file.
   It checks integrity, foreign keys and migration history, then seals the size,
   digest, destination and attempt ID. The default backup folder also receives
   a normal update ZIP. A custom backup destination stays untouched. The
   private rollback copy is temporary in either case.
3. The supervisor waits for the worker to exit before starting the staged
   version. The trial opens and migrates the database, binds the listener,
   checks the browser bundle and exercises the layered UI and authentication
   status routes internally. Traffic, command claims, list sync and notification
   delivery wait for the launcher's durable commit. A configured application
   update notification receives one system outbox event on success.
4. A failed or interrupted trial returns to the prior binary and web bundle.
   The launcher verifies the snapshot, excludes other database owners, removes
   trial sidecars and atomically restores the matching database. A trial has
   180 seconds to signal readiness. After a supervisor interruption, restart
   the same original launcher with the same data path. An interrupted
   preparation cancels without replacing the database. A committed installation
   starts the selected worker even if the acknowledgement was lost.
5. If recovery cannot verify the saved bytes or obtain ownership, startup
   stops. Preserve the application tree, database, sidecars and recovery
   directory. Resolve storage or ownership problems before restarting. Keep
   independent backups for operator recovery after a committed upgrade.

System shows the latest 32 install attempts, newest first. Each entry moves
from pending to failed, restored or installed. The launcher persists the
selection and these outcomes together in `.hrrdarr-updates/state.json`.
The process log emits `release_install` with the attempt ID, version and phase.
The check endpoint returns `installations` and an `install_unavailable` reason
for unsupported layouts. Startup observations and their downloadable log are
separate. A failure during staging or trial can require signing back in even
when the prior release remains active.

## V3 coverage

Both `/sonarr/api/v3` and `/radarr/api/v3` expose GET `/log`, `/log/file`,
`/log/file/{filename}`, `/log/file/update`, `/log/file/update/{filename}` and
`/update`, plus direct authenticated file routes `/sonarr/logfile/{filename}`,
`/radarr/logfile/{filename}`, `/sonarr/updatelogfile/{filename}` and
`/radarr/updatelogfile/{filename}`. Each event and application export contains
only the mounted domain plus system entries. Update observations and rotated
update logs are common to the host. V3 log paging supports `page`, `pageSize`,
`level` (`trace`, `debug`, `info`, `warn`, `error`, `all` as minimum severity),
`sortKey` of `time` or `id`, and `sortDirection` of `ascending` or `descending`,
projecting `logger`, `method`, `exception` and `exceptionType` context. Operator-
confirmed V3 commands `ClearLog`, `DeleteLogFiles` and `DeleteUpdateLogFiles`
prune rotated disk log files alongside DB records. Without a verified offer the update endpoint reports
only the running version with installation disabled.

## Native System checks

Run the operator journeys from the repository root after installing the locked
frontend dependencies and Playwright Chromium. Status and diagnostics fixtures
simulate failure and stale data. Tasks runs a real backup in a disposable
installation before simulating lost responses and cancellation races.

```sh
cargo test --locked --test policies_suite -- root_folders::
cargo test --locked --test commands_suite -- commands_api:: housekeeping_commands::
cargo test --locked --test system_suite -- filesystem_api:: runtime_logging::
python3 tools/native_routes.py --check
cargo build --locked --bin hrrdarr
npm --prefix frontend run build
export HRRDARR_TEST_BINARY="$(pwd)/target/debug/hrrdarr"
npm --prefix frontend run browser:installed
node frontend/tests/system-tasks-browser.mjs
node frontend/tests/run-ui-fixture.mjs system-status
node frontend/tests/run-ui-fixture.mjs system-diagnostics
```

Run the grouped checks from the repository root.

```sh
cargo test --locked --lib -- diagnostics::releases:: backup::upgrade::
cargo test --locked --test system_suite -- system_updates:: system_operations:: startup_logging:: system_tasks:: system_diagnostics::
cargo test --locked --lib -- root_folders::routes::
cargo test --locked --test persistence_suite -- backup_restore::
```

Run `tests/support/with-upgrade-binary.sh` as in CI. To do it manually, build a separate copy of this source with
package version 1.2.3 in its Cargo manifest and matching lockfile. Set
`HRRDARR_TEST_UPGRADE_BINARY` to that trusted test executable and run
`cargo test --locked --test system_suite -- --ignored signed_upgrade_commits_once`.
The test signs the program and a fixture web bundle with a disposable key,
then verifies a cold restart, the active bundle and a single outbox event.

After building the application and browser assets, run
`HRRDARR_TEST_BINARY=target/debug/hrrdarr node frontend/tests/system-updates-browser.mjs`
from the repository root. The test uses disposable keys and a private
installation for startup, rejection and manual recovery. It simulates launcher
responses for browser error and reconnection states.
