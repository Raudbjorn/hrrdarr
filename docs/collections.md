# Movie collections (api.036, ui.037, job.012)

Movies only; there is no TV counterpart. Collections are catalog entities (`movie_collections`) whose members
reference catalog metadata (`movie_collection_members`), so a collection can list movies that are not in the
library.

## Adoption

`MovieDetails` carries a tri-state `collection` association from the movie metadata service: absent preserves the
stored membership, explicit `null` clears it, an object sets it. It is persisted by the collection adoption repository during library
add via lookup and metadata refresh, in the same transaction. New associations replace identified prior memberships; unidentified legacy memberships are preserved.
Collection adoption retains local removal intent and protects it from stale snapshot replay.

## API (`/api/v1/movies/collections`)

* `GET ?limit&offset&monitored&q` paged list with `movie_count`, `library_movie_count`, `missing_movie_count`
  (members empty); `GET /{id}` includes members with `movie_id` (null when not in the library).
* `PUT /{id}` and `PUT /` (bulk `{ids, patch}`, at most 200, all-or-nothing): `monitored`, `search_on_add`,
  `quality_profile_id`, `root_folder_id`, `minimum_availability`, `tag_ids` (replace), `monitor_movies` (one-shot
  monitoring toggle for library members). Monitoring requires profile, root folder and availability (409
  `collection_policy_incomplete`; the invariant is also enforced by triggers). Profiles/roots/tags must be movie-domain.
  A collection's assigned quality profile cannot be deleted (`409 profile_in_use`), even without library members;
  clear or reassign the collection's profile first. The guard applies to the separate collection settings table.
