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
time, current upstream version or an actual upgrade. The server offers no
release check, install, download or rollback action. External updater logs are
outside the application.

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
