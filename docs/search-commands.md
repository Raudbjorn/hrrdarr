# Targeted search and selected-release grab

Native targeted search supports one episode or movie and one chosen indexer with default or explicit client selection. `automatic` searches all bounded continuations and selects the best eligible result; `interactive` retains results without authorizing a client submission until the user selects one. Both routes are explicitly user-invoked. Automatic *selection* does not mean a background trigger: both use the persisted `user_search` decision context, including its availability/delay exception. RSS retains its background availability, monitoring and configured-delay checks.

An indexer with tags in the requested domain requires at least one matching series or movie tag. Both search pickers use `GET /api/v1/providers?media_type=tv&search_target_id=42` (episode 42) or `media_type=movies` (movie 42). The server filters before pagination. Preview and command admission reject a mismatch with `tag_mismatch`. A queued search that loses eligibility fails with `target_changed`. V3 release listings omit mismatched indexers. RSS applies the rule to each identified title before download.

Client selection uses the [shared RSS selection contract](rss.md): `client_selection:{kind:"default"}` resolves against the matched library owner's scoped tags, indexer preference, priority and backoff; `{kind:"explicit",provider_id,provider_revision}` overrides those default preferences while preserving scope/protocol/revision validation. Legacy `client_id`/`client_revision` inputs retain their binding constraint. Default command responses have null client fields, while selected receipts expose their active or winning client and bounded attempt history. Already-started submissions retain their original client for reconciliation. Exact request/selection replay returns the retained receipt without fresh selection.

Identity, requested target, media category, current quality/profile, size, cutoff, blocklist and client capability checks still apply. This accepted-result selection is not a forced override. Forced target, quality and language overrides remain future work. Episode/season/series/missing/cutoff command fanout, full ranking/custom-format breadth and other clients also remain incomplete. These native routes do not claim V3 wire compatibility or upstream runtime equivalence.

## Interactive V3 results

Both V3 release lists calculate age from the publication timestamp and report release
group, quality revision, named custom formats and score when known. TV results identify
the matched series and episodes. `rejections` contains display sentences and
`rejectionCodes` retains the corresponding native codes. Returned display fields can
round-trip through selection without changing the stored offer.

New search decisions retain the indexer flag mask separately from private transport
data. Sonarr V3 reports the mask as an integer and Radarr V3 reports flag names.
Older decisions can lack this field. Provider links, including information and download
URLs, stay private because they may contain credentials. Use the offer GUID to grab.

## Interactive V3 grab

On both mounts, `POST /api/v3/release` selects a stored offer by `guid` and `indexerId`.
A 200 response requires an observed download client submission. A refusal returns 409
with `errorCode` and `message`. For example, `target_conflict` means another download
already holds the target. If submission needs attention, check Activity before retrying.

After three seconds without a settled result, 202 includes the receipt ID and latest
submission status and omits `rejected`. Repeat the same POST with the original GUID,
indexer and client choice to read that selection again. A timeout does not cancel
the worker or authorize another submission. Release push follows its own contract.

## External release push

`POST /api/v1/release-push` admits one external release under background RSS policy. Successful admission can lead to a download. The caller must provide a fresh nonzero `request_id` UUID, the [RSS source](rss.md) under `source`, a matching domain-specific `target`, and a `release` object. The request limit is 8192 bytes.

| Source media_type | Required target | Example category |
| --- | --- | --- |
| tv | `{"media_type":"tv","series_id":1,"episode_ids":[1]}` | 5030 |
| movies | `{"media_type":"movies","movie_id":1}` | 2030 |

The expected target constrains the parser's independent title match. For a season pack or a multi-episode release, `episode_ids` lists every episode the title covers, in any order, up to 500. The receipt then owns all of them. V3 `release/push` accepts the same list as `episodeIds`. A movie and an episode may share numeric IDs. The configured indexer must allow RSS for that domain and include the submitted category. The indexer selects the protocol. Supply a public `title`, private `guid`, positive `size_bytes` (left out when unknown), past or current RFC 3339 `published_at`, integer `category` and private `download_url`. Optional facts include `languages` and torrent `seeders`. Use an HTTP(S) locator on the configured indexer's origin or a torrent magnet containing only exact-topic parameters. V3 pushes additionally retain HTTP(S) trackers on that same origin and discard web seeds, foreign trackers and display names. Keep secrets out of titles.

A 202 response contains the RSS candidate. Inspect its status and reasons, then follow `GET /api/v1/rss/candidates/{id}`. A pending candidate is eligible for the worker's current-policy checks. A rejected one cannot dispatch. The worker evaluates pushes alongside RSS candidates without fetching an indexer feed. Changed target identity, an incompatible source, and conflicting ownership block submission.

TV and movies share a limit of 4,096 stored push receipts, including rejected releases. At capacity a new push returns 429 with `release_push_receipt_capacity`. Identical retries still work. To free a slot, explicitly delete a rejected or cancelled push using `DELETE /api/v1/rss/candidates/{id}`. Other states remain protected. There is no automatic eviction.

