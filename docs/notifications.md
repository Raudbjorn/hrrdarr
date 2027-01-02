# Notifications (Connect)

Sonarr's "Connections" and Radarr's "Connect", delivered as one domain-aware subsystem: a registry of
notification targets, a durable event outbox fed by database triggers, and a dispatcher with
per-delivery retry. Code lives in `src/notifications/`; migration `0063_notifications.sql`.

## API

All routes are under `/api/v1/notifications` (generated types: `Notification*` in `frontend/src/lib/api.generated.ts`).

| Route | Purpose |
| --- | --- |
| `GET /` , `POST /` | List / create |
| `GET /{id}`, `PUT /{id}`, `DELETE /{id}` | Read / update (revision fenced) / delete |
| `GET /schema` | Implementation catalog: field schema driving validation and the UI form |
| `POST /test` | Test an unsaved draft (`{draft, existing_id?}`); `existing_id` lends stored secrets |
| `POST /{id}/test` | Test one saved notification |
| `POST /testall` | Test every **enabled** saved notification (disabled ones are skipped and not listed in the result) |
| `GET /deliveries?limit=` | Recent delivery journal (class codes only) |
| `GET /{id}/authorization`, `POST /{id}/authorization`, `DELETE /{id}/authorization` | Account connection: status, start a Plex.tv sign-in, Trakt device code or X redirect (`201`), disconnect |
| `POST /{id}/authorization/poll`, `DELETE /{id}/authorization/session` | Check a pending authorization (server-paced polls for Plex.tv and Trakt; X only reports), cancel it |
| `POST /authorization/complete` | Complete an X authorization with the redirect's `{state, code}`, relayed by the settings UI; single use |

A notification has an `implementation`, non-secret `settings`, write-only `secrets`, and up to two
**scopes**: `tv` and `movies`. Each scope carries its own trigger set and tag IDs. TV and movie
triggers are different types (`TvNotificationTriggers`, `MovieNotificationTriggers`); a movie-only
trigger on a TV scope is rejected. There is no unqualified integer id anywhere in an event.

Triggers: on grab, on import, on upgrade (requires on import: an upgrade is an import that replaced a
file), on rename, series add / movie added, series delete / movie delete, episode file / movie file
delete (+ "for upgrade"), health issue (+ include warnings), health restored, application update,
manual interaction required, and TV-only on import complete. An empty tag list means every series
(or movie); otherwise the subject must carry one of the tags. Health and update events are not
tag-filtered.

### Secrets

Secret fields are stored in one AES-256-GCM envelope bound to the notification id and
implementation, using the same independently stored key as providers (`HRRDARR_PROVIDER_KEY`).
Responses list only `secrets_configured` names. On update an omitted secret is kept, `null` clears
it (not allowed for required secrets). Without the key, creating a notification that has secrets
fails with 503; secretless implementations (for example Kodi without a password) still work.
Errors, logs, the delivery journal and the test results never contain URLs, tokens or response bodies.
Custom-script diagnostics record only the stream name and captured byte count; script paths and
stdout/stderr text are excluded because they can contain private event data or secrets.

For ntfy and Webhook, enter one `Name: value` per line in **Custom headers**, or send
`"secrets":{"headers":"X-Tenant: media\nX-Api-Key: example"}` in the native API.
The list is encrypted and write-only. It applies to every topic and retry. A configured
ntfy access token or username/password takes precedence over a custom `Authorization` header.

### Validation

