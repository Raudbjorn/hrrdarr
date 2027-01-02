# Interface localization and V3 string catalog

This document records the clean-room scope decision for issue [#888](https://github.com/Raudbjorn/hrrdarr/issues/888) (`api.016`, `api.058`, `api.067`). All translations and keys are authored independently without copying upstream Sonarr or Radarr localization files.

## Required interface languages

hrrdarr supports **16 interface languages**, matching the 16 language families already exposed by display locales in `frontend/src/lib/display.ts`. Every language is selectable per library through native `PUT /api/v1/config/ui` (`display.language`) and through V3 `PUT /{sonarr,radarr}/api/v3/config/ui/1` (`uiLanguage`), is reflected by `GET /{sonarr,radarr}/api/v3/localization/language` (`{"identifier":"<code>"}`), and drives `html[lang]` and default `movie_info_language` fallback.

| Code | Language | Native label | Default locale | TV V3 ID | Movie V3 ID | Dictionary |
| --- | --- | --- | --- | --- | --- | --- |
| `en` | English | English | `en-US` | 1 | 1 | Base / fallback |
| `is` | Icelandic | Íslenska | `is-IS` | 9 | 9 | `frontend/src/lib/is.json` (full native UI + canonical V3) |
| `da` | Danish | Dansk | `da-DK` | 6 | 6 | `frontend/src/lib/locales/da.json` |
| `nb` | Norwegian Bokmål | Norsk bokmål | `nb-NO` | 15 | 15 | `frontend/src/lib/locales/nb.json` |
| `sv` | Swedish | Svenska | `sv-SE` | 14 | 14 | `frontend/src/lib/locales/sv.json` |
| `fi` | Finnish | Suomi | `fi-FI` | 16 | 16 | `frontend/src/lib/locales/fi.json` |
| `de` | German | Deutsch | `de-DE` | 4 | 4 | `frontend/src/lib/locales/de.json` |
| `es` | Spanish | Español | `es-ES` | 3 | 3 | `frontend/src/lib/locales/es.json` |
| `fr` | French | Français | `fr-FR` | 2 | 2 | `frontend/src/lib/locales/fr.json` |
| `it` | Italian | Italiano | `it-IT` | 5 | 5 | `frontend/src/lib/locales/it.json` |
| `nl` | Dutch | Nederlands | `nl-NL` | 7 | 7 | `frontend/src/lib/locales/nl.json` |
| `pl` | Polish | Polski | `pl-PL` | 12 | 12 | `frontend/src/lib/locales/pl.json` |
| `pt-br` | Portuguese (Brazil) | Português (Brasil) | `pt-BR` | 33 | 30 | `frontend/src/lib/locales/pt-br.json` |
| `ja` | Japanese | 日本語 | `ja-JP` | 8 | 8 | `frontend/src/lib/locales/ja.json` |
| `ko` | Korean | 한국어 | `ko-KR` | 21 | 21 | `frontend/src/lib/locales/ko.json` |
| `zh-cn` | Chinese (Simplified) | 中文（简体） | `zh-CN` | 10 | 10 | `frontend/src/lib/locales/zh-cn.json` |

### Fallback and scope boundary

- **English fallback:** Both `frontend/src/lib/i18n.ts` (`translate`) and `src/localization.rs` (`v3_strings`) fall back to English for any untranslated key, blank entry, or unknown language code. Prototype property names (`toString`, `constructor`) never resolve from object prototypes.
- **Per-pack coverage:** Icelandic (`is.json`) translates the full native dictionary (`3,517` strings). The other 14 non-English packs translate `287` clean-room strings covering 100% of the canonical V3 catalog, primary navigation, Settings index and descriptions, UI settings and display controls, library columns, Calendar views/weekdays/statuses, and startup sign-in controls. Untranslated secondary screen text falls back to English.
- **Out of scope:** Upstream Sonarr/Radarr's 45-language Crowdin exports and 2,000–2,600 React-frontend-specific string catalogs are intentionally not mirrored.

## Canonical V3 localization catalog (`168` keys)

Both `/sonarr/api/v3/localization` (plus TV-only `/sonarr/api/v3/localization/{id}`) and `/radarr/api/v3/localization` guarantee the following **168 canonical PascalCase keys** (`CANONICAL_V3_KEYS` in `src/localization.rs`), translated in every non-English pack, plus additional short PascalCase keys derived from the native dictionary with automatic English fallback:

- **Navigation and sections (44):** `Activity`, `AutoTagging`, `Backup`, `Blocklist`, `Calendar`, `Collections`, `Connect`, `CustomFormats`, `Cutoff`, `CutoffUnmet`, `Discover`, `DownloadClients`, `Events`, `General`, `Health`, `History`, `ImportExisting`, `ImportLists`, `Indexers`, `Library`, `Logs`, `MediaManagement`, `Metadata`, `Missing`, `Movies`, `Naming`, `Notifications`, `Profiles`, `Providers`, `Quality`, `Queue`, `RootFolders`, `Rss`, `Series`, `Settings`, `Statistics`, `Status`, `System`, `Tags`, `Tasks`, `Ui`, `UpdateLogs`, `Updates`, `Wanted`.
- **Actions and controls (35):** `Actions`, `Add`, `Apply`, `ApplyTags`, `Cancel`, `Clear`, `Close`, `Delete`, `Download`, `Edit`, `Export`, `Filter`, `Grab`, `Import`, `ManualImport`, `Monitor`, `Ok`, `Preview`, `Refresh`, `Remove`, `Rename`, `Rescan`, `Reset`, `Restore`, `Save`, `Scan`, `Search`, `SelectAll`, `Sort`, `Sync`, `Test`, `TestAll`, `Unmonitor`, `Update`, `View`.
- **Shared domain, metadata, policy and display fields (59):** `All`, `Audio`, `Certification`, `DateAdded`, `DelayProfiles`, `DeleteFiles`, `Details`, `DiskSpace`, `Enabled`, `Exclusions`, `Files`, `Filters`, `Folder`, `Genres`, `Host`, `InteractiveImport`, `InteractiveSearch`, `Language`, `Languages`, `Locale`, `LogFiles`, `MediaInfo`, `Monitored`, `Name`, `No`, `None`, `Overview`, `Path`, `Pending`, `Posters`, `Priority`, `Progress`, `Protocol`, `QualityDefinitions`, `QualityProfile`, `QualityProfiles`, `Rating`, `Ratings`, `RecycleBin`, `Release`, `ReleaseGroup`, `ReleaseProfiles`, `Releases`, `RemotePathMappings`, `Retention`, `RootFolder`, `Runtime`, `Size`, `Source`, `Subtitles`, `Table`, `Tag`, `Theme`, `TimeZone`, `Title`, `Unmonitored`, `Upgrade`, `Year`, `Yes`.
- **TV domain terms (13):** `AddSeries`, `AirDate`, `Episode`, `EpisodeFile`, `Episodes`, `Network`, `NextAiring`, `PreviousAiring`, `Season`, `SeasonPass`, `Seasons`, `SeriesType`, `Specials`.
- **Movie domain terms (17):** `AddMovie`, `AlternateTitles`, `Available`, `Cast`, `Collection`, `Crew`, `DigitalRelease`, `Edition`, `HasFile`, `InCinemas`, `MinimumAvailability`, `Movie`, `MovieFile`, `OriginalTitle`, `PhysicalRelease`, `ReleaseDate`, `Studio`.

## Verification

Reproducible checks executed and passed on PR [#929](https://github.com/Raudbjorn/hrrdarr/pull/929) at commit `828f3e7b` (local Rust/frontend/Playwright suites) and merge commit `98a5dba4` ([CI run 53280946399](https://github.com/Raudbjorn/hrrdarr/actions/runs/53280946399): `Rust format, locked build and whitespace`, `Rust (library_suite)`, `Rust (misc)` / `v3_contract`, `Frontend check, test and build`, and `Release browser journeys` all green):

- Rust unit invariants: `cargo test --locked --lib localization`, `cargo test --locked --lib library::display`, and `cargo test --locked --lib metadata::description::tests::norwegian_bokmal_reconciles_with_no_for_titles_and_plots`
- Native UI settings & V3 language IDs: `cargo test --locked --test library_suite display`
- V3 `/sonarr` and `/radarr` localization contracts: `cargo test --locked --test v3_contract localization`
- Frontend contract, unit, fallback, interpolation and SSR tests: `npm --prefix frontend run check && npm --prefix frontend test && npm --prefix frontend run build`
- Connected Playwright + `axe-core` WCAG 2.2 AA browser journey: `node frontend/tests/run-ui-fixture.mjs display`
