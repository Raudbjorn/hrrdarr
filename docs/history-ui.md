# History panel (read-only)

The History tab in the workspace nav lists `GET /api/v1/history` ([contract](history.md)) for both domains. It has no mutating actions.

- **Events.** Grabs, failed downloads, blocked imports, imports and deletions that hrrdarr recorded, and the events from imported Sonarr and Radarr backups. Grabs, failures and blocked imports show the release, the indexer, the client and the reason in words. Backup events show the original numeric type (code 6 is annotated as rename for TV and deletion for movies), and `not recorded` for missing facts.
- **Targets.** Every event names its title and episode. A target that is no longer in the library shows its type and ID.
- **Filters.** Library, event, title, season, episode, first and last day, order and page size. Titles come from a search of the library, and seasons and episodes from the chosen series. Days are whole days in the saved time zone, both included. For backup events of one library, recorded quality and language can be chosen by name. Checks mirror the contract before sending; the server remains authoritative.
- **Errors.** The envelope code is shown with a Retry button for `invalid_history_query` (400, change filters), `history_response_limit` (413, narrow), `history_timeout` (503) and 500. Responses that do not match the contract are rejected rather than shown.
- **Caveats displayed in the UI.** An import's time does not show that cleanup finished; a blocked import is listed only while it is blocked; paths do not assert a file exists now; offset pages are not a frozen snapshot; series/season filters use current numbering. Offsets beyond 10000 are unreachable and the UI says so.

The page filters below the form narrow only the current page. The mocked browser journey in `frontend/tests/workspace-filters-browser.mjs` covers the controls. V3 wire compatibility, custom-format columns, marking failures from History and live updates remain open. Logic tests are in `frontend/tests/history-view.test.mjs`.