Strict and bounded: unknown settings/secrets rejected, secrets sent as settings rejected, types and
ranges per schema, control characters rejected, at most 64 notifications, 200 tags per scope, 64 KiB
request bodies, unique case-insensitive names, tag IDs must exist in that scope's domain.
A trigger for an event the implementation does not deliver in that domain is refused with
`notification_event_unsupported` (see [Event support](#event-support)).

## Events and the outbox

SQL triggers and the downloaded scan settlement transaction capture events. Each event commits
or rolls back with the state change that caused it, and nothing is recorded unless an enabled
notification has the matching trigger for that domain.

| Event | Source (real path) |
| --- | --- |
| Grab | `rss_candidates.status` becomes `observed` (the grab journal used by RSS and search grabs) |
| Import / Upgrade | insert into `import_history`; upgrade = the operation has a replaced-file record (`rss_candidate_imports.old_file_json` or `scan_import_replacements`) |
| Import complete (TV) | successful downloaded scan settlement, one per series and season with newly imported members, including a singleton. Tracked scans require complete coverage. |
| Series add / Movie added | insert into `series` / `movies` |
| Series delete / Movie delete | delete from `series` / `movies` (title, path, tags snapshotted) |
| File delete | manual deletion of `episode_files` / `movie_files`, or retirement of a replaced original; reason `Manual` (an unfinished `file_deletions` journal: `admitted`, `copied` or `committed`; aborted and completed journals do not count), `Upgrade` (replacement retirement), `NoLinkedEpisodes`, else `MissingFromDisk` |
| Health issue / restored | insert into `health_transitions` with `in_grace=0` (the 1024-row health ring is not an outbox, so the trigger copies what is needed) |
| Manual interaction | `rss_candidates.status` becomes `needs_attention`, or a finished download is blocked from importing: `download_processing` becomes `blocked`, or its started import fails (see [Blocked imports](#blocked-imports)) |
| Rename | a `rename_commands` row settling (`succeeded`, `failed` or `cancelled`) with `items_renamed > 0`; one event per series or movie listing the paths its `rename_events` rows renamed, cut to the 16 KiB event cap (`rename_events` stays the complete record). Items recovered after the command settled are not announced |
| Application update | the supervisor's confirmed update trial (`src/lifecycle.rs`), system scope, in the same transaction that records the new version |

### Blocked imports

A blocked download is announced once per reason. `download_block_notices` keeps the last announced
reason, so an automatic check that ends the same way, such as the one after saving a remote path
mapping, sends nothing. Another reason is announced, and so is the same reason after the user
retried the import. Automatic retries send nothing while they last. Neither do downloads that wait
because completed download handling is switched off, or because an edit of their client stopped the
import, which the next refresh continues. Downloads of a title that is no longer in
the library send nothing either. Downloads that were already blocked when
the connection was created are announced the next time they are checked.

A successful TV downloaded scan writes an `import` row with subtype `scan_complete_v1`.
Fan-out, retries and delivery history distinguish it as `import_complete`, separate from per-file
`on_import`. Webhooks carry `eventType=Download`, `episodes` and plural `episodeFiles`.
Scripts receive `sonarr_episodefile_count`, pipe-separated file IDs, paths and relative paths,
and comma-separated episode IDs and numbers. A single file never implies a whole season.
Rejected, cancelled, prior and historical imports do not contribute files to this event.
The adapter rechecks member counts when rendering and refuses groups above 1000 episodes.
Older binaries cannot distinguish the new subtype. Drain grouped events before downgrading.

`notification_events` keeps the newest 2048 events. The worker (`notifications::start`, started by
every server process) polls every 2 s: it fans events out to one
`notification_deliveries` row per matching notification (enabled, domain, trigger flag, tag scope),
then claims due deliveries under a 120 s lease and sends them (max 4 concurrent). A heartbeat renews
the lease every 30 s, including time spent waiting for a delivery slot. Each claim has a unique owner
token; renewal, acknowledged-request progress and completion writes require that token and an unexpired
lease. Losing ownership or failing renewal stops the attempt, though a request already sent may still
have arrived. The worker owns no library file, and fan-out is idempotent. Each delivery
records the scope that matched (`media_type`): a system event (health, update) is rendered for that
domain. Retries retain the selected scope even after filters change. A notification whose movies
scope asked for health events gets `radarr_*` variables and
the movie app path even when its TV scope exists. When both scopes match, TV is used. Three
System checks notify one library only: `release_branch` and `sqlite_version` match movie scopes and
`password_reset_token` matches TV scopes. Health
warnings are gated by `include_health_warnings` in both directions: a restored transition carries
the severity of the issue it clears, so an unannounced warning is not announced as restored.

A health check that stays unhealthy but rises in severity (notice → warning, warning → error)
records a new `issue` transition at the higher severity, so a notification that excludes warnings
is told when a warning becomes an error. Repeating the same severity, including with a changed
message, records nothing. A downgrade (error → warning) also records nothing: the stored issue
becomes the warning, and its eventual restore carries warning severity, so a warnings-excluded
notification that was told about the error is not told about that restore. Escalations follow the
same startup-grace rule as first issues (recorded in grace, not delivered; the grace recheck
announces the then-current severity once) and are written in the health publication transaction,
so a rolled-back publication captures no event and a retry cannot repeat a committed escalation.

Delivery is **at least once**. Retryable failures (timeout, transport error, 5xx, 429) back off
30 s, 2 min, 8 min, 32 min... capped at 6 h (a server `Retry-After` can lengthen it) up to 5
attempts; permanent failures (4xx, 401/403, redirect, invalid config, script failure) are parked as
`failed` at once. A process crash between send and bookkeeping re-sends after the lease expires.
Custom scripts are never retried automatically (they may not be idempotent).

Five transient network failures on one delivery at the same configuration revision pause new claims for that
destination in the affected media domain for 128 minutes or the longer server retry interval.
Other destinations remain eligible. Pending deliveries retain their attempts. A configuration
edit or successful in-flight delivery clears the pause. Failed health events never initiate
pauses. The scoped health check warns when some destinations are paused and reports an
error when all eligible destinations are paused.

A delivery that is several requests (ntfy topics, Pushbullet devices and channels, Emby/Jellyfin
notify plus library update) records a 64-bit identity of each acknowledged request in `sent_parts`,
so a retry sends only the requests that were not acknowledged. Requests can carry secrets, so the
identity is an HMAC under a sub-key derived from the credential key: reading the database does not
allow checking guessed secrets against it. Without a credential key no secret can be stored, and a
plain digest is used. Rotating the key changes every identity, so a retrying delivery of a notification without secrets re-sends parts it
had already acknowledged. Rotation also makes every stored secret unreadable: a notification with secrets fails
permanently as `credentials_unavailable` (its pending deliveries are parked as `failed`) until its secrets are
entered again, so rotate the key only together with re-entering them. A request that timed out may still have
arrived, so this narrows duplicates rather than excluding them. Plex lists sections again on retry and skips
refresh requests whose identities are already in `sent_parts`. Changed section keys or paths can
produce new requests.

Disabling a notification **holds** its pending deliveries: they are not claimed, spend no attempt,
and resume when it is re-enabled. Events that occur while it is disabled are not recorded for it.
Deleting a notification discards its deliveries.

## Tests

`POST /test`, `POST /{id}/test` and `POST /testall` send a synthetic Test event to each configured
domain, both domains concurrently, each limited to 40 s. `/testall` covers the **enabled**
notifications only: a disabled definition is not attempted and does not appear in the result.
At most 4 notification tests run at once
across all test requests. One notification's test finishes within 45 s (the client waits 60 s);
`/testall` runs notifications concurrently and finishes within 90 s (the client waits 120 s).
Anything unfinished at the deadline reports `timeout`; such a send may still have been delivered.

## HTTP policy

Same rules as provider transport: http(s) only, no URL credentials or fragments, redirects never
followed, no ambient proxy, 3 s connect / 10 s request timeout, bounded bodies, identity encoding.
Additionally, targets in link-local (incl. cloud metadata `169.254.0.0/16`, `fe80::/10`,
`fd00:ec2::/32`), unspecified, multicast and broadcast ranges are refused, both for literal hosts at
write time and for every locally resolved address at connect time (DNS rebinding). Enforce the same rules on [remote-resolving proxies](host-api.md#general-settings). Loopback and private
ranges stay reachable because LAN targets (Gotify, ntfy, Kodi) are the normal case.

## Implementations

Discord accepts an optional `avatar_url` (V3 `avatar`). Join accepts comma-separated device names or device IDs, with all devices as the default when both are absent. SendGrid appends `/v3/mail/send` to `base_url`, which defaults to `https://api.sendgrid.com`. Changing the destination requires re-entering the API key. Use a trusted HTTPS endpoint.

Verified against an in-process fake HTTP server (`tests/notifications_api.rs`): webhook, discord,
slack, telegram, ntfy, gotify, pushover, pushbullet, pushsafer (movies only upstream), simplepush,
prowl, join, pushcut, sendgrid, mailgun, notifiarr, apprise, signal (signal-cli-rest-api), kodi,
media_browser (Emby/Jellyfin), plex, custom_script. Request shape, auth header, and body fields are
asserted per provider.

**Plex.tv sign-in:** Save the Plex notification with a trusted server URL, then choose
**Authorization → Connect with Plex.tv**. Open the sign-in link, approve access and return
to settings. hrrdarr checks approval until the link expires. The account token is stored
encrypted and sent to that server for tests and library updates. Changing the server URL
ends the authorization and clears the previous server’s manual token. Disconnect
without changing the URL to switch back to a manually entered token, if saved.
To revoke access at Plex, remove the device from your Plex account.

### Event support

Each implementation delivers a fixed set of events per domain (`catalog::EVENTS`), in the parity
matrix's letters: G grab, D import and upgrade, C TV import complete, R rename, A series or movie
added, F file deleted, X series or movie deleted, H health issue, B health restored, U application
update, M manual intervention.

| Implementation | TV | Movies |
| --- | --- | --- |
| webhook, custom_script, discord, notifiarr, slack, apprise, gotify, join, mailgun, ntfy, prowl, pushbullet, pushcut, pushover, sendgrid, signal, simplepush, telegram | GDCRAFXHBUM | GDRAFXHBUM |
| email, twitter | GDCAFXHBUM | GDAFXHBUM |
| pushsafer | (no TV) | GDRAFXHBUM |
| kodi | GDCRAFXHBUM | GDRFXHBUM |
| media_browser (Emby/Jellyfin) | GDCRAFXHBU | GDRFXHBU |
| plex | DCRAFX | DRFX |
| synology_indexer | DCRAFX | DRFX |
| trakt | DCAFX | DFX |

Rename on push and mail services and movie added on Slack go beyond the parity matrix. They are
kept because those handlers already delivered them, so no saved trigger stops working. A unit test
(`no_http_handler_sends_an_event_its_table_omits`) runs every HTTP builder against each event its
row omits and requires zero requests, so the table never refuses an event a handler delivers.

The schema (`GET /api/v1/notifications/schema`) serves the same table as `tv_events` and
`movie_events`. The settings UI offers only those triggers, saving any other trigger is refused,
and `supportsOn*` in the v3 projection comes from the table. A trigger stored before the table
existed reads back as off, is never delivered and is cleared by the next save.

Message destinations show known quality and revision on grabs, imports and file deletions,
use air dates for daily episodes, and include an IMDb link for movies with an IMDb ID.
Removing a series or movie reports whether the files were deleted. Pushbullet's optional
Sender ID identifies the source device, independently of device and channel targets.

`tests/system_suite/notifications_api.rs::every_destination_delivers_exactly_its_events_in_each_domain`
sends each listed event in each domain to every HTTP destination one at a time, requires at least
one request per event and one delivered receipt, and checks that a domain's requests never name
the other domain's subject. Trakt needs collection receipts the generic payloads lack;
`trakt_delivers_collection_adds_and_removals_in_each_domain` covers its add and removal events in
both domains instead. Import complete comes from a real downloaded scan in
`tests/commands_suite/downloaded_scan_commands.rs::a_settled_scan_reaches_every_destination_that_delivers_import_complete`.

Fixed-endpoint providers (Pushover, Telegram, Pushbullet, ...) point at the real vendor hosts; tests
rewrite them with a test-only origin map. Their wire formats follow the vendors' public documentation
as remembered and were **not** exercised against the real services. Notifiarr in particular is
unverified.

## Settings UI

The Connect panel (`#/settings/connect`, `frontend/src/lib/NotificationsPanel.svelte`) applies the
same unknown-outcome rule as the import-list panel: after a lost response or 5xx from a create,
update or delete, every write and test control (and its handler) stays locked until "Reload
notifications" reads the complete saved list. For creates, Reload checks the case-insensitive
name. A known ID means the name was taken. Even a new ID could belong to another writer, so
the draft and typed secrets stay open. Choose Cancel to discard the draft and review the
saved notification. If an update target is missing or its revision changed, the draft stays
open for copying, but Save and Test are disabled. Cancel and reopen the current notification
before editing it. Deletes use ID. A failed readback keeps the lock and the draft. Navigation and tag-catalog
refreshes do not unlock or interrupt readback. Revision conflicts refresh the saved list;
other validation errors stay editable. If an unfamiliar ID could be a renamed create, copy
your edits and cancel to review saved notifications first. No write is retried automatically.

TV tags, movie tags and recent deliveries load independently without delaying recovery. A failed
read or malformed entry shows an alert with its own Retry button instead of "No ... tags exist"
or "No deliveries yet". Earlier data stays visible and is marked as loaded earlier. Selected tag
IDs without labels remain visible and unchanged in the draft.
`frontend/tests/ux-recovery-browser.mjs` covers both behaviours with transport faults injected
against an in-process mock API; `frontend/tests/notifications-browser.mjs` also lets the real
fixture commit creates, updates and deletes, drops their responses, and checks recovery by ID.
The same script configures a movie-only webhook in the Movies scope and checks that a real movie
add and a kept-files membership removal arrive as `MovieAdded` and `MovieDelete`
(`deletedFiles: false`) with no series payload, beside the TV series-add delivery.

## Synology Indexer

The Linux-only `synology_indexer` destination uses the local DSM executable
`/usr/syno/bin/synoindex`. An operator must explicitly list that exact path in
`HRRDARR_ALLOWED_SCRIPT_PATHS`. This is the same allowlist used by custom scripts.
List the binary only when people who can configure scripts may also invoke it.
Keep the executable and parent directories under administrator control.

Test requests `--help` only. The default `update_library` setting enables file
indexing on import (`-a`), removal from the index on file deletion (`-d`) and
folder refresh on rename or TV series addition (`-R`). Enable file-deletion
notifications for upgrades to include retired files. The adapter passes the
switch and a single absolute path as distinct arguments, without a shell or
event environment. It rejects traversal, root paths and files outside the
title directory. The script timeout, concurrency limit, output cap and
allowlist hold apply. A command failure or unexpected update output is
reported without the command output. Interrupted delivery can repeat a command.

TV scan completion rescans the series folder. Removing a series or movie with
its files (`deletedFiles`, see below) removes its folder from the index (`-D`).
A removal that kept the media, or an event recorded before migration 0169, sends nothing.

Index updates do not commute: a folder removal retried after a later re-index of that folder
would undo it. So, as for Trakt, one notification's Synology deliveries in a domain go out in event
order. A later one is not claimed while an earlier one, including its retries and backoff, is
pending, and one that fails permanently releases the ones behind it
(`synology_deliveries_keep_event_order_within_a_domain`). The cost is head-of-line delay: a
retrying delivery holds back that notification's later updates in its domain, for any folder,
until it settles, and a held delivery (see below) holds back the ones after it.

The tests use a temporary executable and outbox fixtures. They do not establish behavior on a
Synology device.

## Custom script contract

`custom_script` runs `path` only when it equals, byte for byte, an entry of the deployment-owned
`HRRDARR_ALLOWED_SCRIPT_PATHS` comma-separated allowlist (no canonicalization; validated and read
once at startup, see [host settings](host-api.md#custom-script-executable-allowlist)). The
allowlist is fail-closed: absent or empty means no custom script may execute. Saving a
notification with an unlisted path still succeeds; running it is refused before anything is
spawned and before waiting for a script slot:

* A **test** (draft, saved or `testall`) reports `script_not_allowed` at once.
* A **delivery** is **held**, not failed: it stays `pending` with `attempts` unchanged and
  `last_error='script_not_allowed'` (the Connect journal shows it as held, with the hint). A worker
  skips held deliveries whose path its own allowlist does not list, as it skips disabled
  notifications, so they neither spin nor delay other deliveries. A worker that lists the path,
  for example the same process restarted with the path added, delivers each held delivery once.
  Held deliveries are bounded like every other: they are discarded with their event when it falls
  out of the 2048-event outbox (the same bound as a disabled notification's held deliveries).
  Settings warns on save and reload. Only listed paths are checked for a regular executable
  file. This check runs no script and cannot guarantee successful execution. Disabled and
  unlisted rows show the pending count and oldest pending timestamp as of the last list read.
* **Upgrade note:** after upgrading, an existing Custom Script notification holds its events until
  the server restarts with its path in `HRRDARR_ALLOWED_SCRIPT_PATHS`. They run then, oldest first;
  only events pushed out of the 2048-event outbox in the meantime are lost.
* When several processes share a database, give every process the same value. A process that
  lacks a path only postpones that delivery to one that lists it; it never fails it.

List only purpose-built hook executables; do not list interpreters such as `/bin/sh`, `python` or
`bash`, because `arguments` are API-editable configuration.
`path` must also be absolute, normalized and an executable regular file; `arguments`
are split on whitespace (double quotes group; no escapes, expansion or shell). Environment is cleared
to `PATH=/usr/local/bin:/usr/bin:/bin` plus the event variables; cwd `/`, stdin closed, 30 s
timeout, output capped at 8 KiB per stream. Exit status 0 is success. When the script exits or
times out its whole process group is killed, so work it backgrounds (`cmd &`) does not outlive the
event; a script that must leave a daemon behind has to detach it (`setsid`) and close its output.
Output still open 0.5 s after that is cut off.
Only captured byte counts are logged: stdout at DEBUG and stderr at WARN for both domains.
The script path and captured text never enter runtime logs.

TV events use `sonarr_*`, movie events `radarr_*`. Every event sets `<app>_eventtype`,
`<app>_instancename` (`hrrdarr`) and `<app>_applicationurl` (empty). Implemented subset of the
community contract (`research/wiki/custom-scripts.md`):

* **Grab** (`Grab`): series/movie id, title, year, tvdbid/tmdbid/imdbid, tags (`|`), `release_title`,
  `release_indexer`, `download_client`, `download_id`; TV adds `release_episodecount`,
  `release_seasonnumber`, `release_episodenumbers`, `release_episodetitles`, `release_episodeairdates`.
* **Import/Upgrade** (`Download`): `isupgrade`, identity fields, `series_path`/`movie_path`,
  `episodefile_*` (id, path, relativepath, episodecount, episodeids, seasonnumber, episodenumbers,
  episodetitles, sourcepath, sourcefolder) or `moviefile_*` (id, path, relativepath, sourcepath,
  sourcefolder).
* **File delete** (`EpisodeFileDelete` / `MovieFileDelete`): `*_deletereason`, identity, file id/path/relativepath. TV file deletions recorded since 0171 when the episode file row is deleted (manual deletion, missing from disk, no linked episodes, rescan replacement) also carry `episodes` (id, season and episode number, title, air date and `hasFile`) and the `sonarr_episodefile_episodecount`, `…_episodeids`, `…_seasonnumber`, `…_episodenumbers`, `…_episodeairdates` and `…_episodetitles` variables. Two kinds of TV event carry neither: the `Upgrade` retirements emitted when an RSS or downloaded-scan import quarantines the file it replaced, and a deletion whose list would not fit the event (more than 400 episodes, or a path long enough that the list would push the payload past 16 KiB): its message has no `episodes`, though the episode count is still recorded.
* **Add/Delete** (`SeriesAdd`, `SeriesDelete`, `MovieAdded`, `MovieDelete`): identity fields (+ path on delete/movie add). Deletions add `sonarr_series_deletedfiles` / `radarr_movie_deletedfiles` (`True`/`False`), and the webhook body carries `deletedFiles`: true only when the removal deleted the owner's files (migration 0169; earlier events say false).
* **Health** (`HealthIssue`/`HealthRestored`): `<app>_health_issue_level|message|type|wiki` (or `restored`).
* **ManualInteractionRequired**: identity plus release/client fields as for Grab. A blocked import adds
  `download_status` (`Warning`) and `download_statusmessages` (the reasons in words, `; `-joined). The
  webhook body has them as `downloadStatus` and `downloadStatusMessages`.
* **Rename**: `*_episodefile_paths` / `*_moviefile_paths` and the `previous` variants, `|`-joined. **ApplicationUpdate**: rendered, but no emitter exists yet.
* **Test**: only the three base variables.

New per-file Download events capture facts during import, before a later replacement can
reuse the file ID. The webhook and script use these fields when available.

| Webhook | Script suffix after the application prefix |
| --- | --- |
| `episodeFile` or `movieFile` quality, qualityVersion, releaseGroup, sceneName, indexerFlags | `episodefile_` or `moviefile_` followed by `quality`, `qualityversion`, `releasegroup`, `scenename`, `indexerflags` |
| File `mediaInfo` scalar values | `episodefile_mediainfo_` or `moviefile_mediainfo_` plus the lowercase field name |
| `downloadClient`, `downloadClientType`, `downloadId` | `download_client`, `download_client_type`, `download_id` |
| TV `series.imdbId`, `series.tmdbId`, `series.type` | `series_imdbid`, `series_tmdbid`, `series_type` |
| Upgrade `deletedFiles` | `deletedepisodefile_` or `deletedmoviefile_` plus `count`, `ids`, `paths` or `qualities` (lists joined with `|`) |

`sceneName` uses the receipt title or the recorded original release title. Client type is the
provider implementation and download ID is the observed identity also sent on Grab.
`deletedFiles` describes displaced library files at commit. An original still serving another
episode is excluded. Physical cleanup can still be pending. Capture stops at 100 files or
the 16 KiB event budget and sets `deletedFilesTruncated` for a partial list. Oversized events
can omit media info or all optional facts. Earlier events retain their original payload.
Episode air time and overview (up to 4096 bytes) are read with the current episode title.

Remaining gaps include custom format fields, `series_titleslug`, `tvmazeid`,
`originallanguage`, genres and `radarr_movie_folder_size`.
`sonarr_series_path` is present only on events with a path. The health payload is the wire shape of
the health-check catalog (`type` = the check's compatibility type).

## Library updaters

Plex, Emby/Jellyfin and Kodi share identical pending library requests over a 500 ms window within one dispatcher. Each delivery records its own result and retry state. A different notification, revision, domain, path or request body has a separate batch. Tests and user-facing messages are sent independently.

Media-server library updates cover imports, renames and deletions in both domains. Series adds
and TV import-complete events also qualify. Movie adds and movie import-complete events are
skipped. A provider test can display a real message, but it never triggers a scan, clean or refresh.

| Provider | Test | Library changes |
| --- | --- | --- |
| Kodi | Show a GUI notification if enabled, otherwise ping. | Scan if enabled. Optional cleaning covers series adds, deletions and upgrade imports. |
| Emby / Jellyfin | Send an enabled admin notification or read `System/Info` if updating is enabled. | Report changed paths to `Library/Media/Updated`. With no paths, use `Library/Refresh`. |
| Plex | Discover sections of the selected type with the server token. | Refresh matching show or movie sections for changed directories. Skip events without paths. |

Kodi responses must contain the matching JSON-RPC 2.0 request ID, no error and the expected
result (`pong` for a ping, `OK` otherwise). An HTTP success with an invalid RPC response fails
as `invalid_receipt`. GUI and admin messages can also report non-library events. Renames suppress
those messages while still permitting library updates.

Join and Pushsafer report refusals in the body of an HTTP success. A refused key fails as
`authentication`, any other refusal as `rejected` and an unreadable body as `invalid_receipt`; none
is retried. Telegram, Pushover, Pushbullet, Prowl and Pushcut were seen to refuse an invalid key with
a 4xx status, which already fails. Simplepush answers `OK` to any key, so a wrong key cannot be
detected.

## Not claimed

* A Trakt collection write that was acknowledged just before a crash, and whose delivery is
  retried after the account token has since been refreshed, is sent again. Request identity
  includes the credential on purpose (a new credential can mean another account), so the
  refreshed token makes the acknowledged part look unsent. Adds are idempotent on Trakt; a
  repeated removal answers "not found" and that delivery is reported failed although its
  effect happened.
* Changing a Trakt or X notification's client ID or secret ends its account connection and any
  pending authorization in the same save; the next deliveries use the static token, if any,
  until it is connected again. For X, so does changing the delivery mode (the grant's scopes
  cover one mode), and changing the callback URL ends a pending authorization.
* No live X account or X app was used: the authorization address, token exchange, Basic client
  authentication and refresh were checked only against an in-process fake that follows X's
  published documentation. Whether X rotates refresh tokens is not documented; each refresh is
  treated as spending the token it sends. X's acceptance of a given callback URL (for example a
  plain `http://` address) is X's rule and was not checked.
* An X authorization denied on X's page (`error=access_denied` in the redirect) is not relayed;
  the session stays pending until it is cancelled or expires after 10 minutes.
* No real third-party service was contacted; vendor wire formats are unverified against live APIs.
* Application-update delivery was exercised through `events::emit` with the supervisor's payload shape, not by running a real update trial with destinations configured.
* The event matrix emits grab, manual intervention, import, rename, add, delete and file delete through `events::emit` with the payload shapes the triggers write, not through each trigger. Email, custom scripts, Synology and Trakt are outside the matrix and keep their dedicated tests.
* TV import-complete covers downloaded scans only. Manual operations and other import paths remain open.
* Delivery is at-least-once, not exactly-once; there is no per-target ordering guarantee.
* Event capture was exercised with fixture rows and the real trigger paths for series/movie
  add/delete, file delete (including the upgrade retirement of a replaced original), health, import
  receipts; the live RSS grab path was not run end to end here.
* Sonarr/Radarr V3 wire compatibility (`/api/v3/notification`) is not provided.
* The outbox drops its oldest events beyond 2048; a long outage can lose undelivered events.
* After a health check is downgraded from error to warning, its restore is gated as a warning:
  a notification that excludes warnings learns of the error but not of that restore.
* Held deliveries of a disabled notification resume on re-enable however old they are, bounded only
  by the 2048-event outbox. The same holds for custom-script deliveries held as
  `script_not_allowed`: they run when a worker that lists the path picks them up, however old.
* The dispatcher runs in every server process, including on a remote database. Fan-out is
  idempotent and delivery leases are renewed and owner-fenced. Tests use competing dispatchers over
  one local database; two live processes over a remote database were not exercised. Restart all
  dispatchers when upgrading to migration 0076: older binaries do not honor the new owner token.

### Trakt collection imports

Configure `trakt` with a sealed `client_id` (and optionally `client_secret`), save it, then
connect the account: **Connect with Trakt** starts a device authorization
(`POST /api/v1/notifications/{id}/authorization`) and shows a code to enter on Trakt's
activation page. The panel polls `…/authorization/poll`; the server contacts Trakt at most once
per interval Trakt asked for (`next_poll_at` compare-and-set, widened after a slow-down answer),
never after the code expires, and holds a poll claim until its outcome is recorded. A pasted
static `access_token` still works while the notification has no connection, and again after
**Disconnect**; once connected, the connection is the only token deliveries and saved tests use.
A draft test that edits `access_token`, `client_id` or `client_secret` is the exception: it runs
without the saved connection, with the draft's static token (or fails with `missing_credentials`
when it has none), because saving that application change would end the connection. Its result
says nothing about the connected account. Saving a new `client_id` or `client_secret` ends the
connection and any pending authorization; a start whose code was issued while that save landed
answers `409 notification_changed` instead of reviving the old application's code.

The connection lives in `notification_oauth_connections` (migration 0168), sealed with the
notification key under its own context, separate from the notification's own secrets and from
import-list grants: the adapter never reads an import list's credentials. A delivery or test
refreshes the token first when it is due (one day before expiry, or at half its lifetime), using
the saved notification's client credentials, never a draft's. Refresh tokens are single-use: an
in-process lock and a revision-checked `refreshing` claim admit one refresh at a time, and an
answer that is lost or cannot be trusted (timeout after sending, server error, unreadable
success, a claim older than 120 s) moves the connection to `reconnect_required` and drops the
token instead of replaying it. If Trakt refuses a token that is at least an hour old, it is
refreshed once more and the delivery resent once. A delivery without a usable token fails with
`reconnect_required` (or `missing_credentials` with neither a connection nor a static token);
token values never appear in responses, the journal or logs. Disconnect forgets the tokens
locally; revoke the application on Trakt to end the grant there.

Test reads account settings without writing to the collection. Events follow Sonarr's and
Radarr's Trakt connections (TV `DCAFX`, movies `DFX`): imports collect (`POST /sync/collection`),
a series add collects the **whole show** by TVDB ID (as Sonarr does: every episode Trakt knows is
marked collected, files or not), a deleted series, movie or movie file removes the show or
movie (`POST /sync/collection/remove`), and a deleted episode file removes the episodes it left
without a file. Movies are addressed by TMDB ID, shows by TVDB ID; titles
are not sent. TV imports require 1 to 1000 distinct numbered episodes; empty or ambiguous lists
fail before any request.

Collection adds and removals do not commute, so one notification's Trakt deliveries in a domain
go out in event order: a later delivery is not claimed while an earlier one (including its
retries and backoff) is still pending, and a delivery that fails permanently releases the ones
behind it. A retried add therefore never lands after the removal that followed it.

A file deleted for an upgrade is not removed, in either domain, and is delivered without a
request (it needs no token, so it completes even while the connection awaits reconnection).
Sonarr and Radarr remove it and then re-add the replacement; skipping it reaches the same end
state without depending on which of the two events is recorded first.

An episode-file deletion removes by season and episode, never the whole show. Every deletion path
unlinks a file's episodes before deleting it, so migration 0171 records each episode's latest
unlink (`notification_episode_unlinks`, at most one row per episode, recorded whether or not a
notification listens yet, and removed with their file whether or not its event is recorded) and
the deletion event records the file's episodes as a compact `[id, season, number]` list and the
show's TVDB ID, so a delivery built after the series was removed still addresses it. Titles, air dates and `hasFile` (whether another file serves the
episode) are read when the delivery is built, after the deleting transaction has committed, so a
rescan that deletes a record before rebinding its episodes to the replacement sees them served
again. Trakt removes only the episodes with `hasFile` false, so an episode remapped to another file
stays collected; a deletion that left none sends nothing. An event without the list (recorded
before 0171, or for a file whose list did not fit) fails as `trakt_missing_episodes` rather
than address the whole show; `Upgrade` retirements are skipped before the list is needed. That
failure is final: the episodes stay collected and must be removed on Trakt by hand. It needs one
media file serving several hundred episodes (paths are at most 4096 bytes), which is accepted as a
limit rather than carried in chunked events.

A rescan that finds a file renamed outside hrrdarr deletes the stale record (`MissingFromDisk`)
in one transaction and adopts the renamed file in a later one. If the deletion is delivered in
between, Trakt removes episodes that the adoption then serves again, and adoption sends no
collection add. Sonarr behaves the same (a disk-scan import is not a new download and notifies
nothing); hrrdarr keeps the episodes collected whenever the delivery is built after the adoption.
Movie file deletions have the same window.

The adapter checks every receipt: nothing may be listed as not found; an import's added, existing
and updated counts must equal what was sent (any total for a whole-show add); a removal may remove
at most what was addressed, and removing items that were not collected succeeds. A partial
response can leave remote changes; inspect the collection before retrying. File metadata (quality,
resolution, audio), non-scan completion and live verification remain open.

### Twitter / X

When migrating from OAuth 1.0a, create OAuth 2.0 credentials and reconnect the account. Legacy consumer keys, access tokens and token secrets cannot be reused.

Connect an X account with OAuth 2.0 (authorization code with PKCE), or paste a user token.
Register an app with OAuth 2.0 user authentication in the X developer portal, add a callback URL
that opens this app (its address ending in `/`, including any `HRRDARR_URL_BASE`; **Use** fills it
in), and save the notification with the
sealed `client_id`, the `client_secret` for a confidential client (web app, automated app or bot;
omit it for a native app), the callback URL as `redirect_uri`, and the delivery mode. Then
**Connect with X** (`POST /api/v1/notifications/{id}/authorization`) builds the authorization
address locally and opens it; nothing is sent to X yet. The address asks only for the scopes the
saved delivery mode needs: `dm.write tweet.read users.read offline.access` for direct messages,
`tweet.write tweet.read users.read offline.access` for public posts (`tweet.read users.read` also
cover the read-only test). The PKCE challenge is S256; the verifier and the `state` are sealed
server-side under an X-specific context (`x-oauth-pkce`), and the address is kept only while the
authorization is pending (`notification_oauth_sessions.authorize_url`, migration 0170).

X sends the browser back to the callback URL with `state` and `code`. The session cookie is
`SameSite=Strict`, so that page load carries no session: the app routes the answer (a 96-hex state,
distinct from the 64-hex states of import-list grants) to the notifications panel, which removes it
from the address and posts it once to `POST /api/v1/notifications/authorization/complete`. A
callback URL that is not this app works too: paste the address you were sent to. The state names
one notification and expires after 10 minutes; it is accepted once (the session is claimed before
the code is exchanged), compared in constant time, and refused without contacting X when it is
malformed, mismatched, for another notification, replaced by a newer start, expired, or already
used. A completion whose claim is older than 120 s fails as `completion_interrupted` and its code is
never exchanged again. X accepts a code for 30 seconds after approval; a code X refuses fails the
session as `code_rejected`. The token request authenticates a confidential client with HTTP Basic
and sends `client_id` in the body only for a public client.

The connection shares `notification_oauth_connections` with Trakt, sealed under `x-oauth-tokens`,
and the same renewal rules: X access tokens last two hours, so a delivery or test refreshes after
one hour (half the lifetime), with the saved notification's application credentials, never a
draft's. The in-process lock and the revision-checked `refreshing` claim admit one refresh at a
time; a lost or untrusted answer (timeout after sending, server error, unreadable success, a stale
claim) moves the connection to `reconnect_required` and drops the token without replaying it, and a
refused refresh does the same. Saving a new client ID or secret, or a new delivery mode, ends the
connection and any pending authorization; a new callback URL ends only a pending authorization.
A refresh sends no callback URL, so clearing it keeps a connection renewing; connecting again
needs one. A
draft test that edits the application, the delivery mode or the static token tests without the
connection. Without a connection the pasted static `access_token` is used, as before; it is never
renewed. Disconnect forgets the tokens locally; revoke the app in X's connected apps to end the
grant there.

Test performs a read-only account lookup. A successful test does not confirm write access.
Direct delivery requires a numeric recipient ID and DM permissions. A DM receipt must include its event ID, while a public post must return its post ID. Choose public delivery
explicitly to publish library activity and optionally mention a single handle without `@`.
Public and direct settings are mutually exclusive. Both modes use only event labels and
sanitized titles, limited to 140 characters. No paths, release names or diagnostic bodies are
included. A lost response can cause a duplicate message on retry. TV grouped delivery verification
and live verification against X remain open.

### Email (SMTP)

Configure `email` with an SMTP server, port and required STARTTLS (default port 587)
or implicit TLS (typically port 465). Both modes verify certificates using platform trust.
Plaintext and invalid-certificate overrides are unavailable. Set username and sealed password
together, or leave both unset for a trusted relay. Re-enter the password to change SMTP
connection settings, including draft tests. From, To, Cc and Bcc take bare
addresses or `Name <user@example.com>`; quote a name that contains a comma. An invalid address
is refused with the name of its field.
Use commas for multiple recipients, up to 32 unique recipients per notification.
Test sends mail to the configured recipients for each selected domain.

The adapter sends one envelope through `lettre` per delivery. It requires all recipients
to be accepted before sending data. It limits concurrency to four sends, caps body text
at 32 KiB and bounds delivery to 15 seconds. A lost reply after DATA can lead to a duplicate.
The local fixtures exercise implicit TLS, authentication after STARTTLS and refusal of
a relay that cannot upgrade. They do not establish external deliverability.