Retry the same body with the same UUID after an uncertain response. Identical replay returns 200 with the retained candidate's current state. Reusing the UUID for changed facts returns 409. The receipt expires with the candidate, including removal of a terminal rejected or cancelled candidate. The native input does not supply forced overrides.

The V3 route `POST release/push` builds this request from what pushers such as autobrr send. It ignores fields it does not use, derives a GUID from the announcement without its changing publication time when there is none, finds the title in the library when no ID is given, and uses only the hash of a magnet. When a push omits `languages`, the RSS evaluator reads language tags from the release title. Explicit languages take precedence. The indexer is found by name or by the server of the download address. An address on another server is never fetched. Every refused release is answered with status 200, `rejected: true` and one sentence in `rejections`; other statuses mean that the request itself is wrong.

## API

- `POST /api/v1/search/commands`: `request_id` UUID, `mode`, existing typed `target` (`{"media_type":"episode","id":1}` or `{"media_type":"movie","id":1}`), indexer UUID/revision, the closed client-selection intent (or complete legacy client pair), and normal/high priority. Returns 202 with durable command state. The same UUID and exact request returns the existing command before revalidating mutable configuration; a changed request with that UUID conflicts.
- `GET /api/v1/search/commands`: optional `target_type=episode|movie` plus `target_id` together, optional status, limit 1–100 and offset 0–10000. Detail uses `/{id}`. Progress includes fetched count, fetch completion, selected candidate UUID and its current status/error/reasons, selected client UUID and ordered client attempts.
- `GET /api/v1/search/commands/{id}/results`: bounded pagination over retained safe metadata and decision snapshots. No locator, credential or raw feed payload is returned.
- `POST /api/v1/search/results/{id}/grab` with `{}`: explicitly selects one accepted interactive offer. It accepts no replacement URL, target or decision context. Repeating the same selection returns the same receipt even after expiry or provider disablement. Selecting another result from that command conflicts.
- `POST /api/v1/search/commands/{id}/cancel`: cancels queued/running/retry-wait search before handoff. A terminal command cannot revoke an already-selected submission intent.
- `DELETE /api/v1/search/commands/{id}`: removes terminal history and unselected offers only when there is no selected receipt. Selected command/result provenance remains retained. The older RSS candidate deletion endpoint also returns conflict for retained search receipts.

API requests have an 8 KiB body limit, five-second deadline and 1 MiB response limit. A write timeout has an uncertain outcome: read the request UUID or repeat the exact request/selection. No automatic UI retry should manufacture another request UUID.

## Selection and dispatch

The complete capture is limited to 10 pages, 1000 releases, 4 MiB serialized private release data and a 35-second network deadline. Only a validated, advancing BroadcastheNet window renews the 35-second fetch and 45-second worker deadlines. Even a fully filtered window can advance. The ten-page limit, 30-second per-operation budget and 80-second overall capture cap still apply. Unsupported or malformed feed warnings and an unfinished continuation at those limits fail the capture without a grab. Later pages participate in selection; the first eligible row is not automatically the winner.

Automatic ranking uses the existing profile's ordered quality groups, with group members sharing a rank. Higher rank wins, then factual REAL/version preference (omitted under DoNotPrefer), custom-format score, explicitly configured preferred protocol, seed count, publication time and a stable discovery fingerprint. The same preference boundary ranks RSS pending offers. Numeric quality IDs are not ranks. Only accepted, exact singleton targets with supported torrent facts participate. If the selected release later fails preparation or submission, the receipt reports that failure; the command does not silently choose another result or claim a successful grab.

A successful command means capture and, for automatic mode, selection finished. It does not mean the client accepted the torrent. `selected_candidate_status`, error and reasons reflect the current receipt. Interactive stored decisions are snapshots; current facts are reevaluated when selected and again both before preparation and inside the final intent transaction. Captured catalog/episode identity prevents a numeric target from silently changing meaning.

