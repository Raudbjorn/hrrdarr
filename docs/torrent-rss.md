# Generic torrent RSS feeds (`torrentrss`)

`torrentrss` is a native indexer implementation for a plain RSS 2.0 torrent feed. It is the shared foundation for later feed-style indexers (Nyaa, Fanzub, IPTorrents, Torrentleech): the parser in `src/providers/indexer/feed.rs` is generic over the namespaces in use and carries no tracker-specific rules. It was implemented from RSS 2.0 and common torrent-feed conventions (`enclosure`, `link`, `guid`, `pubDate`, the ezrss `torrent:` and Nyaa `nyaa:` namespaces, Torznab `attr` elements); no reference code was copied or translated.

## Configuration

```json
{"implementation":"torrentrss","endpoint":"https://tracker.example/rss",
 "tv":{"enable_rss":true,"minimum_seeders":5},"movies":null}
```

- `endpoint` follows the Torznab endpoint rules: http(s), no userinfo, **no query string or fragment**. Secrets must never sit in the plaintext endpoint column.
- A scope's presence is the domain opt-in (feeds have no capability list). At least one of `tv`/`movies` is required. Each scope has `enable_rss` (default true) and `minimum_seeders` (nullable, 0 to 1,000,000).
- **Search flags**: there are none. `enable_automatic_search`, `enable_interactive_search` and categories are *rejected* as unknown fields on input (`deny_unknown_fields`), stored as 0/NULL, and enforced by storage triggers. Consequently automatic/interactive search eligibility is always false for a feed (`indexer_operation_enabled`), `/search` with a `tv`/`movie` request answers 409 `provider_unavailable` without any network call, and the health `indexer_search` check treats a feed-only library as having no search (honest by construction).
- **Per-indexer policies** (migration `0290_indexer_policies_and_rss_detection.sql`): each scope supports `download_client_id` (referencing a download client in the same media domain; protocol mismatches are rejected at dispatch), `multi_languages`, `fail_downloads`, `reject_blocklisted_hashes`, and (TV only) `reject_blocked_extensions` across native `/api/v1/providers`, V3 `/sonarr`/`/radarr`, snapshot imports, health binding checks (`IndexerDownloadClientCheck`), and runtime grab/import policy enforcement.
- **Settings detection and description seeders** (migration `0290_indexer_policies_and_rss_detection.sql`): each scope accepts `parse_seeders_in_description` (default false) and nullable `size_element_name` (1-64 ASCII element-name characters; V3: `parseSeedersInDescription` and `sizeElementName`). During `POST /test`, `TorrentRssSettingsDetector` inspects the parsed feed and advertises optional `detected_size_element_name` and `detected_seeders_in_description` hints on each domain result. When `size_element_name` is unset, `fetch` falls back to auto-detected non-standard size elements before rejecting unknown sizes. When `parse_seeders_in_description` is enabled, seeders/leechers/peers are extracted linearly from HTML-stripped `<description>` text whenever XML seeder tags are absent and feed into `minimum_seeders` filtering.
- **Durable failure backoff and health reporting**: `torrentrss` now participates in `indexer_status` durable backoff, `IndexerStatusCheck` (`hc.025`), and `IndexerLongTermStatusCheck` (`hc.026`). Failed RSS/test operations record durable backoff per domain, `/search` enforces backoff without contacting the remote feed, and explicit `POST /test` bypasses backoff and clears `indexer_status` upon recovery.
- **Credentials** (`kind: "feed"`, write-only, sealed with the existing AES-GCM envelope, bound to provider id and implementation): `cookie` (visible ASCII only, at most 4096 bytes, sent as a `Cookie` header) and per-domain `tv_parameters`/`movie_parameters` (up to 16 name/value pairs appended to the endpoint query, e.g. a passkey). Reserved Torznab names are allowed because a feed has no Torznab vocabulary. `api_key`, `username_password` and `indexer` credential kinds never validate for a feed; `feed` never validates for another implementation. Secrets are redacted from release titles, never echoed by any response, never stored in plaintext, and never put in error text.
- **Download authentication**: for an HTTP(S) torrent enclosure authenticated by the feed, hrrdarr checks the captured indexer revision and origin, retrieves the file without following redirects, then passes metainfo bytes to the client. It never sends a feed cookie to a download client or to a different origin. Magnets need no file request.
- **Minimum seeders**: items reporting fewer seeders are skipped; items reporting none are kept (an unknown value is not evidence of too few). Skipped items are counted in the test result as `below_minimum_seeders`.
- **Allow zero size**: new UI drafts default to off. If any usable release still has an unknown or zero size after parsing, the scope fails rather than accepting an unmeasurable feed. Select this only for feeds that legitimately omit sizes. Earlier configurations and native requests that omit `allow_zero_size` retain the old permissive behavior. Movie scopes also support `required_flags` (any selected flag).
- **Download-client binding**: supported in both TV and movie scopes (migration `0290_indexer_policies_and_rss_detection.sql`); explicit bindings must target a download client in the same domain and participate in `IndexerDownloadClientCheck` (`hc.028`) and snapshot reconstruction.

