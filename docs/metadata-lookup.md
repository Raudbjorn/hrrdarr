# Metadata lookup and selected add

The native TV and movie library lookup routes use the pinned references' public catalog wire contracts. These are independently implemented clients, not direct TVDB/TMDB SDKs or a claim of upstream runtime equivalence.

| Domain | Fixed service base | Requests |
| --- | --- | --- |
| TV | `https://skyhook.sonarr.tv/v2/tvdb/` | `search/?language={iso639_2}&term=…`, `shows/{iso639_2}/{tvdb_id}/{seasonType}` |
| Movies | `https://api.radarr.video/v1/` | `search?q=…`, `movie/{tmdb_id}`, `movie/imdb/{imdb_id}` |

TV title searches lowercase the term and send the configured language as a three-letter code. TV details use the official order by default. Sonarr V3 `series/lookup?term=tvdb:101&seasonType=dvd` can preview another provider order and returns `seasonType` and available `seasonTypes`. Alternate orders require a TVDB ID. Add and edit reject alternate orders because the library and refresh worker currently store only official numbering.

Titles use URL query encoding. TV accepts `tvdb:`/`tvdbid:` identifiers; movies accept `tmdb:`/`tmdbid:` and `imdb:`/`imdbid:` identifiers. Numeric identifiers must be positive signed 32-bit integers. IMDb identifiers must be `tt` followed by 7–10 digits, with a nonzero numeric portion. Whitespace around a prefixed identifier is ignored. Wrong-domain known prefixes are rejected. Other titles containing a colon remain titles. Pasted website URL recognition and other TV identity search variants remain incomplete.

Lookup returns an array of `{media_type, external_id, title, year, imdb_id, overview, studio, status, poster, library_id}`; `media_type` explicitly namespaces `external_id` as TVDB for TV and TMDB for movies. A catalog 404 becomes an empty lookup result, but a selected detail request returns native 404. Selection uses the domain-specific numeric ID and refetches canonical details; lookup data supplied by a caller is never trusted for insertion. `overview` is at most 400 characters, `studio` is the network for a series, and `library_id` is set when the library already has the title. All of them are null when unknown. `poster` is an artwork route: a search records the poster source of each result that has no recorded artwork, in one transaction, and the image is downloaded only when requested. Housekeeping retires the sources of titles that were never added after seven days. If that write fails, the results are returned without posters. See [library API](library-api.md) for native routes, selected-add bodies, atomic persistence and monitoring rules.

TV details include series TVDB identity/title, nullable year derived from `firstAired`, nullable IMDb identity, declared seasons and the complete returned episode catalog. Each episode retains TVDB identity, season/episode numbers, title, nullable local air date, UTC instant, absolute episode number, runtime, overview and finale type. Episode IDs and season/episode pairs must be unique; episodes must reference a declared season. Missing seasons or episodes arrays reject a detail response; explicitly empty arrays are valid. Missing optional facts remain null. Air dates must be valid `YYYY-MM-DD`; UTC instants require RFC3339 and normalize to the existing canonical UTC storage format without losing subsecond precision. More than nine fractional digits and leap seconds are rejected. Series IMDb identity is returned by lookup/details but is not yet persisted by the series library schema.

Movie details currently retain TMDB/IMDb identity, title and nullable year. A source year of zero means unknown. Alternate/localized titles, movie release dates, runtime, credits, ratings/certification, collections, recommendations, artwork and extras remain required future work. TV series enrichment beyond these fields, NFO output, direct TVDB/TMDB/TVMaze providers and scheduled refresh are likewise incomplete; unknown response fields are ignored and never presented as implemented enrichment.

