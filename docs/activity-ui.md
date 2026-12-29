# Activity and download-refresh UI

Activity consumes the existing native command, schedule and queue contracts using
Rust-generated DTOs. Refresh commands read client state. Completed-download handling defaults on for each domain and authorizes eligible confirmed owned receipts; client jobs are removed only [when you ask for it](download-processing.md#removing-a-download).

**Workspace → Queue** shows the latest observations for up to four enabled
download clients at a time, with separate TV and movie results. A failed or
missing observation in one scope does not hide the others. A download is linked
only when the client, revision, media scope and observed job ID match a receipt
with a permanent submission claim. Unassociated downloads carry no inferred library target.

Linked downloads, searches, refreshes, receipts and import processing show the names
of their title, episode, indexer and client. The API joins these names when it reads
a row (`association_name`, `target_name`, `provider_name`, `indexer_name`,
`client_name`), beside the unchanged IDs. A name is `null` when its record is gone;
the interface then shows the ID and says so. A finished search keeps the name it
captured when its title leaves the library. IDs for support and logs stay in small
text, never as the name of a control.

For a completed SABnzbd or NZBGet receipt, or a torrent in any state, that has no processing or scan reservation,
**Mark failed** lets you reject the download after reviewing the current failure
policy. This keeps the client job and files in place. Use the saved provider’s
[domain-specific failure history](download-processing.md#failed-downloads)
to review replacement admission and recover a reserved target.

Open a receipt at `#/activity/queue/receipts/{uuid}` from the queue or search
history to distinguish an uncertain submission from a confirmed observation,
an import in progress, a blocked operation and a completed import. Reloading
the receipt only reads state. For a completed import, inspect the recorded
operation, matching history event and typed library item. Use the selected
client's processing controls for an explicit retry, not a second grab.

The command history is paged and filtered by media type and status. Details show
the immutable provider/domain target, provider revision, priority, attempts, state,
recorded timestamps and static error code. Successful item counts are not displayed
as percentage progress. Cancel command cancels refresh work, not a client download.
Only terminal history offers deletion, with explicit confirmation that client
items and media remain. No terminal work is automatically resubmitted by the UI.

A paged provider picker exposes download clients while retaining disabled clients
for inspection. Refresh downloads requires an enabled provider and the chosen TV or
movie scope. Queue reads show the latest successful snapshot's observation time,
provider revision and optional originating command ID. A missing snapshot (404) is
unknown state, separate from a successful empty page. Old successes may survive a
failed refresh and are always dated. A warning on the affected client and library
shows the failed attempt time, reason and earlier observation time. It remains during
retries and clears when a new snapshot arrives. Client-reported download progress is distinct
from command progress; null associations are visibly unknown/unassociated.

Each row says in words what the client reports, with the size, what is left and the time left.
A failed job also shows the client's own reason, on one line of at most 200 bytes and with
addresses removed. SABnzbd gives its failure message, NZBGet its failure code, and Transmission its
local errors. Tracker messages are left out, because they can contain a passkey. Other clients give
no reason. V3 clients get the same text as `errorMessage`.

Schedules list all bounded persisted rows, including disabled and `provider_changed`
errors, revision, next due and last accepted run. Selecting a schedule loads its
provider directly even when outside the current provider page. The editor captures
its revision only on selection or explicit reload; polling never silently rebases
an in-progress edit. New schedules send the required explicit `revision: null`;
updates/deletions send the captured revision. Conflicts require reloading schedule
settings. Enabled schedules become due immediately. Last accepted run is enqueue
or coalescing time, not successful completion. Deleting a schedule is explicitly
confirmed and does not cancel existing commands or delete snapshots.

The overview, search history and selected client poll independently. The overview
reads up to eight scopes per page in parallel, with a five-second pause
between cycles. Polling stops when the document is hidden or the component unmounts;
responses cannot repopulate disposed or changed selections. Actions are disabled
while a cycle or mutation runs. All requests reuse the existing bounded transport.
An unknown mutation outcome locks further mutations, clears history filters for
readback, and requires an explicit successful Reload activity before another action.
No request is automatically retried. API commands may independently use their
existing durable read-only retry policy.

## Search commands

Activity also lists every durable search command (`GET /api/v1/search/commands`, all targets, newest first, 25 per page, optional status filter) in its own section: the target's name (such as `Harbor · S01E06 “Pilot”`), the TV/Movies source scope and the indexer, mode, status, attempts with the recorded outcome (for example `No eligible release found (no_eligible_release)`), releases fetched, created/started/completed times and the command UUID. The list is read-only: cancellation and result review stay in the per-target library search panel, and Wanted keeps its explicit status check. It re-reads every 5 seconds while Activity is visible, every 2 seconds while a listed search is queued, running or waiting to retry, stops when Activity is hidden or the document is hidden, and ignores responses superseded by a filter or page change. A first read shows a loading status, a failed read is an alert with retry (the last successful page stays visible and is labelled as such) and polling continues at the idle cadence, and an empty page has its own text. A polite live region summarizes the page (`4 search commands: 3 queued, 1 running.`). Implementation: `frontend/src/lib/SearchActivityPanel.svelte`, `frontend/src/lib/search-activity.ts` (unit-tested in `frontend/tests/search-activity.test.mjs`).

## Completed-download policies and recovery

Selecting a client and media domain also opens its completed-download policy and paged processing records. The policy inherits its domain setting until explicitly overridden, uses captured revisions for changes, and offers the default, copy or hardlink, and for a Usenet client also move. Copy and hardlink keep the downloaded files. A processing record shows the transfer that was used. Eligible imports require a domain/host remote path mapping. Refreshing downloads may admit completed RSS- or Search-owned receipts when the effective policy is enabled. Merely appearing in a client category does not confer an import target.

Each processing record shows its title and episode, receipt UUID, preflight attempts, operation UUID, phase and errors. A blocked or cancelled preflight supports explicit retry. A linked failed import supports Resume, which continues the same operation rather than submitting or importing again. Pending resume authorization is visible and suppresses another resume button. Cancellation is offered only before an operation is linked. Disabling a policy stops new admissions; linked recovery remains authorized.

Replacement feedback distinguishes pending retirement, a previous file retained in a private recovery artifact, a previous file moved to the recycle bin (expired by recycle-bin cleanup), a failed recycle that retained the artifact, and an original still shared by other TV episodes. Recovery artifacts are not automatically deleted. Policy edits preserve their original revision while dirty. Conflicts prompt explicit readback; unknown write responses lock further actions until Check processing status succeeds. Polling never replays a mutation. Changing client/domain asks before discarding dirty drafts and ignores late responses. Activity and Providers retain drafts across workspace navigation. Provider revision changes invalidate captured policy/schedule revisions without replacing dirty values.

## Domain intent and observation

The domain control is usable before any provider exists. It distinguishes default from explicitly defined values and records native intent even when saving an unchanged value. Per-client overrides can be reset to inheritance while retaining the transfer mode. Domain desired imports, effective scope count, and the backend reconciliation reason are displayed separately; counts never infer the reason. No health API or health result is fabricated.

Schedules distinguish inherited and explicit requested values from effective observation. Explicitly disabled observation differs from a deleted/suppressed schedule. Restoring the automatic schedule uses captured CAS and the backend 60-second interval. Master-off does not disable explicitly requested observation or remove existing linked import recovery.

Pending writes and unknown outcomes lock related provider/settings writes through complete readback. Lost provider update/delete outcomes remain attached to their original provider ID. Unknown creation requires explicit adoption of a matching public configuration after full related readback; matching does not prove which request created it. No blind create retry or automatic duplicate deletion occurs.

## Verification limits

Frontend checks/build and transport tests verify native request shapes, explicit
nullable schedule revision, query filters, cancellation and body-bearing schedule
DELETE. The standalone `frontend/tests/library-browser.mjs`, using
`tests/library_ui_fixture.rs` and the setup in [slice-1-gate.md](slice-1-gate.md),
passed through actual controls and native endpoints with owned providers on
2026-09-25. It proves both scoped refreshes with the same remote hash, unknown
associations, retained success after three failed attempts, visible retry/errors,
cancellation and terminal-history deletion, a lost accepted response without
automatic replay, schedule creation/reload/disable/deletion, command filtering
and a 390px layout without page overflow or uncaught browser errors. A separate
desktop inspection displayed the failed command and its recorded attempts/error.
The fixture has a live worker and bounded test-only delay/failure controls; no
command status or snapshot is inserted directly by these browser tests. This UI does not establish live client
behavior, process restart recovery, all Activity/settings routes, all command types,
all RSS/download-client behaviors, blocklist/history breadth or full Slice 2 parity.
The UI uses generated backend contracts and adds no frontend dependencies.

The earlier completed-import browser scenario used real RSS commands and the owned mock's actual qBittorrent add/details responses, then domain path mappings and the real import journal. That historical run covered initial TV hardlink import, a movie upgrade from the earlier manual fixture using copy, missing-mapping retry, policy revision conflict, lost accepted policy/resume responses, and retained-original feedback. A scratch-only history INSERT failure proves the movie original survives a failed commit before resuming the same operation. No producer receipt or processing state is fabricated with SQL. This browser run does not kill/restart a process or establish the complete Slice 2/4 gate; backend recovery tests supply separate evidence.

Iteration 52 browser verification passed on 2026-09-29 against the owned loopback fixture: `completed-download-handling-browser.mjs` covered both-domain default/defined intent, overrides and resets, observation suppression, CAS, stale drafts, navigation and unknown-write readback. The full `library-browser.mjs` run passed default inherited RSS and interactive/automatic Search imports in both domains, with source-preserving copy, missing-mapping retry, failed movie replacement preservation and same-operation Resume while the movie master was off. The owned completion endpoint changes only an already-submitted mock torrent; actual periodic refresh/import workers create application state. Both runs joined their fixture and frontend processes. Final Svelte checks reported zero errors/warnings, all 64 frontend tests passed, and the production build passed. These results do not establish live-service behavior, process restart recovery, or completion of the integrated required Rust suite; no parity row is promoted on this evidence alone.


Activity shows automatic polling delay alongside the unchanged command state, with its expiry in command details. A user can request manual refresh through the existing control or use provider Test to attempt recovery. The displayed delay does not imply that client downloads are paused or that new sends are disabled. Manual refresh coalescing survives restart; a lost mutation response still requires explicit readback through the existing uncertain-outcome flow.

## scn.007 connected proof

`frontend/tests/scn007-browser.mjs` (owned `library_ui_fixture`, viewer zone `Atlantic/Reykjavik`) connects Calendar, Wanted and Activity in both domains. The library is created through the real lookup-add API from the fixture metadata mock (tvdb 118 / tmdb 118–120, dates relative to the fixture clock) and the has-file episode and cutoff movie are imported through the real downloaded-scan API; episode 1 and movie 1 collide numerically. It checks empty Calendar/Wanted/Activity states before seeding; TV air times and the movie's three release-type entries in the month grid, both `.ics` feeds from the UI's own links, an empty far window, a 503 alert with retry and a strict 400; Wanted missing/cutoff rows per domain, monitoring and availability filters, keyboard selection and bulk "Search selected" with the created commands read back per typed target; then, with the command worker parked and later restarted against a script-owned 127.0.0.1:0 Torznab mock that returns no releases (and briefly holds responses so the running state is observable), Activity shows the four searches move queued → running → failed (`no_eligible_release`) and a manual download refresh move queued → succeeded through polling alone (no navigation or reload, at least three list reads), a status-filter empty state and a polled 503 alert that clears by itself. Finally Wanted "Unmonitor selected" in each domain hides the episode/movie from the default Calendar and feeds, and "Include unmonitored" shows them labelled `Unmonitored`. No terminal command state is written directly.