* Monitoring adds only members marked `in_cinemas` or `released` by the latest complete collection refresh, at most 15 days old.
  The catalog retains announced and undated titles. Unknown, stale or discovery-only membership awaits a new refresh.
  The library path for an eligible movie is
  `<root>/<Title (Year)>` with the collection's profile, availability and tags (then AutoTagging). Existing paths,
  nested paths and existing library movies are skipped, never replaced. With `search_on_add`, each addition also
  commits a search intent (see [Search on add](#search-on-add)); the `PUT` response already lists it as pending.
* Collections report `searches_pending`: this collection's search-on-add intents that still await admission or
  whose admitted searches are still queued, running or waiting to retry. Detail members that a collection added
  with search-on-add carry `search_request` `{status, skip_reason, error_code, next_attempt_at, active_searches}`.

## Detail facts, progress and artwork (#122)

Every collection, in list and detail responses, carries `progress` and artwork routes:

* `translated_title` (see below).
* `progress` `{total, in_library, monitored, downloaded, no_file, excluded, announced, available, unknown}`.
  Each member has exactly one `state`, and the six state counts sum to `total`: `downloaded` (in the library
  with a movie file), `no_file` (in the library without a file), `excluded` (not in the library and blocked by
  an exclusion), `announced`, `available` (in cinemas or released) and `unknown` (no release state, e.g. legacy
  or discovery-only membership) for the remaining members. `monitored` counts monitored library members.
  `movie_count`, `library_movie_count` and `missing_movie_count` (not in the library) keep their meaning.
* `poster` and `fanart` are `/api/v1/artwork/collection/{tmdbId}/{poster|fanart}`; members carry `poster`
  `/api/v1/artwork/movie/{tmdbId}/poster`. The routes may answer 404 until artwork is cached; the UI falls
  back to text. Detail reads never fetch or store image URLs.

Detail members also carry `state`, `has_file`, `exclusion` (`{list_exclusion_id, imported}` or null),
`original_title`, `translated_title`, `overview`, `certification` and `ratings`
(`[{source, value, votes, rating_type}]`, sorted by source). These facts come from the latest collection
graph:

* Migration `0166_movie_detail_facts.sql` adds the member columns `original_title`, `overview`,
  `certification`, `ratings_json` and `translations_json`. They are written only with the member rows when a
  graph is applied, so they share the graph's `metadata_revision`; the existing member triggers reject any
  write at another revision. A graph that omits a fact clears it for that member. Element-shape triggers fence
  the two JSON columns.
* Certifications follow the configured movie certification country (`/api/v1/config/ui`), as lookups do.
* Ratings combine the part's keyed `movieRatings` with the legacy `ratings` list the way Radarr does: the first
  legacy entry stands in for a missing TMDb rating. Sources are normalised to snake case
  (`rottenTomatoes` becomes `rotten_tomatoes`).
* Translations keep at most one title per language (64 languages). The proxy qualifies languages with a
  region (`ar-SA`); they are stored lower-cased. `translated_title` is the title in the movies interface
  language: an exact language match wins, then the first translation with the same primary subtag. The proxy
  does not translate a movie into its own original language, so the original title is added for the original
  language when no translation covers it. `translated_title` is null when nothing matches or the match equals
  `title`; clients then show `title`.
* Collections also carry `translated_title` from the collection resource's own `Translations`, stored in
  `movie_collections.translations_json`. 0166 adds that column to the `collections_metadata_revision`
  trigger, so it changes only with a metadata revision, like the collection's other graph facts.
* The metadata proxy's collection resource has no original title or ratings for the collection itself, so
  those collection-level facts are not offered.

### Exclusion editor

Collection detail lists each member's exclusion. Import-list exclusions are added and removed through the
existing `POST /api/v1/importlist/exclusions` and `DELETE /api/v1/importlist/exclusions/{id}`; the next detail
read reflects the change. Exclusions imported from a Radarr snapshot (`movie_import_exclusions`) are reported
with `imported: true` and have no edit API. Reading detail or editing exclusions adds no movies, queues no
searches or refreshes, and never changes membership.

## Add one movie

In **Missing**, choose **Add** on an available member to open the movie form with the saved
collection root, profile, minimum availability, tags and search preference. Change them for this
movie without enabling collection monitoring. Announced, unidentified, excluded and unknown
members need release or identity information or exclusion removal first.

The native movie lookup POST accepts `member_of` (local collection ID) and optional
`search_on_add`. It rechecks availability and membership in the write transaction. Migration
0186 distinguishes an explicit search for a monitored movie from collection-wide automation.
**Open release search** only opens the interactive view.

## First movie metadata refresh

When monitoring or a graph refresh adds a movie, migration 0184 lets the same transaction
record that the movie still needs full details. The worker queues one initial lookup per step
without requiring a release key or indexer. It reserves a quarter of the command pool for other
work. The durable row survives a restart. Successful movie reconciliation or removal clears it.
Existing titles are left to their scheduled or manual refresh because older rows lack provenance.

While the lookup is outstanding, native library items carry `collection_metadata_pending: true`.
Movie detail explains why release dates, runtime or credits can be missing and offers **Refresh
metadata**. Failed or cancelled lookups leave the flag set until a later successful refresh.
With search disabled, the initial lookup creates no search intent.

## Search on add

When a monitored collection with `search_on_add=true` adds a movie, through `PUT` monitoring or a
RefreshCollections graph addition, the same transaction that inserts the movie also inserts one
`collection_search_requests` row (migration `0093_collection_search.sql`). A crash after the commit
cannot lose the search; a rollback loses both. A storage trigger refuses an intent unless the
movie is a member of a monitored collection whose `search_on_add` is enabled, so a disabled
option produces no intent. Only newly added movies get intents. Existing library members,
excluded members and replayed additions are skipped by the add itself, and enabling the option
later does not search movies that are already in the library.

On every step, before claiming work, the command worker admits up to four due intents. Admission
makes no network requests itself.

Before its first search, an intent waits for one successful metadata refresh of its movie. A graph
addition stores only the movie's identity, title and year, and background availability and size
rules would otherwise reject every release for unknown release dates or runtime. Admission reuses the first lookup or queues an
ordinary `refresh_movie` command, records it on the intent as `metadata_command_id` and stays
pending with `metadata_pending`, rechecking every 5 seconds. Each failed or cancelled refresh
counts against the intent (`metadata_attempts`). The intent then shows `metadata_refresh_failed` and
waits before the next refresh: 60 seconds, doubling per failure, capped at an hour. The fifth failure
settles the intent as **skipped** with `metadata_unavailable`. A refresh that reports the movie gone
upstream (`metadata_not_found`) settles it the same way at once. A settled intent is never retried
automatically; the movie can still be searched explicitly. The refresh counts against the same
768-slot share as the searches. This happens after the release key, indexer and capacity checks,
so those deferrals are reported first. Admission does not bypass background eligibility; it only
makes sure those rules judge real facts. Each intent is handled in one transaction with one of three outcomes:

* **admitted**: one automatic search command per enabled movie indexer with automatic search
  (indexers that the search worker would refuse are left out), together with
  `collection_search_commands` authority markers. The ordinary search worker then runs the
  searches.
* **skipped**: the movie was unmonitored (`not_monitored`) or became an active import exclusion
  (`excluded`) after it was added, or its metadata could not be refreshed (`metadata_unavailable`,
  see below). No search is made.
* **still pending**: the intent records `error_code` and retries in 60 seconds. Possible codes
  are `key_unavailable` (no release key), `no_search_indexer`, `command_history_full`,
  `search_on_add_target_limit`, `metadata_pending` and `metadata_refresh_failed`. `command_history_full` means the intent's commands do not fit in
  the part of the shared 1024-command pool that collection searches may use; no partial set is
  admitted. Collection searches use at most 768 slots and leave 256 free. Admission runs before
  the worker's schedulers on every step, so without that reserve a large backlog could keep the
  pool full and scheduled download refreshes and RSS syncs would skip their runs.
  `search_on_add_target_limit` means one intent would need more than 768 commands. Storage
  failures roll back and retry the same way.

Settled intents never change and stay as long as the movie exists. Restarts and deleted command
history therefore never re-admit them.

Collection searches use background policy. Like import-list searches, their markers resolve to the
RSS decision context, so minimum availability, `not_monitored` and delay profiles apply. They
never receive the explicit user-search availability/delay exception. A marker lasts as long as
its search command, and deleting the movie, collection or intent does not change its authority.

## RefreshCollections (job.012)

`POST /api/v1/movies/collections/refresh-commands` accepts `{}` for a full refresh or
`{"collection_id":42}` for one native collection ID. A duplicate scope returns the active command
(202). A different scope returns 409 while that command is active. A null target is invalid.
The worker schedules a full sweep every 24 hours while collections exist. Between sweeps it picks
up newly identified collections separately, once per collection. Failed fetches wait for manual
retry or the next sweep. A targeted refresh leaves the full sweep deadline unchanged.

Manual lookup and import lists supply collection metadata when available. Discover adds queue
a movie metadata lookup in the add transaction, including when search is off. Search-on-add
reuses the same lookup. A full command queue can therefore refuse a Discover batch.

Migration 0183 records the refresh target and latest failure flag and indexes first fetches.
The native counts describe known members. Use them as totals only when `graph_complete` is true
and `refresh_failed` is false. Otherwise the UI lists known movies and Radarr V3 omits `missingMovies`.
A successful refresh clears the failure flag.
Each collection graph is fetched (`movie/collection/{tmdbId}`, bounded, 1000 parts) outside any transaction, then
applied atomically: title/overview/last sync, member set replaced (authoritative), and for monitored collections the
missing members are added. A run spans worker slices through a cursor and survives restarts. Automatic
refreshes rank below ordinary commands; continuations yield through their ready timestamp, and
a busy service or rate limit leaves the cursor before the affected collection and retries
with bounded delay. Exhausting the retry window fails the command (`metadata_unavailable`).
Missing collections count as failures but do not by themselves fail the command. If no
collection succeeded and the service was unavailable for any lookup, even in an earlier
slice before restart, the command fails with `metadata_unavailable`. Migration
`0098_collection_refresh_outages.sql` starts existing commands at zero known outages.

`movies_added` and `searches_requested` commit in each collection's transaction, together with the
additions and their intents. `searches_requested` counts intents that this run committed.
`searches_pending` is computed at read time from those intents, using the same outstanding rule as
the collection field, and settles to zero after every intent is admitted and its searches finish
or the intent is skipped. The stored column keeps its historical name `searches_pending` so all
supported schema lineages keep identical table shapes; the API exposes it as `searches_requested`.
Earlier runs counted searches that were never submitted, so their history keeps the count but
reports zero pending.

## Schema integration

Collection policy lives in `movie_collection_settings`, separate from catalog facts. Settings
revisions, tags, snapshot ownership and local-edit markers survive the supported upgrade paths.
`movie_collection_intents` retains removal and local-edit intent independently of catalog rows:
user removals suppress rediscovery and automatic additions; fresh metadata may restore a
`metadata_missing` removal while retaining the local-edit fence against stale snapshots.
Collection automatic additions also honor active `movie_import_exclusions`.

`src/db/mod.rs` validates each accepted migration-history prefix before applying its matching
upgrade path. Historical SQL/name/checksum records are retained; migration filename prefixes
alone do not identify the schema version. Fresh/current-main databases finish at version 88;
the earlier published main checkpoint and PR #31 history converge through the version-83
bridge, followed by search-on-add, Wanted timestamps, root health and backups through version 87, then tracker breadth and Wanted receipts through 89, download-client capacity (`0092`) at 90, import-list admission (`0094`) at 91 and collection search-on-add (`0093`) at 92. See [import-lists.md](import-lists.md#migration-numbering) for the accepted histories. Isolated database fixtures exercise upgrades; they do
not establish production upgrade success.

Upgrades from the earlier main checkpoint now preserve nullable `search_on_add` transactionally.
Databases already upgraded to version 82 by `9d989d5` had NULL normalized to false; that lost
definedness cannot be inferred during the bridge ([issue #50](https://github.com/Raudbjorn/hrrdarr/issues/50)).
Startup still rejects unknown draft histories. The exact `1431d97` draft has an explicit
[offline conversion command](draft-database-conversion.md); other draft histories remain unsupported.

Additional PR #32 histories and its explicit offline converter are documented in [migration compatibility](migration-compatibility.md).

## Snapshot reconstruction

Collections and import exclusions can be reconstructed from Radarr 206-243 backups. Versions 206 and 207 retain embedded collection identity and title from Movies and MovieMetadata respectively. Versions 208-243 also map catalog-only membership, facts, movie root/profile/tag references and available defaults. Unresolved references stay inactive with diagnostics. Unsupported source fields remain in private archives. Preview runs the same transaction and rolls back; applying repeats is idempotent. Native collection intent, settings and exclusion removal tombstones take precedence over old snapshots. A title that differs from an existing collection with the same TMDB id is retained with a diagnostic rather than failing the import. Snapshot-origin memberships the newer backup no longer lists are replaced; only native associations are protected, and a movie whose collection reference the backup cannot resolve keeps its memberships. Collection settings a snapshot wrote (`snapshot_owned=1`) and nobody edited since (`local_edit=0`) are replaced in place by a newer backup's policy, with the settings revision advanced; discovery-created or locally edited settings are retained. When a backup carries an ImportExclusions table, snapshot-owned exclusions it omits are removed; native exclusion tombstones (`local_edit=1`) are retained. Import performs no metadata requests, movie additions, searches or media access; source collections are not treated as complete freshly fetched graphs. Sonarr imports remain separate.

## Not claimed

* Search-on-add was verified against an owned Torznab fixture and the real command worker only; no live indexer or
  download client was used. An admitted search that finds nothing eligible fails as `no_eligible_release`; the settled
  intent is not retried.
* Movies added before this feature were not given intents on upgrade. Their historical counts never stood for
  outstanding work, and a backfill would search existing library members.
* A deferred intent retries every 60 seconds with no limit or backoff. Only collection detail members and pending
  counts expose it; it is not shown in the generic Activity/command views.
* Artwork is referenced only through the `/api/v1/artwork/...` routes; whether an image is served depends on the
  artwork cache, which these detail fields neither fill nor check. No TV analogue and no discovery/"popular"
  collection lists. Snapshot-imported exclusions are read-only in the exclusion editor.
* The command table is not part of the shared 1024-row command pool and is not covered by housekeeping; it prunes
  itself to 100 terminal rows. It does not appear in the generic Activity/command views.
* Added movies are monitored. Their folder follows the movie folder format of Settings → Naming, or
  `Title (Year)` when none is saved. A folder that another title uses gets ` [tmdb-ID]` added. A movie
  whose folder cannot be named is skipped and logged.
* Collection graph parts add identity (title/year/IMDb) to the catalog; their descriptive facts (original title,
  overview, certification, ratings, translations) stay on the membership row and do not change the movie's own
  catalog facts, which arrive when the movie is refreshed.
* Translated overviews are not stored; only translated titles are.
* Verified against mock metadata and an owned fixture only; no live TMDB/SkyHook access.
