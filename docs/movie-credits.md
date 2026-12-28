# Movie credits (ledger api.037, slice 5, movie-only)

Native, read-only credits for movie catalog metadata with a movie-detail cast and crew panel. This does not claim Radarr V3 wire compatibility, and the ledger row stays below Verified.

## Storage

Migration `0047_movie_credits.sql` adds `movie_credits`:

- `metadata_id` references `movie_metadata(id)` with `ON DELETE CASCADE`. Credits belong to catalog metadata, so catalog-only entries without library membership can have credits. No TV table is referenced, and the only routes are under `/api/v1/movies`, so a series, season or episode integer can never select a credit.
- `UNIQUE(metadata_id, credit_tmdb_id)`; `credit_tmdb_id` is the provider's string credit id (`[A-Za-z0-9_-]`, 1 to 64 bytes).
- Bounds are enforced twice, by the metadata validator and by CHECK constraints and a trigger: at most 500 credits per movie, name 512 bytes, department/job 256, character 1024, order 0 to 100000, person id 1 to 2147483647, at most 8 images of at most 2048 bytes each.
- `images_json` holds validated remote references only.

## Write path

Credits are written only inside the existing metadata add/refresh transaction (`library::refresh::movie_facts`), after the provider fetch completes and before commit.

- `MovieDetails.credits`: absent (`None`) preserves stored credits; an explicit `[]` clears them; a list replaces the stored set.
- Rows keep their `id` per `(metadata, credit_tmdb_id)`: changed rows are updated, missing rows deleted, new rows inserted.
- Refresh touches nothing in `movies`, library settings, `movie_files` or tags.
- A failed or invalid provider response is rejected before any transaction opens, so existing credits stay. A storage failure rolls back with the rest of the transaction.
- Adding a movie onto catalog metadata that already holds different credits is a conflict, as for the other catalog facts.

Provider wire shape follows the pinned Radarr SkyHook resource contract: `credits: {cast: [{creditId, tmdbId, name, order, character, images: [{coverType, url}]}], crew: [{creditId, tmdbId, name, order, department, job, images: [{coverType, url}]}]}`. Source inspection establishes the payload contract; it does not verify a live service. Both groups normalize into the existing `CreditDetails` records before validation and the atomic refresh transaction.

An omitted or null `credits` object preserves stored credits. A supplied object must contain both arrays; `{cast: [], crew: []}` explicitly clears the set. Missing or malformed groups reject the whole metadata response rather than erasing the omitted group.

## API

All routes are GET only. Paths are under `/api/v1/movies`, and the static `credits` segment takes precedence over `/{id}`.

| Route | Result |
| --- | --- |
| `/credits?limit&offset&movie_id&metadata_id` | `ApiPage<MovieCredit>`; limit 1 to 500 (default 100); `movie_id` and `metadata_id` are mutually exclusive; no filter lists all credits |
| `/credits/{id}` | `MovieCredit` |

Ordering is `metadata_id, type (cast first), order, id`. Errors use the shared envelope: `invalid_request` (400) for unknown or out-of-range parameters, `credit_not_found` (404) for an unknown credit, movie or metadata id. A filter naming a missing movie or metadata returns 404, not an empty page.

`MovieCredit` fields: `id, metadata_id, credit_tmdb_id, person_tmdb_id, person_name, department, job, character, order, type, images[{cover_type, url}], headshot`. Provider cover types are lower-cased on ingestion; the live proxy sends `Headshot`. `headshot` is the artwork route `/api/v1/artwork/person/{person_tmdb_id}/headshot` when the provider listed a headshot image, otherwise null. Types are in the generated contract (`frontend/src/lib/api.generated.ts`).

## Images and known limits

Image URLs pass through only if they are https, have a DNS host name containing a dot (no IP literals, `localhost` or single-label hosts), and carry no credentials, port or fragment. Cover type is one of `poster, banner, fanart, screenshot, headshot, clearlogo`. The `images` URLs in API responses are provider references that the credits API returns unchanged and never fetches.

Headshots are different: a metadata refresh records each person's first headshot URL as that person's artwork source, and `GET /api/v1/artwork/person/{id}/headshot` downloads it server-side when the cache has no copy. The download admits only https URLs on the provider-artwork host allowlist (no port, credentials or fragment) and caches the bytes; see [Provider artwork](library-api.md#provider-artwork).

The credits panel loads headshots only through the `headshot` artwork route (#122) and never from the remote `images` URLs. The route may answer 404 until artwork is cached; the panel then shows the text fallback.

## Library UI

Open a movie in Library to view its stored cast and crew, below the file status, release search, library settings and files. One card is one person within cast or crew, joined by the provider's person ID, listing all their characters or jobs with departments; namesakes with different IDs stay apart. The panel starts with the ten top-billed cast members and the director and writers. **Show all cast and crew** adds the rest. Names link to numeric TMDb person pages. Missing or failed headshots retain readable names and roles.

The panel reads `GET /api/v1/movies/credits?movie_id=ID&limit=500`, using generated `MovieCredit` and `ApiPage` types. The metadata contract permits at most 500 credits per movie. The panel requests the complete bounded collection, including records beyond the API's default 100, and reports an error rather than presenting an incomplete page as complete. Loading, empty, error, and retry states are visible. Movie changes and navigation unmount the panel; late responses cannot replace another movie's credits or appear in TV details.

**Reload movie credits** only reads stored data. To fetch new catalogue facts, use the existing **Refresh metadata** workflow, wait for its successful command outcome, then choose **Reload library details**. That reload also refreshes the credits panel. Viewing, retrying, and reloading credits do not enqueue commands or change library settings, tags, monitoring, or files.

Headshots use the local artwork route; the remote provider references stay in `images` for API clients. Metadata ingestion validates those references. Browser image failures show a fallback, and all credit names and roles render as text.

`frontend/tests/movie-credits.test.mjs` checks the bounded read request, preservation of distinct records, safe movie IDs, native API failures, and malformed transport data. `frontend/tests/movie-credits-browser.mjs` exercises component lifecycle, layout, image fallback, and metadata-refresh integration against the isolated API fixture. Explicit response interception covers read failures, incomplete pages and late responses; retry uses the real endpoint.

This native workflow does not establish Radarr V3 wire compatibility or live-provider equivalence. Person-based import-list controls and snapshot credit import remain separate parity work: the snapshot importer reconstructs `Movies`/`MovieMetadata` and collections from Radarr backups but not the Radarr `Credits` table, so credits of an imported library appear only after each movie's metadata refresh.

## Movie details panel

The movie detail view also reads `GET /api/v1/movies/{id}/facts` (`MovieFacts`): `title`, `original_title`, `translated_title` (in the movies interface `language`, when the provider translated it), `overview`, `certification` (configured country), `studio`, `genres`, `ratings` (`[{source, value, votes, rating_type}]`) and the artwork routes `poster` and `fanart`. Migration `0166_movie_detail_facts.sql` adds `original_title`, `overview`, `ratings_json` and `translations_json` to `movie_metadata`; the metadata add/refresh transaction writes them. Each group is sparse: an absent group keeps the stored value, a supplied group replaces it. Ratings and translations drift upstream, so a differing stored value is never an adoption conflict. The route takes no query parameters, answers `movie_not_found` (404) for an unknown movie and never fetches metadata. The Radarr V3 movie resource now also returns `originalTitle`, `overview`, `certification` and `ratings` from these columns. No dependency, migration, or additional refresh command is introduced by the UI.
