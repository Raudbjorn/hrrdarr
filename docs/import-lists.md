# Import lists

Sonarr's "Import Lists" and Radarr's "Lists", delivered as one domain-aware subsystem: a registry of
external list sources, a per-domain exclusion list, a bounded resumable sync engine and provenance
for every item a list adds. Code lives in `src/import_lists/`; migration file
`0080_import_lists.sql` (see "Migration numbering"). The settings panel is described in
[import-lists-ui section](#ui).

## API

All routes are under `/api/v1/importlist` (generated types: `ImportList*` in
`frontend/src/lib/api.generated.ts`). One resource serves both domains; a list's `media_type` is
`tv` (Sonarr lists) or `movies` (Radarr lists) and cannot change.

| Route | Purpose |
| --- | --- |
| `GET /`, `POST /` | List / create |
| `GET /{id}`, `PUT /{id}`, `DELETE /{id}` | Read / update (revision fenced) / delete |
| `GET /schema` | Implementations with field schemas, domains, default and minimum interval |
| `POST /test`, `POST /{id}/test` | Fetch exactly as a sync does, write nothing; returns `{ok,item_count,error}` |
| `POST /{id}/sync`, `POST /sync` | "Sync now" for one list / every enabled list; `202` with the run(s) |
| `GET /{id}/runs?limit=` | Recent sync runs (at most 32 retained per list) |
| `GET /{id}/items?state=&limit=&offset=` | The list's membership snapshot and what happened to each item |
| `GET/POST /exclusions`, `GET/DELETE /exclusions/{id}`, `DELETE /exclusions/bulk` | Exclusions |
| `GET /{id}/authorization` | Device-authorization status of a list (no network); see [Trakt authorization](#trakt-authorization) |
| `POST /{id}/authorization` | Start (or restart) a device authorization; `201` with the user code and verification URL |
| `POST /{id}/authorization/poll` | Ask the service once whether the code was approved; paced server-side |
| `DELETE /{id}/authorization/session` | Abandon a pending authorization (the existing connection is kept) |
| `DELETE /{id}/authorization` | Disconnect: forget the stored tokens and any session locally |

Naming: upstream names the exclusion sub-resource differently per application
(`importlistexclusion` / `exclusions`); hrrdarr uses `/importlist/exclusions` for both domains with a
`media_type` column.

### Definition

A list has an `implementation`, non-secret `settings`, write-only `secrets`, and these defaults
for the items it adds: `quality_profile_id`, `root_folder_id`, `tag_ids`, `monitor`
(`all | none | first_season | last_season`; movies accept `all | none`), `search_on_add`,
`enable_automatic_add`, TV-only `series_type` / `season_folder`, movie-only `minimum_availability`,
plus `enabled` and `interval_minutes` (not below the implementation's minimum, at most 30 days).
Profile, root folder and tags must exist in the list's own domain. Automatic add requires a
profile and a root folder. At most 64 lists, 200 tags per list, unique case-insensitive names per
domain, 64 KiB bodies. Unknown settings, secrets sent as settings, control characters and
loopback-unsafe URLs (link-local/metadata ranges, URL credentials, fragments) are rejected.

Deleting a quality profile or root folder a list uses does not leave a dangling reference: the
list loses that default and automatic add is switched off (the same policy collection defaults
use). Deleting a tag removes it from the default set.

### Secrets

Secret fields (API tokens, client ids) are stored in one AES-256-GCM envelope bound to the list id
and implementation (a distinct AEAD purpose from provider and notification credentials, so an
envelope cannot be replayed across them), using the independently stored `HRRDARR_PROVIDER_KEY`.
Responses list only `secrets_configured` names; on update an omitted secret is kept and `null`
clears it. Without the key, creating a list that has secrets fails with `503`. Secrets are sent only
in request headers; errors, logs, run journals and test results carry stable class codes, never
URLs, tokens or response bodies.

## Synchronisation

A sync is a durable run (`import_list_runs`): `queued -> running -> succeeded | failed`. Scheduled
runs are queued by the background worker (`import_lists::start`, a 5 s tick) when
`last_sync_at + interval` has elapsed (after a failed run a list is retried after at most 30
minutes); "Sync now" queues a manual run and is idempotent while a run is active (the active run is
returned). A disabled list is not scheduled and a manual sync of it is refused (`409`).

A claimed run does this, with no database transaction held across any network call:

1. **Fetch** the complete list through the provider with the shared bounded transport (below). A
   fetch is all-or-failed: a corrupt document, a failed page, or more than 5000 items fails the run
   (`invalid_response`, `resource_limit`, ...) and the previous snapshot is kept. A valid empty list
   is a complete, successful, empty list. Removal from a list never deletes a library item.
2. **Record the snapshot** (`import_list_items`, at most 5000 rows per list) atomically: duplicates
   (by the list's canonical identity) collapse, items that left the list are dropped, finished
   items keep their state, failed items are retried after one hour and unresolved after one day.
3. **Process pending items**, at most 25 per claim, then re-queue the run if more remain. Continuations advance their persisted ready time so other queued lists receive a pass. Per item:
   resolve the library identity (the list's own TVDB/TMDb id, else for movies the IMDb id through
   the metadata catalog, else an *exact* normalised-title match, with the year when both sides
   know it; an ambiguous or missing match is left `unresolved`, never guessed), skip it when it is
   excluded or already in the library (`existing`), otherwise add it.
4. **Finish**: counters on the run, `last_sync_at` / `last_success_at` / `last_error` on the list.

Crash recovery: a claim sets a lease; a `running` run whose lease expired is reclaimed and resumes
from the stored snapshot and item states without refetching (tested with the source taken away). An
add that committed just before a crash may be recorded as `existing` instead of `added` on resume;
the provenance row is written in the add transaction and is never lost. Fetch failures that can
succeed later (`timeout`, `transport`, `server_error`, `rate_limited`) are retried with 1/4/16 min
backoff for three attempts; configuration, authentication, redirect and malformed-document
failures are not retried.

With automatic add off (or the list disabled/unconfigured) the list is still fetched and its
membership recorded, but nothing is added.

### The add path and provenance

Items are added through `library::add_from_catalog`, the same code the manual "add selected
result" endpoint (`POST /api/v1/tv/series/lookup`, `/movies/lookup`) uses: metadata is fetched
first, then one write transaction creates the series/movie, its episodes/facts, settings, tags and
auto-tagging. For a list add the **exclusion check runs inside that transaction** (so an exclusion
added concurrently cannot be raced past) and so does the **provenance row**
(`import_list_additions`: list id and name, run id, external id, whether search-on-add was
requested). Deleting a list keeps the library records and nulls only the link (the name stays).
The folder is `<root>/<Title> (<Year>)` built from the list's own title/year with path separators,
control characters and a leading dot neutralised and bounded to 200 bytes; no directory is created
(library paths are declarations). The TV season monitor mode is applied to the seasons the catalog
reports (specials are never monitored by `first_season` / `last_season`).

### Search on add

For a monitored add with `search_on_add=true`, the library transaction also records a durable
search request. The list scheduler admits at most four requests per tick into the existing command
worker: one automatic search per monitored episode/movie and enabled automatic-search indexer,
using the normal download-client selection rules. A TV request includes only currently monitored
series, seasons and episodes. An unmonitored add or a disabled search flag creates no request.

Admission is atomic for the whole target/indexer capture. A missing provider key, no eligible
indexer, or a full command pool leaves the request pending and retries after 60 seconds, including
after process restart or deletion of the source list. A capture larger than the shared **1024
command** bound remains pending with `search_on_add_target_limit`; chunked admission is tracked in [issue #67](https://github.com/Raudbjorn/hrrdarr/issues/67). It currently requires fewer monitored
targets/indexers before it can be admitted. There is no partial admission or discarded tail.
The request's durable admitted marker prevents repeated syncs, restart, or pruning completed
command history from submitting the same add's searches again.

The membership API exposes `search_status` (`pending`, `admitted`, or null when no request exists)
and `search_error_code`. `admitted` means commands were queued; it does not claim a successful
search or download. Command progress and results use the existing search command API.

List searches retain background movie availability, monitoring and delay policies. A delayed
selected offer becomes a durable pending candidate, whose normal submission pipeline rechecks
policy and waits until its deadline. Explicit user-search exceptions never apply, even if the list
or library provenance is removed after admission. These are targeted indexer searches, and every
external request runs outside the admission transaction.

Exclusions are keyed by TVDB id (TV) or TMDb id (movies) and are domain-scoped: TV 100 and movie
100 are different rows.

## Providers

Every provider uses `notifications::transport::Transport`: http(s) only, no redirects (a redirect
is the class `redirect`; credentials are never forwarded), no ambient proxy, 10 s request / 3 s
connect / 5 s read timeouts, responses capped at 4 MiB (`resource_limit`), link-local, metadata and
multicast address ranges refused at validation and again for every resolved address (DNS
rebinding), at most 8 concurrent requests, 25 requests per fetch and a 90 s deadline for a whole
fetch. Failure classes: `invalid_settings`, `authentication`, `rate_limited`, `timeout`,
`transport`, `server_error`, `rejected`, `redirect`, `host_denied`, `invalid_response`,
`resource_limit`, `unsupported`.

| Implementation | Domains | Source |
| --- | --- | --- |
| `custom` | TV, movies | Any URL returning a JSON array of objects (`tvdb_id`/`tmdb_id`/`imdb_id`/`title`/`year`, snake_case or camelCase); optional bearer token. A non-array document or a present-but-malformed id fails the fetch. |
| `rss` | TV, movies | RSS 2.0 / Atom feed. Release-style titles (`Show.Name.S01E01…`, `Movie.2020.1080p…`) are parsed to name+year; `Name (2020)` is split; an IMDb id in the link/guid/description becomes the identity. DTDs are refused; size, nesting and node counts are bounded. |
| `trakt` | TV, movies | `popular`, `trending`, `anticipated`, `watched`, user watchlist and user list. `client_id` (header `trakt-api-key`) plus, for private lists, either a device-authorized connection with automatic refresh or a **static** access token (`Authorization: Bearer`); see [Trakt authorization](#trakt-authorization). Optional `client_secret` (a secret) is sent to Trakt's authorization endpoints only: device-code creation, device polls and refreshes. Optional `redirect_uri` (default `urn:ietf:wg:oauth:2.0:oob`) is sent with refreshes only. Neither reaches the list API. |
| `tmdb` | movies | `popular`, `top_rated`, `upcoming`, `now_playing`, a TMDb list, and discover by person, company or keyword. v4 read token as bearer; at most 500 items (20 per page, 25 requests). |
| `imdb` | movies | The public CSV export of an `ls…` list (bounded RFC 4180 parser; TV rows skipped). Resolved to TMDb through the metadata catalog by IMDb id. |
| `stevenlu` | movies | The popular-movies JSON array (default URL overridable); IMDb ids resolved through the catalog. |
| `plex` | TV, movies | The account watchlist (`X-Plex-Token` header, paged by container start/size); GUIDs `tvdb://`, `tmdb://`, `imdb://`. |
| `mal` | TV | A user's anime list by status (`X-MAL-CLIENT-ID`); title and start year only — MAL ids are not mapped to TVDB ids, so items resolve by exact title. |
| `anilist` | TV | A public user's anime list (GraphQL, no auth); movies/music formats skipped; resolved by exact title. |
| `simkl` | TV, movies | `sync/all-items` by status (`simkl-api-key` + bearer token); TVDB/TMDb ids carried. |
| `sonarr`, `radarr` | TV / movies | Another instance's `GET /api/v3/series` / `movie` with `X-Api-Key`, URL-base preserved; optional quality-profile, tag and root-folder-substring filters (AND across filters, OR within one). The remote row id is never an identity. |

## Trakt authorization

A saved Trakt list can be connected to a Trakt account through Trakt's **device authorization**
(the flow for a server without a redirect target): the panel shows a short user code and Trakt's
verification address, the user approves on any device, and hrrdarr receives an access/refresh
token pair. One flow is supported; authorization-code/PKCE is not built. The static-token mode is
unchanged: a list without a connection sends its saved `access_token` (or none, for public lists).
Once a list is connected, the connection is the only credential its syncs and tests use; the
static token is ignored until the connection is removed with Disconnect.

Endpoints follow Trakt's published OpenAPI document (read 2026-12-13): `POST
https://auth.trakt.tv/oauth/device/code`, `POST /oauth/device/token` (`200` tokens, `400` pending,
`404` invalid code, `409` already used, `410` expired, `418` denied, `429` slow down) and `POST
/oauth/token` with `grant_type=refresh_token`. List reads stay on `https://api.trakt.tv`.

**Device sessions** (`import_list_oauth_sessions`, one per list). Start requests a code and stores
it with `interval` and expiry exactly as returned; the device code itself is sealed and never
returned, and it is cleared when the session ends. `POST .../poll` contacts Trakt only when the
session is pending, unexpired and its `next_poll_at` fence has passed; the fence is advanced by a
compare-and-set before the request, so concurrent callers poll at most once per interval, and
nothing is sent after expiry (the session becomes `expired` locally). The same update claims the
poll (`poll_claimed_at`) until its outcome is recorded: while one poll is in flight, other tabs or
manual checks only read the status, so a slow answer that consumed an approved code is never
overtaken by a later `409 already used` or a local expiry. A claim older than 120 s counts as
lost. `429` adds five seconds to the
interval (RFC 8628) for the rest of the session. `400` keeps waiting; `418` ends as `denied`, `410`
as `expired`; `409`, `404`, `401/403` and an unusable `200` end as `failed` with `already_used`,
`invalid_code`, `client_rejected` or `invalid_response`. A server error or transport failure keeps
the session pending and is reported as its `error_code`. Polling is driven by the open settings
panel; if the tab is closed the session waits until the panel polls again or it expires. Starting
again replaces a pending session; an approval that arrives for a replaced session is discarded.
Start, Cancel and Disconnect of one list are serialised in the process (Start holds the lock
across its request to Trakt), so a slow Start completes before a later Cancel, Disconnect or Start
takes effect and can never bring back an abandoned session or replace a newer code.

**Connections** (`import_list_oauth_connections`, one per list). An approval stores the pair,
sealed with the import-list key under its own AEAD context (not the list's secret envelope), with
`expires_at = receipt + expires_in` and `refresh_after = expires_at - min(1 day, expires_in / 2)`.
No token lifetime is assumed; both come from each response. Reconnecting an already connected
list keeps the old connection working until the new code is approved. Every approval gives the
connection a new grant identity (`connection_id`); refresh writes match on it as well as on the
revision, so a refresh still in flight for an earlier grant cannot touch a connection created
after a disconnect and reconnect, even though `revision` restarts at 1.

**Refresh.** A sync or test of a connected list refreshes first when `refresh_after` has passed.
The refresh always uses the saved list's client id, client secret and redirect URI: testing unsaved
edits of a connected list cannot spend or invalidate its refresh token.
Refresh tokens are single-use, so refreshes are serialised per list twice: an in-process lock
makes concurrent syncs, tests and engines of one process wait for the first refresh and then use
its result, and a revision-checked claim (`state='refreshing'`) admits exactly one claimant across
processes; a process that finds another's live claim fails the attempt as
`authorization_refreshing` (retryable). The claimant sends one exchange from its own task (so a
cancelled caller cannot drop a sent request half-handled), and stores the
replacement pair, expiry and next refresh time in one revision-checked `UPDATE`. A list read that
the service rejects (`authentication`) with a token older than one hour is refreshed once more and
retried once. The transport bounds the exchange in two parts: waiting at most 20 s for a free send
slot (a request still queued then was never sent, so the pair is kept) and 10 s for the request
itself; a 60 s overall bound is only a last resort and counts as an unknown outcome.

| Refresh outcome | Result |
| --- | --- |
| `200` with a valid pair | Stored atomically; the sync continues with the new access token |
| Connection refused, still queued after 20 s (never sent), or `429` | Claim released, pair kept; the attempt fails retryably (`transport`, `rate_limited`, ...) |
| `400` (e.g. `invalid_grant`) or other `4xx` | `reconnect_required`, reason `refresh_rejected` |
| `5xx`, timeout or transport failure after sending, unreadable `200` | `reconnect_required`, reason `refresh_ambiguous`; never replayed |
| Claim older than 120 s found (crash, lost write) | `reconnect_required`, reason `refresh_interrupted`; never replayed |
| Stored pair cannot be opened with the key | `reconnect_required`, reason `credentials_unreadable` |

`reconnect_required` drops the stored pair and makes syncs and tests fail fast with the stable
class `reconnect_required` (not retried, no further exchange). The list definition, its snapshot,
run history, provenance and everything it added stay. Authorizing again (Reconnect) replaces the
connection and the list resumes. Disconnect deletes the connection and session locally; it does not
revoke the grant at Trakt (revoke the application in Trakt's settings). Deleting a list deletes its
connection and session. Changing the client id does not touch the connection; the next refresh
with mismatched credentials is refused and requires reconnecting.

Restoring a backup restores the pair that was current when it was taken; if a refresh happened
since, that refresh token was spent and the restored list will need reconnecting.

Status (`GET .../authorization`, type `ImportListAuthorization`) reports `state` (`none`,
`connected`, `refreshing`, `reconnect_required`), `reason`, connection and expiry times, the session
(status, user code, verification URL, interval, expiry, next poll, error class) and the server
clock. Tokens, device codes and Trakt response bodies are never part of a DTO, a stored error or a
log line; logs carry the list id and a stable reason only.

## Migration numbering

The registry is migration **file** `0080_import_lists.sql`. Filename prefixes are historical
names, not execution ordinals. The three histories published by main are retained:

- Fresh databases and the PR history add import lists at **79** and search-on-add at **80**,
  then append Wanted timestamps, library-root health and backups through **83**.
- Main's published history retains Wanted timestamps, library-root health and backups at
  **79–81**, then appends import lists and search-on-add through **83**.
- The earlier main checkpoint through **50–53** and the legacy PR history retain their
  collection compatibility bridge at **83** and search-on-add at **84**, then append
  Wanted timestamps, library-root health and backups through **87**.

Tracker breadth and durable Wanted receipts now append to these histories, finishing at
85 or 89. Download-client capacity (`0092_download_client_capacity.sql`) and then Trakt
authorization (`0096_import_list_authorization.sql`) append after them: ordinals 86 and 87 on the
fresh and main-derived histories, 90 and 91 on the legacy ones. Two earlier PR #32 histories are
also recognized without changing their existing tracker/receipt ordinals; see [migration compatibility](migration-compatibility.md).

Histories sharing a version number are distinguished by every recorded migration, not by
that number alone. Common prefixes follow the fresh-database path.

The new append-only file `0084_import_list_search.sql` adds the search admission outbox and
background-command authority markers. Existing provenance rows with `search_requested=1` are
backfilled as pending requests, including rows whose source list was deleted.

`src/db/mod.rs` and `src/db/legacy_migrations.rs` define the accepted execution histories.
Every recorded name, SQL body and checksum must match one complete prefix; mixed or tampered
histories are rejected. Historical SQL variants remain under `migrations/pr31/`.

A database created by the unpublished PR #31 draft head `1431d97` has a different ledger from
the published one (from version 50) and from main (from version 63, `notifications`). Startup
rejects it before any statement runs, with a message that says so. Convert it into a new database
with the explicit, offline `hrrdarr convert-draft-database --from <draft database> --to <new
database>`; the source is never modified. See [draft database conversion](draft-database-conversion.md).

A database that already completed the published PR #31 version-82 conversion lost the difference
between an absent and an explicit-false collection "search on add" setting. See
[collection policy recovery](collection-policy-recovery.md) for the explicit, dry-run-first
command that restores it from a matching pre-upgrade backup.

The registry creates `import_lists`, `import_list_tags`, `import_list_exclusions`,
`import_list_runs`, `import_list_items`, `import_list_additions`, and triggers for capacity,
identity, revision, run retention and profile/root deletion.

## UI

The "Import lists" settings panel (`#/settings/lists`, `frontend/src/lib/ImportListsPanel.svelte`,
pure logic in `import-list-draft.ts`) is reachable from the settings index and the "Import lists"
nav button and is mounted lazily.

* Each list row shows name, implementation, a TV/Movies badge, enabled state, "Automatic add" or
  "Record only", interval, tag count and the last sync result as a plain-language message (the
  stable error classes above are mapped to sentences). Buttons: Sync now, Edit, Test, Recent syncs,
  Items, Delete (confirm). "Sync all" queues every enabled list.
* Adding: choose an implementation and a media domain (only domains it supports), then a
  schema-driven form. Secrets are password inputs showing "Configured (leave blank to keep)" with a
  "Clear" checkbox for optional ones; values are never rendered and leave component state after
  save. Defaults: quality profile, root folder, tags, monitor, series type / season folder (TV),
  minimum availability (movies), search on add, automatic add, interval, all scoped to the chosen
  domain. Save is blocked client-side (mirroring the server) when automatic add lacks a profile or
  root folder. Test fetches the unsaved draft and writes nothing.
* TV and movie tags load independently. If one catalog fails or contains invalid entries, the
  editor offers Retry for that domain, marks previously loaded choices as stale and shows any
  selected IDs without labels. Retrying does not change the draft or its selections.
* Unknown write outcomes: a lost response or 5xx from a create, update or delete locks every list
  write (Add, Edit, Save, Test, Sync now, Sync all, Delete) in both controls and handlers until
  "Reload import lists" reads the complete saved list. Sync history and optional lookups do not
  delay recovery. For creates, Reload checks the case-insensitive name within the media domain.
  A known ID means the name was taken. An unfamiliar ID could belong to another writer, so
  Reload never discards a create draft or its credentials. Choose Cancel to discard the draft
  and review the saved list. If an update target is missing or its revision changed, the draft
  stays open for copying, but Save and Test are disabled. Cancel and reopen the current list
  before editing it. Deletes use ID. A failed readback keeps both the lock and the draft;
  navigating away does not unlock. A revision conflict refreshes the saved list, while other
  validation errors stay editable. If an unfamiliar ID could be a renamed create, copy your
  edits and cancel to review saved lists before retrying. No write is retried
  automatically. `frontend/tests/ux-recovery-browser.mjs` covers these paths with transport
  faults injected against an in-process mock API;
  `frontend/tests/import-lists-browser.mjs` also drops real create, update and delete responses
  and verifies recovery by ID against the owned fixture.
* Sync status: after "Sync now" the panel polls the runs endpoint sequentially (1 s backing off to
  5 s, at most 600 polls, paused while the tab is hidden, stopped on unmount or a terminal run) and
  shows Queued / Running / Succeeded / Failed with the fetched, added, existing, excluded,
  unresolved, failed and pending counters. "Recent syncs" shows the last 10 runs with their origin;
  "Items" shows the snapshot (state filter, 25 per page).
* Authorization (Trakt lists only, from the implementation schema's `authorization: device`): an
  "Authorization" toggle per list opens a group with the connection state (`role=status`), a
  `role=alert` when a reconnect is required, Connect / Reconnect, Disconnect (confirm), and while a
  code is pending the user code (with Copy), the verification address as a link opened in a new
  tab (only for http(s) addresses), a countdown on the server clock (not a live region) and
  Check approval now / Cancel. The panel polls sequentially at the server's `next_poll_at`, stops at
  approval, denial, expiry, unmount or after 1000 polls, and pauses while the tab is hidden.
* Exclusions: domain filter, paging, add form (domain, TVDB/TMDb id, title, optional year), single
  remove and select-many bulk delete, both with confirmation.
* Messages use `role=status` / `role=alert`; no `innerHTML`; no horizontal overflow at 390 px
  (browser-verified).

Verification: `frontend/tests/import-lists.test.mjs` (draft building per domain, secret handling,
error-message map, API URLs/methods/validation, route) and the real-browser script
`frontend/tests/import-lists-browser.mjs` against the owned `library_ui_fixture` (which merges the
import-list router and runs the real scheduler; see [library-ui.md](library-ui.md)). The script
creates profiles/roots/tags through the public APIs, saves a TV Custom list with a bearer token,
tests it, runs "Sync now" to success, checks via the library API that the series exist with the
list's profile and tag and via `/items` that they are `added`, runs a second sync (items stay
`added`, nothing duplicated), excludes a movie and checks a movie list skips it, points the list at
a broken feed (plain-language `invalid_response`, previous state intact), clears a secret, uses
Sync all, adds/removes/bulk-deletes exclusions, checks mobile layout and that deleting a list keeps
what it added. `frontend/tests/import-lists-trakt-browser.mjs` drives the Trakt authorization group
against the same fixture, whose Trakt fake is mapped over `api.trakt.tv` and `auth.trakt.tv`:
keyboard connect, code/link/countdown, approval picked up by panel polling, a sync with the issued
token, a rejected refresh shown as a reconnect alert with list and library data kept, reconnect, one
refresh of a due token, cancel, disconnect, 390 px layout and no token in the page. Other providers
are exercised in the browser only through Custom.

## Not claimed

* **No real third-party service was contacted.** Every provider is tested against an in-process
  fake that implements the request/response shape this code expects from each service's public
  API as understood by the implementer (not captured from the live service). Real-service drift
  (field names, paging, rate limits, anti-bot measures — IMDb in particular may refuse the CSV
  export to non-browser clients) is unobserved.
* **Trakt authorization is verified against an owned fake, not live Trakt.** The device flow,
  status codes and refresh rotation are implemented from Trakt's published OpenAPI document and
  authentication guide and exercised against an in-process fake that enforces single-use refresh
  tokens. Not observed: Trakt's real response timing, `interval`/`expires_in` values, whether
  `client_secret` or a registered `redirect_uri` is required for a given application, whether a
  refresh also revokes the previous access token, whether an access token is rejected with `401` or
  `403`, and rate limits on the auth host. Only the device flow is built (no
  authorization-code/PKCE), each list holds its own connection (a TV and a movie list on one
  account authorize separately), polling needs the settings panel open, and Disconnect does not
  revoke the grant at Trakt. MyAnimeList / AniList / Plex / Simkl still use static credentials; no
  OAuth flow of those providers is exercised.
* **Search-on-add has a bounded admission limit.** Captures beyond 1024 target/indexer combinations
  remain visibly pending until configuration or monitoring reduces the capture. Chunked admission
  is not implemented. Fixture worker tests do not establish live indexer/download-client behavior.
* **Not the whole Sonarr/Radarr surface.** Not built: CouchPotato (`lst.009`), RadarrList /
  RadarrList2 curated lists (`lst.011`), the Radarr discovery feed `GET /importlist/movie`
  (`api.050`), per-season monitoring copied from a source Sonarr, "tag existing items", list
  cleanup levels (unmonitor/delete removed items) and any destructive cleanup, snapshot import of
  existing lists/exclusions, a health check for failing lists, and a Sonarr-V3-wire-compatible
  route. Folder names do not use the naming templates.
* **Anime title resolution is exact-title only.** MAL/AniList/Simkl-without-TVDB items that the
  metadata catalog does not match by exact normalised title (and year when known) stay
  `unresolved`; there is no anime-id mapping table. Season-specific anime entries commonly will not
  match.
* **Not part of the shared command pool.** Runs are their own durable journal with their own
  bounds (one active run per list, 32 retained, 5000 snapshot rows), not rows in the shared
  1024-slot command capacity; they do not appear in `/api/v1/commands`. A crash-looping process
  that dies inside the same add repeatedly has no attempt cap on lease reclaim.
* **Metadata outages** during processing mark the affected items `failed` (retried after an hour)
  rather than failing the run; the metadata client's own cool-downs are not re-tested here.
* **Exclusion cleanup interplay:** there is no library delete API yet, so "add to exclusions on
  delete" is not wired; exclusions are managed explicitly.
* Verification observed once: the passing counts quoted in the delivering change are single runs
  on one host; the full-suite run is recorded with the change, not here.
