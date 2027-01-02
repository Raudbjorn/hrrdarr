# Tracker indexers (indexer breadth)

Nine tracker-specific indexers share one registry family, one settings shape (`TrackerScope`), one side table and one parser module (`src/providers/indexer/tracker.rs`). They sit beside the generic `torrentrss` feed (see [torrent-rss.md](torrent-rss.md)) and the native Torznab/Newznab protocol ([indexer-protocol.md](indexer-protocol.md)).

| Implementation | Protocol | Domains | RSS | Search | Credential kind |
| --- | --- | --- | --- | --- | --- |
| `nyaa` | torrent, RSS 2.0 with the Nyaa namespace | tv, movies | yes | text | `feed` (optional cookie and private parameters) |
| `fanzub` | **usenet**, RSS with NZB enclosures | tv | yes | text | `feed` |
| `iptorrents` | torrent, RSS | tv, movies | yes | none | `feed` (parameters incl. digit-leading category selectors) |
| `torrentleech` | torrent, RSS | tv | yes | none | `api_key` (the RSS key, placed in a URL path segment) |
| `broadcasthenet` | torrent, JSON-RPC | tv | yes | TVDB/TVRage/name | `api_key` |
| `filelist` | torrent, JSON | tv, movies | yes | IMDb or name | `username_password` (HTTP Basic) |
| `hdbits` | torrent, JSON (POST) | tv, movies | yes | IMDb, TVDB or text | `username_password` (in the JSON body) |
| `passthepopcorn` | torrent, JSON | movies | yes | IMDb or text | `username_password` (ApiUser/ApiKey headers) |
| `torrentpotato` | torrent, JSON | movies | yes | IMDb or text | `username_password` (query user/passkey) |

## Configuration

```json
{"implementation":"hdbits","endpoint":"https://tracker.example/api/torrents",
 "tv":{"enable_rss":true,"enable_automatic_search":true,"enable_interactive_search":true,"minimum_seeders":3,"categories":[]},
 "movies":null}
```

- A scope's presence is the domain opt-in. Only the domains a tracker serves are accepted; at least one scope is required.
- Search flags are resolved per capability: RSS-only trackers (`iptorrents`, `torrentleech`) have both flags forced to 0 by a trigger.
- Per-indexer policies (migration `0289_indexer_policies_and_rss_detection.sql`): all nine trackers support `download_client_id` (referencing a download client in the same media domain; dispatch rejects protocol mismatches while `IndexerDownloadClientCheck` reports missing, disabled, or unscoped clients), `multi_languages`, and `fail_downloads` across native `/api/v1/providers`, V3 `/sonarr`/`/radarr`, snapshot imports, `IndexerDownloadClientCheck` (`hc.028`), and runtime search/grab/import enforcement. The eight torrent trackers additionally support `reject_blocklisted_hashes` in both domains and `reject_blocked_extensions` in TV scopes (`fanzub` and movie scopes reject inapplicable flags).
- `categories` are tracker-native ids (FileList, HDBits). They live in the side table `tracker_scope_options` together with `minimum_seeders`, because the existing `provider_scopes.minimum_seeders` column is check-restricted to `torrentrss`.
- Secrets are write-only, sealed with the existing envelope and bound to provider id and implementation; passkeys never appear in an endpoint, a plaintext column, an error or a public release. A missing account fails with `authentication` before any request.

## Behaviour shared by all nine

- Each remote call is bounded by the shared HTTP transport. A search may use several queries, not one local slice of the first result. Follow `next_query` with both `query_index` and `offset`, even for a short filtered page. BroadcastheNet uses 100-row remote windows; other trackers page within a bounded response.
- RSS and search commands renew the 35-second fetch deadline and 45-second worker deadline after validating an advancing BroadcastheNet window. Waiting for the next call does not renew either deadline. Each remote operation still has 30 seconds. The capture is capped at 80 seconds overall, allowing up to nine five-second gaps. Commands keep their existing limits of ten pages, 1,000 releases and 4 MiB of encoded releases. Other providers keep their original deadlines.
- Durable back-off: saved-provider search and RSS call `indexer_backoff::admit`; a 429 `Retry-After` is stored as `disabled_until` in `indexer_status`. The explicit test probe does not honour the cool-down but records its outcome.
- Public Nyaa selectors (`page=rss`, numeric `cats`/`c` and `filter`/`f`) and Fanzub selectors (`cat=anime`, numeric `max`) preserve release titles. Other feed parameters, cookies, API keys and passwords remain redacted.
- Fanzub forwards its optional configured cookie on feed requests and prefers explicit NZB enclosures over generic files. For Torrent RSS and IPTorrents with stored feed credentials, and PassThePopcorn with account credentials, hrrdarr fetches the signed URL on the indexer’s origin, preserving its query. Other torrent locators, including FileList passkey URLs, also preserve signed queries without attaching these headers. HTTP redirects are limited to five hops within the same origin. A valid magnet redirect can supply the torrent source directly.
- Releases keep the passkey-carrying download locator private; the guid is `"{kind}:{id}"`. Categories map to the 5000 (TV) or 2000 (movie) root, 5070 for anime (Nyaa, Fanzub); BroadcastheNet resolution maps to 5030/5040/5045.
- Malformed rows are dropped and counted as item warnings; an unusable document fails typed (`invalid_response`, `authentication`, `rate_limited`, ...).
- Test, test-draft, bulk test, administration filters, health counts, release-profile indexer references and the `ProviderPanel` all treat trackers as indexers.

