# Frontend routes

The UI uses dependency-free hash routing (`#/...`), implemented by the pure table in `frontend/src/lib/routes.ts` and wired in `frontend/src/App.svelte`. There is no history API use and no server fallback: the fragment never reaches whichever server serves `index.html` (in development, the Vite dev server; the backend does not serve the frontend), so every URL below works as a deep link.

| Hash | View |
| --- | --- |
| `#/` (also empty, `#`) | Library |
| `#/settings` | Settings index |
| `#/settings/providers` | Providers (indexers and download clients) |
| `#/settings/quality` | Quality definitions |
| `#/settings/profiles` | Profiles |
| `#/settings/naming` | Naming |
| `#/settings/mediamanagement` | Media management |
| `#/settings/customformats` | Custom formats |
| `#/settings/tags` | Tags |
| `#/settings/general` | General |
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
| `#/system/backup` | Backup: list, create, download, delete, restore, policy; see `docs/backup.md` |
| `#/system/rss` | RSS |
| `#/add/import` | Import existing library |

Parsing rules: one trailing slash and any `?query` are ignored; paths are case-sensitive; each segment is percent-decoded separately (malformed encoding or an encoded `/` is not-found, never an exception); hashes over 256 characters are rejected. Anything else shows the not-found page, which displays the path as bounded text with control characters replaced (Svelte text interpolation only, never HTML).

The settings index links only sections that exist (`SETTINGS_SECTIONS`). Metadata, updates and logs are listed as "Not available in this build" without links (`UNAVAILABLE_SECTIONS`). Earlier builds also listed import lists and connect/notifications there; both now have views.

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
