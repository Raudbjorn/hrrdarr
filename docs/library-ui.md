# Manual library and import UI

The Svelte workspace now reads the native TV/movie library APIs, with paged lists,
metadata lookup and selected-result add. Details expose series/movie monitoring,
TV season and episode monitoring, and domain-specific library settings. Unknown
facts remain unknown. Changing series monitoring preserves episode flags; changing
a season updates its episodes. A selected unassociated episode or movie is an
explicitly typed manual-import target.

Use **Workspace → TV** or **Movies** to filter and sort titles, switch between
table and posters, or monitor the selected titles. The detail links
`#/tv/series/{id}` and `#/movies/{id}` address different libraries. A missing
record never falls back to a same-number title in the other library.
Movie filters also match stored alternative titles. A movie appears only once,
even if several of its names match, and sorts by its main title.
Sorting by title ignores case and a leading "The", "An" or "A", also in Wanted,
Collections and Discover. A collection imported from Radarr keeps its own sort
title.

Open **Statistics** (`#/statistics`) for title, monitoring, episode, active
file and recorded size totals across all matching pages. TV and movies load
independently. If any file has no recorded size, its library total is unknown.
A shared episode file contributes one file and one size, not one per episode.
Open **Saved list filters** within TV or Movies to combine a saved selection
with title search. New filters created here belong to Statistics. Existing
library filters can also be applied here. Select tags, profiles, root folders
or TV series types to include or exclude. Season totals exclude specials.
Series completion includes them. A series or season needs at least one
download and a file for every aired monitored episode to count as complete.

Expand Status, Series types (TV), Quality profiles, File qualities or Tags to see the distinct titles,
active files and recorded size in each group. A title with multiple tags or
file qualities appears in each applicable group. Unassigned profiles and
untagged titles are included even when no files are present. An unknown file
size affects only groups containing that file. Narrow the title filter if
the result exceeds 4,096 groups across all breakdowns.

The poster view and wide table show the selected profile and recorded file
size. Poster tiles use a local API image when supplied and show title initials
when absent or unreadable. The movie catalog currently has no poster field.

Select titles individually or choose **Select titles on this page**. Open
**Edit selected titles** to assign a quality profile, set the TV series type,
season folder preference and new-season policy, or change movie availability.
Only fields you change are sent. Changing the selection resets the editor.
A library refresh that started before a save finished keeps the settings
you just saved. A later refresh shows any newer changes from other clients.
**Edit tags for selection** opens the tag editor for up to 25 owners and
loads their current assignments before you choose add, remove or replace.
If the response identifies different owners or another domain, reload tags
and assignments to confirm the outcome before making another change.

For up to 25 selected TV series, open **Edit seasons for selection** and
choose **Load seasons**. Choose which seasons to monitor or unmonitor under
each title. **Save selected seasons** applies the changes together. Only
changed seasons update their episodes. Series monitoring stays independent.
If another client edits monitoring first, reload the seasons and review your
choices again. Reloading or changing the selection clears the draft.

On a series detail page, **Edit multiple seasons** saves mixed season flags
together. Changing a flag updates every episode in that season. Leaving a
season unchanged preserves its episode exceptions. Select individual episodes
or the current page to change those episodes without toggling the season.
Moving to another episode page clears the episode selection and retains your
unsaved season choices. Save or reset those choices before editing individual
seasons or title settings. Switching titles asks before discarding the draft.

For TV, choose **Episode monitoring** when adding a title or select series in
the library and apply a preset. Pilot selects episode one of the first regular
season. RSS can acquire that episode if the series is monitored. When adding a
series here, you can open release search for review. Import lists can search
automatically on add, but their monitoring options do not include Pilot.
The season stays off, so refresh leaves newly discovered siblings off too.
Future includes undated episodes and
keeps the last regular season open for continuing or upcoming shows. Recent
includes the past 90 days. Specials controls leave regular episode choices alone.
A preset does not change the series switch or the policy for newly added seasons.