## Parsing and failure policy

One bounded fetch (transport redirect policy, 1 MiB body cap, timeouts, per-provider lane/cooldown from `src/providers/http.rs`) of the feed URL plus private parameters and optional cookie.

The feed is **invalid** (typed `invalid_response`, whole fetch fails) when it is not well-formed XML, contains a DTD or entity declaration (no expansion), is over the XML caps (1 MiB, 20,000 nodes, **element depth 32**), is not `rss` with exactly one `channel`, has more than 500 items, or has items but *none* valid. Otherwise each malformed item is **dropped individually** and counted (`rejected`); duplicate `guid`s keep the first. For the RSS command this differs deliberately from native Torznab, where one invalid item fails the whole capture: a generic feed is expected to contain the occasional bad entry.

Per item: `title` (required, at most 2048 bytes), a locator (torrent-typed `enclosure`, else an untyped one, else `torrent:magnetURI`/`magneturl`, else `link`; http(s) or `magnet:` with a BitTorrent hash only; relative references are resolved against the feed URL; NZB enclosures are never selected), `pubDate` or `dc:date` (required; RFC 2822 including obsolete zone names, RFC 3339, zone-less values read as UTC, a bare date), size (Torznab `size`, `torrent:contentLength`, `nyaa:size`, `<size>` or enclosure `length`; plain bytes or a decimal with B/KB/KiB/MB/MiB/GB/GiB/TB/TiB, all 1024-based; zero means "not reported"; malformed rejects the item), optional seeders, leechers, peers and a 40-hex info hash (derived from a magnet when absent). A malformed optional number rejects the item; it is never zeroed.

**Relative dates are not supported**: "2 hours ago" is rejected per item rather than guessed, because a guessed instant would move a release's age between replays. "Relative" in the requirement was interpreted as relative *URLs*, which are supported.

**Categories**: feeds have no category vocabulary, but the decision engine rejects releases without a media-domain category. An item with no numeric Torznab category is therefore given the standard root category of the scope it was fetched for (TV 5000, Movies 2000); explicit numeric categories on the item win, so a wrong-domain item is still rejected. Title parsing and library matching still decide; a mixed feed placed in the TV scope will simply fail to match movie titles.

## API behaviour

- `POST /api/v1/providers/{id}/test` (and `test-draft`) fetches the feed for every configured scope and answers `{"domains":[{"media_type","parsed","rejected","below_minimum_seeders"}]}`; an empty well-formed feed is valid evidence of access. Failures are typed like the other indexers (`authentication`, `invalid_response`, `response_too_large`, `redirect_rejected`, `transport_error`, `timeout`, `rate_limited`) and stored against the tested revision (`provider_tests`); a configuration change invalidates the observation.
- `POST /api/v1/providers/{id}/search` accepts only `kind: "rss"`; offset/limit page locally over the single fetched document.
- The RSS command (`src/commands/rss.rs`) polls feeds per enabled domain scope through the same `raw_search`, with the same provider lane, rate-limit cool-down, revision fencing and fingerprint idempotency as Torznab. Replays do not repeat external grabs; disabled providers, absent scopes, disabled RSS flags and stale revisions are refused before any request.

## Migration 0068