## Request and result matrix

Library lookups consider up to 16 ordered, distinct catalog aliases of at most 256 bytes. Commands reserve a slot for the primary title and use at most nine aliases under the ten-page capture limit. The raw interactive endpoint validates caller-supplied aliases separately and exposes continuation cursors.

These are loopback fixture expectations, not instructions to use a live account. An arrow means the next request after an empty result or a returned continuation. An ID hit stops default fallback. Aliases retain the domain and category selection. A rejected request makes no tracker call if its mode, numbering or cursor is unsupported.

| Indexer | TV | Movies |
| --- | --- | --- |
| Torznab | CAPS → selected TV IDs + season/episode → title; anime uses its own categories and absolute numbers. Scoped parameters stay off CAPS. | CAPS → TMDb/IMDb → title with year. A matching torrent enclosure reaches the torrent client only after flag and seeder checks. |
| Newznab | CAPS → TV IDs → title or anime queries. The default TV preset uses 5030/5040. | CAPS → supported movie IDs → title/alias plus year unless Remove year is selected. NZB handoff uses a Usenet client in both domains. |
| BroadcastheNet | JSON-RPC windows 0 → 100 → … → 900, at least five seconds apart. Continue past filtered windows. RSS limits age to 24 hours. Season and anime-season cursors request the pack, then the individual episodes starting at offset zero. | Not supported. |
| Fanzub | Anime RSS and quoted absolute queries. Enable standard format for season and S/E queries. The NZB enclosure, not the page link, reaches SABnzbd once across restart. | Not supported. |
| FileList | RSS combines regular and anime categories. If only anime IDs are configured, RSS and search stay anime-only; leave both lists empty to use the regular defaults. Season queries keep the season constraint. Anime tries absolute then standard coordinates, IMDb before names. | IMDb or cleaned title/year with movie categories. Romanian upload dates use the local daylight-saving boundary. |
| HDBits | POST TVDB → numbered text. Default categories 2 and 3 (TV and documentary). | POST IMDb → title/year. Default category 1. Both domains send their own codec and medium lists, up to 100 results. |
| IPTorrents | Private RSS query, including semicolon selectors and bare download switch. No search. | Independent private RSS parameters and optional required flags. No search. Both scopes can fetch cookie-protected enclosures. |
| Nyaa | Anime term variants include absolute and padded numbers, optional S/E and season aliases. Selectors and minimum seeders are scoped. | Title and aliases include the year; punctuation is URL encoded. Optional required flags. |
| TorrentLeech | Keyed RSS path only. Mask the key and recover a failed probe with a successful test. | Not supported. |
| Generic torrent RSS | One feed fetch, local pages, no search. Unknown sizes require explicit permission on new drafts. | Same operations with separate cookie query parameters, size policy, minimum seeders and optional required flags. |
| PassThePopcorn | Not supported. | ApiUser/ApiKey headers, IMDb or title and separate year, up to 50 results, four seconds between calls. Golden and checked releases carry the corresponding movie flags. |
| TorrentPotato | Not supported. | List, IMDb or title/year with encoded user and passkey. Username may be empty. Two seconds between calls. |

The request assertions live in `tests/indexer_protocol.rs`, `tests/indexer_breadth.rs` and `tests/torrent_rss.rs`. Handoff checks also use `tests/rss_commands.rs` and `tests/sabnzbd_automation.rs`. The test servers validate requests and return typed empty, malformed, throttled and successful responses. Do not infer service availability from those fixtures.

## Migration

`migrations/0090_indexer_breadth.sql` registers the nine implementations, creates `tracker_scope_options` (cascade on the scope row, owner and identity triggers) and replaces the triggers that enumerate indexer implementations: scope shape and options, RSS schedule/command admission, search command admission and the two `indexer_status` triggers. The file is numbered 0090 but sits at array position 79 of `MIGRATIONS` because the runner needs a contiguous history; the preceding 78 entries retain the selected main history, including its separate provider scope integrity guards.

## Not claimed

- **No real tracker was contacted.** Every request and response format was written from memory of the public API and exercised only against in-process fake servers; field names, status codes, error bodies and date formats may differ from the live services. Treat each tracker as "protocol-tested against a fixture", not "known to work".
- FileList timestamps are converted from Romanian local time with a hand-written EU DST rule; the repeated autumn hour is read as summer time.
- Cookies are not renewed automatically. The private origin restriction described above applies to those three authenticated download paths, not every tracker link.
- Fanzub, Nyaa, HDBits, IPTorrents, generic RSS and PassThePopcorn handoffs use owned fake clients, not live downloads.
- Only Torznab and Newznab advertise categories via CAPS. Tracker categories are provider-specific settings. Snapshot reconstruction is opt-in and disabled on creation; [unsupported configurations remain archived](snapshot-import.md#optional-provider-reconstruction).
- Live rate-limit behaviour, authentication renewal, Atom feeds, relative dates and remote Turso are not covered.
- The browser script (`frontend/tests/tracker-provider-browser.mjs`) covers HDBits, Nyaa, generic RSS and domain settings. The other trackers have API fixtures, not individual browser sessions.

Account usernames are also redacted from public release titles and language metadata.
Names of at least eight Unicode characters are removed as substrings; shorter names
match only at Unicode alphanumeric boundaries so episode numbers and ordinary words
are not corrupted. Private acquisition locators retain their required credentials.
