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
| `PUT /bulk`, `DELETE /bulk` | Bulk edit / delete of up to 64 lists, each named with the revision the caller read; see [Bulk edit](#bulk-edit) |
| `POST /tmdb/request` | Begin TMDb account approval with an application token. Returns a temporary approval code with caching disabled. |
| `POST /tmdb/lists` | Load account list IDs, names and item counts using `account_id` and `access_token` in the request body. Up to 50 pages and 1,000 lists; credentials are not stored by this lookup. |
| `POST /tmdb/complete` | Exchange an approved code and create a TV or movie list with the granted account ID and encrypted user token. |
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
(TV: `all`, `none`, `first_season`, `last_season`, `future`, `recent`, `missing`, `existing`, `pilot`,
`monitor_specials` or `unmonitor_specials`; movies: `all`, `none` or `movie_and_collection`),
TV-only `monitor_new_items` (`all` by default, or `none` for newly discovered seasons), `search_on_add`,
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
clears it. Without the key, creating a list that has secrets fails with `503`.
When changing a TMDb account ID, enter a replacement user token. When changing the
CouchPotato origin, port or URL base, enter a replacement API key. Both draft tests
and saved edits enforce these rules before using the stored credential.

Most providers accept credentials in request headers. CouchPotato places the key
in its API path and Plex watchlist RSS uses a private URL. Keep peer access logs
private. Authentication exchanges also use POST bodies. List errors, run journals
and test results use stable codes and omit remote URLs, tokens and response bodies.

## Synchronisation

The five-second worker tick services durable runs and retries. A separate
five-minute deadline controls dispatch across both libraries. The first due
worker commits one bounded cycle and its children together. Missed intervals
coalesce after restart. Check import lists in System tasks respects each
provider's freshness and interruption rules. The explicit Sync all action
still requests every enabled list. Both full actions advance the dispatch
deadline. A targeted sync leaves that deadline alone.

Each `import_list_runs` record moves from `queued` to `running` to `succeeded`
or `failed`. A due list has elapsed its effective interval since its recurring
clock (below). A disabled list
is skipped and a manual request for it receives 409. A second request for an
active list returns that run. The dispatch receipt counts queued and skipped
lists. Use the individual run to check the fetch and any library changes.

* **Recurring clock.** `scheduled_sync_at` records when the last *scheduled* run finished. Only
  scheduled runs advance it, so a targeted "Sync now" (or "Sync all") neither delays nor brings
  forward the next scheduled poll; the manual run still records `last_sync_at`. A list that has
  never had a scheduled run starts its clock at its last sync, so a list synced by hand right after
  it was added is not polled again seconds later. Migration 0162 backfilled the clock from
  `last_sync_at`, so existing due times did not change.
* **Effective interval.** The stored `interval_minutes` raised to the provider minimum for the
  list's *current* settings and domain (the implementation minimum, raised for its domain, such as
  RSS movie lists at 12 hours, and by an option that carries its own, such as a Trakt Smart List). Saving and scheduling use the same `store::minimum_interval`, so a row
  stored before a minimum was raised never polls early.
* **Failures.** After a failed run a list is retried after at most 30 minutes, but never sooner
  than its provider minimum, except after an `interrupted` run (see below).
* V3 `GET /system/task` reports each list's interval and next execution from the same calculation.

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

With automatic add off, each successful fetch checks TVDB series IDs and TMDb movie IDs
against local exclusions and then library membership. A movie in the catalog alone still
counts as pending. The record-only summary shows how many titles would be added based on
these local checks. Items without a direct ID stay pending. The preview neither resolves
metadata nor guarantees that a later add will succeed.

### The add path and provenance

Items are added through `library::add_from_catalog`, the same code the manual "add selected
result" endpoint (`POST /api/v1/tv/series/lookup`, `/movies/lookup`) uses: metadata is fetched
first, then one write transaction creates the series/movie, its episodes/facts, settings, tags and
auto-tagging. For a list add the **exclusion check runs inside that transaction** (so an exclusion
added concurrently cannot be raced past) and so does the **provenance row**
(`import_list_additions`: list id and name, run id, external id, whether search-on-add was
requested). Deleting a list keeps the library records and nulls only the link (the name stays).
The folder below the root follows the movie or series folder format of Settings → Naming, filled in
with the catalog's title and year, never the list's. Without a saved format it is `Title (Year)` for
movies and `Title` for series. Brackets around an unknown year are left out, also with a saved format. If another title already uses
that folder, ` [tmdb-ID]` or ` [tvdb-ID]` is added, so two titles never share one. Names that differ only in the case of ASCII letters count as the same folder. A format that gives
no usable name fails the item with `title_folder_unavailable`. No directory is created (library paths
are declarations), and existing titles keep their folders. The TV season monitor mode is applied to the seasons the catalog
reports (specials are never monitored by `first_season` / `last_season`).

