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

The settings index links only sections that exist (`SETTINGS_SECTIONS`). Metadata, UI settings, updates and logs are listed as "Not available in this build" without links (`UNAVAILABLE_SECTIONS`). Earlier builds also listed import lists and connect/notifications there; both now have views.

## Verification status

`npm --prefix frontend run test` covers the pure route table. Browser behavior (back/forward, deep-link focus, panel regressions) was not verified when Playwright Chromium is unavailable; no browser evidence is claimed here.
