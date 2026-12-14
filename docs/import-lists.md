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
| `POST /{id}/runs/{run_id}/resume` | Re-queue the list's newest run when it stopped as `interrupted`; `202` with the run |
| `GET /{id}/items?state=&limit=&offset=` | The list's membership snapshot and what happened to each item |
| `GET/POST /exclusions`, `GET/DELETE /exclusions/{id}`, `DELETE /exclusions/bulk` | Exclusions |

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
minutes, except after an `interrupted` run; see below); "Sync now" queues a manual run and is
idempotent while a run is active (the active run is returned). A disabled list is not scheduled and
a manual sync of it is refused (`409`).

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
the provenance row and any search-on-add request are written in the add transaction, are never
lost, and are never created twice (the resumed item finds the committed library record). Fetch
failures that can succeed later (`timeout`, `transport`, `server_error`, `rate_limited`) are retried
with 1/4/16 min backoff for three attempts; configuration, authentication, redirect and
malformed-document failures are not retried.

Repeated interruptions are bounded. Each reclaim of an expired lease increments the run's
`interruptions` in the claim transaction. The count returns to zero whenever the run makes
persisted progress: its snapshot is recorded, an item settles, or a pass completes. Ordinary
25-item continuations re-queue the run, so they are never reclaims and never consume the budget;
caught fetch failures use `attempts` instead. The third consecutive reclaim without progress fails
the run with the static `error_code` `interrupted` (also the list's `last_error`), and the same
claim moves on to the next runnable list. The failed run keeps its fetched snapshot, settled item
states, counters and provenance; pending items stay pending. Scheduled syncs of that list are
paused, because rescheduling would restart the same crash loop. Recovery is explicit:

* **Resume** (`POST /{id}/runs/{run_id}/resume`) re-queues the same run with its interruption
  count reset. When the run had already recorded its snapshot, it continues from that snapshot
  without refetching and keeps its counters. A run interrupted before its snapshot was recorded
  has nothing to continue from, so Resume fetches the list like its first attempt (and can meet
  the same source failure or changed contents).
  Only the list's newest run can be resumed, only when it failed as `interrupted`, and only while
  the list is enabled (`409` with `import_list_run_not_resumable`, `import_list_run_superseded` or
  `import_list_disabled` otherwise).
* **Retry** ("Sync now" / "Sync all") starts a new run that refetches the list. The snapshot
  merge keeps finished items, so nothing is added twice. The older interrupted run can then no
  longer be resumed.

A successful run (either way) clears `last_error` and scheduling resumes. If the item that stops
the process is still pending, either path can reach the bound again; the bound limits each run,
not the number of explicit retries.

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
search request. The list scheduler visits at most four requests per tick and admits them into the
existing command worker: one automatic search per monitored episode/movie and enabled automatic-search indexer,
using the normal download-client selection rules. A TV request includes only currently monitored
series, seasons and episodes. An unmonitored add or a disabled search flag creates no request.

Admission of a capture of at most the shared **1024 command** bound is atomic for the whole
target/indexer capture, as before. A missing provider key, no eligible indexer, or a full command
pool leaves the request pending and retries after 60 seconds, including after process restart or
deletion of the source list.

A larger capture (for example a long-running monitored series multiplied by several indexers) is
admitted in bounded durable chunks instead of being refused:

* **Capture.** The first admission attempt that finds more than 1024 commands fixes the capture:
  the number of monitored targets and the largest target ID at that moment (episode IDs for TV,
  the movie ID for movies; the request's domain decides which, so equal numbers never mix). It is
  stored on the request (`chunked_at`, `capture_max_target`, `targets_total`), not as one row per
  target, so retained state is constant per request however large the capture. Requests, like
  all search-on-add intent, are retained with their addition.
* **Chunks.** Each step admits the next whole targets after the cursor, in ID order, with one
  automatic search per target and enabled automatic-search indexer: at most 256 commands per
  chunk, and only while fewer than 512 commands (half of the shared pool, of every kind) are
  active. The commands, their background-authority markers and the advanced cursor
  (`cursor_target`, `targets_admitted`, `commands_admitted`) commit in one transaction. A crash or
  failure inside a chunk rolls the whole chunk back; a crash after it keeps it. A database trigger
  only lets the cursor and counters advance.
* **Fairness.** At most four requests are visited per scheduler tick. After a chunk the request
  moves behind other due requests. While an all-at-once request waits for command capacity, a
  chunked request does not admit and records `command_history_full`, so it cannot keep taking the
  slots the smaller request needs.
* **Changes between chunks.** Targets are re-checked when their chunk is admitted. A target that
  was deleted or unmonitored is skipped; one monitored again, or added with an ID within the
  captured bound, is included (so the admitted count can differ from `targets_total`). Each chunk
  uses the indexers enabled for automatic search at that moment, at their current revision: an
  edited indexer continues at its new revision, a disabled or deleted one is not used for the
  remaining targets, and an indexer added later is used for them. With no usable indexer, no key,
  or more than 256 automatic-search indexers in the domain, the request waits with
  `no_search_indexer`, `key_unavailable` or `search_on_add_target_limit` and continues once that
  is fixed. Deleting the source list keeps the request (the provenance link is nulled); deleting the
  series or movie removes the request with its addition. Pruning terminal command history removes
  command rows only; the cursor, not the history, prevents re-admission.

The request's durable admitted marker prevents repeated syncs, restart, or pruning completed
command history from submitting the same add's searches again.

The membership API exposes `search_status` (`pending` until every chunk is queued, then
`admitted`, or null when no request exists), `search_error_code` and the progress fields
`search_progress` (`pending`: nothing queued yet; `partial`: some chunks queued and more remain;
`admitted`: everything queued; `blocked`: waiting for a configuration change, i.e.
`key_unavailable`, `no_search_indexer` or `search_on_add_target_limit`), `search_targets_total`,
`search_targets_admitted` and `search_commands_admitted`. Waiting for capacity is `pending` or
`partial`, not `blocked`. Requests admitted before this migration report admitted without counts.
`admitted` means commands were queued; it does not claim a successful search or download. Command
progress and results use the existing search command API.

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
| `trakt` | TV, movies | `popular`, `trending`, `anticipated`, `watched`, user watchlist and user list. `client_id` (header `trakt-api-key`) plus an optional **static** access token (`Authorization: Bearer`). |
| `tmdb` | movies | `popular`, `top_rated`, `upcoming`, `now_playing`, a TMDb list, and discover by person, company or keyword. v4 read token as bearer; at most 500 items (20 per page, 25 requests). |
| `imdb` | movies | The public CSV export of an `ls…` list (bounded RFC 4180 parser; TV rows skipped). Resolved to TMDb through the metadata catalog by IMDb id. |
| `stevenlu` | movies | The popular-movies JSON array (default URL overridable); IMDb ids resolved through the catalog. |
| `plex` | TV, movies | The account watchlist (`X-Plex-Token` header, paged by container start/size); GUIDs `tvdb://`, `tmdb://`, `imdb://`. |
| `mal` | TV | A user's anime list by status (`X-MAL-CLIENT-ID`); title and start year only — MAL ids are not mapped to TVDB ids, so items resolve by exact title. |
| `anilist` | TV | A public user's anime list (GraphQL, no auth); movies/music formats skipped; resolved by exact title. |
| `simkl` | TV, movies | `sync/all-items` by status (`simkl-api-key` + bearer token); TVDB/TMDb ids carried. |
| `sonarr`, `radarr` | TV / movies | Another instance's `GET /api/v3/series` / `movie` with `X-Api-Key`, URL-base preserved; optional quality-profile, tag and root-folder-substring filters (AND across filters, OR within one). The remote row id is never an identity. |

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
85 or 89. Two earlier PR #32 histories are also recognized without changing their existing
tracker/receipt ordinals; see [migration compatibility](migration-compatibility.md).

Histories sharing a version number are distinguished by every recorded migration, not by
that number alone. Common prefixes follow the fresh-database path.

The new append-only file `0084_import_list_search.sql` adds the search admission outbox and
background-command authority markers. Existing provenance rows with `search_requested=1` are
backfilled as pending requests, including rows whose source list was deleted.

The append-only file `0094_import_list_admission.sql` appends to every accepted history. It adds
the bounded `interruptions` counter to `import_list_runs`, with a trigger that only lets it advance by one or reset. Existing runs start at
zero. It also adds the chunked-admission capture and progress columns to
`import_list_search_requests`, guarded by a trigger that lets progress only advance within a fixed
capture and keeps an admitted request final. Existing requests keep a null capture and zero
counters (admitted ones report no counts).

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
  unresolved, failed and pending counters. When the newest run failed as `interrupted`, the row
  explains that scheduled syncs are paused and offers **Resume** next to Sync now. "Recent syncs"
  shows the last 10 runs with their origin; "Items" shows the snapshot (state filter, 25 per page).
* Search on add: each item shows whether its search is waiting, partly submitted (targets of the
  capture and searches queued so far, with the current wait reason), submitted, or blocked by
  configuration. A partly submitted search is never shown as submitted.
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
what it added. Only the Custom provider is exercised in the browser.

## Not claimed

* **No real third-party service was contacted.** Every provider is tested against an in-process
  fake that implements the request/response shape this code expects from each service's public
  API as understood by the implementer (not captured from the live service). Real-service drift
  (field names, paging, rate limits, anti-bot measures — IMDb in particular may refuse the CSV
  export to non-browser clients) is unobserved.
* **Trakt OAuth is not implemented.** Only a static, user-supplied access token (or none, for
  public lists) is supported; the device-code flow and token refresh are not built, so an expired
  token must be replaced by hand. MyAnimeList / AniList / Plex / Simkl likewise use static
  credentials; no OAuth flow of any provider is exercised.
* **Chunked search-on-add is verified with fixtures only.** Chunking, its crash/rollback
  boundaries, provider edits, target removal, list deletion, history pruning and fairness are
  tested against an owned database and a fixture indexer. Chunk failures are simulated by a
  trigger, and crashes between chunks by restarting the engine. Fixture worker tests do not
  establish live indexer or download-client behaviour, or throughput with a busy worker. Fairness
  is between list requests only: other command sources (user, Wanted, RSS) do not wait for a list
  request, and an all-at-once request that never finds enough free capacity also holds back
  chunked ones. A request with more than 256 automatic-search indexers in its domain waits as
  `search_on_add_target_limit`.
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
  1024-slot command capacity; they do not appear in `/api/v1/commands`.
* **Interruption bound evidence is simulated.** The tests stop the engine by aborting its task
  while a metadata lookup is held, or by failing the settle write after the library transaction.
  No real process kill, power loss or partially written database page is exercised. The bound
  counts reclaims, not their causes; a run interrupted by three unrelated restarts at the same item
  also ends `interrupted`.
* **Metadata outages** during processing mark the affected items `failed` (retried after an hour)
  rather than failing the run; the metadata client's own cool-downs are not re-tested here.
* **Exclusion cleanup interplay:** there is no library delete API yet, so "add to exclusions on
  delete" is not wired; exclusions are managed explicitly.
* Verification observed once: the passing counts quoted in the delivering change are single runs
  on one host; the full-suite run is recorded with the change, not here.