**Add** opens `#/add/tv` or `#/add/movies`. Choose a catalog match. The form
starts on the library root you last added to in this browser, then on the saved
default root, then on the first root that is accessible and writable. If the
preferred root is unavailable, the form says which root replaced it. With no
library root, the form asks you to add one first. **Catalog only** must be
chosen. It records the path without checking it, and starts the title
unmonitored: finished downloads cannot be imported until that folder exists. If
the path you type is inside a library root, the form offers to use that root.
**Create folder if missing** creates only
the last directory under an existing parent. Choose monitoring and a quality
profile. Opening release search after adding does not submit a download.
If the save response is lost, check for the item by its catalog ID before retrying.

Use **Settings → Providers** to test the draft, then **Save disabled** or
**Save and enable**. A successful probe alone never enables a provider.
**Find releases** is for review only. To submit one choice or the best match,
use **Search and download** and follow the receipt in [Queue](activity-ui.md).

Import preview shows the target, source, destination and transfer mode before the
user authorizes execution. Library and destination directories must already exist for a
manual import; automatic imports create a title's missing folder
([download processing](download-processing.md)).
This is an initial import, not replacement or automatic discovery. Copy, move and
hardlink retain their backend meanings; see [manual-import.md](manual-import.md).

The browser retains one confirmed receipt in localStorage under
`hrrdarr.import.receipt.v1`, including the operation UUID, typed target, paths,
mode and whether this confirmation authorized execution. Reload checks the same
operation. An execution timeout or lost response does not mean cancellation:
readback reconciles the result, and explicit Resume uses the same UUID. No automatic
mutation retry or second preview is submitted. Unexecuted previews can return to
editing after a fresh status check; authorized unresolved receipts remain available
for recovery. A completed receipt can be cleared to prepare the next import.
Storage failures and corrupt receipts are visible; they do not silently discard
uncertain transfers. Browser-local storage is not a server operation history or a
multi-user synchronization mechanism. It contains local filesystem paths, not
provider credentials. Clearing browser data removes this recovery convenience.

Read requests use bounded timeouts and response sizes. Metadata requests allow
35 seconds; ordinary reads and execution requests allow 10 seconds, followed by
explicit status recovery where appropriate. Polling is sequential, stops when
hidden/unmounted, and stops on completion/errors. Stale detail/search responses
are ignored after selection or domain changes. Labels, native buttons, visible
focus and responsive layouts support keyboard and narrow-screen use.

## Remove titles

Choose **Remove from library** on a series or movie, or select titles in
the library and choose **Remove selected from library**. Review the titles
and paths. Keeping the files is the default. You can also exclude the titles
from import lists to prevent them from being added again.