The client reuses the existing provider HTTP transport: only the [configured outbound proxy](host-api.md#general-settings), no automatic retries or redirects; bounded concurrency, per-service serialization and cooldown, 10-second request timeout and 30-second operation deadline. Full series details allow 16 MiB including unknown fields. Other catalog responses remain limited to 1 MiB. The client checks both declared and streamed sizes and parses large documents on a blocking worker. An oversized series returns HTTP 502 with `metadata_response_too_large`. Lookup is capped at 100 entries, TV details at 1,000 seasons and 10,000 episodes; oversize data rejects the whole response instead of creating a partial catalog. These limits may reject large legitimate catalogs. No real catalog response-size survey was performed, so this is an explicit delivery limit, not evidence that every series fits.

No caller supplies a URL or credential. Normal startup uses the fixed HTTPS bases. `MetadataClient::with_origins` permits those exact bases or canonical `http://127.0.0.1:<nonzero-port>/` roots for isolated test injection. TV fixtures with the exact `/v2/tvdb/` suffix exercise the production request format. Root-only TV fixtures retain the legacy test protocol. Userinfo, other paths, queries, fragments and alternate hosts are rejected. Errors return static native messages without upstream URLs, bodies or headers; rate limits expose only a bounded `Retry-After` value. No database transaction is held during catalog requests.

The December [parity ledger](parity-ledger.md#december-scope-override) sets the current source pins. The v2 TV request contract follows Sonarr `5c6c271fdabaf3f6dda17511672f1f2ad7596ec5`. The original source inventory used Sonarr `76c684e097f16ac216e6213845e5cac372774995`, `NzbDrone.Common/Cloud/SonarrCloudRequestBuilder.cs`, `MetadataSource/SkyHook/Resource/{Show,Season,Episode}Resource.cs` and SkyHook search fixtures; Radarr `c90668a520664ad0c91812cfee57c41928ad2148`, `NzbDrone.Common/Cloud/RadarrCloudRequestBuilder.cs` and `MetadataSource/SkyHook/Resource/MovieResource.cs`. Paths after `NzbDrone.Core` are relative to that source directory. Source inspection establishes requirements only; no upstream code was copied or translated.

Run `cargo test --locked --test v3_contract -- scoped_catalog_lookup` to check TVDB lookup order, rejected alternate writes and movie routing. The transport test `cargo test --locked metadata::tests::catalog_transport_validation_and_bounds` exercises owned local HTTP fixtures for query encoding, typed IDs, nullable facts, UTC normalization, HTTP failures, bounded responses, cooldowns and origin validation. `tests/metadata_lookup.rs` connects lookup and selected add to real native library/import endpoints. No live metadata services, real exported catalog fixtures, filesystem media discovery or provider runtime equivalence were tested.

TV detail responses now expose nullable `original_language`, using TV catalog identities (Arabic 26, for example; movie Arabic is 31). The SkyHook wire field is `originalLanguage`, an ISO-code string, as established from pinned Sonarr `76c684e097f16ac216e6213845e5cac372774995` `MetadataSource/SkyHook/Resource/ShowResource.cs`, `SkyHookProxy.cs`, and `Parser/IsoLanguages.cs`. Known two/three-letter codes and supported regional forms such as `pt-BR`/`es-MX` resolve through the shared domain language catalog. Display names and numeric/object language payloads are not this source's wire contract. The shared name decoder is available separately for producers whose contracts use names.

Selected TV add persists that fact atomically with the library/episode graph. Missing, null, empty or unrecognized codes produce no language evidence: no English default is invented. Refresh retains an existing language when no new evidence arrives; a known new language replaces it. This intentionally avoids the reference's English fallback. Malformed types, invalid characters and oversized values reject the response before mutation. Explicit unknown metadata does not clear a prior known fact. Shared movie decoding retains its existing alphabetic two/three-character wire validation and IDs, while now recognizing known three-letter aliases through the same catalog.

`tests/metadata_lookup.rs::tv_original_language_survives_lookup_add_refresh_failure_and_reopen` uses an owned loopback producer and scratch database to verify add, updates, missing/unknown metadata, rollback, reopen, file ownership and monitoring preservation. This supplies catalog language evidence; audio-language inference and Original-policy matching are separate consumers, not established by this metadata test.

## Series runtime

TV detail responses retain nullable series `runtime` in minutes, separately from each episode's runtime. Values must be integers from 0 through 2147483647; null or absence means unknown, and reported zero remains zero. Selected add and refresh persist this observation without replacing a previously known runtime with an absent value. This field does not fabricate an episode runtime or a measured media duration.

### TV metadata source

Open `#/settings/metadatasource` to set the default for TV title searches and new series or select a series to override it. Settings take effect on the next lookup or refresh. Saving leaves existing metadata and media paths untouched. SkyHook remains fixed and the initial default is English. The language is a preference. When SkyHook rejects a non-English search or series detail request with HTTP 400, the client retries once in English with the same query, pacing and deadline. The fallback does not change saved preferences or the original language. Successful localized responses are kept.

GET `/api/v1/tv/metadata-source` returns the source, supported language codes, default, effective language and revision. Append `/{series_id}` using the local series ID to see its optional override. PUT to the same URL with `{"revision":1,"language":"is"}` using the current revision and a listed code. Use `"inherit"` on a series to remove its override. Every write advances the shared revision. Reload after a conflict.

Migration 0131 adds the default and cascading series overrides. The worker checks the effective language again before publishing, rejecting stale translations. A non-English detail 404 is treated as temporary unavailability because missing text alone cannot establish removal. The loopback regression in `tests/metadata_commands.rs` exercises provider paths, command updates and failure handling. Language availability and actual translation quality depend on the upstream catalog.

### Movie certification country and Calendar labels

Open `#/settings/ui` to select the movie certification country and enable
high-contrast Calendar labels independently for TV and movies. The Calendar
uses visible text and different border patterns for the movie release types.
These choices are shared by users of the server.

GET and PUT `/api/v1/config/ui` use the same revision as the library settings.
The optional `certification_country` accepts `au`, `br`, `ca`, `fr`, `de`,
`gb`, `in`, `ie`, `it`, `nz`, `ro`, `es` or `us` (the default). The optional
`color_impaired_domains` contains distinct values from `tv` and `movies`.
An empty array clears the selection. A missing field on save preserves the
stored value. A stale revision returns 409 and leaves every setting unchanged.

Future movie detail lookups, catalog additions and metadata refreshes use the
selected country. An absent regional rating remains unknown. A legacy single
certification applies only to the US. Saving the country leaves existing
catalog entries intact until their next refresh.

Migration 0130 stores these choices. The native settings do not provide the
separate V3 configuration endpoints tracked in [#133](https://github.com/Raudbjorn/hrrdarr/issues/133).