Default automatic selection can retain an unavailable candidate for the bounded strict retry rounds described in [RSS execution](rss.md#execution-and-recovery), preserving its original user-search decision context. An interactive grab may use safe TV alternatives within its captured plan, but no eligible client or safe exhaustion ends that direct request rather than authorizing a new background round. Attempt summaries expose both the global ordinal and selection round, so repeated attempts on the same client remain distinguishable. Uncertainty always retains the original client and forbids another submission.

Selection decrypts the retained offer and re-encrypts it for the existing candidate's AEAD context. Candidate creation, immutable result-to-candidate linkage and removal of the original encrypted payload commit together. The existing submission journal persists identity before POST, retains global hash/target ownership, and reconciles uncertain outcomes read-only. Search receipts are explicitly tagged with their command/result origin rather than appearing as invented RSS sync commands. Completed processing can consume their trusted observed receipts through the existing import workflow.

## Storage and retention

Migration 0027 retains request UUID, server-owned context, captured target facts and provider revisions. Unselected offers expire after 1800 seconds. Startup deletes at most 1024 expired, unselected terminal offers. The five-minute [cache job](housekeeping.md) repeats expiry in bounded per-domain batches and selected provenance is never expired back into dispatch authority. A command's `fetched` count records capture, while a results page's total counts currently retained offers.

The 1,024 active command slots are independent of two other limits: 1,024 unselected offers with encrypted payloads and 1,024 live dispatch candidates. Expired offers release their payloads before admission. Selection transfers payload ownership atomically under the combined 16 MiB encrypted-payload cap. A configured encryption key is required; there is no plaintext fallback. Selected offers and their commands retain the original receipt identity after expiry. Reading it back never starts another grab.

The pinned command services distinguish manual-trigger automatic selection from interactive listing, and the release controllers separately support forced overrides. That requirement inventory governs future breadth; this unit implements the concrete singleton accepted-result workflows described here.

## Runnable evidence

`cargo test --locked --test search_commands -- --test-threads=1` runs HTTP tests using scratch databases and owned localhost indexer/client mocks. [The fixtures](../tests/search_commands.rs) cover both domains, quality ranking across continuation pages, exact interactive selection, persisted user-search availability context after prior RSS rejection, request/selection replay, expired offers, provider and target drift, identity changes during remote preparation, wrong categories and movie remakes, failed continuation with no partial grab, and database reopen with retained offers or uncertain submissions. Reopened uncertain submissions reconcile without another add request. `cargo test --locked --test release_decisions` also passes the existing shared evaluator regression after extracting profile ranking.

These tests use seeded local library/profile facts and mock transports; they do not establish live-provider equivalence, full Add-to-Import automation, forced override behavior or the remaining search fanout and ranking breadth.

## Numbering admission

Returned TV releases and downloaded files use the same bounded daily/absolute identity resolver. Daily filenames are accepted for daily and anime series, while Standard rejects them. A sole exact air-date match is valid, including a special; multiple matches exclude season-zero specials and require exactly one regular episode. Only that selected episode contributes monitoring, runtime, airing and existing-file facts. Absolute numbering is not restricted to anime: any configured series type can match one catalog absolute number. Missing/duplicate final matches remain rejected, and import revalidation reads current metadata after grab.

Indexer query families remain selected by configured series type. A series with `use_scene_numbering` searches an episode with its known scene season/episode numbers (and the scene absolute number for anime); without a stored scene mapping the episode's own numbers remain both the query and the matching target, so an ordinary-numbered answer is still accepted. A known scene mapping is never overridden by ordinary numbers, and a unique scene match always wins over an unmapped episode's ordinary collision. Singleton download imports and season-pack scans honor the same unmapped fallback, so a release accepted by search can complete into the library. Scene titles are not stored, so queries use the series title and its aliases. Standard-style scene-file imports, season/absolute packs and aliases remain open. Downloaded matching retains the native `use_scene_numbering` switch for unique scene-absolute lookup followed by ordinary-absolute fallback; upstream `sceneSource` and scene-origin mapping are not fully represented. Local library rescans intentionally use ordinary numbering without that scene-first lookup. These distinctions remain Partial, and no schema or dependency is added.

Revision preference uses quality rank, then REAL count and version, then custom-format score. Repack identity is factual but is not an ordering tie-breaker. `do_not_prefer` omits revision preference and downgrade protection. Exact revision upgrades require the same quality ID; equal-ranked group members are not interchangeable identities. Missing current-file revision prevents an unproven equal-rank replacement in preference modes, while higher-quality decisions can remain independent of missing old revision. Every affected existing file participates.

RSS proper age uses application-local midnight seven calendar days before the current local date, with equality accepted. Missing dates are not treated as recent. Ambiguous/nonexistent midnight is an explicit evaluation error. User-search context remains bound to durable search origin through submission and import; it bypasses the RSS proper-age/mode guard, not independent repack/anime restrictions. Active target/hash ownership remains enforced; this does not implement a new queue replacement workflow.

RSS prewarm results are not durable decisions. Initial capture and early pending reject/delay writes reevaluate under the same Immediate transaction that persists them, so policy wake-up cannot be overwritten by a stale deadline. Prepared/submitting/reconciling ownership remains separate. Standalone due work preserves pending evidence on exactly `custom_format_state_changed`, `custom_format_busy`, `custom_format_timeout`, and `custom_format_worker_failed`; its worker tick retries. Parent-command/capture errors use the existing bounded retry-wait path. Invalid durable facts are not classified as transient.

Legacy age-only delay settings have no inferred preferred protocol: their waits remain in force. Full ordered/tagged delay selection and protocol/bypass behavior require the richer delay-profile dependency; revision parsing alone does not establish complete delay or queue parity.