`0068_torrent_rss_indexer.sql` introduced feed settings; 0144 adds scoped release filters. The registry (0059) turned implementation membership into data and shape/option rules into triggers, so the migration is additive: one `provider_implementations` row (`torrentrss`, `indexer`, `torrent`), the nullable `provider_scopes.minimum_seeders` column (feed scopes only, 0..1000000), and replacement scope shape/options/client-options triggers plus the RSS admission and schedule triggers. `providers` and `provider_scopes` are never rebuilt (a rebuild under `foreign_keys=ON` would cascade-delete dependent rows), and no `writable_schema` edit is needed. `search_commands_admit` and `indexer_status` stay native-indexer only. A feed has no durable indexer backoff; it keeps the transport's in-memory rate-limit cool-down.

## Per-site decisions for implementation enumerations

| Site | Decision |
| --- | --- |
| `providers.implementation` | Registry row added in 0068 (the 0009 CHECK was replaced by the 0059 registry foreign key) |
| `provider_scope_shape_*` (0059/0064) | Extended in 0068 (feed shape: no categories, priorities or client columns) |
| `provider_scopes.download_client_id` CHECK (0049) | Left: native indexers only |
| `provider_scope_options_*` (0011), `provider_client_options_*` (0012) | Extended; feed scopes must have search flags 0 and all native/client options NULL |
| `provider_test_*_owner` (0010/0012/0059) | Unchanged: they resolve through the registry, so revision-bound tests are allowed for feeds |
| `rss_commands_admit`, `rss_schedules_admit`, `rss_schedules_update` (0025 lineage, live definitions 0059/0067) | Extended: a feed may be an RSS indexer paired with a torrent client (registry protocol match) |
| `search_commands_admit` (0027 lineage) | Left: feeds cannot search |
| Older superseded trigger definitions (0027/0030-0033/0042 and others) | Left byte-identical; only the live definitions were rewritten |
| `src/providers/mod.rs` settings enum, `read`, `write_scopes`, probe, health-change capture, importer reconstruction | Extended |
| `src/providers/mod.rs` client-reference lookup and binding validation | Left: only native indexers bind clients |
| `src/providers/indexer.rs` `endpoint()`/`scopes()`/capability code | Left (`Unsupported` for feeds); `raw_search` branches to the feed path first |
| `src/providers/credentials.rs` | New `feed` kind; `api_key` refused for feeds |
| `src/providers/administration.rs` schema/filter/bulk test-all | Extended (template, filters, indexer batch selection) |
| `src/commands/rss.rs` `valid_target`, `capture_feed` | Extended; item warnings tolerated for feeds only |
| `src/health/indexers.rs` COUNTS | Extended; no new `health_checks` rows and therefore no new evaluators |
| `src/health_detectors.rs` and `src/health/download_roots.rs` client selection (`NOT IN ('torznab','newznab')`) | Changed to a positive `='qbittorrent'` filter; otherwise a feed would be mistaken for an unsupported client and make the check unevaluable |
| `src/health_detectors.rs` binding detector catalogue | Extended (feeds never carry a binding) |
| `src/release_profiles.rs`, `src/snapshots/release_profiles.rs` indexer references | Extended: a profile may scope to a feed |
| Download-client command guards (`commands/mod.rs`, `processing.rs`, `worker.rs`) | Left: qBittorrent only |
| Snapshot importer (`src/snapshots/providers.rs`) | Recognized RSS endpoints keep query parameters and cookies sealed; unsupported paths or bindings stay archived without creating a provider. |
| Category discovery (`categories.rs`) | Left: feeds have no capabilities document |
| Frontend `ProviderPanel.svelte` | Create, edit, test, enable and delete. Edits retain masked credentials unless explicitly changed. |

## Shared XML hardening change

While adding a nesting test the existing shared XML helper was found to be exposed to stack exhaustion: the parser recurses per element level, and the 20,000-node cap alone still permits far deeper nesting than a 2 MiB worker stack tolerates (a 500-level document overflowed a 2 MiB stack in a debug build). A linear pre-scan now rejects element depth above 32 for **both** the Torznab/Newznab and feed paths (real documents nest fewer than ten levels).

## Not covered

Live trackers and real-world feed variety, cookie/session renewal, Atom feeds, relative-date feeds, and remote Turso are not covered.
