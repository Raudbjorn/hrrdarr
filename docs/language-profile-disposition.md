# Deprecated TV language-profile disposition

The [December scope override](parity-ledger.md#december-scope-override) requires a Sonarr V3 compatibility facade. Keep plain language fields and lists for native matching. Do not add a persistent LanguageProfile table or native CRUD API.

## Source evidence

At the historical Sonarr pin `76c684e097f16ac216e6213845e5cac372774995`:

- `src/Sonarr.Api.V3/Profiles/Languages/LanguageProfileController.cs:12–80` marks the controller obsolete. List and detail return the fixed ID 1 “Deprecated” English placeholder; POST and PUT return Accepted with the supplied resource; DELETE does nothing. These mutations do not persist a policy or change matching behavior.
- `src/Sonarr.Api.V3/Profiles/Languages/LanguageProfileSchemaController.cs:13–37` is also obsolete and returns the same fixed placeholder.
- `src/NzbDrone.Core/Datastore/Migration/175_language_profiles_to_custom_formats.cs:11–34` changes file/history/blocklist language storage to lists and deletes the series/import-list LanguageProfileId columns and LanguageProfiles table.
- `src/NzbDrone.Core/CustomFormats/Specifications/LanguageSpecification.cs` is the active language-condition surface. It is separate from those compatibility controllers.

These paths refer to the pinned reference tree retained locally under `.do-not-commit/Sonarr`; they are requirements evidence, not implementation copied into hrrdarr. Radarr `c90668a520664ad0c91812cfee57c41928ad2148` has no corresponding separate TV profile entity.

## Native behavior and remaining scope

Accepted native source at `adc86ba` already represents language as scoped values and evidence: `src/languages.rs`, `src/metadata.rs` (original_language), `src/custom_formats.rs:382` (language schema), and `src/custom_formats/matching.rs:318` (language/except-language/original-language matching). `frontend/src/lib/CustomFormatPanel.svelte` exposes native custom-format conditions, including Except language. Existing file language evidence is read in `src/custom_formats/matching.rs:589–620`. None depends on a LanguageProfile entity.

The two controllers at Sonarr `5c6c271fdabaf3f6dda17511672f1f2ad7596ec5` still expose the fixed ID 1, English cutoff and compatibility writes. [The V3 adapter](../src/compat_v3/config.rs) implements this contract under `/sonarr/api/v3/languageprofile` (`api.043`, `api.057`). The [loopback tests](../tests/v3_contract/system/access.rs) exercise list, detail and schema, accepted create and update echoes, and deletion followed by a fresh read. They also check that the Radarr mount has no such resource.

## Not claimed

These fixtures cover the supported resource shape. They leave third-party client compatibility and historical profile conversion open. No profile data is persisted, and the adapter leaves native matching, custom formats and movie profile languages unchanged.
