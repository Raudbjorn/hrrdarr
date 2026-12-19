# Provider setup UI

The Providers workspace uses native `/api/v1/providers` contracts and generated
Rust-to-TypeScript DTOs for Torznab, Newznab, [tracker indexers](indexer-breadth.md), [torrent RSS](torrent-rss.md), qBittorrent, SABnzbd, NZBGet, Transmission,
Deluge, rTorrent, uTorrent, Aria2, Flood and Download Station. It provides a paged
list, create/edit, explicit configuration deletion and saved connection tests.
Each provider may serve TV, movies or both; tests cover all saved scopes.
Implementation cannot change during an edit. Saving alone does not contact a
provider; testing does not submit downloads or provision missing client categories.

Use **Global indexer options** for [per-library release limits](provider-config.md#global-indexer-options). Reload the saved revision after a conflicting or uncertain write. In the provider editor, add HDBits codec and medium filters, separate FileList anime categories, or switch on standard numbering alongside absolute anime numbers for Nyaa and Fanzub. Movie torrent scopes can require any one of a set of flags. Generic RSS supports create, edit, draft test and saved test without enabling search.

New scope options come from the existing schema endpoint. Users supply endpoint,
category IDs or download category names. Editing preserves the complete saved scope
object, including indexer search flags and qBittorrent imported categories,
priorities, initial state, content layout, sequential/first-last options and tags.
The form edits categories, per-domain RSS/automatic/interactive search switches,
each indexer scope’s download-client preference, and qBittorrent eligibility tags for each domain. Eligibility tags come from the local tag catalog and are separate from tags added to remote torrents. Other options are preserved.
Client choices include enabled download clients supporting that domain and the indexer's protocol (Torznab with qBittorrent, Transmission, Deluge, rTorrent, uTorrent, Aria2, Flood or Download Station, Newznab with SABnzbd or NZBGet); Deluge, rTorrent, uTorrent, Aria2, Flood and Download Station scopes add a lowercase label,
recent/older queue priority and add paused, each with its own credential scheme: Deluge requires
its Web UI password as an API key, Aria2 accepts an optional RPC secret token as an API key,
rTorrent accepts optional username/password HTTP basic credentials, Flood accepts optional
username/password credentials for its own JSON login, and uTorrent and Download Station require
username/password credentials; NZBGet scopes add a category, NZBGet's six job priorities and add-paused, with username/password credentials and a test result showing version and warnings; SABnzbd accepts an API key or username and password and has a category plus recent/older priorities. Both NZB clients can upload the NZB instead of submitting a URL; Transmission composes its endpoint from Host, Port, Use SSL and URL base (showing the RPC URL), and each scope chooses a category (subfolder and label) or download directory, recent/older queue priority and add paused, with username/password credentials only; use the
provider-list pages to browse choices. An existing binding outside the current page
or no longer available remains visible by ID and is preserved until explicitly
changed or cleared. Disabling a scope removes its settings when saved. Backend validation
remains authoritative for categories, endpoint, credentials and domain rules.

Credentials are write-only, never read back or stored by the UI. Preserve omits the
credential member, retaining the entire encrypted bundle including hidden private
TV/movie parameters. Replace sends a new API-key or username/password bundle;
Clear sends null. Both explicitly warn that the entire prior bundle is discarded,
including private parameters absent from the form. Changing a credential-bearing
endpoint requires explicit replace/clear to avoid silently forwarding stored secrets
to another destination. Secret fields clear after a save attempt, provider selection,
credential-mode change, implementation change or leaving this workspace. Browser
password-manager behavior is outside the application's storage guarantee.

Edits and deletion use the saved revision. Conflicts require reloading the provider;
the editor does not silently rebase changes. Network/unreadable mutation responses
lock further saves/deletions because the write may have committed: refresh the list
and select the actual saved record before proceeding. There is no automatic mutation
retry. Tests require saved, unchanged form data, allow a bounded 35-second response,
and read back the provider after both success and failure. Older saved observations
remain timestamped and are not presented as a new successful test. A revision change
during a test requires a reload.

The existing library/import workspace remains available. Switching to Providers
unmounts its import panel, stopping its polling; returning restores its persisted
receipt and checks status without automatically executing another transfer.
Development uses the explicit server-side `HRRDARR_API_ORIGIN` Vite proxy described
in [library-ui.md](library-ui.md); no production static serving, CORS bypass or live
service default is introduced.

RSS and download-search forms start with default client selection and allow an explicit override, including when the indexer has a preferred client. The preference remains visible even when unavailable; actual default resolution happens against the matched library owner's tags on the server. Requests persist their selection intent. RSS schedules retain default intent, and release/search details display the current client and ordered attempts with their selection rounds, including safe failure and uncertainty. Scope switches, provider revisions and backend validation still apply. Switching RSS domains resets selection; the library keys search components by target so pending reads are disposed when that target changes.

Provider tag editing requires a current scoped tag catalog. Provider/library/profile writes invalidate related tag usage, and a missing tag remains visible until the draft is reconciled. Tags used by clients appear in tag usage and cannot be deleted while referenced.

For a job with a matching receipt, Activity shows [client actions](provider-config.md#owned-client-actions) and the outcome of the last request. An unrelated job on the same client cannot be controlled from this queue.

## Verification limits

Run `node frontend/tests/indexer-binding-browser.mjs` against a fresh
[owned browser fixture](library-ui.md#runnable-isolated-browser-verification),
with its `UI_URL`, `UI_PROVIDER_ORIGIN` and `UI_SCRATCH`. The scenario checks
both-domain binding and policy save/reload, actual RSS schedule/search admission,
disabled/deleted preference retention, explicit override availability, and
explicit clearing of deleted-client bindings.
`client-selection-browser.mjs` additionally requires `UI_ALTERNATE_PROVIDER_ORIGIN` from the same owned fixture. It exercises two independent mock clients, scoped tag editing, TV fallback, movie single-client failure, an explicit override, safe exhaustion and same-client round recovery on actual retry deadlines, and uncertain submission reconciliation. These scripts require recorded successful runs before being treated as verification evidence.
Backend binding and interrupted-submission regressions live in
`tests/rss_commands.rs` and `tests/search_commands.rs`.

Frontend contract checks, build and transport tests validate types, request methods,
revision payloads, credential omission/clear/replacement, DELETE 204, and bounded
client behavior. Browser evidence must use the actual UI against isolated native
endpoints and owned mock providers, including authentication failure/success,
scoped setting preservation and stale revisions. Such checks do not establish live
provider equivalence. Run `tracker-provider-browser.mjs` for the indexer editor and `indexer-backoff-browser.mjs` for both-domain 429 and recovery behavior.

Migration file `0052_download_client_selection.sql` supplies scoped eligibility tags and durable selection attempts and rounds. The provider transport directly references the already-locked Rust TLS dependency to distinguish certificate-trust failures without exposing private error text.
