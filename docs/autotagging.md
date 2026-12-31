# AutoTagging (api.002)

Per-domain rules that add tags to library items from stored catalog facts. TV and movie rules are separate
(`/api/v1/tv/autotagging`, `/api/v1/movies/autotagging`); a rule can only reference tags of its own domain.

## API

| Route | Behavior |
| --- | --- |
| `GET /api/v1/{tv,movies}/autotagging` | All rules of the domain (at most 256), ordered by name. |
| `POST` | Create. 201 with the stored rule. Duplicate names in a domain are 409. |
| `GET/PUT/DELETE /{id}` | Read, replace the whole rule, delete (204). Another domain's id is 404. |
| `GET /reapply` | Read the rules, revision, library count and highest included ID together. |
| `POST /reapply` | Apply a confirmed revision to the next 25 items, in ascending ID order. |
| `GET /schema` | Implementations and fields available for the domain, for editors. |

A rule is `{name, remove_tags_automatically, tag_ids[1..64], specifications[1..64]}`. A specification is
`{name, negate, required, condition}` where `condition` is a tagged object such as
`{"implementation":"genre","values":["Drama"]}`.

Implementations. Both domains: `genre`, `year`, `runtime`, `root_folder`, `original_language`, `quality_profile`,
`status`, `monitored`, `tag` (tag ids). TV only: `network`, `original_country`, `series_type`. Movies only: `keyword`, `studio`, `certification`,
`minimum_availability`, `collection` (TMDB collection ids). Text matches are case-insensitive; `root_folder`
matches the longest configured root folder that contains the item path.

## Semantics

* Every `required` specification must match. For each type of optional specification, at least one
  must match. For example, two optional genres and one optional network require either genre and
  the network. A rule needs at least one specification.
* A `tag` condition reads the tags an item had before the rules ran, so one rule does not see what another
  adds in the same run. A tag that a condition tests counts as used and cannot be deleted.
* `negate` flips a known fact. An unknown fact (NULL, not yet fetched) never matches, even when negated.
* Matching rules add their tags. When `remove_tags_automatically` is set, a rule that does not match removes its
  own tags, unless another matching rule adds the same tag. Other tags are never touched.
* Application runs inside the writing transaction on library add (manual and metadata lookup), on metadata
  refresh (both commands and direct refresh) and on library updates (`PUT` single, bulk and editor). A request
  that itself assigns tags is respected for that request and not re-tagged.
* Automatic assignments are not recorded as user edits. Tags referenced by a rule (or by a collection) cannot be
  deleted (409 `tag_in_use`); `GET /tags/detail` lists `auto_tagging_ids` and `collection_ids`.

Storage: migration `0066_autotagging_rules.sql` (rules, tag links with restrictive tag FK, ordered
specifications with validated JSON conditions) and `0221_autotagging_tested_tags.sql` (tags that conditions test). Facts come from migration 0045 columns and library settings.

## V3 names

`/{sonarr,radarr}/api/v3/autotagging` uses the upstream names and fields: `GenreSpecification` with `value`,
`StatusSpecification` with a numeric `status`, `MonitoredSpecification` without fields. A native condition with
several values where upstream allows one is sent as an array, which is also accepted. A native "not monitored"
is sent as a negated `MonitoredSpecification`. Conditions upstream does not have (`runtime` for TV, `certification`,
`minimum_availability`, `collection`) follow the same pattern. The native names are only used by the native API.

## Settings form

Quality profile, original language, collection, tag and root folder conditions are chosen from the lists this
server has; the API still stores IDs (TMDb IDs for collections) and the root folder path. If a list cannot
be read, the form says so, offers Retry and keeps the values already chosen. A saved value that no longer
exists is shown as `Unavailable: …` and can be kept, cleared or chosen again. Country codes are checked
before saving, with the number of the specification that is wrong. Status, availability and series type
codes are shown as words.

## Reapplying rules

After reviewing the preview, send its `revision` and `through_id` with `after_id` set to zero.
Use the returned `next_after_id` until it is null. Each batch reports `examined` and `changed`.
Each batch commits separately. A change to the rules invalidates the revision with HTTP 409.
A stopped run leaves earlier batches in place. Item facts and tags are read when each batch runs.
New items above the preview boundary are excluded. Review a fresh preview before resuming after edits.

Migration `0113_movie_certification.sql` adds a nullable movie certification. A supplied scalar rating
matches case-insensitively. Missing ratings remain unknown, and an omitted rating on refresh preserves
the previous value. No country-specific rating is inferred from the release year or title.

## Not claimed

* `collection` conditions only match movies with a stored collection membership; a movie without one has an unknown
  collection fact (so even a negated collection condition does not match it).
* Saving a rule alone does not retroactively change assignments. Reapplication is explicit.
* No snapshot (Sonarr/Radarr backup) import of AutoTagging rules.
* A rule whose application would push an item past 200 tags makes that write fail (400) instead of truncating.
* Tag application was exercised against mock metadata and an owned fixture only; no live services.