### Search on add

For a monitored add with `search_on_add=true`, the library transaction also records a durable
search request. The list scheduler visits at most four requests per tick and admits them into the
existing command worker: one automatic search per monitored episode/movie and enabled automatic-search indexer,
using the normal download-client selection rules. TV requests include monitored episodes of monitored
series. An episode can be selected individually even when its season is off. An unmonitored add or a disabled search flag creates no request.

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

## Bulk edit

`PUT /bulk` takes `{"lists":[{"id","revision"}...]}` (1 to 64 distinct lists) and any of
`enabled`, `enable_automatic_add`, `search_on_add`, `monitor`, `quality_profile_id`,
`root_folder_id`, `minimum_availability` (movies), `series_type` and `season_folder` (TV),
`interval_minutes` and `tags: {"mode":"add"|"remove"|"replace","ids":[...]}`. Fields left out keep
each list's own value; names, settings and secrets are per list and are not bulk-editable. It
returns the updated lists in request order. `DELETE /bulk` takes the same `lists`.

Both run in one transaction through the same store paths as single edits, so domain, reference,
provider minimum and revision checks are identical. Any failure (an unknown list `404`, a list
changed since it was read `409`, a change one list's domain rejects `400`) applies nothing.

## Providers

Every provider uses `notifications::transport::Transport`: http(s) only, no redirects (a redirect
is the class `redirect`; credentials are never forwarded), no ambient proxy, 10 s request / 3 s
connect / 5 s read timeouts, responses capped at 4 MiB (`resource_limit`), link-local, metadata and
multicast address ranges refused at validation and again for every resolved address (DNS
rebinding), at most 8 concurrent requests, 25 requests per fetch (50 for TMDb) and a 90 s deadline for a whole
fetch. Failure classes: `invalid_settings`, `authentication`, `rate_limited`, `timeout`,
`transport`, `server_error`, `rejected`, `redirect`, `host_denied`, `discontinued`, `invalid_response`,
`resource_limit`, `unsupported`.

| Implementation | Domains | Source |
| --- | --- | --- |
| `custom` | TV, movies | Any URL returning a JSON array of objects (`tvdb_id`/`tmdb_id`/`imdb_id`/`title`/`year`, snake_case or camelCase); optional bearer token. A non-array document or a present-but-malformed id fails the fetch. TV items without a TVDB id resolve by TMDb, then IMDb, through the catalog, never by title; ids that disagree stay unresolved. Items are keyed by their external id, so same-titled entries stay distinct. Six-hour minimum. |
| `radarr_custom` | movies | A JSON movie list with a positive numeric TMDb `id` on every entry. Conflicting IDs or TV rows reject the feed. Twelve-hour minimum. |
| `rss` | TV, movies | RSS 2.0 / Atom feed. Release-style titles (`Show.Name.S01E01…`, `Movie.2020.1080p…`) are parsed to name+year; `Name (2020)` is split; an IMDb id in the link/guid/description becomes the identity. TV-titled items are skipped in movie lists. The `imdb_list` and `imdb_watchlist` presets are discontinued. DTDs are refused; size, nesting and node counts are bounded. Six-hour minimum for TV, twelve hours for movies (Radarr `RSSImport`). |
| `trakt` | TV, movies | `popular`, `trending`, `anticipated`, `watched`, `recommended`, `boxoffice` (movies), user watchlist (with sort), watched history (TV: all, in progress or completed), collection, user list and `smart_list`. Watched and recommended take a weekly, monthly or all-time period; charts take years, rating, genre and (movies) certification filters, and TV watchlists, watched history and named lists take years, rating and genres. TV Smart Lists accept rating and genres. TV named lists import each parent show once, including season and episode entries. Leave the username blank to use the connected account or static token owner. For extra filters set `additional_parameters` to plain pairs such as `networks=HBO&languages=en,fr&countries=us`. Do not enter credentials here. Invalid combinations are refused on save and before each fetch. A full page that brings no new title fails the fetch. Smart Lists require a lowercase slug and an authorized list or static token. Every list polls at most every 12 hours. `client_id` (header `trakt-api-key`) plus, for private lists, either a device-authorized connection with automatic refresh or a **static** access token (`Authorization: Bearer`); see [Trakt authorization](#trakt-authorization). Optional `client_secret` (a secret) is sent to Trakt's authorization endpoints only: device-code creation, device polls and refreshes. Optional `redirect_uri` (default `urn:ietf:wg:oauth:2.0:oob`) is sent with refreshes only. Neither reaches the list API. |
| `tmdb_tv_list` | TV | Enter a list ID or load lists by name and item count with your v4 account ID and user token. Mixed lists skip movies. Six-hour minimum. |
| `tmdb_tv_discover` | TV | Filter by rolling air dates, genres, language, votes, networks, keywords and companies. Use commas for all IDs or pipes for any; replace existing commas with pipes to retain the previous any-match behavior. Six-hour minimum. |
| `tmdb_tv_person`, `tmdb_movie_person` | TV or movies | Select cast or crew departments for a given person. Six-hour TV minimum and twelve-hour movie minimum. |
| `tmdb_tv_account` | TV | TMDb v4 account favorites (0), rated (1), recommendations (2), watchlist (3). Six-hour minimum. |
| `tmdb_movie_user` | movies | TMDb v4 user watchlist (1), recommendations (2), rated (3), favorites (4). Twelve-hour minimum. |
| `tmdb` | movies | `popular`, `top_rated`, `upcoming`, `now_playing`, a TMDb list, and discover by person, company or keyword. Charts take minimum rating and votes, a US certification, genre and company include/exclude and original language; any filter switches to `/3/discover/movie` with rating or popularity sorting and three-month release windows for now playing and upcoming. Discover pages must echo their page number with stable totals; empty or repeated pages fail. v4 read token as bearer; up to 1,000 items (20 per page, 50 requests). Custom, company, keyword and person lists skip movies without a release date. Twelve-hour minimum. |
| `imdb` | movies | Discontinued: IMDb closed its list export to other programs. |
| `couchpotato` | movies | Peer origin, port, optional URL base and encrypted API key. Only active by default. Done and seeding releases are excluded. 30 minute minimum. |
| `imdb_hosted` | movies | Radarr metadata charts (popular, top250) or public user watchlist (ur ID), 12 hour minimum. |
| `stevenlu_hosted` | movies | Radarr metadata standard chart or IMDb, Metacritic or Rotten Tomatoes scores. 5 through 8, scaled to tens for the latter two. 12 hour minimum. |
| `stevenlu` | movies | The popular-movies JSON array (default URL overridable); IMDb ids resolved through the catalog. 24-hour minimum. |
| `plex_rss` | TV, movies | Private Plex watchlist RSS URL in `secrets.url`, six-hour minimum. Every item requires one GUID. Movies use TMDb or IMDb and TV uses TVDB or IMDb. TV TMDb-only entries stay unresolved without a TVDB mapping. Invalid or mixed-domain GUIDs fail the fetch and preserve the previous snapshot. |
| `plex` | TV, movies | The account watchlist (paged by container start/size); GUIDs `tvdb://`, `tmdb://`, `imdb://`. Connect through plex.tv PIN sign-in (see [Account grants](#account-grants-plex-simkl-and-myanimelist)) or paste a static `X-Plex-Token`. Six-hour minimum. |
| `mal` | TV | A user's anime list by status (`X-MAL-CLIENT-ID`), with an optional minimum score (entries below it are skipped). A connected list reads `@me`; a list naming a user refuses a grant for another account. Title and start year only: MAL ids are not mapped to TVDB ids, so items resolve by exact title and an ambiguous title stays unresolved. Six-hour minimum. |
| `anilist` | TV | Enter the username. For private lists, obtain an [AniList OAuth access token](https://docs.anilist.co/guide/auth/) for that account and paste just the token into **Access token** (API: `secrets.access_token`). Replace it when it expires. Leave it unset for anonymous public reads. Several list statuses combine in one query and each entry is rechecked; airing filters (finished, releasing, not yet released, cancelled, hiatus) default as upstream, and entries without an airing status are dropped. Movies/music formats skipped; resolved by exact title, and an ambiguous title stays unresolved. Twelve-hour minimum. |
| `simkl` | TV, movies | `sync/all-items` by status (`simkl-api-key` + bearer token from PIN sign-in or a static token); TVDB/TMDb ids carried. The `anime` catalog keeps TV, ONA, OVA and special entries for TV lists and films for movie lists; an anime film without a TMDb id stays unresolved, as in Radarr. A series row's TMDb id is never used. Six-hour minimum. |
| `sonarr`, `radarr` | TV / movies | Another instance's `GET /api/v3/series` / `movie` with `X-Api-Key`, URL-base preserved; optional quality-profile, TV language-profile (`language_profile_ids` / V3 `languageProfileIds` + `getLanguageProfiles`), tag and root-folder-substring filters (AND across filters, OR within one). The remote row id is never an identity. A Sonarr list may copy each series' per-season monitoring from the source (`sync_season_monitoring`, read when the series is added; a source series with no seasons falls back to the list monitor). |

A type or preset whose service closed has a `discontinued` reason in the schema, or is in its field's
`discontinued_options`. A new list cannot use it (400 `import_list_discontinued`). A saved one can still be
edited, disabled and removed; each sync and test fails with `discontinued` without a request, and what it
added stays. IMDb closed `www.imdb.com/list/{id}/export` and `rss.imdb.com` (403 and 404 on 2026-12-28).
Radarr dropped `ls…` lists for the same reason. `imdb_hosted` reads charts and watchlists through
Radarr's metadata service instead.

TV lists from TMDb keep the source TMDb ID and look up the TVDB ID for each title.
A missing TVDB match leaves the title unresolved. If separate shows have the same
folder name, the second folder includes its TVDB ID. These sources return
up to 1,000 distinct matching titles. Existing TMDb lists retain their saved limits; raise the item limit to import more titles. A malformed or repeated page fails the fetch.

For either TMDb account list, supply your existing user token and account ID or select
**Authorize a new TMDb account** when adding a list. Enter your application's
read token and request approval. Follow the [TMDb approval process](https://developer.themoviedb.org/v4/docs/authentication-user)
in a separate tab and return to save. Only the temporary approval code appears
in the TMDb approval link. hrrdarr receives the application token via POST
(`/api/v1/importlist/tmdb/request` and `/api/v1/importlist/tmdb/complete`).
Completion exchanges the approved request and stores the account ID and encrypted
user token. Neither the application token nor the approval code is stored on the server.
If authorization succeeds but the save fails, check the saved lists before retrying.
An unused grant may require revocation on TMDb. The form requests a fresh approval
for another save. Existing lists can replace credentials manually.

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

## Account grants: Plex, Simkl and MyAnimeList

Plex, Simkl and MyAnimeList lists can be connected to an account the same way a Trakt list can,
through one shared grant store: each provider's tokens are sealed under that provider's own
context and bound to one list, so a grant cannot be replayed by another list or provider. The
schema's `authorization` field names the method: `device` (Trakt, and Simkl's PIN, which the
user enters on Simkl's page), `pin` (Plex, whose sign-in page already carries the PIN) or
`redirect` (MyAnimeList). No token appears in an API response, a stored plaintext column or a
request URL.

* **Plex (plex.tv PIN).** The panel creates a PIN, shows the plex.tv sign-in link and polls the
  PIN every 3 s until it is approved or expires (`expiresIn`, 900 s when absent; a `404` means
  expired). The client identifier is stable per install and derived from the credential key, so no
  new state is stored. Plex tokens do not expire: the grant records no expiry, is never refreshed,
  and a refused token reports an error while keeping the grant.
* **Simkl (PIN).** Uses the list's own Simkl client id. A denied or expired PIN leaves an existing
  static token and grant unchanged and says why. Simkl tokens do not expire either.
* **MyAnimeList (authorization code with PKCE).** MAL accepts only `plain` PKCE, so the verifier is
  visible in the authorize URL; this is a MAL limitation. The session cookie is `SameSite=Strict`,
  so MAL's redirect cannot complete the grant on its own: the page it lands on posts `{state,
  code}` to `POST /api/v1/importlist/authorization/complete`. When that page is this app it
  completes automatically and removes the parameters from the address bar; otherwise the panel
  accepts the pasted address. The state is the list id plus a nonce, compared in constant time,
  single-use and valid for 10 minutes. Refresh tokens rotate and are never replayed. The
  `redirect_uri` setting must be an absolute http(s) URL without credentials or a fragment; it is
  never fetched by the server, so loopback and private addresses are allowed.

Disconnect forgets the grant here; it does not revoke it at the provider. Only MyAnimeList records
which account a grant belongs to, so an account mismatch is detected for MAL usernames only.
Upstream signs in to MAL and Simkl through hosted Servarr services with a bundled client id; that
service is not reused, so each list supplies its own client credentials.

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
85 or 89. Download-client capacity (`0092`), import-list admission (`0094`), collection
search-on-add (`0093`) and then Trakt authorization (`0096_import_list_authorization.sql`) append
after them: ordinals 86–89 on the fresh and main-derived histories, 90–93 on the legacy ones. Two earlier PR #32 histories are
also recognized without changing their existing tracker/receipt ordinals; see [migration compatibility](migration-compatibility.md).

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
* The form shows a field only for the presets, list types and statuses that use it: the RSS feed URL
  or IMDb ID, the Trakt period, sorting, progress, filter, user and Smart List fields, the TMDb
  target ID or chart filters, and the AniList list statuses ticked for `multiple`. TV lists are not
  offered the Trakt box office. A hidden field keeps its value while the
  form is open, but is not submitted, so saving an edit drops a stored value its list type ignores.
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
* Authorization (from the implementation schema's `authorization`: `device` for Trakt and Simkl with
  the code to enter, `pin` for Plex with the sign-in link and PIN, `redirect` for MyAnimeList with the approval link
  and a labelled paste-the-address form): an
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

Verification: `frontend/tests/import-lists.test.mjs`, `frontend/tests/import-lists-bulk.test.mjs` and
`frontend/tests/import-list-grants.test.mjs`; real-browser scripts `import-lists-bulk-browser.mjs`,
`import-lists-trakt-browser.mjs` and `import-lists-plex-browser.mjs` (plex.tv faked by the fixture)
alongside the main flow. Unit coverage: `frontend/tests/import-lists.test.mjs` (draft building per domain, secret handling,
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
  (field names, paging, rate limits, anti-bot measures) is unobserved, except that IMDb was seen to
  refuse its list export and feeds.
* **Plex, Simkl and MyAnimeList sign-in are verified against owned fakes only.** Assumed from
  service documentation, not observed: Simkl's PIN response and error shapes, MyAnimeList's token
  form fields, its plain-only PKCE and refresh-token rotation, and plex.tv's PIN expiry (`404`,
  900 s default). Providers are not asked to revoke a grant on Disconnect.
* **Deliberate deviations from upstream.** Trakt TV watched progress counts a show as completed when
  regular-season episodes watched are at least `aired_episodes` (Sonarr requires equality). TMDb
  `original_language` accepts any two lowercase letters (Radarr uses a fixed list). Custom TV items
  resolve TMDb before IMDb and require both ids to agree (Sonarr tries IMDb first and takes the first
  match). A source Sonarr's season monitoring is read when a series is added, not stored in the
  fetch snapshot.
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
* **Chunked search-on-add is verified with fixtures only.** Chunking, its crash/rollback
  boundaries, provider edits, target removal, list deletion, history pruning and fairness are
  tested against an owned database and a fixture indexer. Chunk failures are simulated by a
  trigger, and crashes between chunks by restarting the engine. Fixture worker tests do not
  establish live indexer or download-client behaviour, or throughput with a busy worker. Fairness
  is between list requests only: other command sources (user, Wanted, RSS) do not wait for a list
  request, and an all-at-once request that never finds enough free capacity also holds back
  chunked ones. A request with more than 256 automatic-search indexers in its domain waits as
  `search_on_add_target_limit`.
* The remaining work includes external recommendations, trending and popular feeds,
  "tag existing items", list
  physical cleanup and per-run confirmation of whole-library changes, snapshot import of
  existing lists/exclusions and a Sonarr-V3-wire-compatible
  route.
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
* **Exclusions.** Removing a membership while keeping files does not add an exclusion.
  Manage exclusions explicitly to prevent a later sync from adding the title again.
* Verification observed once: the passing counts quoted in the delivering change are single runs
  on one host; the full-suite run is recorded with the change, not here.

## Authenticated cleanup

Cleanup defaults to off. Only an authenticated administrator session can access
`/api/v1/{media}/import-lists/{id}/cleanup`, with `tv` or `movies` as the scope.
Session mutations require the host origin and CSRF token.

1. GET the current policy, domain generation and latest reason.
2. POST to the same path plus `/preview` with a request such as
   `{"mode":"unmonitor","scope":"attributed","tag_id":null}`.
3. PUT the original request as `policy` alongside the returned `preview_token`
   and `confirmations`. The token expires in ten minutes. A changed list,
   membership, owner or other policy invalidates it. `confirmations` must contain
   exactly what the preview listed in its `confirmations`; a movie policy that
   removes owners may also confirm `complete_wipe` in advance.
4. PUT `{"policy":{"mode":"off"}}` to revoke consent without previewing.

Both domains allow `log` and `unmonitor`. TV also allows `tag` with a TV tag ID.
Movies allow `remove_keep_files` and `remove_delete_files`. The preview shows
each owner's files and whether they go to the configured recycle bin or are
deleted permanently. Only an explicit movie `whole_library` scope includes
manually added titles.

Three cases need a confirmation besides the preview token:

- `whole_library`: the policy covers movies added manually or by other lists.
- `conflicting_policies`: another enabled policy votes differently for some owner
  in scope. Owners with disagreeing votes are skipped only when every voting
  policy confirmed this; otherwise the whole domain waits with reason
  `conflicting_policies`. A generation that skipped owners reports
  `conflicting_owners_skipped`.
- `complete_wipe`: every owner in the library would be acted on at once. The
  domain waits with reason `complete_wipe_confirmation_required` until every
  acting policy confirmed it.

Removing with files never runs inside the sync. The second absent generation
admits a `remove_delete_files` effect; the command worker then claims it,
rechecking the grant, domain epoch, administrator, recycle bin and the owner's
identity, path, files, tags and source. Any change cancels the unclaimed effect,
as does revoking consent or the owner appearing in a list again. A claimed
effect deletes the owner's files through the journaled file-deletion path, then
retires the owner. After a restart, the worker resumes a claimed effect before
taking new commands. Status reports `pending_effects` until each finishes.

Only successful, nonempty, full custom JSON lists with direct domain identifiers
can currently establish a complete union. Other providers, missing identifiers,
failed or interrupted runs and stale observations veto action. The independent
generation journal retains two unions. Each must include all enabled lists.
Excluded and record-only entries still count as present. Changing participants
or grants invalidates pending observations. Effects require the same absent
owner in two consecutive fresh generations after consent. The transaction
rechecks membership, identity, paths and policy before applying the change or
admitting a file removal.
Inventories over 500 owners, over 500 files per owner or over 2 MiB are refused.

## Discover movies

Open **Discover movies** at `#/add/discover` to review movie suggestions from four
sources:

- **Import lists**: the latest saved snapshots of enabled movie lists, including
  lists with automatic addition turned off. Sync lists from **Import lists**. A failed
  fetch can leave an older snapshot.
- **Trending** and **Popular**: the metadata service's `list/tmdb/trending` and
  `list/tmdb/popular` lists, at most 100 entries each, in the service's order.
- **Recommended**: movies that library movies recommend. Each catalog add and movie
  metadata refresh stores the recommendations of that movie's metadata resource.
  The feed ranks recommended movies by how many library movies recommend them and
  resolves the 100 strongest through `movie/bulk` in chunks of 10.

Page reads never contact the metadata service. The three remote sources come from a
stored feed snapshot that only the `refresh_discovery` command replaces. The first
snapshot needs an explicit **Refresh suggestions** (or a V3 read that asks for a remote
source). After that the worker refreshes it automatically once it is a day old, at most
one attempt per day, which keeps feed artwork sources well inside their seven-day
retention. Each committed refresh advances the feed
revision and records when each source was last fetched. A source that fails keeps
its previous entries and fetch time. If every source fails, the command fails with
`metadata_unavailable` and the snapshot is unchanged. The page shows the revision,
each source's age and whether the snapshot is more than a day old.

Discovery requires a TMDB movie ID. It merges duplicates from every source into one
candidate: list memberships are combined and source flags are OR-ed. It hides
existing library members and movie exclusions. If the catalog already has metadata,
that title and year take precedence. Otherwise they come from the first list row,
ordered by list ID and item key, and then from the feed snapshot. TV rows and TV
exclusions have no effect.

| Route | Behavior |
| --- | --- |
| GET `/api/v1/movies/discover` | `q` filters by literal title substring. `sort` accepts `title`, `newest`, `lists` or `rank` (best position in any remote source, then recommendation count). `limit` defaults to 25 and allows 1 to 100; `offset` starts at zero. Source filters `lists`, `trending`, `popular` and `recommended` each default to `true`. A candidate appears when any selected source offers it, and it still reports every source it belongs to. `revision` is optional: pass the first page's `feed.revision` on later pages. If the feed has been refreshed since, the request returns 409 `discovery_feed_changed` rather than shifting rows between pages. The response adds `feed` with `revision` (0 before the first refresh), `refreshed_at`, `trending_at`, `popular_at`, `recommendations_at`, `stale` and the active `refresh` command. |
| POST `/api/v1/movies/discover` | Submit `action` of `add` or `exclude`, the feed `revision` the selection came from, and 1 to 25 distinct `movies` containing `tmdb_id`, `title` and `year`. Add requires movie `root_folder_id`, `quality_profile_id`, `minimum_availability` and `monitored`. Optional `tags` (movie tag IDs) and `search_on_add` (requires `monitored`) are also accepted. Returns added library IDs, excluded TMDB IDs and `searches`, the added movies that received a search intent. |
| POST/GET `/api/v1/movies/discover/refresh-commands`, GET `…/{id}` | Queue a feed refresh, or return the one already queued or running, with 202. List or read refresh commands, including per-source counts (`null` when that source failed). The worker runs one refresh at a time and stops starting new provider requests 25 seconds into a run; a request already started may finish after that, within its own transport timeout. An interrupted run is retried up to three attempts. The last 20 finished commands are kept. |
| GET `/radarr/api/v3/importlist/movie` | Returns all distinct candidates with stable integer source list IDs. Reading a new list records its ID in the existing V3 identity table. Stored movie descriptions, ratings, collection, release dates and local artwork links accompany each candidate when known. Popularity defaults to zero because chart rank is not a popularity score. `includeRecommendations`, `includeTrending` and `includePopular` add those remote sources from the snapshot. If the snapshot is missing or older than a day, the request also queues a refresh unless one is active or one started within the last day (so a failing source is retried once a day, not on every read), and the sources contribute what the snapshot already holds (nothing before the first refresh). `isRecommendation`, `isTrending` and `isPopular` are reported only for requested sources. As in Radarr, library and excluded titles are listed and marked with `isExisting` and `isExcluded`. |
| POST `/radarr/api/v3/importlist/movie` | Accepts an array of movie resources with `tmdbId`, matching title/year, `qualityProfileId` and either `path` or a configured `rootFolderPath`. With a root, the server names each folder. Echoed descriptions and artwork do not change the catalog. `addOptions` can request monitoring, including a known collection, and a search for a monitored movie. Native discovery’s 25-movie limit does not apply. |

A batch runs in one write transaction. Inside it, the feed revision, membership,
exclusions, title, year and every add default (root folder, quality profile and tags)
are checked again. A stale revision, a stale choice, a removed default or a path
conflict rolls back the entire batch. Replaying a batch after a lost response
adds nothing. It returns 409 `discovery_changed` because the movies are already in
the library, or 409 `discovery_feed_changed` if the feed was refreshed in between,
since the revision is checked first. Exclusions apply to every movie import list. Native additions use the
movie folder format, as import lists do, below the selected root. The title and year come from the
catalog. A movie that only a list knows is looked up before the write. If the metadata service
fails or does not know it (422 `discovery_movie_unknown`), nothing is added. Until then `folder` in
the feed follows the list's text and `folder_final` is false. No folders are
checked or created and no media is transferred. Every discovery addition records
its provenance and feed revision in `movie_discovery_additions`.

With `search_on_add`, each movie the committed batch added gets one durable intent
in the collection search-on-add outbox (#55), in the same transaction. Storage
refuses an intent without a matching monitored discovery addition. The worker's
admission refreshes the movie's metadata first and then queues background
(RSS-authority) searches, so the explicit user-search exception never applies.
Without `search_on_add`, nothing is queued.

Run `cargo test --locked --test library_suite movie_discovery` for loopback API coverage.
It covers duplicate sources, partial and total source outages, stale pages and
batches, changed defaults, lost acknowledgements and search intents only for added
movies. It drives the real worker against a loopback metadata peer.
`npm --prefix frontend test` covers the view helpers.
`UI_URL=http://127.0.0.1:PORT node frontend/tests/movie-discovery-browser.mjs`
exercises the UI against mocked responses: source toggles and badges, freshness,
refresh, the defaults preview, tags and search on add. With the
[local browser fixture](library-ui.md) and `UI_FIXTURE_JSON` set to the full printed
`UI_FIXTURE` JSON object, the script also syncs a Custom movie list, loses the
browser response after an add commits, refreshes the feed and excludes the other
candidate. It verifies membership, path, profile, monitoring, availability and
exclusions through the running API.

Posters use `GET /api/v1/artwork/movie/{tmdbId}/poster` and fall back to a placeholder
when that route has no image. The feed snapshot keeps each remote candidate's
provider poster and fanart URLs privately and records them with the artwork cache
on each feed refresh. They are never returned to clients.

## List health

After all fetch attempts fail in transport at the same revision, the list is unavailable until its scheduled
retry interval elapses (at most 30 minutes). A successful manual fetch or a configuration
edit clears the outage. The scoped health check warns for a partial outage and reports an
error when all enabled lists are affected. A separate check inspects configured roots for
all lists, including disabled ones, without creating directories.

## OAuth app-credential setup and environment defaults

For OAuth-backed import lists (`TMDb`, `Trakt`, `Simkl`, and `MyAnimeList`), `GET /api/v1/importlist/schema`
includes an `oauth_setup` object advertising the provider's developer-portal registration URL, supported
environment variable names, whether an environment default is currently configured (`env_configured`), and
concise setup instructions.

Operators may supply shared application credentials via process environment variables instead of entering
them on every list:

| Provider | Registration portal | Environment variables |
| --- | --- | --- |
| TMDb (read-token lists and v4 approval app token) | `https://www.themoviedb.org/settings/api` | `HRRDARR_TMDB_ACCESS_TOKEN` |
| Trakt | `https://trakt.tv/oauth/applications` | `HRRDARR_TRAKT_CLIENT_ID`, `HRRDARR_TRAKT_CLIENT_SECRET` |
| Simkl | `https://simkl.com/settings/developer/` | `HRRDARR_SIMKL_CLIENT_ID` |
| MyAnimeList | `https://myanimelist.net/apiconfig` | `HRRDARR_MAL_CLIENT_ID`, `HRRDARR_MAL_CLIENT_SECRET` |

Security and precedence rules:
- Explicit per-list secrets always take precedence over environment defaults.
- Environment values are injected at runtime only; they are never written to SQLite or returned in API responses.
- `HRRDARR_TMDB_ACCESS_TOKEN` supplies the app token for `POST /api/v1/importlist/tmdb/request` and `/tmdb/complete`
  (when `app_token` is omitted) and read-token lists (`tmdb`, `tmdb_tv_list`, `tmdb_tv_discover`, `tmdb_tv_person`,
  `tmdb_movie_person`). It is never used as a per-user `access_token` on `tmdb_tv_account` or `tmdb_movie_user`.

## V3 `cleanLibraryLevel` and `listSyncLevel` consent alignment

Because hrrdarr requires explicit native preview and consent for library cleanup mutations, the V3 facades
align `cleanLibraryLevel` and `listSyncLevel` safely:

- `PUT /{sonarr,radarr}/api/v3/config/importlist/1` accepts either `listSyncLevel` or `cleanLibraryLevel`
  (rejecting conflicting values if both are sent). Safe non-destructive levels (`disabled`, `logOnly`) update
  V3 config state when no native `list_cleanup_policies` grant exists (`409` if a native grant is active).
  Destructive levels (`keepAndUnmonitor`, `keepAndTag`, `removeAndKeep`, `removeAndDelete`) return `400`
  (`consent_required`) directing the operator to hrrdarr's native cleanup preview and consent workflow.
- `POST`/`PUT /{sonarr,radarr}/api/v3/importlist` and `PUT /importlist/bulk` accept `cleanLibraryLevel: "disabled"`
  and `listSyncLevel: "disabled"` without altering cleanup authority, and reject any non-disabled cleanup level
  with `400` (`consent_required`).