With up to 50 associated files, the dialog offers recycling when a bin is
configured and permanent deletion otherwise. Use the file editor first for
larger selections. Permanent deletion cannot be undone. If a request fails,
check the library and file history before retrying. [Removal details](library-api.md#confirmed-removal-with-file-and-exclusion-choices)
explain which changes can remain after a failure.

## Development connection

The Vite server proxies `/api` only when `HRRDARR_API_ORIGIN` explicitly supplies
an HTTP(S) origin without credentials, paths, queries or fragments. It binds to
loopback. No local service port is assumed and no broad CORS configuration is added.
For an installed service, place the built bundle under `web/` beside
the executable as described in the [installation instructions](../README.md).

## Installed loopback journeys

Use a debug binary and a fresh bundle from the same checkout. Install Chromium as described in the [browser toolchain](#browser-toolchain). Run these commands from the repository root.

```sh
npm --prefix frontend ci
npm --prefix frontend run build
cargo build --locked --bin hrrdarr
target_dir=$(cargo metadata --format-version 1 --no-deps --locked | jq -r .target_directory)
export HRRDARR_TEST_BINARY="$target_dir/debug/hrrdarr"
node frontend/tests/installed-navigation-browser.mjs
node frontend/tests/installed-calendar-browser.mjs
node frontend/tests/installed-automation-browser.mjs
node frontend/tests/installed-automation-browser.mjs --manual-tv
```

The navigation run creates a private installation with an empty database. Chromium uses a separate temporary profile for each pass. It checks keyboard enrollment or sign-in, both empty libraries, missing titles, unknown hashes, history traversal, reload and every Settings link. The three passes cover a 1280-pixel desktop, a 390-pixel mobile viewport and that desktop at 200% native zoom. The last pass sets the loopback host zoom in Chromium preferences and requires 640 CSS pixels, a device pixel ratio of two and a visual viewport scale of one. The test requests full Chromium with the Playwright `chromium` channel.

Each automation run creates a private installation with the executable next to `web/`, an empty database, synthetic files and loopback catalogue, Torznab and qBittorrent peers. The first run uses interactive movie selection and TV best-match search. The second swaps the search modes. Both discard acknowledgements at the browser boundary, revisit Queue and History, restart against the same database and compare the linked files with the source bytes. These runs require no Vite process.

Each automation test sets `HRRDARR_TEST_METADATA_ORIGIN` for its own child only and checks for an explicit startup acknowledgement before opening the browser. Use a canonical `http://127.0.0.1:PORT/` origin with a non-default port. This override requires debug assertions, a loopback listener, an absolute local database path and no Turso configuration. Leave it unset for normal operation.

### Mapping a client directory

In **Providers**, open **Remote path mappings**. Select TV or movies, enter the client host without a scheme or port, then enter the absolute remote and local directories. The local directory must be accessible to the service. Save and preview a test path to check the translation. Preview checks the path text only. A mapping applies to all clients on that host within the selected domain. If a response is lost, use **Check mapping outcome** before making another change.

## Matching existing folders

**Import existing** looks up every unmapped folder of the selected root, three at a time, and shows its progress. It selects a match only when the folder carries a catalogue ID tag (`{tvdb-…}` for TV, `{tmdb-…}` or `{imdb-…}` for movies) or when exactly one result has the folder's title and year. All other folders list their results and stay unselected. **Stop matching** ends the run, and three failed lookups in a row end it too. A folder you have searched, matched or skipped yourself is never changed. The review step sets the quality profile, monitoring, tags and other options of each title, in its row or for all selected rows at once. The quality profile is preselected the same way as when adding a title. Titles that were created already are left out of a second review. Nothing is added until you review the selection and start the import.

## Runnable isolated browser verification

The opt-in fixture owns a synthetic metadata service, a real native API server,
a temporary database and tiny media files. The standard Library journey adds
titles through the API. The separate editor journey seeds a calendar library
and a second page of episodes in its own fixture. All listeners use `127.0.0.1:0`.

1. Run `cargo test --locked --test library_ui_fixture -- --ignored --nocapture`.
   Its `UI_FIXTURE` JSON prints the owned API origin, scratch directory and shutdown
   file. The fixture stops after 15 minutes or when that shutdown file is created.
2. Set `HRRDARR_API_ORIGIN` to that printed API origin, then run
   `npm --prefix frontend run dev -- --port 0`. Record the printed frontend origin.
3. Set `UI_URL` to that frontend origin, `UI_SCRATCH` to the fixture scratch path,
   `UI_PROVIDER_ORIGIN` to the printed `provider_origin`, and `UI_METADATA_ORIGIN`
   to the printed `metadata` origin, then run `node frontend/tests/library-browser.mjs` against a fresh fixture.
   The browser comes from the [browser toolchain](#browser-toolchain).
   Optional `UI_SCREENSHOT` writes a full-page mobile screenshot.
4. Create the printed shutdown file and stop the owned Vite process after the run.

To exercise the selected-title editor, repeat these steps with a fresh fixture.
In step 3 set `UI_FIXTURE_JSON` to its printed JSON object, without the
`UI_FIXTURE` prefix, and run `node frontend/tests/library-editor-browser.mjs`.
The script uses equal series, episode and movie IDs to verify separate owner
edits. It deliberately returns mismatched profile and tag responses to check
that the UI blocks an unsafe follow-up write.

### Browser toolchain

Every `frontend/tests/*-browser.mjs` script loads Playwright through `frontend/tests/playwright.mjs`,
which resolves the exact `playwright` devDependency locked in `frontend/package-lock.json`; no global
npm install is used.

1. `npm --prefix frontend ci` installs the locked module.
2. `npm --prefix frontend run browser:install` downloads the Chromium build that Playwright version
   was released against. Alternatively set `PLAYWRIGHT_EXECUTABLE` to a local Chromium binary; a
   build other than the expected one is not guaranteed to be compatible. `PLAYWRIGHT_MODULE` (path
   to a Playwright `index.mjs`) overrides module resolution.
3. `npm --prefix frontend run browser:smoke` runs `frontend/tests/ux-recovery-browser.mjs`, which
   starts its own loopback Vite server and answers every `/api` request from an in-process mock, so
   it needs no backend fixture.

At launch each script prints the Playwright version, the Chromium version that ran, its source
(`PLAYWRIGHT_EXECUTABLE` or the Playwright-managed download) and the Chromium build the locked
package expects. A missing module or browser fails with the setup commands above.

Screenshot directories come from `frontend/tests/screenshots.mjs`:

- `UI_SCREENSHOT_DIR`, if set, must be an absolute path. It is created if missing, and symlinks are
  resolved. Any location works; scripts do not require a repository-relative or git-ignored directory.
- If it is unset, scripts that always capture write to a fresh `hrrdarr-<script>-XXXXXX` directory
  under the OS temp directory (`TMPDIR`). Opt-in scripts (`file-delete`, `file-metadata`,
  `manual-import`, `multi-episode-naming`, `health`) skip their screenshots.
- Each script prints the directory it used as `[screenshots] <dir>` on stderr. Temporary
  directories are not removed, so the images can be inspected after the run.
- `library-browser.mjs` keeps its separate `UI_SCREENSHOT` file-path option described above.

The browser script checks both-domain lookup/add, independent monitoring, real
copy imports, equal numeric episode/movie IDs, receipt reload, delayed stale TV
lookup rejection after switching to movies, lost execution responses, explicit
resume after an execution request was never delivered, byte preservation, library
readback, mobile overflow and browser script errors. Lost responses are deliberately
simulated at the browser network boundary; actual import effects use real handlers.
The transport suite separately checks bounds, structured errors, methods, typed
bodies and no implicit mutation retries. Existing legacy transport assertions remain
unchanged.

Initial library/import verification on 2026-09-25 passed 129 Rust tests (the manual fixture is
ignored in the default suite), 12 frontend tests, generated-contract checks,
Svelte checks with zero errors/warnings, formatting, locked compilation and the
frontend build. The manual fixture and browser regression also passed separately;
the parent inspected the 390px screenshot and stopped both owned servers.

## Existing-library metadata refresh

Selected series and movie details expose their native typed metadata-refresh target.
Refresh metadata creates a durable command; Check metadata status reads scoped,
paged history and command detail. State, attempts, error, timestamps and successful
record counts remain visible. Cancellation affects only that metadata command;
terminal history deletion requires explicit confirmation and leaves library/media
records intact. There are no percentage estimates, automatic POST retries or
metadata schedules in this panel.

An initial successful target-history read is required before submission. Lost write
responses lock further mutations until explicit readback. Leaving/re-entering a
selected title reads persisted command state before enabling another explicit action.
Polling is sequential and stops on hidden documents/unmount. Late responses cannot
replace another selected title. Completion does not reload or overwrite unsaved
library settings; Reload library details explicitly warns that it discards edits.

The extended browser scenario checks both-domain metadata updates, equal library
IDs, source/file and monitoring preservation, a newly discovered episode, lost
accepted command responses without automatic resubmission, cancellation and terminal
history deletion, retry errors, stale selection and reload without command creation.
It uses the fixture's owned catalogue modes; this does not establish live catalogue
behavior or process-restart recovery. Native backend recovery evidence is separate.

## Release decisions and RSS

Library settings now page domain-scoped quality profiles and persist assignments.
Selected episodes and movies expose read-only release decisions plus explicit
background delay settings. The RSS workspace selects an indexer/client pair, saves
revision-fenced schedules, and polls persisted commands and release receipts.
A succeeded command means its feed/decision pass ended; delayed receipts can later
fail or need attention. Receipt status and live counters are authoritative for
submission outcomes, not evidence of download completion or import.

See [library-browser.md](library-browser.md) for added browser evidence and limits.

## Not claimed

Initial provider setup and the [slice 1 gate](slice-1-gate.md) are now delivered;
full provider/settings breadth remains incomplete. Quality-profile assignment is now
available in both library editors; full profile editing remains incomplete. Full
add/detail/import routes, artwork, discovery,
replacement, bulk import, search-on-add and complete controller parity remain
required later work. This workspace does not introduce a routing framework, query
cache, schema migration or dependency. Browser verification uses the observed
external Playwright installation (1.63.0), not a project-pinned browser toolchain.
No live services, production media, upstream runtime equivalence, full accessibility
audit, multi-tab recovery or production deployment was tested. The browser scenario
uses same-device copy; deeper transfer and recovery evidence remains in Rust tests.

Under **Settings > UI settings** choose a starting library, then choose
table or poster layout, sort order and page size separately for TV and
movies. Add up to 32 title filters to each library and select **Save UI
settings**. In Library, choose a saved filter or clear it to show all titles.
Explicit links take precedence over the starting library.

Open **Display and Calendar** under each library to choose from the 16 supported
interface languages (see [localization.md](localization.md); untranslated copy
falls back to English), theme, visible table columns, locale, date and time
format, time zone and Calendar defaults. Browser-saved Calendar options take
precedence. Older clients that omit the display block keep its last saved values.

Library and Statistics share server filters. Wanted and Activity store named
filters in this browser, scoped by view and media. Reopening a filter starts
on the first page. Selecting all matches reads one complete bounded result
(up to 200 library titles or 100 Wanted targets). If the displayed page or
total has changed, reload the list before selecting again.

A TV series can inherit the metadata language or override it. Preview a draft
with `GET /api/v1/tv/metadata-source/{series_id}/folder` using `revision` and
`language`. The preview fetches a translated title and renders the configured
folder template without editing the series or moving files. A missing template
returns a null folder. A concurrent selection or naming change invalidates the
preview. Changing the effective language retires affected in-flight refreshes.

Each library can also store `quality_profile_id` and `root_folder_id`, set by the setup wizard.
Adding a title starts from them, with a `Title (Year)` folder that is created if missing. Both are
suggestions: the form ignores an ID that no longer exists. Without a saved profile the form
selects `HD - 720p/1080p`, or the first profile when that one is gone. **Unassigned** stays available,
with a warning: a monitored title without a profile rejects every release
(`quality_profile_unconfigured`), and its page says so. The V3 routes omit `qualityProfileId` for such a title. A PUT that omits either one clears it.

Preferences are shared server-wide. GET and PUT `/api/v1/config/ui` read
and replace the current preferences. The initial revision is zero. A stale
revision returns 409. Reload before saving after a conflict or an uncertain
response. These changes require no restart.

If preferences are slow, **Continue with defaults** opens the current link
immediately. After 2.5 seconds the app falls back automatically. A late
response cannot replace a page in use. Choose **Reload UI settings** in
Settings to recover the saved values.

Select titles on one library page and choose **Refresh selected metadata**
to request catalogue updates for that selection, in page order. Each request
targets one series or movie. **Stop after current title** leaves already
requested commands in place. An error stops the batch. Check the affected
title's **Metadata refresh** panel before retrying, since a lost response
can hide a successful submission. Confirmation counts submissions only.


## Move folders and review receipts

1. Choose **Move folder** in a series or movie detail view, or select up to 200 titles across library pages and choose **Move selected folders**.
2. Select a writable destination root in the same library. The existing folder name is preserved unless **Use configured folder naming** is checked. To rename in place, choose the current root and enable naming.
3. Choose **Preview move**. Review every source, destination, file count and size. A blocked folder prevents the entire batch from being queued. Resolve any path collision or conflicting work first.
4. For cross-device copies, allow space at the destination and keep the displayed recovery path. After publication it holds the original. Check every path, tick the confirmation box and choose **Confirm folder move** within 15 minutes.

**Folder moves and receipts** shows the active batch and recent receipts for the current library. The panel polls queued and moving folders while open. **Cancel queued folders** leaves in-progress and completed transfers alone. After a timeout, refresh the receipt using its existing ID. After reloading the page, select the batch under **Recent move receipts** and choose **Open receipt**.

When a folder needs attention, compare the source, destination and recovery locations. Preserve all copies and staging data. Resolve the conflict or storage issue before choosing **Retry folders needing attention**. Each folder finishes independently. Completed folders refresh the corresponding library records and file lists. See the [native API](library-api.md#move-series-and-movie-folders) for storage requirements and limits.
