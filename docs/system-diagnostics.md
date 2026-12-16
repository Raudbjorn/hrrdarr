# System diagnostics

The System navigation exposes four views. The authenticated host serves these
routes. Diagnostics have no filesystem browser, path selector or package
installer.

| View | Native route | Scope |
| --- | --- | --- |
| `#/system/events` | `GET /api/v1/system/events` | Startup, health transitions, download refresh, RSS, search, metadata refresh and import list sync |
| `#/system/logs/files` | `GET /api/v1/system/logs/application` | Current application export, `application.txt` |
| `#/system/logs/files/update` | `GET /api/v1/system/logs/update` | Startup version observations, `update.txt` |
| `#/system/updates` | `GET /api/v1/system/updates` | Current application version and recent startup observations |
| `#/system/updates` | `GET` and `POST /api/v1/system/updates/check` | Signed local release check and recent results |

Event queries accept `level` (`info`, `warn`, `error`), `scope` (`tv`, `movies`,
`system`), `ascending`, `limit` (1 to 200, default 50) and `offset` (default 0).
The server reads count and records together, ordered by event ID. Expand
individual rows for source, ID and UTC timestamp.

The two log catalogs each expose one bounded virtual text file when records
exist. GET the catalog route followed by `/application.txt` or `/update.txt`
respectively. Append `?download=true` for an attachment. The filenames are
fixed. Input never selects a disk file. Export times are Unix seconds.

## Clearing a view

Each clear action asks for confirmation. The events clear button only appears
without filters because it covers every page and domain. DELETE the events
or corresponding log catalog route with `{"through":123,"confirm":true}`,
using the latest `through` from that route. A new record prevents a stale
clear with HTTP 409. Refresh and review before retrying.

Each action clears only the chosen projection. Application log text and event
visibility are independent. Clearing update log text preserves version history.
This is a visibility change. It cannot erase backups, underlying command records,
other projections or external logs.

## Storage and update boundaries

Migration `0128_system_events.sql` retains at most 4096 events and 64 startup
version observations. Transition triggers participate in the originating write
transaction. They store only fixed categories, states, levels, scopes and
timestamps. The application renders messages from those codes. Startup capture
records the running package's numeric version without environment values or
raw host output. No previous history is reconstructed.

Updates are operator-managed. Observations record package versions seen at
startup, including repeats. They do not establish a release date, installation
time, current upstream version or an actual upgrade. External package manager logs
are outside the application.

## Signed local release checks

On an installation with administrator sign-in, **System → Updates** shows
the running version, startup history, channel, platform and the latest check.
Installation stays unavailable even for a valid newer release. Use the normal
deployment process for upgrades and recovery. A process restart alone cannot
safely replace the binary, web assets and database.

Checks are off by default. To opt in on GNU/Linux with a local database, an
operator supplies all three settings and restarts the service.

| Environment variable | Operator input |
| --- | --- |
| `HRRDARR_UPDATE_DIRECTORY` | Absolute path to a dedicated local directory. Keep it separate from the executable directory and database directory. Neither may contain the other. |
| `HRRDARR_UPDATE_CHANNEL` | `stable` or `preview` |
| `HRRDARR_UPDATE_PUBLIC_KEY` | The publisher's 32-byte Ed25519 public key in 64 hexadecimal digits. Obtain and verify it independently of the release directory. Keep the signing key off this host. |

Mount a local, read-only directory whose contents are published together.
The service reads four fixed names. Symlinks, hard-linked files, special files
and empty artifacts are refused. It never makes a network request, writes
release files, runs candidate code or unpacks the archive.

| File | Format |
| --- | --- |
| `manifest.json` | At most 16 KiB of UTF-8 JSON as specified below |
| `manifest.sig` | 64 raw bytes of detached Ed25519 signature over the exact manifest bytes, including any final newline |
| `hrrdarr` | Candidate binary up to 512 MiB |
| `web.tar.gz` | Matching browser bundle up to 512 MiB |

The signed object must have exactly these fields.

| Field | Value |
| --- | --- |
| `product`, `format` | String `hrrdarr` and integer `1` |
| `channel`, `target` | Configured channel and exact platform shown on the Updates page, for example `x86_64-unknown-linux-gnu` |
| `version` | Canonical numeric `major.minor.patch` string without leading zeroes, suffixes or metadata |
| `binary_sha256`, `web_sha256` | Each artifact's SHA-256 in 64 hexadecimal digits, computed over the original file bytes |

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

Startup and six-hour checks share one slot with manual checks. An overlapping
request observes the existing work. Each completed attempt emits one
`release_check` outcome and adds one record to the 32-entry log under
**Recent checks since startup**. A failed check retains the reason and the
prior observation. Fix the local files and choose **Check for updates** to
retry. This process-local log resets on restart, independently of the
persistent startup observations and their downloadable export.

This flow has no installer. It cannot claim target write permission, staging,
backup, trial startup, readiness, a restored state or rollback. It never
triggers the application-update notification or a V3 installation command.

## V3 coverage

Both `/sonarr/api/v3` and `/radarr/api/v3` expose GET `/log`, `/log/file`,
`/log/file/{filename}`, `/log/file/update`, `/log/file/update/{filename}` and
`/update`. Each event and application export contains the mounted domain plus
system entries. Update observations are common to the host. V3 log paging
supports `page`, `pageSize`, `level`, `sortKey` of `time` or `id` in insertion
order, and `sortDirection` of `ascending` or `descending`. The update endpoint
reports only the running version with installation disabled. Native clears are
synchronous and have no V3 command aliases.

Run `cargo test --locked --test system_diagnostics` for the HTTP and storage
contract. Against a locally served frontend,
`UI_URL=http://127.0.0.1:PORT node frontend/tests/system-diagnostics-browser.mjs`
uses mocked HTTP replies for navigation, filtering, log display, confirmation,
stale recovery and the operator-managed status.

Run `cargo test --locked --test system_updates` for the installed HTTP tests
and `cargo test --locked --lib diagnostics::releases` for the schedule and
input checks. After building the application and browser assets, run
`HRRDARR_TEST_BINARY=target/debug/hrrdarr node frontend/tests/system-updates-browser.mjs`
from the repository root. The test uses disposable keys and a private
installation for startup, rejection and manual recovery.
