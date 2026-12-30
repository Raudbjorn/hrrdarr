# Manual library API

Native contracts are inventoried from Sonarr
`76c684e097f16ac216e6213845e5cac372774995` (`Sonarr.Api.V3/Series/`) and Radarr
`c90668a520664ad0c91812cfee57c41928ad2148` (`Radarr.Api.V3/Movies/`), their nested
controllers/resources, monitoring services, statistics repositories and V3 OpenAPI.
Source inspection establishes requirements, not runtime or V3 wire equivalence.
Both full controller rows remain **Partial**.

The TV collection is `/api/v1/tv/series`; the movie collection is `/api/v1/movies`.

| Method/path | Behavior |
| --- | --- |
| GET collection | `{items,total,limit,offset}`, ordered by native ID |
| POST collection | Add a manual library record; HTTP 201 with resource |
| GET collection`/{id}` | Detail; TV includes existing seasons and their statistics |
| GET collection`/{id}/artwork/{filename}` | Existing local artwork for a series or movie, scoped by the title ID and its configured root |
| GET `/api/v1/artwork/{kind}/{id}/{cover}` | Artwork by provider identity, including titles outside the library; see [Provider artwork](#provider-artwork) |
| PUT collection`/{id}` | Atomic settings/monitoring patch; HTTP 200 with resource |
| PUT collection`/bulk` | `{items:[{id,patch:{...}}]}`, atomic independent patches |
| PUT collection`/editor` | `{ids:[...],patch:{...}}`, atomic common patch |
| GET `/api/v1/series` | Existing frontend array: id/title/year/path/poster |

Lists accept limit 1–500 (default 100), nonnegative 32-bit offset (default 0),
and at most one selector: distinct comma-separated `ids`, TV `tvdb_id`, or movie
`tmdb_id`. Missing selector IDs yield a subset/empty list; a missing detail or
update target is 404. Explicit selectors/batches allow 1–200 distinct positive IDs.
Ambiguous, unknown or wrong-domain query parameters fail 400. Detail, legacy and
write routes accept no query parameters, including move/search effect flags.

A manual TV add:

```json
{
  "title": "Example", "tvdb_id": 123, "year": 2024,
  "path": "/library/tv/Example",
  "settings": {
    "quality_profile_id": 1, "series_type": "standard",
    "seasons": [{"number": 0, "monitored": false}, {"number": 1, "monitored": true}]
  }
}
```

A movie add supplies `tmdb_id`, `title`, optional `year`/`imdb_id`, `path`, and
optional `settings`. Alternatively `{metadata_id,path,settings}` attaches an
existing catalog-only record without changing catalog facts. The two identity
forms cannot be combined. If supplied TMDB facts exactly match an existing catalog
record, that record is reused. Conflicting facts or duplicate library membership
return 409. Catalog-only entries remain outside the movie list until attached.
This endpoint accepts explicit facts; it does not look up or verify external IDs.

Titles require 1–1024 UTF-8 bytes, not whitespace-only, without control characters;
year is null or 1–9999. IDs are positive; IMDb IDs are `tt` followed by digits,
at most 32 bytes. A declared path must be absolute POSIX, at most 4096 bytes,
without traversal, backslashes or control characters. Repeated/trailing slashes
are normalized; `/` is rejected. Textual path equality/ancestor/descendant conflicts
against both domains are rejected, ignoring stored trailing slashes. This does
not resolve symlinks, case aliases, mounts or permissions. No directory is created,
scanned, moved or removed; later physical operations must validate ownership again.

## Local artwork

Use `/api/v1/tv/series/{id}/artwork/{filename}` for a series and
`/api/v1/movies/{id}/artwork/{filename}` for a movie. The ID identifies a
library title. A catalog entry alone cannot supply artwork. The file must sit
directly in the title directory under a configured root for that media domain.
Choose `poster`, `fanart`, `banner`, `logo`, `clearlogo` or `landscape` with
a lower-case `.jpg`, `.png` or `.gif` extension. No query parameters are accepted.

Reads require local database ownership and a regular file with one link. The
server rejects symlinks throughout the directory walk and at the file. It checks
format markers and returns the original bytes, including any embedded metadata.
Only place images suitable for library viewers in these locations. Requests
never download, resize or update files. Responses use `private, no-store` so
the next read checks the current file and library membership again.

Missing or disallowed files return 404. The 8 MiB limit returns 413 for larger
files. Detected file changes during a read return 409. Local storage or worker
unavailability returns 503. The filesystem observation shares the bounded
five-second root-folder worker budget. These per-title routes read local
companions only; [provider artwork](#provider-artwork) adds the cache.

## Provider artwork

`GET /api/v1/artwork/{kind}/{id}/{cover}` serves artwork for any title hrrdarr
knows, not only library titles. `kind` and `id` name a provider identity, never a
library row: `movie` (TMDb), `series` (TVDB), `collection` (TMDb) or `person`
(TMDb). `cover` is `poster`, `fanart`, `banner`, `logo`, `clearlogo` or
`landscape` for titles and collections and `headshot` for people. The ID is a
canonical positive decimal. Equal movie and series numbers are separate owners.
The route takes no query parameters and uses the same authentication as other
`/api/v1` routes.
`/api/v1/artwork/{kind}/{id}/thumbnail` returns a small copy of the poster, or of
a person's headshot, for lists and pages: at most 192 by 288 pixels for a movie or
series and 128 by 192 for a person, as JPEG, and 64 by 96 for a collection, as PNG.
Smaller originals keep their size. A title folder's own poster comes first here
too. The service keeps up to 256 thumbnails in memory, keyed by original content.
Metadata writers keep the original.


For a library movie or series, a local companion in the title folder (as above)
wins and keeps its `private, no-store` semantics. Otherwise the server serves its
cached copy of the provider image recorded for that owner and cover:

- **Sources.** Metadata refresh records provider image URLs: movie and series
  refresh and catalog adds, collection refresh (the collection and each member
  movie), discovery feed refresh (poster and fanart of each candidate that is not
  a library title) and credit changes (one headshot per person). A refresh
  replaces the owner's sources; a discovery refresh replaces only the covers it
  supplies, and a library title's sources belong to its own refresh. A listed
  discovery candidate keeps its sources referenced between feed refreshes. A changed or removed URL retires the cached copy at once. An
  unchanged URL marks it for conditional revalidation (`If-None-Match`,
  `If-Modified-Since`) on its next serve. The upgrade to schema 0165 registers
  existing credit headshots. Movie and series images arrive with the next refresh.
- **Fetching.** Requests never carry a URL. Downloads use HTTPS on the default
  port to `image.tmdb.org`, `artworks.thetvdb.com`, `thetvdb.com`,
  `www.thetvdb.com` or `assets.fanart.tv`, without credentials. This allowlist is
  checked when a source is recorded, again before each fetch and for each of up
  to three redirects. Recording also skips URLs whose path ends in `.svg`,
  because only raster images are served. The server rejects bodies over 8 MiB, compressed bodies, and
  bodies whose JPEG, PNG, GIF or WebP structure does not match the declared
  `Content-Type`. The structure check walks the format's segments, chunks or
  blocks without decoding pixels: it requires non-empty dimensions, image data
  and an end exactly at the end of the body (PNG chunk CRCs included). Downloads have connect, read and 30-second total timeouts. At
  most four downloads run at once, and concurrent requests for one image share
  one download.
- **Storage.** Files are written to a directory beside the database, named after
  its file (`hrrdarr.db-artwork-cache/` for `hrrdarr.db`; 0700 directory, 0600
  files), so two databases in one directory never share or purge each other's
  artwork. Each download is staged, synced and atomically
  renamed. A failed or interrupted download leaves no file and no cache entry.
  Each read checks the recorded length and SHA-256 digest. A missing or altered
  file is refetched. The cache needs local database ownership; with remote
  storage these reads return 503.
- **Responses.** `Content-Type` is the stored type, with `nosniff`,
  `private, max-age=600` and an `ETag` from the content digest; a matching
  `If-None-Match` returns 304. No source returns 404. A failed or refused download
  without a previous copy returns 502. The server then remembers the failure
  for five minutes (up to 4,096 keys), so repeat requests for that URL get an
  immediate 502 instead of waiting on the provider. A refresh that records a
  different URL, or a later successful fetch, ends this wait. A failed
  revalidation serves the previous copy. A full download queue or storage
  failure returns 503.
- **Cleanup.** The daily housekeeping pass deletes sources whose owner no movie
  catalog row, series, collection or credit references once they have not been
  observed for seven days. Each housekeeping pass removes retired files, as well
  as files without a cache entry after one hour.

The V3 `/api/v3/mediacover/{id}/{filename}` routes resolve the library title's
provider identity and fall back to this cache when the title folder has no
companion. Resized names such as `poster-500.jpg` or `fanart-360.jpg` serve the
original bytes, because no image-resizing library is available. Pinned clients
append a cache-busting parameter. These routes accept and ignore at most one of
`lastWrite` (up to 20 digits) or `h` (exactly 20 lowercase hex digits), and
reject every other parameter or combination.

## Settings and monitoring

PUT bodies are settings patches directly; POST nests these fields under `settings`.
Omission preserves a field; explicit null clears nullable settings. Only `monitored`
is nonnullable. Unknown fields, identity/title/path changes and effect options are
rejected, not silently ignored.

- Both domains: `monitored`, nullable `quality_profile_id`. A profile must exist in
  the same domain; the composite foreign key enforces this in storage too.
- TV: nullable `series_type` (`standard`, `daily`, `anime`), `season_folder`,
  `use_scene_numbering`, `monitor_new_items` (`all`, `none`); `seasons` array of
  `{number,monitored}` with at most 1000 distinct nonnegative season numbers.
- Movies: nullable `minimum_availability` (`tba`, `announced`, `in_cinemas`, `released`).
  This stores policy selection; `is_available` remains null until availability
  logic and release-date metadata are implemented.

Creation defaults: monitored true; TV standard type, season folders true, scene
numbering false, monitor-new all; movies minimum availability released. An omitted
profile is unassigned. Explicit null remains unknown for nullable settings. These
are documented native creation defaults, not inferred upgrade/source settings.
Added time records membership creation in UTC. No episode/catalog season records
are fetched automatically; TV creation uses only explicitly supplied seasons.

Patching the series monitoring flag does not flatten season/episode flags. Patching
an **existing changed season flag** updates that season and all its episodes.
Submitting an unchanged season preserves individual episode overrides. Missing
season targets fail the entire request; patches do not add/remove seasons. Movie
monitoring changes only the movie. Bulk/editor failures, including late database
errors and oversized responses, roll back settings, profiles, seasons and episodes
together. Files, catalog facts and unrelated media remain intact. Bulk responses
are ID-ordered arrays; a one-target response includes TV season details.

For a TV season edit, request `GET /api/v1/tv/series?ids=1,2&include_seasons=true`.
The selection must contain 1–25 distinct series IDs. The result includes
`seasons` and an opaque `season_revision` for each returned series. Check that
every selected series is present. The response covers at most 1,000 seasons
and 50,000 episodes across the returned series. Use a smaller selection when
the server returns `pagination_required`.

Send only changed series to `PUT /api/v1/tv/series/bulk`. Include each
`expected_season_revision` alongside that series' `id` and `patch`. Set
`patch.seasons` to its nonempty array of changes. If any item has a revision,
all must supply one. The server compares the series identity and monitoring
flags for the series, seasons and episodes before any update. An intervening
change to these facts returns HTTP 409 `season_selection_changed` and leaves
every series untouched. Read the selection again before retrying. The revision
does not protect unrelated settings such as profiles. Existing bulk calls
without revisions retain their previous behavior.

Typed Rust request and response models live in `src/library.rs`. Patch
serialization preserves the distinction between omitted fields and null
values in the generated TypeScript contract.

## Resources and statistics

Resources expose core identity/title/year/path/monitoring, TV poster/TVDB ID,
movie metadata/TMDB/IMDb IDs, nullable domain settings/profile name/added date,
statistics, and TV seasons on detail. Rich provider catalog fields are not
fabricated. Reads use one database snapshot; aggregate queries are batched across
the selected parents.

TV statistics include specials in totals. `total_episode_count` counts stored
episodes. `episode_count` counts episodes with a file association, plus monitored
episodes whose known UTC air time has passed. Unknown air times do not invent
eligibility. `episode_file_count` counts episode associations: two episodes sharing
one file count twice here. `file_count` counts distinct file records and byte totals
count each file once. `season_count` excludes season 0. Season detail applies the
same episode rules and deduplicates files within that season; a shared cross-season
file can appear in both season subtotals but only once in the series total.

Movie statistics use its actual movie-file relationship; TV-only counts are null.
`known_size_file_count` counts files with stored byte metadata. `size_on_disk` is
null if any associated file has unknown size; no files yields zero. These are
cached facts, not a fresh disk existence/size check. Monitoring never manufactures
file presence. Equal numeric movie/series/episode/file IDs remain domain-scoped.

## Upgrade, snapshot replay and limits

Migration 0007 adds optional typed `library_settings` sidecars. Existing core rows
are unchanged; startup does not invent policy assignments. Sonarr 233 readers map
optional SeriesType, SeasonFolder, UseSceneNumbering, MonitorNewItems and Added.
Radarr 206/242 readers map MinimumAvailability and Added. Known numeric/string enum
values are normalized; unknown enums remain private/reported with active null.
Malformed known booleans/dates fail import atomically. Added dates accept RFC3339
or naive SQLite UTC timestamps and normalize to UTC.

Source profile IDs are **not** destination profile IDs. They remain private and
reported until profile adapters can preserve their identity and semantics; native
profile assignment is supported now. Tags and other unimplemented source settings
likewise remain in the private archive/report. Exact re-upload of a schema 6
snapshot can insert the new sidecar only after its original core mapping reconciles.
After activation, local settings changes (including clears) or deleted mapped
sidecars conflict; replay never overwrites/recreates them. Dry runs and late
failures leave no partial settings or new mappings. Sources remain untouched.

Bodies are limited to 256 KiB. Responses use a conservative 8 MiB JSON budget;
oversized responses fail explicitly. Legacy listing has an additional 10,000-row
cap, and detail has a 1000-season cap. Errors are static `{error:{code,message}}`:
400 `invalid_request`, 404 `library_not_found`, 409 `library_conflict`, `season_selection_changed` or
`pagination_required`, 413 `body_too_large`, 500 `database_error`. Standard router
404/405 behavior applies outside documented routes/methods.

`tests/library_api.rs` covers real isolated HTTP/native creates and catalog adoption,
profile isolation, monitoring propagation, statistics, atomic failures, bounds and
reopen. `tests/library_snapshots.rs` creates actual schema 6, verifies DDL rollback,
upgrade/replay/dry runs, edited/deleted mapping conflicts, private/unknown settings,
constraints and late-failure rollback for both applications. Existing older upgrade,
file/episode snapshot and frontend compatibility checks remain applicable.

Not claimed: full metadata refresh/search-on-add, bulk disk/library discovery,
provider-derived rich catalog data/translations/alternative titles/tags, folder
naming/rename previews, root-policy services, physical move/delete/list exclusions,
availability/scoring policy, realtime events, browser flows or live services.
Remaining lookup breadth/import/folder operations and movie alternatives/rename remain
required work, whether tracked in these rows or separately. This manual foundation
does not complete either full controller or the combined slice 0/1 gates.


## Move series and movie folders

Use `/api/v1/tv/library-moves` or `/api/v1/movies/library-moves`. IDs refer to series or movies within that domain. Each request requires local writable storage. Ordinary library settings updates cannot authorize filesystem changes. Migration 0134 records move plans, state and owner identities. The worker uses the same library ownership rules across restarts.

| Method | Relative path | Input and result |
| --- | --- | --- |
| POST | `/preview` | Send `{"owner_ids":[7,9],"destination_root_id":3,"apply_naming":false}`. Receive a batch ID and one item per owner. |
| POST | Base | Send `{"preview_id":"<batch UUID>","confirm":true}` for a fully eligible preview. HTTP 202 returns the current receipt. |
| GET | Base | Up to 100 receipt IDs, active or attention items first. Excludes unconfirmed previews. |
| GET | `/{id}` | Read one batch by its UUID, including after a timeout or restart. |
| POST | `/{id}/cancel` | No body. Cancel all still-queued owners in this batch. |
| POST | `/{id}/retry` | No body. Resume owners needing attention after inspection. |

Preview accepts 1 to 20 distinct IDs under a configured source root. Choose an existing root in the same domain. With `apply_naming` disabled the destination keeps the current folder name. Enabling it applies configured folder naming and permits a same-root rename when the rendered name changes. A preview contains source and destination paths, optional recovery path, file count, bytes, phase and error code for each owner. Any blocked item prevents admission of the entire batch. A valid preview expires after 15 minutes. Re-preview after changes or conflicts.

Admission is transactional. Filesystem work proceeds separately per owner. A queued item can become cancelled or moving. A moving item can reach complete or require attention. The worker commits the new library path, file path updates and a folder event together. On a cross-device move it stages a copy and retains the original at the receipt's recovery path. The destination needs enough free space and support for anonymous temporary files (`O_TMPFILE`), with `/proc/self/fd` available. Before publication the worker records and rechecks each staged entry, file contents, owner, group, mode and POSIX access and default ACLs. A partial stage without recorded entry identities, a replacement or permissions that cannot be reproduced require attention. Preserve staging and recovery files when investigating interruptions. A receipt does not authorize deletion of any remaining copy.

The native workflow is separate from the [rename commands](rename.md). See [library controls](library-ui.md#move-folders-and-review-receipts) for preview, confirmation and recovery. `tests/commands_suite/rename_commands.rs` contains the `library_moves_` integration cases. `frontend/tests/library-moves-browser.mjs` intercepts the API for browser coverage. Neither verifies general filesystem compatibility or V3 move commands.

### V3 folder edits

On the Sonarr and Radarr mounts, PUT a new absolute `path` to `series/{id}` or `movie/{id}` with the `moveFiles` query flag. For `series/editor` or `movie/editor`, send `seriesIds` or `movieIds`, `rootFolderPath` and a boolean `moveFiles` in the body. The editor preserves each folder name. Use one to twenty distinct IDs, configured roots in the same domain and unused destinations. Settings in the same request are saved together with the path change or move admission. File transfers run later.

Settings-only V3 editor requests accept up to 2,000 distinct IDs. Supplying `tags` without `applyTags` adds to the existing tags. Use `applyTags: "replace"` to replace them.

With `moveFiles=true`, the request authorizes the native preview and admission. HTTP 202 returns the library resource or list. Its path can still be the original until the worker commits. Check the native receipts before retrying. With false or an omitted flag, the title and tracked file paths change together in the database. The operator must arrange the corresponding disk change. No directory is created or moved and existing destination folders are rejected. The loopback test `v3_folder_changes_repoint_or_journal_in_both_domains` exercises both mounts with a real worker.

## Remove library membership and keep files

Send `DELETE` to `/api/v1/tv/series/{id}` or `/api/v1/movies/{id}` with
`{"delete_files":false}`. The corresponding `/bulk` routes require
`{"delete_files":false,"ids":[7,8]}` with 1 to 200 distinct positive IDs.
A successful request returns 204. Omitting the deletion decision is invalid.
A missing membership returns 404. Work that is still running for a title returns
409 `library_in_use`, and the message names it: a refresh, rescan, rename, search,
file deletion, grab or import. The entire batch rolls back when any membership
cannot be removed.

An import that stopped with an error halfway counts as running until a retry
finishes it, because its files may be in both places.

Finished work never holds a title. Its import, grab, scan and imported history
stays, with the IDs of the removed title, which are never used again. Releases
still waiting for a delay are cancelled, and blocklist entries of the title are
removed. A download that finishes after its title was removed is not imported:
it is blocked with `target_changed` and the reason `title_removed`.
Importing the same Sonarr or Radarr backup again reports the removed title as a
conflict instead of adding it back.

This operation removes membership, local settings, tag associations, episode and
file records. Media files and movie catalog metadata remain intact. Normal
membership notifications still apply. Removing a file association does not emit
a physical file deletion event. No import exclusion is added, so a later list
sync may add the same title again.

## Confirmed removal with file and exclusion choices

The same native endpoints accept an `owners` array in request ID order. Each
entry supplies `id`, `path`, `external_id` (TVDB or TMDb, nullable), and
`file_count` from the title being confirmed. Stale owner details fail closed.
With owners, `exclude:true` adds import-list exclusions in the membership
transaction. Every title must have its external ID.

To remove media too, send `delete_files:true` with owners and an explicit
`mode` of `recycle` when a bin is configured or `permanent` otherwise.
Up to 50 associated files can be processed per request. The server first
checks membership removal in a rolled-back transaction and verifies the file
selection under the deletion permit. Journaled file effects precede the final
membership transaction. A timeout or failure can leave files removed and
membership intact. Inspect the library and file history before retrying.
No untracked files or directories are removed.

## Metadata lookup and selected add

The existing manual POST still accepts explicit catalog facts. Selected metadata adds
are a separate server-validated workflow:

| Route | Contract |
| --- | --- |
| GET `/api/v1/tv/series/lookup?term=...` | Bounded TV lookup results; `external_id` is TVDB |
| GET `/api/v1/movies/lookup?term=...` | Bounded movie lookup results; `external_id` is TMDB |
| GET `/api/v1/tv/series/lookup/{id}` | Validated series details, seasons and episode catalog |
| GET `/api/v1/movies/lookup/{id}` | Validated movie catalog details |
| POST `/api/v1/tv/series/lookup` | `{tvdb_id,path,settings?}`; HTTP 201 library resource |
| POST `/api/v1/movies/lookup` | `{tmdb_id,path,settings?,monitor?,collection_expected_revision?}`; HTTP 201 library resource |

A term that ends in a year searches for the title and lists that year first. `Dune (2021)`
always does. `Dune 2021` does so only when the whole term finds nothing, because the number can
belong to the title (`Blade Runner 2049`). Other years stay in the results.

Lookup results include `media_type` so equal TV/movie external IDs remain distinct.
POST accepts a canonical selected ID, never a caller-supplied title/episode payload
or an upstream URL. The server fetches details again, validating the complete catalog
before opening a write transaction. Query fields/effect flags are rejected on detail
and add routes; POST uses the existing 256 KiB library body bound and closed request
fields. Client construction errors fail startup rather than silently disabling lookup.
Production origins are fixed; tests inject owned loopback origins through the client.

A TV selected add creates the series, library settings, every returned season and
all returned episodes together. A validated empty upcoming catalog is allowed;
missing, contradictory, duplicate or oversized metadata is rejected. Every regular
season defaults to monitored and specials (season zero) to unmonitored, independently
from series-level monitoring. Explicit
`settings.seasons` overrides must identify distinct seasons present in that catalog
and determine the initial episode flags for those seasons. `monitor_new_items` does
not reinterpret this initial graph. All nullable episode facts remain absent when
not supplied. TVDB identities, dates, absolute numbers, runtime, overview and finale
type are retained where supported by existing columns; no file association is invented.
TV IMDb metadata has no current series storage field and is not persisted.

Movie selected add accepts `monitor`: `movie_only` (default), `movie_and_collection`, or `none`.
`movie_and_collection` monitors the movie and enables its collection policy; an existing policy
requires its current `collection_expected_revision`. That revision is rejected for the other
monitoring modes. `none` creates the movie unmonitored. Import-list adds use the same catalog add
transaction, including list exclusions and provenance, without implicitly enabling collection monitoring.

Movie selected add uses the existing separate catalog/membership logic: exactly
matching catalog facts can be adopted, while conflicting metadata or existing library
membership returns 409. Series/catalog/path conflicts and TV episode identities already
stored in another series also fail without replacing existing state. Episode identities
are checked in bounded batches inside the write transaction. Repeating an already
successful add returns a conflict rather than creating duplicate library records.

The transaction rolls back series/movie membership, new catalog rows, settings,
seasons and episodes together on any late failure. Returned TV statistics are fetched
after episode insertion. Lookup/add does not touch media, create directories, refresh
an existing library or submit downloads/searches. Public episode reads now provide
real targets for the existing safe initial-import API without SQL fixture seeding.

`tests/metadata_lookup.rs` exercises owned metadata mocks, selected both-domain adds,
actual initial imports and library readback without SQL-created library/episode targets,
plus malformed catalog, duplicate add and late-write rollback. Existing library and
import tests remain applicable. These are native recorded-protocol tests; live metadata
services, full upstream lookup/refresh behavior and full controller parity remain
unverified. Complete `api.035`/`api.040` scope remains Partial.

## Existing-library metadata refresh

The durable [metadata refresh commands](metadata-refresh.md) fetch validated metadata
before opening a transaction. The reconciliation writer shares the command's transaction:
catalog changes and successful completion commit together, and every writer error requires
rollback. Captured TVDB/TMDB identity and movie catalog membership must still match.

Refresh preserves local IDs, roots, profiles, settings, monitoring and file associations.
It updates supported catalog facts and adds new seasons/episodes. Missing optional facts
retain their stored values; this contract cannot clear an existing optional fact. Identical
reconciliation changes zero records. Existing episode identities must be unique and retain
their season/number; missing, renumbered, ambiguous or globally conflicting episode IDs,
or removed seasons, produce a conflict instead of deleting or reassociating records.

Existing monitoring remains independent of series-level monitoring. New special seasons
are unmonitored; other new seasons require an explicit `monitor_new_items` policy. New
episodes inherit their season's monitoring, except episode zero outside season one remains
unmonitored. Unknown policy conflicts when a new non-special season requires it.

Both incoming and existing graphs are bounded to 1,000 seasons and 10,000 episodes.
Existing episode reads collect only identity/numbering, not arbitrary legacy text facts.
The writer performs no network or filesystem operations. `tests/library_refresh.rs` covers
both domains, local state preservation, identical replay, identity conflicts and late-write
rollback; the schema regression covers upgrade preservation, shared command capacity and
reopen. These scratch tests do not establish live provider equivalence, rescans, artwork,
metadata schedules or complete refresh-job parity.

## Movie facts used by release decisions

Selected metadata add and metadata refresh persist validated runtime, cinema/digital/
physical release timestamps, original language and alternative titles in the movie
catalog. A differing premiere year is retained as a secondary year. Timestamps retain
UTC precision rather than being truncated to a calendar day. Runtime zero and missing
optional facts remain unknown; unknown ISO language codes do not become English.
The native status column remains unknown when the metadata service supplies only a
TMDb status: that value does not establish home-release availability. Decision code
uses factual dates at its supplied current time rather than a cached time-derived status.

A missing alternative-title array preserves prior aliases during refresh; an explicit
empty array clears them. The complete validated set has at most 64 distinct titles,
each at most 1,024 UTF-8 bytes. Catalog adoption during selected add rejects conflicting
existing facts, and all catalog/alias changes share the library or refresh transaction.
`tests/movie_catalog.rs` exercises the actual metadata HTTP producer, selected add,
sparse refresh, clearing, invalid input, conflicting adoption and late-write rollback.

Migration 24 adds nullable facts and an unconfigured per-domain release-delay policy;
no legacy eligibility or policy defaults are invented. Existing Sonarr/Radarr snapshot
readers still archive/report these newer movie catalog fields as unsupported, rather
than claiming reconstruction. An actual metadata refresh can populate them. Full
metadata/status/translation/alias provenance parity remains incomplete.

## Runtime observations

Library items expose nullable `runtime` in minutes: series runtime for TV and movie metadata runtime for movies. Episode `includeSeries` projections also expose the series runtime. TV metadata add/refresh retain explicit zero and preserve a prior value when the provider omits runtime. Conflicting adoption of an existing known value remains a conflict.

The downloaded TV scan decision helper uses each selected episode's positive runtime, falling back to series runtime for missing or zero episode values. An absent series value contributes zero to this policy calculation; only a zero aggregate selects the 45-minute expected-runtime fallback, once per file. This policy default is never written into metadata. Changes to series runtime invalidate an earlier scan decision proof. Sample checking still requires actual measured file duration unless an explicit domain exemption applies.

The downloaded-scan worker consumes this helper while it evaluates each candidate, so the runtime policy already decides which downloaded TV files a scan may import.

## Filtered statistics

`GET /api/v1/{tv,movies}/statistics` accepts `q` and the same saved filter
ID and revision pair as the library list. Totals and breakdowns use one read
transaction and include all matching titles before pagination. Each title is
assigned to the deepest configured root that strictly contains its path
in its own library. Unmatched paths use the null group. Root, status, profile,
tag and file quality groups report distinct titles, active files and recorded
bytes. A missing size makes its group's byte count unknown. A title can occur
in multiple tag or quality groups. Unknown values use a null group name. The
response is limited to 4,096 groups across all breakdowns.

`GET /api/v1/tv/statistics/series` pages through the series behind those totals.
It accepts the library list query with the Statistics filter scope, including
Statistics-only saved views. The editable collection still rejects those
views. Follow the individual series and episode links for current season
counts and episode coverage. Each page uses its own database snapshot.

TV also groups by series type and counts episodes, monitored episodes and
episodes with files, including specials. Missing episodes have an aired UTC
date, no file and monitoring enabled on both the episode and its series.
Unaired totals count future or undated episodes without files regardless of
monitoring. Seasons with episodes exclude season zero. A complete season or
series has at least one episode with a file and no aired monitored episode
without a file. Series completion includes specials. Movie responses return
null TV counts and an empty series type breakdown.

## Saved list filters

The V3 `customfilter` routes store bounded filter records for each application.
The native library reads summaries from `GET /api/v1/{tv,movies}/custom-filters`.
Each contains an ID, label, view, revision, typed conditions, readable criteria and an `unsupported`
reason when the library cannot apply the entire record. V3 retains unknown
criteria. The native catalog returns no partial criteria for those records.

| Library | Accepted view names |
| --- | --- |
| TV | `series`, `seriesIndex` |
| Movies | `movie`, `movies`, `movieIndex` |
| Statistics | `statistics` and the selected domain's library views |

Each criterion must have exactly the three fields below.

| key | type | value |
| --- | --- | --- |
| `title` | `contains`, `equal`, `notContains` | Nonblank string up to 120 bytes. Compare the primary title using SQLite lowercasing. Percent and underscore are literal. |
| `year` | `equal`, `lessThan`, `greaterThan` | Integer 1 through 9999. Missing years never match. |
| `monitored` | `equal`, `notEqual` | One JSON boolean for the series or movie |
| `tags` | `contains`, `notContains` | Tag IDs |
| `qualityProfileId` | `equal`, `notEqual` | Quality profile IDs |
| `rootFolderPath` | `equal`, `notEqual` | Absolute POSIX root paths. Comparison respects path component boundaries. |
| `seriesType` | `equal`, `notEqual` | TV only. Choose `standard`, `daily` or `anime`. |

V3 selections support a single value or an array of 1 to 200 distinct values.
Any selected value can match. A negative condition excludes the entire set and
retains titles without an assignment. ID selections use positive safe integers.
The native editor loads up to 10,000 root folders or profiles per selection.

Pass the summary's `id` as `saved_filter` and its `revision` as `filter_revision`
to the collection or statistics GET. Every condition and any separate title query must match.
The count and page use the same filter snapshot, with sorting and pagination
after filtering. A changed revision returns 409. An absent or foreign ID returns
404. An incomplete selector or unsupported filter returns 400.

In either library open **Saved list filters**, choose a record, review its
conditions and select **Apply list filter**. **Reload filters** refreshes the
available revisions. **Clear saved filter** keeps the separate title search.
The UI settings title shortcuts remain independent.

**New list filter** creates a record. Use **Edit list filter** to rename,
change conditions or delete a supported record. Changes appear in V3 as well.
Unknown criteria and other views stay read-only in the library editor.

| Native method under `/api/v1/{tv,movies}/custom-filters` | Contract |
| --- | --- |
| POST | Send `label`, `revision: null` and 1 to 64 `conditions`. Returns 201 with the new record. |
| PUT `/{id}` | Same body with the last observed revision. Returns the updated record. |
| DELETE `/{id}?revision=...` | Deletes only the current supported record. Returns 204 without a body. |

Each native condition contains an `operator` and a typed `value`.

| Operator | Value |
| --- | --- |
| `title_contains`, `title_equals`, `title_excludes` | String |
| `year`, `year_before`, `year_after` | Integer |
| `monitored` | Boolean |
| `tag_includes`, `tag_excludes` | Array of tag IDs |
| `profile_includes`, `profile_excludes` | Array of quality profile IDs |
| `root_includes`, `root_excludes` | Array of root paths |
| `type_includes`, `type_excludes` | Array of TV series types |

Edits and deletes check the revision under a write transaction. A stale editor
receives 409 and should reload before retrying. New records use the `series` or
`movie` view by default. Supply `"view":"statistics"` on creation to restrict
the record to Statistics. A native edit preserves the existing view name.

The loopback test `saved_filters_are_complete_scoped_and_checked_before_pagination`
covers V3 writes and native reads. The UI fixture runs with
`UI_URL=http://127.0.0.1:PORT node frontend/tests/library-filters-browser.mjs`
against a local frontend with mocked API responses.
