# Frontend routes

The UI uses dependency-free hash routing (`#/...`), implemented by the pure table in `frontend/src/lib/routes.ts` and wired in `frontend/src/App.svelte`. The fragment stays in the browser. Deep links work with both the installed web assets and the Vite development server.

| Hash | View |
| --- | --- |
| `#/` (also empty, `#`) | Library |
| `#/setup` | Setup wizard: folders, quality, download client, indexer. A new installation opens it once, when the hash is empty, no preferences are saved and the library is empty. Finishing the quality step or skipping saves preferences, so it does not open by itself again |
| `#/tv/series`, `#/movies` | Library for one media type |
| `#/tv/series/{id}`, `#/movies/{id}` | One title. Library titles link here |
| `#/tv/series/scans/{id}`, `#/movies/scans/{id}` | One downloaded-folder scan, opened in the library's scan panel. Opening it never starts a scan |
| `#/settings` | Settings index |
| `#/settings/providers` | Providers (indexers and download clients) |
| `#/settings/quality` | Quality definitions |
| `#/settings/profiles` | Profiles |
| `#/settings/naming` | Naming |
| `#/settings/mediamanagement` | Media management |
| `#/settings/customformats` | Custom formats |
| `#/settings/tags` | Tags |
| `#/settings/general` | General |
| `#/settings/metadata` | Metadata |
| `#/settings/ui` | Library defaults and saved title filters |
| `#/settings/autotagging` | Auto tagging |
| `#/settings/connect` | Connect (notifications); see `docs/notifications.md` |
| `#/settings/lists` | Import lists and exclusions (upstream path `/settings/importlists`); see `docs/import-lists.md` |
| `#/activity/queue` | Activity |
| `#/activity/blocklist` | Blocklist |
| `#/activity/history` | History |
| `#/wanted/missing` | Wanted: missing (TV/Movies switch) |
| `#/wanted/cutoffunmet` | Wanted: cutoff unmet (TV/Movies switch) |
| `#/calendar` | Calendar: month, week and agenda (TV/Movies/Both); see `docs/calendar-api.md` |
| `#/collections` | Movie collections; see `docs/collections.md` |
| `#/system/health` | Health |
| `#/system/events` | System events |
| `#/system/logs/files` | Application logs |
| `#/system/logs/files/update` | Startup version log |
| `#/system/updates` | [Signed release checks, installation and recovery](system-diagnostics.md#signed-local-release-checks) |
| `#/system/backup` | Backup: list, create, download, delete, restore, policy; see `docs/backup.md` |
| `#/system/rss` | RSS |
| `#/add/import` | Import existing library |

Parsing rules: one trailing slash and any `?query` are ignored; paths are case-sensitive; each segment is percent-decoded separately (malformed encoding or an encoded `/` is not-found, never an exception); hashes over 256 characters are rejected. Anything else shows the not-found page, which displays the path as bounded text with control characters replaced (Svelte text interpolation only, never HTML).

The settings index links only sections that exist (`SETTINGS_SECTIONS`). Updates and logs are under System. The [release check setup](system-diagnostics.md#signed-local-release-checks) is deployment-managed.

## Verification status

`npm --prefix frontend run test` covers the pure route table. Browser behavior (back/forward, deep-link focus, panel regressions) was not verified when Playwright Chromium is unavailable; no browser evidence is claimed here.

## Filtering workspace views

| View | Scope |
| --- | --- |
| Calendar | Expand TV tags or Movies tags. Choose up to 64 per library. An entry can match any selected tag in its own library. Feed URLs include these filters. Search visible titles filters the current range on screen only. |
| Activity queue | Filter the current client page by media. Search the displayed observation pages by download, client, category or status. Changing filters performs no download actions. |
| Activity history | Apply media, ID and date filters to the server query. Event type, quality and language searches narrow the returned page and reset when another page loads. Quality and languages use the recorded text and IDs. |
| Wanted | Save one set of filters, sorting and page size for each combination of TV or movies and Missing or Cutoff unmet. These preferences use local browser storage. Apply saved filters explicitly to start on page one with no selection. |

The filter controls leave route fragments unchanged. The mocked Chromium
scenario in `frontend/tests/workspace-filters-browser.mjs` exercises the four
views at 390 CSS pixels, checks keyboard selection and Back navigation, and
fails if a filter issues a write. Run against a local Vite server with
`UI_URL=http://127.0.0.1:<port>`. It intercepts API requests and does not
verify provider behavior.

## When the server does not answer

`frontend/src/lib/connection.ts` keeps one view of the connection for the whole app. When a request
fails, it asks `/api/v1/auth/status` whether the server is there. Any answer counts, except a
reverse proxy's own error page.

- While the server is away, one notice says so at the top of the page. It is announced once.
- Reads wait and run again when the server is back, so panels show no error of their own and keep
  what they had loaded. Retries start after one second and slow down to every 15 seconds. They also
  run when the browser regains its network or the tab is shown again.
- Writes never wait or repeat. They report an unknown outcome, as for any lost response.
- When the server returns, Tags, Status, History, Statistics, pending releases and the system logs
  read again. Pages that poll continue. Settings forms keep what they show. If the restart ended the
  session, the sign-in form appears.
- If only one request failed and the server still answers, the panel reports that request.
