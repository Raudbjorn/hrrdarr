# Deprecated TV language-profile disposition

The [December scope override](parity-ledger.md#december-scope-override) requires a Sonarr V3 compatibility facade, not an active native configuration entity. Keep plain language fields and lists for native matching. Do not add a persistent LanguageProfile table or native CRUD API.

## Source evidence

At the historical Sonarr pin `76c684e097f16ac216e6213845e5cac372774995`:

- `src/Sonarr.Api.V3/Profiles/Languages/LanguageProfileController.cs:12–80` marks the controller obsolete. List and detail return the fixed ID 1 “Deprecated” English placeholder; POST and PUT return Accepted with the supplied resource; DELETE does nothing. These mutations do not persist a policy or change matching behavior.
- `src/Sonarr.Api.V3/Profiles/Languages/LanguageProfileSchemaController.cs:13–37` is also obsolete and returns the same fixed placeholder.
- `src/NzbDrone.Core/Datastore/Migration/175_language_profiles_to_custom_formats.cs:11–34` changes file/history/blocklist language storage to lists and deletes the series/import-list LanguageProfileId columns and LanguageProfiles table.
- `src/NzbDrone.Core/CustomFormats/Specifications/LanguageSpecification.cs` is the active language-condition surface. It is separate from those compatibility controllers.

These paths refer to the pinned reference tree retained locally under `.do-not-commit/Sonarr`; they are requirements evidence, not implementation copied into hrrdarr. Radarr `c90668a520664ad0c91812cfee57c41928ad2148` has no corresponding separate TV profile entity.

## Native behavior and remaining scope

[Issue #133](https://github.com/Raudbjorn/hrrdarr/issues/133) tracks the TV [V3 contract](parity-ledger.md#december-client-contract-crosswalk) under `api.057`. [Issue #113](https://github.com/Raudbjorn/hrrdarr/issues/113) tracks native language matching. Verify the same release decision before and after a compatibility write.

Accepted native source at `adc86ba` already represents language as scoped values and evidence: `src/languages.rs`, `src/metadata.rs` (original_language), `src/custom_formats.rs:382` (language schema), and `src/custom_formats/matching.rs:318` (language/except-language/original-language matching). `frontend/src/lib/CustomFormatPanel.svelte` exposes native custom-format conditions, including Except language. Existing file language evidence is read in `src/custom_formats/matching.rs:589–620`. None depends on a LanguageProfile entity.

The two controllers at Sonarr `5c6c271fdabaf3f6dda17511672f1f2ad7596ec5` still expose the fixed ID 1, English cutoff and compatibility writes. Test list, detail, schema, accepted create and update echoes, and inert deletion separately under `/sonarr/api/v3/languageprofile` (`api.043`). These do not configure native matching or Radarr quality-profile languages. Parser, custom-format, cutoff, provider, snapshot and lookup behavior remain separate requirements.

## Not claimed

Source-based disposition, not a runtime test result. No new endpoint, schema, language semantics, dependencies or migration is introduced. No claim of complete language/CF parity, historical pre-migration profile conversion, V3 compatibility or a slice gate.
