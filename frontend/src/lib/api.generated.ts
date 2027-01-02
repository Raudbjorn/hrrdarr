// Generated from the Rust HTTP DTOs by ts-rs. Do not edit.
// Regenerate: cargo run --locked --bin generate-api
// JSON i64/u64 remain numbers on the wire. Reject integers outside Number.isSafeInteger
// at the API boundary before using IDs, sizes or duration ticks; these types are not validators.
// URL-query properties are omittable scalars; nullability below describes JSON bodies/resources.

export type AccountChange = { current_password: string,
/**
 * Left out to keep the current username, which another tab may have changed.
 */
username?: string,
/**
 * Left out to keep the current password.
 */
new_password?: string, };

export type ApiErrorDetail = { code: string, message: string, };

export type ApiErrorEnvelope = { error: ApiErrorDetail, };

export type ApiPage<T> = { items: Array<T>, total: number, limit: number, offset: number, };

export type ApplicationKeyChange = { expected_revision: number, };

export type ApplicationKeyIssued = { application: KeyApplication, revision: number, key: string, };

export type ApplicationKeyList = { items: Array<ApplicationKeyStatus>, };

export type ApplicationKeyStatus = { application: KeyApplication, revision: number, configured: boolean, managed_by_environment: boolean, };

export type AuthLogin = { username: string, password: string,
/**
 * Stay signed in across restarts and for longer.
 */
keep?: boolean, };

export type AuthSetup = { setup_token: string, username: string, password: string, };

export type AuthStatus = { basic: boolean, oidc: boolean, configured: boolean, authenticated: boolean, session: boolean, username: string | null, csrf_token: string | null, };

export type AutoTag = { revision: string, id: number, media_type: MediaDomain, name: string, remove_tags_automatically: boolean, tag_ids: Array<number>, specifications: Array<AutoTagSpecification>, };

export type AutoTagCondition = { "implementation": "genre" } & AutoTagTextValues | { "implementation": "keyword" } & AutoTagTextValues | { "implementation": "network" } & AutoTagTextValues | { "implementation": "studio" } & AutoTagTextValues | { "implementation": "certification" } & AutoTagTextValues | { "implementation": "original_country" } & AutoTagTextValues | { "implementation": "year" } & AutoTagRange | { "implementation": "runtime" } & AutoTagRange | { "implementation": "root_folder" } & AutoTagRootFolder | { "implementation": "original_language" } & AutoTagIntegerValues | { "implementation": "quality_profile" } & AutoTagIntegerValues | { "implementation": "series_type" } & AutoTagTextValues | { "implementation": "status" } & AutoTagTextValues | { "implementation": "minimum_availability" } & AutoTagTextValues | { "implementation": "monitored" } & AutoTagFlag | { "implementation": "collection" } & AutoTagIntegerValues | { "implementation": "tag" } & AutoTagIntegerValues;

export type AutoTagFieldKind = "text_list" | "integer_list" | "integer" | "text" | "boolean" | "enum_list";

export type AutoTagFlag = { value: boolean, };

export type AutoTagInput = { name: string, remove_tags_automatically: boolean, tag_ids: Array<number>, specifications: Array<AutoTagSpecificationInput>, };

export type AutoTagIntegerValues = { values: Array<number>, };

export type AutoTagPreview = { rules: Array<AutoTag>, revision: string, through_id: number, total: number, };

export type AutoTagProgress = { examined: number, changed: number, next_after_id: number | null, };

export type AutoTagRange = { min?: number | null, max?: number | null, };

export type AutoTagReapply = { revision: string, through_id: number, after_id: number, };

export type AutoTagRootFolder = { path: string, };

export type AutoTagSchemaEntry = { implementation: string, label: string, fields: Array<AutoTagSchemaField>, };

export type AutoTagSchemaField = { name: string, label: string, kind: AutoTagFieldKind, required: boolean, options: Array<string>, };

export type AutoTagSpecification = { id: number, name: string, negate: boolean, required: boolean, condition: AutoTagCondition, };

export type AutoTagSpecificationInput = { name: string, negate: boolean, required: boolean, condition: AutoTagCondition, };

export type AutoTagTextValues = { values: Array<string>, };

export type AutoTagUpdate = { revision: string, name: string, remove_tags_automatically: boolean, tag_ids: Array<number>, specifications: Array<AutoTagSpecificationInput>, };

export type BackupCommand = { id: string, name: BackupCommandName, backup_type: BackupCommandType, status: CommandStatus, attempts: number, created_at: number, started_at: number | null, completed_at: number | null, error_code: string | null, backup_id: string | null, backup_name: string | null, size_bytes: number | null, pruned: number, };

export type BackupCommandInput = Record<symbol, never>;

export type BackupCommandName = "backup";

export type BackupCommandQuery = { limit?: number, offset?: number, };

export type BackupCommandType = "manual" | "scheduled";

export type BackupDetail = { backup: BackupFile, manifest: BackupManifest, };

export type BackupFile = { id: string, name: string, backup_type: BackupType, size_bytes: number, created_at: number, };

export type BackupManifest = { format: number, application: string, application_version: string, backup_type: BackupType, created_at: number, backend: string, sqlite_version: string, schema_version: number, migrations: Array<ManifestMigration>, files: Array<ManifestFile>, includes: Array<string>, excludes: Array<string>, secrets: ManifestSecrets, };

export type BackupQuery = { limit?: number, offset?: number, backup_type?: BackupType, };

export type BackupSettings = { revision: number, folder: string | null, effective_folder: string | null, interval_days: number, retention_days: number, next_backup_at: number | null, };

export type BackupSettingsUpdate = { revision: number, folder: string | null, interval_days: number, retention_days: number, };

export type BackupType = "scheduled" | "manual" | "update";

export type BlocklistClearCommand = { id: string, name: BlocklistClearName, target: BlocklistClearTarget, priority: CommandPriority, status: CommandStatus, attempts: number, next_attempt_at: number, created_at: number, started_at: number | null, completed_at: number | null, error_code: string | null, records_removed: number, };

export type BlocklistClearInput = { target: BlocklistClearTarget, priority: CommandPriority, };

export type BlocklistClearName = "clear_blocklist";

export type BlocklistClearTarget = { media_type: MediaDomain, };

export type BlocklistEntry = { id: BlocklistIdentity, origin: BlocklistOrigin, target: BlocklistTarget, occurred_at: string, published_at: string | null, source_title: string, protocol: BlocklistProtocol | null, size_bytes: number | null, quality: FileQuality | null, languages: Array<number> | null, library_title: string, episode_titles: Array<string>, language_names: Array<string>, custom_formats: Array<string> | null,
/**
 * Only for downloads that failed here.
 */
failure: BlocklistFailure | null, };

export type BlocklistFailure = {
/**
 * The user marked it, rather than the download client reporting it.
 */
manual: boolean, scope: BlocklistScope, indexer: string | null, };

export type BlocklistFailureIdentity = { receipt_id: string, };

export type BlocklistIdentity = BlocklistSnapshotIdentity | BlocklistFailureIdentity;

export type BlocklistOrigin = "source_snapshot" | "failed_download";

export type BlocklistProtocol = "unknown" | "usenet" | "torrent";

export type BlocklistQuery = { media_type?: MediaDomain, series_ids?: string, movie_ids?: string, protocols?: string, q?: string, sort?: BlocklistSort, sort_direction?: BlocklistSortDirection, limit?: number, offset?: number, };

export type BlocklistRemoval = { ids: Array<BlocklistIdentity>, };

export type BlocklistScope = "title" | "title_from_indexer" | "release";

export type BlocklistSnapshotIdentity = { application: SnapshotApplication, fingerprint: string, source_id: number, };

export type BlocklistSort = "date" | "source_title" | "quality" | "languages" | "size_bytes" | "published_at";

export type BlocklistSortDirection = "asc" | "desc";

export type BlocklistTarget = { "media_type": "tv", series_id: number, episode_ids: Array<number>, } | { "media_type": "movies", movie_id: number, };

export type CalendarDiagnostics = { invalid_dates: number, date_only_air_dates: number | null, };

export type CalendarFeedQuery = { past_days?: number, future_days?: number, all_day?: boolean, unmonitored?: boolean, tags?: string, specials?: boolean, premieres_only?: boolean, release_types?: string, };

export type CalendarPage<T> = { media_type: MediaDomain, start: string, end: string, first_date: string, end_date: string, include_unmonitored: boolean, include_specials: boolean, release_types: Array<MovieReleaseType>, tags: Array<number>, items: Array<T>, active_search_ids: Array<number>, queued_ids: Array<number>, total: number, limit: number, evaluated_at: number, diagnostics: CalendarDiagnostics, };

export type CalendarQuery = { start: string, end: string, unmonitored?: boolean, tags?: string, specials?: boolean, premieres_only?: boolean, release_types?: string, };

export type CalendarRuntimeSource = "series" | "episode";

export type CandidateOrigin = { "kind": "rss" } | { "kind": "search", command_id: string, result_id: string, mode: SearchMode, };

export type Capabilities = { max_limit: number, default_limit: number, search: SearchCapability, tv: SearchCapability, movies: SearchCapability, categories: Array<IndexerCategory>, };

export type CategoryDiscoveryError = { code: string, message: string, retry_after_seconds: number | null, };

export type CategoryDiscoveryInput = { media_type: MediaDomain, source: ProviderDraftSource | null, connection: IndexerConnection, };

export type CategoryDiscoveryResult = { source: ProviderDraftSource | null, media_type: MediaDomain, origin: CategoryOrigin, options: Array<CategoryOption>, discovery_error: CategoryDiscoveryError | null, };

export type CategoryOption = { id: number, parent_id: number | null, label: string, };

export type CategoryOrigin = "advertised" | "standard_fallback";

export type CleanupConfirmation = "whole_library" | "conflicting_policies" | "complete_wipe";

export type CleanupMode = "off" | "log" | "unmonitor" | "tag" | "remove_keep_files" | "remove_delete_files";

export type CleanupOwner = { id: number, external_id: number, title: string, path: string, files: Array<string>, file_effect: string, reason: string, };

export type CleanupPolicyInput = { policy: CleanupRequest, preview_token: string | null,
/**
 * Must include every confirmation the preview required. `complete_wipe` may be given in
 * advance by any acting policy.
 */
confirmations: Array<CleanupConfirmation>, };

export type CleanupPreview = { list_id: string, media_type: MediaDomain, revision: number, policy: CleanupRequest, owners: Array<CleanupOwner>, count: number, reason: string, preview_token: string | null, expires_at: number,
/**
 * Confirmations the consent request must carry besides the preview token.
 */
confirmations: Array<CleanupConfirmation>, };

export type CleanupRequest = { mode: CleanupMode, scope: CleanupScope, tag_id: number | null, };

export type CleanupScope = "attributed" | "whole_library";

export type CleanupStatus = { list_id: string, media_type: MediaDomain, revision: number, policy: CleanupRequest, generation: number, reason: string, last_effects: number,
/**
 * Confirmations recorded with the current grant.
 */
confirmations: Array<CleanupConfirmation>,
/**
 * File-deleting effects admitted for this list and not yet finished by the worker.
 */
pending_effects: number,
/**
 * Why this list's most recent file removal stopped, when it did not apply.
 */
blocked_reason: string | null, };

export type ClientAttempt = { ordinal: number, selection_round: number, client_id: string, client_name: string | null, client_revision: number, state: ClientAttemptState, error_code: string | null, created_at: number, updated_at: number, };

export type ClientAttemptState = "selected" | "prepared" | "dispatching" | "definitely_not_submitted" | "observed" | "unknown";

export type ClientControlAction = "pause" | "resume" | "remove_keep" | "remove_delete" | "mark_imported";

export type ClientControlInput = { target: RefreshTarget, provider_revision: number, command_id: string, action: ClientControlAction,
/**
 * Removing a download that is not imported: keep searches from taking its release again.
 */
blocklist?: boolean,
/**
 * Removing a download that is not imported: look for another release right away.
 */
search?: boolean, };

export type ClientControlResult = { action: ClientControlAction, status: ClientControlStatus, };

export type ClientControlStatus = "pending" | "confirmed" | "rejected" | "unknown";

export type ClientSelection = { "kind": "default", } | { "kind": "explicit", provider_id: string, provider_revision: number, };

export type ClientTest = { api_version: string, application_version: string, domains: Array<MediaDomain>, missing_categories: Array<string>, queueing_enabled: boolean, };

export type CollectionAssociation = { "state": "absent" } | { "state": "clear" } | { "state": "present", "value": CollectionRef };

export type CollectionBulkPatch = { ids: Array<number>, patch: CollectionPatch, };

export type CollectionFilter = "all" | "monitored" | "unmonitored" | "missing" | "complete" | "incomplete_policy";

export type CollectionMemberExclusion = {
/**
 * Import-list exclusion id; remove it with `DELETE /api/v1/importlist/exclusions/{id}`.
 */
list_exclusion_id: number | null,
/**
 * An exclusion imported from a Radarr snapshot. It has no edit API and is shown read-only.
 */
imported: boolean, };

export type CollectionMemberState = "downloaded" | "no_file" | "excluded" | "announced" | "available" | "unknown";

export type CollectionMonitoring = "movie_only" | "movie_and_collection" | "none";

export type CollectionMovie = { metadata_id: number, tmdb_id: number | null, title: string, year: number | null,
/**
 * Release state at the last collection refresh. Missing for older snapshots.
 */
release_status: string | null,
/**
 * Library movie id when the movie is in the library; null for catalog-only members.
 */
movie_id: number | null, monitored: boolean | null,
/**
 * Present when a collection added this movie with search-on-add enabled.
 */
search_request: CollectionSearchRequest | null, state: CollectionMemberState, has_file: boolean, exclusion: CollectionMemberExclusion | null,
/**
 * Facts below come from the latest collection graph; null when that graph did not supply them.
 */
original_title: string | null,
/**
 * Title in the movie information language, when the graph translated it.
 */
translated_title: string | null, overview: string | null,
/**
 * For the configured certification country.
 */
certification: string | null, ratings: Array<MovieRating>,
/**
 * Artwork route for the member poster; it may answer 404 until artwork is cached.
 */
poster: string | null, };

export type CollectionPatch = { monitored?: boolean, search_on_add?: boolean, quality_profile_id?: number | null, root_folder_id?: number | null, minimum_availability?: MinimumAvailability | null,
/**
 * Replaces the complete tag set applied to movies this collection adds.
 */
tag_ids?: Array<number>,
/**
 * One-shot bulk action: set monitoring on movies of this collection already in the library.
 */
monitor_movies?: boolean, };

export type CollectionProgress = { total: number, in_library: number,
/**
 * Library members that are monitored.
 */
monitored: number, downloaded: number, no_file: number, excluded: number, announced: number, available: number, unknown: number, };

export type CollectionQuery = { limit?: number, offset?: number, monitored?: boolean, filter?: CollectionFilter, sort?: CollectionSort, descending?: boolean, q?: string, };

export type CollectionRef = { tmdb_id: number, title: string, };

export type CollectionRefreshCommand = { collection_id: number | null, id: string, name: CollectionRefreshName, origin: CollectionRefreshOrigin, status: CommandStatus, attempts: number, created_at: number, started_at: number | null, completed_at: number | null, error_code: string | null, collections_checked: number, collections_failed: number, movies_added: number,
/**
 * Added movies whose collection requested search-on-add; each committed a durable search
 * intent together with the addition.
 */
searches_requested: number,
/**
 * Of those intents, how many still await admission or have an admitted search that has not
 * finished. Derived from durable intents and search commands; settles to zero.
 */
searches_pending: number, };

export type CollectionRefreshInput = { collection_id?: number, };

export type CollectionRefreshName = "refresh_collections";

export type CollectionRefreshOrigin = "manual" | "automatic";

export type CollectionRefreshQuery = { limit?: number, offset?: number, };

export type CollectionSearchRequest = { status: CollectionSearchStatus, skip_reason: CollectionSearchSkipReason | null,
/**
 * Last admission failure while pending, e.g. `no_search_indexer`, `command_history_full`
 * or `key_unavailable`; admission is retried at `next_attempt_at` (Unix seconds).
 */
error_code: string | null, next_attempt_at: number | null,
/**
 * Admitted searches that are still queued, running or waiting to retry.
 */
active_searches: number, };

export type CollectionSearchSkipReason = "not_monitored" | "excluded" | "metadata_unavailable";

export type CollectionSearchStatus = "pending" | "admitted" | "skipped";

export type CollectionSort = "title" | "movie_count" | "missing_count" | "monitored" | "last_sync";

export type ColonReplacement = "delete" | "dash" | "space_dash" | "space_dash_space" | "smart" | "custom";

export type Command = { id: string, name: CommandName, target: RefreshTarget, provider_revision: number, priority: CommandPriority, status: CommandStatus, attempts: number, next_attempt_at: number, created_at: number, started_at: number | null, completed_at: number | null, error_code: string | null, items_observed: number, origin: CommandOrigin, manual_bypass: boolean, suppression_reason: string | null, suppression_until: number | null, provider_name: string | null, };

export type CommandInput = { name: CommandInputName, target: RefreshTarget, provider_revision: number, priority: CommandPriority, };

export type CommandInputName = "refresh_downloads" | "check_for_finished_download";

export type CommandName = "refresh_downloads";

export type CommandOrigin = "legacy_unknown" | "automatic" | "manual";

export type CommandPriority = "normal" | "high";

export type CommandQuery = { media_type?: MediaDomain, status?: CommandStatus, limit?: number, offset?: number, };

export type CommandStatus = "queued" | "running" | "retry_wait" | "succeeded" | "failed" | "cancelled";

export type CompletedDownloadHandling = { media_type: MediaDomain, enabled: boolean, defined: boolean, revision: number, locally_edited: boolean, reconciliation_pending: boolean, reconciliation_reason: CompletedDownloadHandlingReconciliationReason | null, effective_scopes: number, observation_disabled_scopes: number, };

export type CompletedDownloadHandlingReconciliationReason = "pending" | "schedule_limit";

export type CompletedDownloadHandlingUpdate = { enabled: boolean, revision: number, };

export type ConsumerCatalog = { consumers: Array<ConsumerSetting>,
/**
 * Automatic write jobs in this domain: how many are queued, and the ones that failed.
 */
jobs: ConsumerJobs, };

export type ConsumerJobFailure = { owner_id: number, title: string, error: string, path?: string, attempts: number, updated_at: number, };

export type ConsumerJobs = { pending: number, failed: Array<ConsumerJobFailure>, };

export type ConsumerOptions = {
/**
 * Plex: write `.plexmatch`.
 */
plex_match_file?: boolean,
/**
 * Kodi TV: write `tvshow.nfo`.
 */
series_metadata?: boolean,
/**
 * Kodi TV: add the `<episodeguide>` element to `tvshow.nfo`.
 */
series_episode_guide?: boolean,
/**
 * Kodi TV: add the TheTVDB URL line to `tvshow.nfo`.
 */
series_url?: boolean,
/**
 * Kodi, WDTV, Roksbox TV: write an episode document per episode file.
 */
episode_metadata?: boolean,
/**
 * Kodi, WDTV, Roksbox TV: copy the series artwork.
 */
series_images?: boolean, season_images?: boolean, episode_images?: boolean,
/**
 * Kodi: include the remote still URL in the NFO independently of local image copies.
 */
episode_image_thumb?: boolean, movie_metadata_language?: number, certification_country?: string,
/**
 * Movie writers: write the movie document.
 */
movie_metadata?: boolean,
/**
 * Kodi movies: name the document `movie.nfo` instead of after the media file.
 */
movie_nfo?: boolean,
/**
 * Kodi movies: add the TMDb and IMDb URL lines.
 */
movie_url?: boolean,
/**
 * Kodi movies: add the collection (`<set>`).
 */
collection_name?: boolean,
/**
 * Kodi, WDTV, Roksbox movies: copy the movie artwork.
 */
movie_images?: boolean, };

export type ConsumerOutcome = { file_name: string, created: boolean, };

export type ConsumerPreview = { file_name: string, content: string, proof: string, unchanged: boolean, };

export type ConsumerRetried = { retried: number, };

export type ConsumerRetry = { owner_id?: number, };

export type ConsumerSetting = { implementation: string, enabled: boolean, episode_mappings: boolean,
/**
 * Every option this writer offers, resolved (stored value or the upstream default).
 */
options: ConsumerOptions, revision: number, };

export type ConsumerTarget = { episode_id?: number, use_movie_filename?: boolean, library_id: number, root_folder_id: number, revision: number, };

export type ConsumerUpdate = { enabled: boolean, episode_mappings: boolean,
/**
 * Options to change; absent keys keep their value. A key the writer does not offer is refused.
 */
options?: ConsumerOptions, revision: number, };

export type ConsumerWrite = { target: ConsumerTarget, proof: string, };

export type CreditDetails = { credit_tmdb_id: string, person_tmdb_id: number, person_name: string, department: string | null, job: string | null, character: string | null, order: number, kind: CreditKind, images: Array<CreditImage>, };

export type CreditImage = { cover_type: string, url: string, };

export type CreditKind = "cast" | "crew";

export type CustomFormat = { revision: string, id: number, media_type: MediaDomain, name: string, include_when_renaming: boolean, specifications: Array<CustomFormatSpecification>, };

export type CustomFormatBulkInput = { ids: Array<number>, include_when_renaming?: boolean | null, };

export type CustomFormatChoice = { value: number, label: string, };

export type CustomFormatCondition = { "kind": "release_title", pattern: string, } | { "kind": "release_group", pattern: string, } | { "kind": "edition", pattern: string, } | { "kind": "language", value: number, except_language: boolean, } | { "kind": "size", min_gib: number, max_gib: number, } | { "kind": "source", value: number, } | { "kind": "resolution", value: number, } | { "kind": "quality_modifier", value: number, } | { "kind": "indexer_flag", value: number, } | { "kind": "release_type", value: number, } | { "kind": "year", min: number, max: number, };

export type CustomFormatInput = { name: string, include_when_renaming: boolean, specifications: Array<CustomFormatSpecification>, };

export type CustomFormatPreset = { label: string, specification: CustomFormatSpecification, };

export type CustomFormatSchema = { version: number, media_type: MediaDomain, conditions: Array<CustomFormatCondition>, presets: { [key in string]: Array<CustomFormatPreset> }, choices: { [key in string]: Array<CustomFormatChoice> }, max_formats: number, max_specifications: number, regex: string, };

export type CustomFormatSpecification = { name: string, negate: boolean, required: boolean, condition: CustomFormatCondition, };

export type CustomFormatUpdate = { revision: string, name: string, include_when_renaming: boolean, specifications: Array<CustomFormatSpecification>, };

export type DateStyle = "short" | "medium" | "long" | "full";

export type DelayProfile = { id: number, media_type: MediaDomain, is_global: boolean, position: number, tag_ids: Array<number>, settings: DelaySettings, };

export type DelayProfileCatalog = { revision: number,
/**
 * Whether the fallback was ever saved or imported. Until then its defaults are in effect.
 */
configured: boolean, availability_delay_days: number | null, profiles: Array<DelayProfile>, };

export type DelayProfileInput = { settings: DelayProfileSettings, tag_ids: Array<number>, };

export type DelayProfileReorder = { revision: number, ids: Array<number>, };

export type DelayProfileSettings = { torrent_delay_minutes: number, usenet_delay_minutes: number, enable_torrent: boolean, enable_usenet: boolean, preferred_protocol: DelayProtocol, bypass_if_highest_quality: boolean, bypass_if_above_custom_format_score: boolean, minimum_custom_format_score: number, };

export type DelayProfileWrite = { revision: number, profile: DelayProfileInput, };

export type DelayProtocol = "usenet" | "torrent";

export type DelaySettings = { "semantics": "legacy_age_only", torrent_delay_minutes: number | null, usenet_delay_minutes: number | null, } | { "semantics": "profile" } & DelayProfileSettings;

export type DeletionEventType = "file_deleted";

export type DeletionReason = "manual" | "upgrade";

export type Direction = "remote_to_local" | "local_to_remote";

export type DiscoveryBatch = { "action": "add", movies: Array<DiscoverySelection>,
/**
 * Feed revision the selection was made from.
 */
revision: number, root_folder_id: number, quality_profile_id: number, minimum_availability: MinimumAvailability, monitored: boolean, tags?: Array<number>,
/**
 * Queue one background search per movie added by this batch. Requires `monitored`.
 */
search_on_add?: boolean, } | { "action": "exclude", movies: Array<DiscoverySelection>, revision: number, };

export type DiscoveryFeed = { revision: number, refreshed_at: number | null, trending_at: number | null, popular_at: number | null, recommendations_at: number | null,
/**
 * No snapshot, or the last refresh is older than a day.
 */
stale: boolean,
/**
 * The queued or running refresh, if any.
 */
refresh: DiscoveryRefreshCommand | null, };

export type DiscoveryMovie = { tmdb_id: number, title: string, year: number | null, imdb_id: string | null, folder: string,
/**
 * False when only a list knows the movie: `folder` then follows the list's title and year, and
 * adding the movie names it from the catalog.
 */
folder_final: boolean, list_count: number,
/**
 * Remote sources that currently offer this movie, from the feed snapshot.
 */
trending: boolean, popular: boolean, recommended: boolean,
/**
 * Library movies that recommended it when the feed was refreshed.
 */
recommended_by: number, overview?: string, runtime?: number, in_cinemas?: string, status?: string, certification?: string, studio?: string, genres?: Array<string>, rating?: number, popularity?: number, };

export type DiscoveryPage = { items: Array<DiscoveryMovie>, total: number, limit: number, offset: number, feed: DiscoveryFeed, };

export type DiscoveryQuery = { q?: string, sort?: DiscoverySort, descending?: boolean, offset?: number, limit?: number,
/**
 * Source filters; each defaults to true. A candidate appears when any selected source
 * offers it.
 */
lists?: boolean, trending?: boolean, popular?: boolean, recommended?: boolean, min_year?: number, max_year?: number, min_rating?: number, min_runtime?: number, max_runtime?: number, status?: string, genre?: string, certification?: string,
/**
 * The feed revision of the first page. A later page of a different revision is refused so a
 * refresh cannot silently shift rows between pages.
 */
revision?: number, };

export type DiscoveryRefreshCommand = { id: string, name: DiscoveryRefreshName, origin: DiscoveryRefreshOrigin, status: CommandStatus, attempts: number, created_at: number, started_at: number | null, completed_at: number | null, error_code: string | null,
/**
 * Candidates each source supplied in this run; null when the source failed or was skipped.
 */
trending: number | null, popular: number | null, recommendations: number | null, };

export type DiscoveryRefreshInput = Record<symbol, never>;

export type DiscoveryRefreshName = "refresh_discovery";

export type DiscoveryRefreshOrigin = "manual" | "automatic";

export type DiscoveryRefreshQuery = { limit?: number, offset?: number, };

export type DiscoveryResult = { added: Array<number>, excluded: Array<number>,
/**
 * Added movies that received a durable search-on-add intent in the same commit.
 */
searches: Array<number>, };

export type DiscoverySelection = { tmdb_id: number, title: string, year: number | null, };

export type DiscoverySort = "title" | "newest" | "lists" | "rank" | "popularity" | "rating" | "in_cinemas" | "runtime";

export type Disposition = "accept" | "reject" | "delay";

export type DownloadContentLayout = "default" | "original" | "subfolder";

export type DownloadDiagnostic = "error" | "missing_files" | "stalled" | "metadata" | "dht_disabled" | "unknown_state" | "verifying" | "repairing" | "extracting" | "moving" | "post_processing" | "disk_full";

export type DownloadFailure = { receipt_id: string, failed_at: number, manual: boolean, provider_revision: number, snapshot_command_id: string | null, recovery_action: string | null, recovery_at: number | null, target: MediaTarget, target_name: TargetName | null, title: string, blocklisted: boolean,
/**
 * Searches may take this release again.
 */
allowed: boolean,
/**
 * The client stopped listing the job. Nothing says that it failed.
 */
vanished: boolean,
/**
 * Its file was imported by hand or by a folder scan.
 */
imported: boolean, replacement: string, command_id: string | null, };

export type DownloadFailurePolicy = { provider_revision: number, revision: number | null, blocklist: boolean, retry: boolean, };

export type DownloadFile = { index: number, name: string, size_bytes: number, progress: number, priority: number, };

export type DownloadFiles = { domain: MediaDomain, hash: string, files: Array<DownloadFile>, };

export type DownloadFilesQuery = { domain: MediaDomain, hash: string, };

export type DownloadInitialState = "started" | "stopped" | "forced";

export type DownloadItem = { hash: string, domain: MediaDomain, name: string, category: string, status: DownloadStatus, diagnostic: DownloadDiagnostic | null,
/**
 * The client's own reason for a failure or warning, when it gives one.
 */
message?: string, progress: number, size_bytes: number, remaining_bytes: number | null, download_bytes_per_second: number, upload_bytes_per_second: number, eta_seconds: number | null, ratio: number, seeding_seconds: number | null, completed: boolean, };

export type DownloadPage = { domain: MediaDomain, offset: number, limit: number, next_offset: number | null, items: Array<DownloadItem>, };

export type DownloadProcessing = { receipt_id: string, target: ReleaseTarget, target_name: TargetName | null, provider_id: string, provider_revision: number, remote_id: string, policy_revision: number, status: ProcessingStatus, preflight_attempts: number, total_preflight_attempts: number, next_attempt_at: number, operation_id: string | null, import_phase: string | null, import_mode: ProcessingMode | null, resume_requested: boolean, retirement_state: string | null, recycle_state: string | null, recovery_bytes_retained: boolean, error_code: string | null, path_failure_code: string | null, recovery_required: boolean, reasons: Array<string>, import_anyway: boolean, imported_elsewhere: boolean, created_at: number, updated_at: number, scan_command_id: string | null, scan_reserved: boolean, };

export type DownloadQuery = { domain: MediaDomain, offset: number, limit: number, imported: boolean, };

export type DownloadScope = { category: string, imported_category: string | null, recent_priority: number, older_priority: number, initial_state?: DownloadInitialState, content_layout?: DownloadContentLayout, sequential_order?: boolean, first_last_first?: boolean, add_tags?: boolean, use_inactive_seeding_time?: boolean, tags?: Array<number>, };

export type DownloadStatus = "queued" | "downloading" | "paused" | "completed" | "failed" | "warning" | "stalled" | "unknown";

export type DownloadedScanChildQuery = { disposition?: ScanDisposition, limit?: number, offset?: number, };

export type DownloadedScanCommand = { id: string, media_type: MediaDomain, path: string, mode: ScanMode, priority: CommandPriority, tracked: ScanTracked | null, tracking: ScanTracking, status: CommandStatus, phase: ScanPhase, outcome: ScanOutcome | null, error_code: string | null,
/**
 * The download that held a title when `scan_target_held_by_download` ended the scan.
 */
held_by: TargetHolder | null, attempts: number, run_generation: number, cancel_requested: boolean, inventory_revision: number, source: ScanSource | null, next_attempt_at: number, created_at: number, started_at: number | null, completed_at: number | null, counts: ScanCounts, receipt_id: string | null, predecessor_operation_id: string | null, coverage: ScanCoverage, cleanup: ScanCleanup, supersedes_command_id: string | null, successor_command_id: string | null, successor_allowed: boolean, };

export type DownloadedScanInput = { id: string, path: string, mode: ScanMode, priority: CommandPriority, tracked?: ScanTracked, supersedes_command_id?: string, };

export type DownloadedScanQuery = { status?: CommandStatus, limit?: number, offset?: number, };

export type DuplicateRoute = { method: string, path: string, count: number, };

export type Episode = { id: number, series_id: number, season: number, number: number, title: string, monitored: boolean, episode_file_id: number | null, has_file: boolean, file_path: string | null, quality_name: string | null, tvdb_id: number | null, air_date: string | null, air_date_utc: string | null, last_search_time: string | null, runtime: number | null, finale_type: string | null, overview: string | null, absolute_episode_number: number | null, scene_absolute_episode_number: number | null, scene_episode_number: number | null, scene_season_number: number | null, unverified_scene_numbering: boolean | null, aired_after_season_number?: number, aired_before_season_number?: number, aired_before_episode_number?: number, series?: EpisodeSeriesProjection, episode_file?: EpisodeFileProjection, images?: Array<EpisodeCover> | null, };

export type EpisodeCover = { coverType: EpisodeCoverType, url?: string | null, remoteUrl?: string | null, };

export type EpisodeCoverType = "unknown" | "poster" | "banner" | "fanart" | "screenshot" | "headshot" | "clearlogo";

export type EpisodeDetails = { tvdb_id: number, season: number, number: number, title: string, air_date: string | null, air_date_utc: string | null, absolute_episode_number: number | null, runtime: number | null, overview: string | null, finale_type: string | null, aired_after_season_number: number | null, aired_before_season_number: number | null, aired_before_episode_number: number | null, };

export type EpisodeFileProjection = { id: number, series_id: number, path: string, };

export type EpisodeIncludes = { include_series?: boolean, include_episode_file?: boolean, include_images?: boolean, };

export type EpisodeMonitor = { monitored: boolean, };

export type EpisodeMonitorMany = { episode_ids: Array<number>, monitored: boolean, };

export type EpisodeMonitoringPreset = "all" | "none" | "future" | "recent" | "missing" | "existing" | "pilot" | "first_season" | "last_season" | "monitor_specials" | "unmonitor_specials";

export type EpisodeName = { season: number, number: number, title: string | null, };

export type EpisodeQuery = { series_id?: number, season?: number, descending?: boolean, episode_ids?: string, episode_file_id?: number, offset?: number, limit?: number, include_series?: boolean, include_episode_file?: boolean, include_images?: boolean, };

export type EpisodeSeriesProjection = { runtime: number | null, id: number, tvdb_id: number | null, title: string, year: number | null, path: string, poster: string | null, monitored: boolean, };

export type EpisodeTitleRequired = "always" | "bulk_season_releases" | "never";

export type EvaluatedRelease = { metadata: ReleaseMetadata, decision: ReleaseDecision, };

export type EventPage = { items: Array<SystemEvent>, total: number, offset: number, limit: number, through: number, };

export type EventQuery = { search?: string, scope?: string, level?: string, offset?: number, limit?: number, ascending?: boolean, };

export type ExtendedManualImportRequest = { quality_id?: number, languages?: Array<number>, episode_ids?: Array<number>, replace?: boolean, release_group?: string, indexer_flags?: number, release_type?: number, download_id?: string, target: MediaTarget, source: string, mode: Mode, destination: string, };

export type ExternalRemoval = { target: RefreshTarget, provider_revision: number, command_id: string, hash: string, action: ClientControlAction, };

export type ExtraFile = { kind: ExtraFileKind, relative_path: string, extension: string, language_tags: Array<string>, size: number | null, };

export type ExtraFileKind = "subtitle" | "metadata" | "other";

export type ExtraFileList = { media_type: MediaDomain, owner_id: number, file_id: number, items: Array<ExtraFile>, };

export type FailureRecoveryAction = "retry" | "release";

export type FailureRecoveryInput = { receipt: MarkFailedInput, action: FailureRecoveryAction, };

export type FeedDomainTest = { media_type: MediaDomain, parsed: number, rejected: number, below_minimum_seeders: number, detected_size_element_name?: string, detected_seeders_in_description?: boolean, };

export type FeedScope = { enable_rss?: boolean, download_client_id?: string | null, minimum_seeders?: number | null, allow_zero_size?: boolean, parse_seeders_in_description?: boolean, size_element_name?: string | null, required_flags?: Array<number>, multi_languages?: Array<number>, fail_downloads?: Array<number>, reject_blocklisted_hashes?: boolean, reject_blocked_extensions?: boolean, };

export type FeedTest = { domains: Array<FeedDomainTest>, };

export type FileBulk = { files: Array<FileUpdate>, };

export type FileBulkDeleteInput = { file_ids: Array<number>, mode: FileDeletionMode, };

export type FileDeleteInput = { mode: FileDeletionMode, };

export type FileDeletion = { id: string, media_type: MediaDomain, file_id: number, path: string, effect: FileDeletionEffect, recycle_path: string | null, targets: Array<MediaTarget>, };

export type FileDeletionBatch = { batch_id: string, deletions: Array<FileDeletion>, };

export type FileDeletionEffect = "recycled" | "deleted" | "already_missing";

export type FileDeletionMode = "recycle" | "permanent";

export type FileEditor = { file_ids: Array<number>, quality?: FileQualityInput | null, languages?: Array<number> | null, release_group?: string | null, edition?: string | null, indexer_flags?: number | null, release_type?: number | null, scene_name?: string | null, release_hash?: string | null, };

export type FilePatch = { quality?: FileQualityInput | null, languages?: Array<number> | null, release_group?: string | null, edition?: string | null, indexer_flags?: number | null, release_type?: number | null, scene_name?: string | null, release_hash?: string | null, };

export type FileQuality = { quality_id: number, revision: FileRevision | null, };

export type FileQualityInput = { quality_id: number, revision?: FileRevision | null, };

export type FileQuery = { series_id?: number, movie_ids?: string, file_ids?: string, offset?: number, limit?: number, };

export type FileResource = TvFileResource | MovieFileResource;

export type FileRevision = { version: number, real: number, is_repack: boolean, };

export type FileUpdate = { id: number, quality?: FileQualityInput | null, languages?: Array<number> | null, release_group?: string | null, edition?: string | null, indexer_flags?: number | null, release_type?: number | null, scene_name?: string | null, release_hash?: string | null, };

export type FilesystemContents = { path: string, parent: string | null, directories: Array<FilesystemEntry>, files: Array<FilesystemEntry>, };

export type FilesystemEntry = { type: FilesystemKind, name: string, path: string, extension: string | null, size: number | null, last_modified: string | null, };

export type FilesystemKind = "file" | "folder";

export type FilesystemLookup = { path?: string, include_files?: boolean, allow_folders_without_trailing_slashes?: boolean, };

export type FilesystemMediaFile = { path: string, relative_path: string, name: string, };

export type FilesystemMediaFiles = { path: string, media_type: MediaDomain, files: Array<FilesystemMediaFile>, };

export type FilesystemMediaQuery = { path: string, media_type: MediaDomain, };

export type FilesystemPath = { require_directory?: boolean, path: string, };

export type FilesystemType = { type: FilesystemKind, };

export type FolderRenamePreview = { media_type: MediaDomain, naming_revision: number, folder_format: string | null, ids: Array<number>, unchanged_count: number, items: Array<FolderRenamePreviewItem>, };

export type FolderRenamePreviewItem = { series_id: number | null, movie_id: number | null, existing_path: string, new_path: string | null, status: RenameStatus, reasons: Array<RenameReason>, };

export type FolderTest = { read_only: boolean, grace_seconds: number, domains: Array<MediaDomain>, };

export type HeaderColor = "default" | "blue" | "slate" | "purple" | "green" | "amber" | "red";

export type HealthAdmission = { "outcome": "queued", command_id: string, requested_scope: HealthScope, selection: Array<HealthSelectionToken>, pending: boolean, } | { "outcome": "coalesced_queued", command_id: string, requested_scope: HealthScope, selection: Array<HealthSelectionToken>, pending: boolean, } | { "outcome": "pending", active_command_id: string, requested_scope: HealthScope, selection: Array<HealthSelectionToken>, pending: boolean, };

export type HealthCheckState = { identity: HealthIdentity, startup: boolean, scheduled: boolean, generation: number, observed_generation: number | null, checked_at: number | null, observed_epoch: string | null, evaluation: HealthEvaluation, last_error: string | null, pending_reasons: number, due_at: number | null, };

export type HealthCommand = { id: string, scope: HealthScope, priority: CommandPriority, status: CommandStatus, attempts: number, next_attempt_at: number, created_at: number, started_at: number | null, completed_at: number | null, error_code: string | null, epoch: string, is_grace: boolean, members: Array<HealthMember>, };

export type HealthCommandInput = { scope: HealthScope, priority: CommandPriority, };

export type HealthCoverage = { registered_only: boolean, identities: Array<HealthIdentity>, };

export type HealthEvaluation = "never_run" | "current" | "pending" | "running" | "stale" | "failed";

export type HealthIdentity = { scope: HealthScope, check_key: string, };

export type HealthIssue = { identity: HealthIdentity, severity: HealthSeverity, reason: string, message: string, wiki_url: string, compatibility_type: string, };

export type HealthLifecycle = { epoch: string, started_at: number, grace_due_at: number, grace_phase: string, next_scheduled_at: number, schedule_error: string | null, last_batch_completed_at: number | null, };

export type HealthMember = { identity: HealthIdentity, admitted_generation: number, captured_generation: number | null, captured_reasons: number | null, captured_due_at: number | null, };

export type HealthScope = "tv" | "movies" | "system" | "all";

export type HealthSelectionToken = { identity: HealthIdentity, generation: number, };

export type HealthSeverity = "ok" | "notice" | "warning" | "error";

export type HealthSnapshot = { checks: Array<HealthCheckState>, issues: Array<HealthIssue>, total: number, limit: number, offset: number, lifecycle: HealthLifecycle, active_command: HealthCommand | null, pending_keys: Array<HealthSelectionToken>, summary: HealthSummary, coverage: HealthCoverage, };

export type HealthSummary = { total: number, current: number, never_run: number, stale: number, failed: number, non_ok: number, };

export type HealthTransition = { sequence: number, event_id: string, epoch: string, command_id: string, kind: string, in_grace: boolean, created_at: number, issue: HealthIssue, };

export type HealthTransitions = { oldest_retained_sequence: number | null, latest_sequence: number | null, next_cursor: number, gap: boolean, items: Array<HealthTransition>, };

export type HistoricalFile = { media_type: MediaDomain, id: number, };

export type HistoryEventType = "file_imported";

export type HistoryOrigin = "native_import" | "native_deletion" | "native_grab" | "native_failure" | "native_rename" | "native_ignored" | "native_blocked" | "source_snapshot";

export type HistoryQuery = { media_type?: MediaDomain, episode_id?: number, movie_id?: number, series_id?: number, season?: number, from?: string, to?: string, origin?: HistoryOrigin, source_event?: SourceHistoryEventType, quality_id?: number, language_id?: number, oldest_first?: boolean, limit?: number, offset?: number, };

export type HistoryReleaseFacts = { quality: string | null, languages: Array<string> | null, custom_formats: Array<string> | null, release_group: string | null, };

export type HostApplyMode = "process_restart";

export type HostAuthMethod = "none" | "forms" | "basic" | "oidc" | "external";

export type HostAuthRequired = "enabled" | "disabled_for_local_addresses";

export type HostAuthentication = "none" | "forms" | "external";

export type HostCapabilities = { persisted_edits: boolean, tls: boolean, url_base: boolean, trusted_forwarding: boolean, };

export type HostMutability = "deployment";

export type HostOidcStatus = { configured: boolean, issuer: string | null, origin: string | null, client_id: string | null, subject_configured: boolean, secret_configured: boolean, };

export type HostPreferences = { revision: number, stored: HostValues, effective: HostValues, active: HostValues, sources: HostSources, restart_required: boolean, };

export type HostSettingSource = "default" | "environment" | "stored";

export type HostSettings = { authentication: HostAuthentication, auth_method?: HostAuthMethod, auth_required?: HostAuthRequired, oidc?: HostOidcStatus, configured_bind: string, bound_address: string, bind_source: HostSettingSource, allowed_hosts: Array<string>, allowed_hosts_source: HostSettingSource, filtering_enabled: boolean, trusted_networks: Array<string>, trusted_networks_source: HostSettingSource, forwarding_enabled: boolean, mutability: HostMutability, apply_mode: HostApplyMode, capabilities: HostCapabilities, };

export type HostSources = { bind: HostSettingSource, allowed_hosts: HostSettingSource, trusted_networks: HostSettingSource, url_base: HostSettingSource, proxy: HostSettingSource, tls: HostSettingSource, certificate_validation: HostSettingSource, log_level: HostSettingSource, update_channel: HostSettingSource, instance_name: HostSettingSource, authentication_method: HostSettingSource, authentication_required: HostSettingSource, oidc_issuer: HostSettingSource, oidc_origin: HostSettingSource, oidc_client_id: HostSettingSource, oidc_subject: HostSettingSource, proxy_username: HostSettingSource, proxy_bypass_filter: HostSettingSource, proxy_bypass_local_addresses: HostSettingSource, analytics_enabled: HostSettingSource, launch_browser: HostSettingSource, };

export type HostValues = { bind: string, allowed_hosts: string, trusted_networks: string, url_base: string, proxy: string, tls: string, certificate_validation: string, log_level: string, update_channel: string, instance_name: string, authentication_method: string, authentication_required: string, oidc_issuer: string, oidc_origin: string, oidc_client_id: string, oidc_subject: string, proxy_username: string, proxy_bypass_filter: string, proxy_bypass_local_addresses: string, analytics_enabled: string, launch_browser: string, };

export type HostWrite = { revision: number, stored: HostValues, };

export type ImportFileDate = "none" | "local_air_date" | "utc_air_date" | "cinemas" | "release";

export type ImportInput = ManualImportRequest | ExtendedManualImportRequest | ImportRequest;

export type ImportList = { id: string, name: string, implementation: string, media_type: MediaDomain, enabled: boolean, enable_automatic_add: boolean, search_on_add: boolean, monitor: ImportListMonitor, monitor_new_items: MonitorNewItems | null, tag_existing: ImportListTagExisting | null, quality_profile_id: number | null, root_folder_id: number | null, minimum_availability: MinimumAvailability | null, series_type: SeriesType | null, season_folder: boolean | null, interval_minutes: number, tag_ids: Array<number>, revision: number, settings: { [key in string]: ImportListSettingValue },
/**
 * Names of secrets that are configured; the values are never returned.
 */
secrets_configured: Array<string>, last_sync_at: number | null, last_success_at: number | null, last_error: string | null, created_at: number, updated_at: number, };

export type ImportListAuthorization = { list_id: string,
/**
 * `device`, `pin` or `redirect` (see the schema's `authorization`), otherwise null.
 */
method: string | null, state: ImportListAuthorizationState,
/**
 * Why a reconnect is required: `refresh_rejected`, `refresh_ambiguous`,
 * `refresh_interrupted` or `credentials_unreadable`.
 */
reason: string | null, connected_at: number | null, refreshed_at: number | null,
/**
 * Null for grants that do not expire (Plex, Simkl).
 */
expires_at: number | null,
/**
 * The token is refreshed by the first sync after this time; null when it is never refreshed.
 */
refresh_after: number | null, session: ImportListAuthorizationSession | null,
/**
 * Server clock (seconds) when this status was read, for countdowns independent of the client clock.
 */
server_time: number, };

export type ImportListAuthorizationSession = { status: ImportListAuthorizationSessionStatus,
/**
 * Code the user enters at `verification_url` (`device`), the PIN the sign-in page shows
 * (`pin`), or the placeholder `browser` (`redirect`: there is no code).
 */
user_code: string, verification_url: string,
/**
 * Seconds between polls the service asked for (raised after a slow-down answer).
 */
interval_seconds: number, expires_at: number,
/**
 * The server does not contact the service for this session before this time.
 */
next_poll_at: number,
/**
 * Failure class of a finished session, or the transient class of the last poll while pending.
 */
error_code: string | null, created_at: number, };

export type ImportListAuthorizationSessionStatus = "pending" | "approved" | "denied" | "expired" | "failed";

export type ImportListAuthorizationState = "none" | "connected" | "refreshing" | "reconnect_required";

export type ImportListBulkDelete = { lists: Array<ImportListRef>, };

export type ImportListBulkEdit = { lists: Array<ImportListRef>, enabled?: boolean, enable_automatic_add?: boolean, search_on_add?: boolean, monitor?: ImportListMonitor, quality_profile_id?: number, root_folder_id?: number,
/**
 * Movies only.
 */
minimum_availability?: MinimumAvailability,
/**
 * TV only.
 */
series_type?: SeriesType,
/**
 * TV only.
 */
season_folder?: boolean,
/**
 * TV only.
 */
tag_existing?: ImportListTagExisting, interval_minutes?: number, tags?: ImportListTagChange, };

export type ImportListCollection = { items: Array<ImportList>, };

export type ImportListDomainMinimum = { media_type: MediaDomain, minutes: number, };

export type ImportListExclusion = { id: number, media_type: MediaDomain, external_id: number, title: string, year: number | null, created_at: number, };

export type ImportListExclusionBulkDelete = { ids: Array<number>, };

export type ImportListExclusionInput = { media_type: MediaDomain,
/**
 * TVDB id for TV, TMDb id for movies.
 */
external_id: number, title: string, year?: number, };

export type ImportListExclusionPage = { items: Array<ImportListExclusion>, total: number, limit: number, offset: number, };

export type ImportListField = { name: string, label: string, kind: ImportListFieldKind, required: boolean,
/**
 * Secret fields are submitted through `secrets`, stored encrypted and never returned.
 */
secret: boolean, help: string, default: ImportListSettingValue | null, options: Array<string>, option_labels: { [key in string]: string },
/**
 * A select option can require a longer refresh interval than the provider default.
 */
option_minimum_minutes?: { [key in string]: number },
/**
 * Select options whose service closed. A saved list may keep one; a new one cannot choose it.
 */
discontinued_options: Array<string>, min: number | null, max: number | null, max_length: number | null, };

export type ImportListFieldKind = "text" | "url" | "number" | "boolean" | "select";

export type ImportListImplementation = { implementation: string, label: string, description: string, domains: Array<MediaDomain>, default_interval_minutes: number, min_interval_minutes: number,
/**
 * Domains whose minimum exceeds `min_interval_minutes`; empty for most implementations.
 */
domain_min_interval_minutes: Array<ImportListDomainMinimum>, fields: Array<ImportListField>,
/**
 * How a saved list connects to an account: `device` (enter a code on the service's site:
 * Trakt, Simkl), `pin` (sign in on a page that carries the code: plex.tv) or `redirect`
 * (approve, then the service redirects back: MyAnimeList); null without a grant flow.
 */
authorization: string | null,
/**
 * Developer-application registration guidance and environment-variable default status.
 */
oauth_setup?: ImportListOAuthSetupGuide,
/**
 * Why the service can no longer be read. A saved list stays, but no new one can be added.
 */
discontinued: string | null, };

export type ImportListImplementationCollection = { items: Array<ImportListImplementation>, };

export type ImportListInput = { name: string, implementation: string, media_type: MediaDomain, enabled: boolean,
/**
 * Off: the list is fetched and its membership recorded, but nothing is added.
 */
enable_automatic_add: boolean, search_on_add: boolean, monitor: ImportListMonitor, monitor_new_items?: MonitorNewItems,
/**
 * TV only; defaults to `none`.
 */
tag_existing?: ImportListTagExisting, quality_profile_id?: number, root_folder_id?: number,
/**
 * Movies only.
 */
minimum_availability?: MinimumAvailability,
/**
 * TV only; defaults to standard.
 */
series_type?: SeriesType,
/**
 * TV only; defaults to true.
 */
season_folder?: boolean,
/**
 * Minutes between scheduled syncs; defaults to the implementation default.
 */
interval_minutes?: number, tag_ids: Array<number>, settings: { [key in string]: ImportListSettingValue },
/**
 * On update an absent key keeps the stored value and `null` clears it.
 */
secrets: { [key in string]: string | null },
/**
 * Required on update; must equal the stored revision.
 */
revision?: number, };

export type ImportListItem = { key: string, title: string, year: number | null, tvdb_id: number | null, tmdb_id: number | null, imdb_id: string | null,
/**
 * pending, added, existing, excluded, unresolved or failed.
 */
state: string, error_code: string | null, library_id: number | null,
/**
 * pending (until every chunk is queued) or admitted; admission queues durable commands, not
 * a claim of search success.
 */
search_status: string | null, search_error_code: string | null,
/**
 * pending (nothing queued yet), partial (some chunks queued, more remain), admitted (all
 * queued) or blocked (waiting for a key or indexer configuration; see `search_error_code`).
 * Waiting for command capacity is pending or partial, never blocked.
 */
search_progress: string | null,
/**
 * Monitored targets when the capture was fixed (episodes for TV, the movie for movies); null
 * for requests not yet captured or admitted before progress was recorded.
 */
search_targets_total: number | null,
/**
 * Targets whose searches are queued so far; null when `search_targets_total` is null.
 */
search_targets_admitted: number | null,
/**
 * Search commands queued so far; null when `search_targets_total` is null.
 */
search_commands_admitted: number | null, };

export type ImportListItemPage = { items: Array<ImportListItem>, total: number, limit: number, offset: number, };

export type ImportListMonitor = "all" | "none" | "first_season" | "last_season" | "future" | "recent" | "missing" | "existing" | "pilot" | "monitor_specials" | "unmonitor_specials" | "movie_and_collection";

export type ImportListOAuthSetupGuide = { provider: string, registration_url: string, env_vars: Array<string>, env_configured: boolean, instructions: string, };

export type ImportListRef = { id: string, revision: number, };

export type ImportListRun = { id: string, list_id: string, media_type: MediaDomain,
/**
 * `manual` (Sync now) or `scheduled`.
 */
origin: string, status: ImportListRunStatus,
/**
 * The membership snapshot was fetched; later claims resume from it without refetching.
 */
fetched: boolean, attempts: number, items_fetched: number, added: number, existing: number, excluded: number, unresolved: number, failed: number,
/**
 * Items of the snapshot still waiting to be processed.
 */
pending: number, error_code: string | null, created_at: number, started_at: number | null, completed_at: number | null,
/**
 * Consecutive reclaims after the claiming process stopped mid-pass, since the run last made
 * persisted progress. At the engine bound the run fails with `interrupted` and can be resumed.
 */
interruptions: number, };

export type ImportListRunCollection = { items: Array<ImportListRun>, };

export type ImportListRunStatus = "queued" | "running" | "succeeded" | "failed";

export type ImportListSettingValue = boolean | number | string;

export type ImportListSyncAll = { runs: Array<ImportListRun>,
/**
 * Lists skipped because they are disabled or already have an active run.
 */
skipped: number, };

export type ImportListTagChange = { mode: ImportListTagMode, ids: Array<number>, };

export type ImportListTagExisting = "none" | "add" | "sync";

export type ImportListTagMode = "add" | "remove" | "replace";

export type ImportListTestInput = {
/**
 * A saved list whose stored secrets fill any secret not supplied in the draft.
 */
existing_id?: string, draft: ImportListInput, };

export type ImportListTestResult = { ok: boolean,
/**
 * Items the provider returned (the test fetches the same way a sync does, without adding).
 */
item_count: number | null,
/**
 * Stable machine class; never contains remote bodies, URLs or secrets.
 */
error: string | null, };

export type ImportPolicy = { media_type: MediaDomain, revision: number, skip_free_space_check_when_importing: boolean, minimum_free_space_mib: number, download_client_working_folders: string,
/**
 * Torrents are hardlinked into the library when the filesystem allows it, not copied.
 */
use_hardlinks: boolean,
/**
 * Subtitles and other files beside a video are imported with it.
 */
import_extra_files: boolean,
/**
 * Lower-case extensions without dots, separated by commas.
 */
extra_file_extensions: string,
/**
 * Apply POSIX chmod/chown permissions on Linux imports.
 */
set_permissions_linux: boolean,
/**
 * Octal directory permission mode (e.g. `"755"`, `"0775"`). File mode drops execute/special bits.
 */
chmod_folder: string,
/**
 * Optional POSIX group name or numeric GID for `chown`.
 */
chown_group: string | null,
/**
 * Optional file mtime rewriting target (`none`, air date for TV, cinemas/release for movies).
 */
file_date: ImportFileDate, unmonitor_deleted_files: boolean, media_management: MediaManagement, };

export type ImportPolicyFullUpdate = { revision: number, skip_free_space_check_when_importing: boolean, minimum_free_space_mib: number, download_client_working_folders: string, use_hardlinks: boolean, import_extra_files: boolean, extra_file_extensions: string, set_permissions_linux?: boolean, chmod_folder?: string, chown_group?: string | null, file_date?: ImportFileDate, unmonitor_deleted_files?: boolean, media_management?: MediaManagement, };

export type ImportPolicyUpdate = { revision: number, skip_free_space_check_when_importing: boolean, minimum_free_space_mib: number, download_client_working_folders: string, use_hardlinks: boolean, import_extra_files: boolean, extra_file_extensions: string, };

export type ImportRequest = { episode_id: number, source: string, mode: string, destination: string, };

export type IndexerCategory = { id: number, parent_id: number | null, };

export type IndexerConnection = { implementation: IndexerImplementation, endpoint: string, credentials?: ProviderCredentials | null, };

export type IndexerContinuation = { query_index: number, offset: number, };

export type IndexerImplementation = "torznab" | "newznab";

export type IndexerItemWarning = { index: number, code: IndexerItemWarningCode, };

export type IndexerItemWarningCode = "invalid_item";

export type IndexerOptions = { revision: number, minimum_age_minutes: number, retention_days: number, maximum_size_mib: number, prefer_indexer_flags: boolean, allow_hardcoded_subs: boolean, whitelisted_hardcoded_subs: string, };

export type IndexerPage = { warnings: Array<IndexerItemWarning>, query_index: number, query_count: number, next_query: IndexerContinuation | null, media_type: MediaDomain, items: Array<ReleaseMetadata>, offset: number, limit: number, total: number | null, next_offset: number | null, };

export type IndexerParameter = { name: string, value: string, };

export type IndexerSearch = { "kind": "rss", media_type: MediaDomain, offset?: number, query_index?: number, limit?: number, } | { "kind": "tv", title: string, aliases?: Array<string>, tvdb_id?: number | null, tvmaze_id?: number | null, rage_id?: number | null, imdb_id?: string | null, tmdb_id?: number | null, numbering: TvNumbering, search_mode?: TvSearchMode, offset?: number, query_index?: number, limit?: number, } | { "kind": "movie", title: string, aliases?: Array<string>, year?: number | null, imdb_id?: string | null, tmdb_id?: number | null, offset?: number, query_index?: number, limit?: number, };

export type IndexerTest = { capabilities: Capabilities, domains: Array<MediaDomain>, };

export type InstallationState = "pending" | "failed" | "restored" | "installed";

export type InterfaceLanguage = "en" | "is" | "da" | "nb" | "sv" | "fi" | "de" | "es" | "fr" | "it" | "nl" | "pl" | "pt-br" | "ja" | "ko" | "zh-cn";

export type KeyApplication = "native" | "sonarr" | "radarr";

export type LabelClientTest = { client_version: string, domains: Array<MediaDomain>, warnings: Array<LabelTestWarning>, };

export type LabelTestWarning = "label_not_created";

export type LegacyAction = "roll_forward" | "settle_restored";

export type LegacyEpisode = { id: number, series_id: number, season: number, number: number, title: string, file_path: string | null, };

export type LegacyError = { error: string, };

export type LegacyLayout = "at_source" | "moved" | "partial" | "conflict" | "unreadable" | "unknown";

export type LegacyQuery = { media_type?: MediaDomain, limit?: number, offset?: number, };

export type LegacyRecoveryInput = {
/**
 * Required, no default: a dry run lists the effects, `false` is the explicit opt-in.
 */
dry_run: boolean, item_ids: Array<number>, };

export type LegacyRecoveryReport = { dry_run: boolean, items: Array<LegacyRenameItem>, };

export type LegacyRefusal = "not_legacy" | "journal_invalid" | "owner_missing" | "database_path_changed" | "owner_busy" | "unsettled_journal" | "counter_inconsistent" | "layout_conflict" | "layout_unreadable";

export type LegacyRenameItem = { item_id: number, command_id: string,
/**
 * `owner_id` is a series ID for `tv` and a movie ID for `movies`; never interchangeable.
 */
media_type: MediaDomain, owner_id: number, kind: RenameEventKind, file_id: number | null, old_path: string, new_path: string, device: number | null, inode: number | null, sidecars: Array<LegacySidecar>, layout: LegacyLayout, layout_error: string | null,
/**
 * The owning command's current `items_failed`.
 */
command_items_failed: number,
/**
 * Present only when the item may be admitted.
 */
action: LegacyAction | null, refusal: LegacyRefusal | null,
/**
 * Change this transition makes to the command's `items_failed`.
 */
items_failed_delta: number,
/**
 * Set only by an executed (non-dry-run) request that committed the transition.
 */
reopened: boolean, };

export type LegacySeries = { id: number, title: string, year: number | null, path: string, poster: string | null, };

export type LegacySidecar = { old_path: string, new_path: string, device: number, inode: number, };

export type LibraryBreakdown = { id: number | null, name: string | null, titles: number, files: number, bytes: number | null, };

export type LibraryBulk = { items: Array<LibraryUpdate>, };

export type LibraryCreate = { title?: string | null, year?: number | null, tvdb_id?: number | null, tmdb_id?: number | null, imdb_id?: string | null, metadata_id?: number | null, path: string, settings?: LibraryPatch, };

export type LibraryDisplay = { language: InterfaceLanguage, movie_info_language?: string, movie_runtime_format?: MovieRuntimeFormat, locale: string, time_zone: string, date_style: DateStyle, first_day_of_week?: number, week_column_header?: WeekColumnHeader, show_relative_dates?: boolean, time_style: TimeStyle, theme: Theme, columns: Array<LibrarySort>, unmonitored: boolean, specials?: boolean, premieres_only?: boolean, all_day?: boolean, release_types?: Array<MovieReleaseType>, };

export type LibraryEditor = { ids: Array<number>, patch: LibraryPatch, };

export type LibraryFieldCondition = { field: LibrarySort, comparison: string, values: Array<string>, };

export type LibraryFilterCondition = { "operator": "field", "value": LibraryFieldCondition } | { "operator": "title_contains", "value": string } | { "operator": "title_equals", "value": string } | { "operator": "title_excludes", "value": string } | { "operator": "monitored", "value": boolean } | { "operator": "year", "value": number } | { "operator": "year_before", "value": number } | { "operator": "year_after", "value": number } | { "operator": "root_includes", "value": Array<string> } | { "operator": "root_excludes", "value": Array<string> } | { "operator": "profile_includes", "value": Array<number> } | { "operator": "profile_excludes", "value": Array<number> } | { "operator": "tag_includes", "value": Array<number> } | { "operator": "tag_excludes", "value": Array<number> } | { "operator": "type_includes", "value": Array<string> } | { "operator": "type_excludes", "value": Array<string> };

export type LibraryFilterDelete = { revision: string, };

export type LibraryFilterInput = { label: string, view?: string, revision: string | null, conditions: Array<LibraryFilterCondition>, };

export type LibraryFilterPreset = "all" | "monitored" | "unmonitored" | "continuing" | "ended" | "missing" | "cutoff" | "wanted" | "released" | "in_cinemas" | "announced";

export type LibraryItem = { columns?: { [key in string]: string | null }, collection_metadata_pending?: boolean, series_facts?: SeriesFacts, runtime: number | null, tag_ids: Array<number>, id: number, media_type: MediaDomain, metadata_id: number | null, title: string, translated_title?: string, year: number | null, tvdb_id: number | null, tmdb_id: number | null, tvmaze_id?: number, imdb_id: string | null, path: string, poster: string | null, overview?: string, fanart?: string, monitored: boolean, settings: LibrarySettings, statistics: LibraryStatistics, seasons?: Array<LibrarySeason>, season_revision?: string, is_available: boolean | null, };

export type LibraryLayout = "table" | "posters" | "overview";

export type LibraryPage = { items: Array<LibraryItem>, total: number, limit: number, offset: number, letter_offsets?: { [key in string]: number }, };

export type LibraryPatch = { episode_order?: string, season_type?: string, episode_monitor?: EpisodeMonitoringPreset | null, tags?: TagAssignment, monitored?: boolean, quality_profile_id?: number | null, series_type?: SeriesType | null, season_folder?: boolean | null, use_scene_numbering?: boolean | null, monitor_new_items?: MonitorNewItems | null, minimum_availability?: MinimumAvailability | null, seasons?: Array<LibrarySeasonInput> | null, };

export type LibraryPreferences = { default_domain: MediaDomain, theme?: Theme, language?: InterfaceLanguage, header_color?: HeaderColor, tv: LibraryView, movies: LibraryView, };

export type LibraryQuery = { limit?: number, offset?: number, ids?: string, include_seasons?: boolean, tvdb_id?: number, tmdb_id?: number, q?: string, preset?: LibraryFilterPreset, saved_filter?: number, filter_revision?: string, path?: string, sort?: LibrarySort, columns?: string, descending?: boolean, };

export type LibrarySavedFilter = { id: number, label: string, view: string, revision: string, criteria: Array<string>, conditions: Array<LibraryFilterCondition>, unsupported: string | null, };

export type LibrarySeason = { number: number, monitored: boolean, title?: string, statistics: LibraryStatistics, };

export type LibrarySeasonInput = { number: number, monitored: boolean, };

export type LibrarySettings = { episode_order: string | null, season_type?: string, dvd_available: boolean, quality_profile_id: number | null, profile_name: string | null, series_type: string | null, season_folder: boolean | null, use_scene_numbering: boolean | null, monitor_new_items: string | null, minimum_availability: string | null, added: string | null, };

export type LibrarySort = "title" | "year" | "added" | "profile" | "monitoring" | "files" | "status" | "path" | "size" | "genres" | "rating" | "certification" | "original_language" | "tags" | "release_groups" | "qualities" | "languages" | "missing" | "network" | "next_airing" | "previous_airing" | "seasons" | "latest_season" | "episodes" | "progress" | "average_size" | "studio" | "collection" | "in_cinemas" | "digital_release" | "physical_release" | "release_date" | "original_title" | "wanted" | "has_file" | "available" | "cutoff_unmet" | "tmdb_rating" | "imdb_rating" | "rotten_tomatoes_rating" | "trakt_rating";

export type LibraryStatistics = { total_episode_count: number | null, episode_count: number | null, episode_file_count: number | null, file_count: number, known_size_file_count: number, size_on_disk: number | null, season_count: number | null, };

export type LibraryTotals = { media_type: MediaDomain, titles: number, monitored: number, episodes: number | null, seasons: number | null, completed_seasons: number | null, completed_series: number | null, monitored_episodes: number | null, downloaded_episodes: number | null, missing_episodes: number | null, unaired_episodes: number | null, files: number, bytes: number | null, profiles: Array<LibraryBreakdown>, qualities: Array<LibraryBreakdown>, tags: Array<LibraryBreakdown>, statuses: Array<LibraryBreakdown>, series_types: Array<LibraryBreakdown>, roots: Array<LibraryBreakdown>, };

export type LibraryTotalsQuery = { preset?: LibraryFilterPreset, saved_filter?: number, filter_revision?: string, q?: string, };

export type LibraryUpdate = { id: number, patch: LibraryPatch, expected_season_revision?: string, };

export type LibraryView = { display?: LibraryDisplay, layout: LibraryLayout, limit: number, sort: LibrarySort, descending: boolean, filters: Array<string>, quality_profile_id?: number, root_folder_id?: number, };

export type ListedDownload = { download: DownloadItem, observed_at: number, };

export type LogCatalog = { filename: string, records: number, last_write: number | null, through: number, files: Array<LogFileEntry>, };

export type LogClear = { through: number, confirm: boolean, };

export type LogFileEntry = { filename: string, last_write: number, size_bytes: number, rotated: boolean, };

export type LookupResult = { media_type: MediaDomain, external_id: number, title: string, year: number | null, imdb_id: string | null,
/**
 * The start of the provider's overview, when the search document carries one.
 */
overview: string | null,
/**
 * Network for a series, studio for a movie.
 */
studio: string | null, status: string | null,
/**
 * Artwork route for the poster when the provider listed one; it may answer 404.
 */
poster: string | null,
/**
 * The library title that already has this identity.
 */
library_id: number | null, };

export type ManifestFile = { name: string, size: number, sha256: string, };

export type ManifestMigration = { version: number, name: string, checksum: string, };

export type ManifestSecrets = { encrypted_credentials: number, key_included: boolean, key_source: string, };

export type ManualImportBatchInput = { operation_ids: Array<string>, priority: CommandPriority, };

export type ManualImportCommand = { id: string, batch_id: string, operation_id: string, priority: CommandPriority, status: CommandStatus, attempts: number, next_attempt_at: number, created_at: number, started_at: number | null, completed_at: number | null, error_code: string | null, };

export type ManualImportCommandQuery = { batch_id?: string, status?: CommandStatus, limit?: number, offset?: number, };

export type ManualImportReconcileInput = { operation_ids: Array<string>, };

export type ManualImportReconciliation = { operation_id: string, operation: Operation | null, active_command: ManualImportCommand | null, };

export type ManualImportRequest = { quality_id?: number, languages?: Array<number>, target: MediaTarget, source: string, mode: Mode, destination: string, };

export type Mapping = { id: number, media_type: MediaDomain, host: string, remote_path: string, local_path: string, revision: number, };

export type MappingInput = { host: string, remote_path: string, local_path: string, };

export type MappingQuery = { limit?: number, offset?: number, };

export type MappingRevision = { revision: number, };

export type MappingUpdate = { revision: number, host: string, remote_path: string, local_path: string, };

export type MarkFailedInput = { receipt_id: string, provider_id: string, provider_revision: number, media_type: MediaDomain, target: MediaTarget, command_id: string, policy_revision: number | null, confirm: boolean, history_search?: boolean, };

export type MatchedCustomFormat = { id: number, name: string, score: number, };

export type MatchedEpisode = { id: number, season: number, number: number, };

export type MatchedMovie = { id: number, title: string, year: number | null, };

export type MatchedSeries = { id: number, title: string, };

export type MediaDomain = "tv" | "movies";

export type MediaInfo = { schema_revision: number | null, container_title?: string, video_title?: string, video_multi_view_count?: number, video_colour_primaries?: string, video_transfer_characteristics?: string, container_format: string | null, audio_bitrate: number | null, audio_channels: number | null, audio_codec: string | null, audio_languages: string | null, known_audio_languages?: Array<string>, audio_stream_count: number | null, video_bit_depth: number | null, video_bitrate: number | null, video_codec: string | null, video_fps: number | null, video_dynamic_range: string | null, video_dynamic_range_type: string | null, resolution: string | null, run_time: string | null, scan_type: string | null, subtitles: string | null, video_format: string | null, video_codec_id: string | null, video_profile: string | null, audio_format: string | null, audio_codec_id: string | null, audio_profile: string | null, audio_channel_count: number | null, audio_channel_positions: string | null, width: number | null, height: number | null, runtime_ticks: number | null, audio_streams: Array<MediaInfoAudioStream> | null, subtitle_streams: Array<MediaInfoSubtitleStream> | null, };

export type MediaInfoAudioStream = { title?: string, language: string | null, format: string | null, codec_id: string | null, profile: string | null, bitrate: number | null, channels: number | null, channel_positions: string | null, };

export type MediaInfoSubtitleStream = { title?: string, language: string | null, format: string | null, forced: boolean | null, hearing_impaired: boolean | null, };

export type MediaManagement = { create_empty_folders: boolean, delete_empty_folders: boolean, rescan_after_refresh: RescanAfterRefresh, enable_media_info: boolean, use_script_import: boolean, script_import_path: string, scope: MediaManagementScope, };

export type MediaManagementScope = { "media_type": "tv", episode_title_required: EpisodeTitleRequired, skip_free_space_check_when_grabbing: boolean, user_rejected_extensions: string, season_pack_upgrade: SeasonPackUpgrade, season_pack_upgrade_threshold: number, } | { "media_type": "movies", auto_rename_folders: boolean, };

export type MediaTarget = { "media_type": "episode", "id": number } | { "media_type": "movie", "id": number };

export type MembershipRemoval = { delete_files: boolean, ids?: Array<number>, mode?: FileDeletionMode, exclude?: boolean, owners?: Array<RemovalOwner>, };

export type MetadataCommand = { id: string, name: MetadataCommandName, target: MetadataRefreshTarget, external_id: number, priority: CommandPriority, status: CommandStatus, attempts: number, next_attempt_at: number, created_at: number, started_at: number | null, completed_at: number | null, error_code: string | null, records_updated: number, };

export type MetadataCommandInput = { target: MetadataRefreshTarget, priority: CommandPriority, };

export type MetadataCommandName = "refresh_series" | "refresh_movie";

export type MetadataCommandQuery = { media_type?: MediaDomain, series_id?: number, movie_id?: number, status?: CommandStatus, limit?: number, offset?: number, };

export type MetadataFallbackMode = "proxy_only" | "proxy_with_fallback" | "direct_only";

export type MetadataLookupQuery = { term: string, season_type?: string, };

export type MetadataOriginStatus = { tv_origin: string, movie_origin: string, xem_origin: string, sonarr_services_origin: string, fallback_mode: MetadataFallbackMode, tvdb_api_key_configured: boolean, tmdb_api_key_configured: boolean, };

export type MetadataRefreshSchedule = { media_type: MediaDomain, interval_seconds: number, next_run_at: number | null, run_id: string | null, started_at: number | null, completed_at: number | null, last_result: CommandStatus | null, refreshed: number, failed: number, skipped: number, };

export type MetadataRefreshTarget = { "media_type": "tv", series_id: number, } | { "media_type": "movies", movie_id: number, };

export type MinimumAvailability = "tba" | "announced" | "in_cinemas" | "released";

export type Mode = "copy" | "move" | "hardlink";

export type MonitorNewItems = "all" | "none";

export type MoveBatch = { id: string, media_type: MediaDomain, items: Array<MoveItem>, };

export type MoveConfirmation = { preview_id: string, confirm: boolean, };

export type MoveItem = { owner_id: number, source: string, destination: string, recovery: string | null, file_count: number, bytes: number, phase: string, error_code: string | null, };

export type MovePreview = { owner_ids: Array<number>, destination_root_id: number, apply_naming: boolean, folder_name?: string, };

export type MovieAlternativeTitle = { title: string, source_type: string, source_id: number, year: number | null, };

export type MovieCalendarEntry = { event_id: string, target: MediaTarget, metadata_id: number, title: string, overview: string | null, year: number | null, tmdb_id: number | null, imdb_id: string | null, release_type: MovieReleaseType, date: string, released_at: string, monitored: boolean, has_file: boolean, cutoff_unmet: boolean, status: string | null, studio: string | null, runtime_minutes: number | null, };

export type MovieCollection = { id: number, tmdb_id: number | null, title: string,
/**
 * Collection title in the movie information language, when the latest graph translated it.
 */
translated_title: string | null, overview: string | null, monitored: boolean, settings_revision: number | null, search_on_add: boolean, policy_complete: boolean, quality_profile_id: number | null, root_folder_id: number | null, root_folder_path: string | null, minimum_availability: string | null, tag_ids: Array<number>, last_info_sync: string | null, graph_complete: boolean, refresh_failed: boolean, movie_count: number, library_movie_count: number, missing_movie_count: number,
/**
 * Search-on-add intents this collection committed that are still awaiting admission or whose
 * admitted searches have not finished.
 */
searches_pending: number, progress: CollectionProgress,
/**
 * Artwork routes; they may answer 404 until artwork is cached.
 */
poster: string | null, fanart: string | null,
/**
 * Members are listed by the detail endpoint only; list responses carry an empty array.
 */
movies: Array<CollectionMovie>, };

export type MovieCredit = { id: number, metadata_id: number, credit_tmdb_id: string, person_tmdb_id: number, person_name: string, department: string | null, job: string | null, character: string | null, order: number, type: CreditKind, images: Array<CreditImage>,
/**
 * Artwork route for the person's headshot when the provider listed one; it may answer 404
 * until artwork is cached. Remote `images` remain provider references only.
 */
headshot: string | null, };

export type MovieCreditQuery = { limit?: number, offset?: number, movie_id?: number, metadata_id?: number, };

export type MovieDescription = { original_title: string | null, overview: string | null,
/**
 * Sorted by source; `Some([])` is an explicitly unrated movie.
 */
ratings: Array<MovieRating> | null,
/**
 * At most one title per language, sorted by language.
 */
translations: Array<TitleTranslation> | null, };

export type MovieDetails = { certification: string | null, studio: string | null, genres: Array<string> | null, keywords: Array<string> | null, tmdb_id: number, title: string, year: number | null, imdb_id: string | null, runtime: number | null, status: string | null, in_cinemas: string | null, digital_release: string | null, physical_release: string | null, secondary_year: number | null, original_language: number | null, website: string | null, youtube_trailer_id: string | null, popularity: number | null, alternative_titles: Array<string> | null, alternative_title_records?: Array<MovieAlternativeTitle>, credits: Array<CreditDetails> | null, collection: CollectionAssociation,
/**
 * Original title, overview, ratings and title translations; each group is sparse.
 */
description: MovieDescription, recommendations: Array<number> | null, };

export type MovieFacts = { movie_id: number, metadata_id: number, tmdb_id: number | null, title: string, original_title: string | null, original_language: string | null, collections: Array<[number, string]>, tags: Array<string>,
/**
 * Title in the movie information language, when the provider translated it.
 */
translated_title: string | null,
/**
 * Movie information language used for the title and overview.
 */
language: string, overview: string | null,
/**
 * For the configured certification country.
 */
certification: string | null, studio: string | null, runtime: number | null, status: string | null, in_cinemas: string | null, digital_release: string | null, physical_release: string | null, website?: string, youtube_trailer_id?: string, popularity?: number, genres: Array<string>,
/**
 * Sorted by source; empty when the provider supplied none or the movie was never refreshed.
 */
ratings: Array<MovieRating>,
/**
 * Artwork routes; they may answer 404 until artwork is cached.
 */
poster: string | null, fanart: string | null, };

export type MovieFileResource = { movie_id: number, edition: string | null, original_file_path: string | null, id: number, path: string, relative_path: string | null, quality: FileQuality | null, languages: Array<number> | null, size: number | null, date_added: string | null, release_group: string | null, indexer_flags: number | null, scene_name: string | null, release_hash?: string, media_info: MediaInfo | null, custom_formats: Array<number> | null, custom_format_score: number | null, quality_cutoff_not_met: boolean | null, };

export type MovieIndexerScope = { enable_rss?: boolean, enable_automatic_search?: boolean, enable_interactive_search?: boolean, download_client_id?: string | null, categories: Array<number>, remove_year?: boolean, minimum_seeders?: number | null, required_flags?: Array<number>, multi_languages?: Array<number>, fail_downloads?: Array<number>, reject_blocklisted_hashes?: boolean, };

export type MovieLookupAdd = { member_of?: number, search_on_add?: boolean, tmdb_id: number, path: string, root_folder_id?: number, create_folder?: boolean, settings?: LibraryPatch, monitor?: CollectionMonitoring, collection_expected_revision?: number | null, };

export type MovieNamingConfig = { revision: number, rename_enabled: boolean, replace_illegal_characters: boolean, colon_replacement: ColonReplacement, custom_colon_replacement: string | null, standard_movie_format: string | null, movie_folder_format: string | null,
/**
 * Present only when a saved format needs attention.
 */
format_problems?: Array<NamingFormatProblem>, };

export type MovieNamingExamples = { standard_movie_format: string | null, movie_folder_format: string | null, };

export type MovieNamingExamplesQuery = { rename_enabled?: boolean, replace_illegal_characters?: boolean, colon_replacement?: ColonReplacement, custom_colon_replacement?: string, standard_movie_format?: string, movie_folder_format?: string, };

export type MovieNamingUpdate = { revision: number, rename_enabled: boolean, replace_illegal_characters: boolean, colon_replacement: ColonReplacement, custom_colon_replacement: string | null, standard_movie_format: string | null, movie_folder_format: string | null, };

export type MovieNotificationScope = { triggers: MovieNotificationTriggers,
/**
 * Movie tag IDs. Empty means every movie; otherwise a movie must carry one of them.
 */
tag_ids: Array<number>, };

export type MovieNotificationTriggers = { on_grab: boolean, on_import: boolean, on_upgrade: boolean, on_rename: boolean, on_movie_added: boolean, on_movie_delete: boolean, on_movie_file_delete: boolean, on_movie_file_delete_for_upgrade: boolean, on_health_issue: boolean, include_health_warnings: boolean, on_health_restored: boolean, on_application_update: boolean, on_manual_interaction_required: boolean, };

export type MovieParseResult = { title: string, parsed: ParsedRelease | null, movie: MatchedMovie | null, languages: Array<string>, custom_formats: Array<MatchedCustomFormat>, custom_format_score: number, };

export type MovieRating = {
/**
 * Provider rating source in snake case, e.g. `tmdb`, `imdb`, `rotten_tomatoes`.
 */
source: string, value: number, votes: number,
/**
 * Provider rating scale, e.g. `user` or `critic`, when supplied.
 */
rating_type: string | null, };

export type MovieReleaseProfileInput = { name: string | null, enabled: boolean, required: Array<string>, ignored: Array<string>, tag_ids: Array<number>, indexers: Array<ReleaseProfileIndexer>, };

export type MovieReleaseType = "in_cinemas" | "digital" | "physical";

export type MovieRenamePreview = { naming_revision: number, rename_enabled: boolean, standard_movie_format: string | null, movie_ids: Array<number>, files_considered: number, unchanged_count: number, unavailable_count: number, items: Array<MovieRenamePreviewItem>, };

export type MovieRenamePreviewItem = { movie_id: number, movie_file_id: number, existing_path: string | null, new_path: string | null, status: MovieRenamePreviewStatus, reasons: Array<MovieRenamePreviewReason>, };

export type MovieRenamePreviewReason = "invalid_path" | "missing_extension" | "invalid_file_facts" | "naming_render_failed";

export type MovieRenamePreviewStatus = "change" | "unavailable";

export type MovieRuntimeFormat = "hours_minutes" | "minutes";

export type MovieWantedItem = { target: MediaTarget, metadata_id: number, title: string, year: number | null, tmdb_id: number | null, imdb_id: string | null, monitored: boolean, status: string | null, minimum_availability: MinimumAvailability | null, in_cinemas: string | null, digital_release: string | null, physical_release: string | null, availability: WantedMovieAvailability, last_search_time: string | null, last_search_source: WantedLastSearchSource | null, profile_id: number | null, file: WantedFile | null, cutoff: WantedCutoff | null,
/**
 * The download that holds this title. Searches leave it out until that is imported or fails.
 */
held_by: TargetHolder | null, };

export type MultiEpisodeExampleStatus = "rendered" | "preserved" | "needs_policy" | "invalid";

export type MultiEpisodeNamingExample = { field: string, contiguous: boolean, episodes: Array<number>, status: MultiEpisodeExampleStatus, filename: string | null, reason: string | null, };

export type NamedHistoryEvent = {
/**
 * Null when the target is no longer in the library.
 */
target_name: TargetName | null, release_facts: HistoryReleaseFacts, } & ({ "origin": "native_import" } & NativeHistoryEvent | { "origin": "source_snapshot" } & SourceHistoryEvent | { "origin": "native_deletion" } & NativeDeletionEvent | { "origin": "native_grab" } & NativeReceiptEvent | { "origin": "native_failure" } & NativeReceiptEvent | { "origin": "native_blocked" } & NativeBlockedEvent | { "origin": "native_rename" } & NativeRenameEvent | { "origin": "native_ignored" } & NativeIgnoredEvent);

export type NamingErrorDetail = { code: string, message: string, };

export type NamingErrorEnvelope = { error: NamingErrorDetail, };

export type NamingFormatProblem = { field: string, message: string, };

export type NativeBlockedEvent = { blocked_at: string, error_code: string, reasons: Array<string>, receipt_id: string, client_id: string, client_revision: number, target: MediaTarget, hash: string, title: string, command_id: string | null, policy_revision: number | null, observed_at: string, failed_at: string | null, can_mark_failed: boolean,
/**
 * The client stopped listing the job. Nothing says that it failed.
 */
vanished: boolean,
/**
 * The client never confirmed the grab, and the user released the title.
 */
released: boolean,
/**
 * Null once the indexer or client has been deleted.
 */
indexer: string | null, client: string | null, };

export type NativeDeletionEvent = { id: string, deletion_id: string, event_type: DeletionEventType, reason: DeletionReason, target: MediaTarget, file: HistoricalFile, path: string, recycle_path: string | null, deleted_at: string, };

export type NativeHistoryEvent = { id: string, event_type: HistoryEventType, target: MediaTarget, file: HistoricalFile, source: string, destination: string, size_bytes: number,
/**
 * Null for a hardlink, whose contents an import does not read.
 */
sha256: string | null, imported_at: string,
/**
 * The user chose to import the file although the profile refused it.
 */
import_anyway: boolean, };

export type NativeIgnoredEvent = { version: number, id: number, target: MediaTarget, title: string, occurred_at: string, receipt_id: string, download_id: string, release_title: string, reason: string, };

export type NativeReceiptEvent = { receipt_id: string, client_id: string, client_revision: number, target: MediaTarget, hash: string, title: string, command_id: string | null, policy_revision: number | null, observed_at: string, failed_at: string | null, can_mark_failed: boolean,
/**
 * The client stopped listing the job. Nothing says that it failed.
 */
vanished: boolean,
/**
 * The client never confirmed the grab, and the user released the title.
 */
released: boolean,
/**
 * Null once the indexer or client has been deleted.
 */
indexer: string | null, client: string | null, };

export type NativeRenameEvent = { version: number, id: number, target: MediaTarget, title: string, occurred_at: string, old_path: string, new_path: string, folder: boolean, };

export type Notification = { id: string, name: string, implementation: string, enabled: boolean, revision: number, settings: { [key in string]: NotificationSettingValue },
/**
 * Names of secrets that are configured; the values are never returned.
 */
secrets_configured: Array<string>, tv: TvNotificationScope | null, movies: MovieNotificationScope | null,
/**
 * Account authorization state; null for implementations without an authorization flow.
 * The full status is served by `/api/v1/notifications/{id}/authorization`.
 */
authorization: NotificationAuthorizationState | null, script_warning: string | null,
/**
 * Pending deliveries on disabled or unlisted rows, populated by the list endpoint.
 */
held_count: number | null, oldest_held_at: number | null, created_at: number, updated_at: number, };

export type NotificationAuthorization = { notification_id: string,
/**
 * `device` (Trakt) or `redirect` (X) for implementations with an authorization flow,
 * otherwise null.
 */
method: string | null, state: NotificationAuthorizationState,
/**
 * Why a reconnect is required: `refresh_rejected`, `refresh_ambiguous`,
 * `refresh_interrupted` or `credentials_unreadable`.
 */
reason: string | null, connected_at: number | null, refreshed_at: number | null, expires_at: number | null,
/**
 * The token is refreshed by the first delivery or test after this time.
 */
refresh_after: number | null, session: NotificationAuthorizationSession | null,
/**
 * Server clock (seconds) when this status was read, for countdowns independent of the client clock.
 */
server_time: number, };

export type NotificationAuthorizationSession = { status: NotificationAuthorizationSessionStatus,
/**
 * Code the user enters at `verification_url`.
 */
user_code: string, verification_url: string,
/**
 * Seconds between polls the service asked for (raised after a slow-down answer).
 */
interval_seconds: number, expires_at: number,
/**
 * The server does not contact the service for this session before this time.
 */
next_poll_at: number,
/**
 * Failure class of a finished session, or the transient class of the last poll while pending.
 */
error_code: string | null, created_at: number, };

export type NotificationAuthorizationSessionStatus = "pending" | "approved" | "denied" | "expired" | "failed";

export type NotificationAuthorizationState = "none" | "connected" | "refreshing" | "reconnect_required";

export type NotificationDelivery = { id: number, event_sequence: number, notification_id: string, event_kind: string, media_type: MediaDomain | null, state: string, attempts: number, next_attempt_at: number, last_error: string | null, created_at: number, completed_at: number | null, };

export type NotificationDeliveryList = { items: Array<NotificationDelivery>, };

export type NotificationDomainTestResult = { media_type: MediaDomain, status: NotificationTestStatus,
/**
 * Stable machine class; never contains remote bodies, URLs or secrets.
 */
error: string | null, };

export type NotificationEventKind = "grab" | "import" | "import_complete" | "rename" | "add" | "delete" | "file_delete" | "health_issue" | "health_restored" | "application_update" | "manual_interaction" | "test";

export type NotificationField = { name: string, label: string, kind: NotificationFieldKind, required: boolean,
/**
 * Secret fields are submitted through `secrets`, stored encrypted and never returned.
 */
secret: boolean, help: string, default: NotificationSettingValue | null, options: Array<string>, min: number | null, max: number | null, max_length: number | null, };

export type NotificationFieldKind = "text" | "url" | "number" | "boolean" | "select" | "path";

export type NotificationImplementation = { implementation: string, label: string, description: string, kind: NotificationImplementationKind, domains: Array<MediaDomain>,
/**
 * The events delivered for TV, in matrix order; empty without the TV domain. Triggers for
 * any other event are refused when saved.
 */
tv_events: Array<NotificationEventKind>,
/**
 * The events delivered for movies, in matrix order; empty without the movie domain.
 */
movie_events: Array<NotificationEventKind>, fields: Array<NotificationField>,
/**
 * `device` or `redirect` when a saved notification can be connected to an account,
 * otherwise null.
 */
authorization: string | null, };

export type NotificationImplementationKind = "message" | "structured" | "script" | "library_update";

export type NotificationImplementationList = { items: Array<NotificationImplementation>, };

export type NotificationInput = { name: string, implementation: string, enabled: boolean,
/**
 * Non-secret settings keyed by the implementation schema field name.
 */
settings: { [key in string]: NotificationSettingValue },
/**
 * Write-only secrets. On update an absent key keeps the stored value and `null` clears it.
 */
secrets: { [key in string]: string | null }, tv?: TvNotificationScope, movies?: MovieNotificationScope,
/**
 * Required on update; must equal the stored revision.
 */
revision?: number, };

export type NotificationList = { items: Array<Notification>, };

export type NotificationSettingValue = boolean | number | string;

export type NotificationTestAllResult = { items: Array<NotificationTestResult>, };

export type NotificationTestInput = {
/**
 * A saved notification whose stored secrets fill any secret not supplied in the draft.
 */
existing_id?: string, draft: NotificationInput, };

export type NotificationTestResult = { id: string | null, name: string, results: Array<NotificationDomainTestResult>, };

export type NotificationTestStatus = "delivered" | "failed" | "skipped";

export type Numbering = { "kind": "episodes", season: number, episodes: Array<number>, } | { "kind": "split_episode", season: number, episode: number, part: string, } | { "kind": "season", season: number, } | { "kind": "partial_season", season: number, part: number, } | { "kind": "multi_season", seasons: Array<number>, is_multi_season: boolean, } | { "kind": "daily", date: string, part?: number, } | { "kind": "absolute", episodes: Array<number>, special_episode?: number, };

export type NzbgetPriority = "very_low" | "low" | "normal" | "high" | "very_high" | "force";

export type NzbgetScope = { upload_nzb?: boolean, category: string, recent_priority?: NzbgetPriority, older_priority?: NzbgetPriority,
/**
 * The job is added paused and must be resumed in NZBGet.
 */
add_paused?: boolean, tags?: Array<number>, };

export type NzbgetTest = { nzbget_version: string, domains: Array<MediaDomain>, warnings: Array<NzbgetTestWarning>, };

export type NzbgetTestWarning = "testing_version" | "short_history_retention";

export type OidcStart = { authorization_url: string, csrf_token: string, };

export type Operation = { id: string, target: MediaTarget, status: string, message: string, error_code: string | null, path_failure_code: string | null, recovery_required: boolean, };

export type ParseQuery = { title?: string, path?: string, };

export type ParsedRelease = { title: string, year: number | null, numbering: Numbering | null, quality_name: string | null, edition: string | null, revision: FileRevision | null, revision_marker: boolean, technical_start: number | null, video_codec?: string, audio_codec?: string, languages: Array<string>, imdb_id?: string, tmdb_id?: number, };

export type PendingRemoval = { ids: Array<string>, blocklist: boolean, };

export type PendingRestore = { source: RestoreSource, backup_id: string | null, backup_name: string | null, backup_type: BackupType, backup_created_at: number, schema_version: number, application_version: string, staged_at: number, database_sha256: string, database_bytes: number, restart_required: boolean, };

export type PresetScope = { "media_type": "tv", settings: TvIndexerScope, } | { "media_type": "movies", settings: MovieIndexerScope, };

export type ProcessingInput = { provider_id: string, provider_revision: number, media_type: MediaDomain, receipt_ids: Array<string>,
/**
 * Import although the profile's quality, size, language, format or upgrade rules refuse the
 * file. It stays set for these receipts. Checks of the file and the title still apply.
 */
import_anyway?: boolean, };

export type ProcessingMode = "copy" | "hardlink" | "move";

export type ProcessingPolicy = { observation_suppressed: boolean, observation_enabled: boolean, enabled_override: boolean | null, desired_enabled: boolean, provider_id: string, media_type: MediaDomain, provider_revision: number, revision: number | null, enabled: boolean,
/**
 * The saved choice for this client, or null for the default.
 */
mode_override: ProcessingMode | null,
/**
 * The transfer in effect.
 */
mode: ProcessingMode,
/**
 * Only a Usenet client can be told to move: moving a torrent's files stops it from seeding.
 */
move_supported: boolean, };

export type ProcessingPolicyInput = { provider_revision: number, revision: number | null, enabled: boolean,
/**
 * Null follows the default for the media type and the client's protocol.
 */
mode: ProcessingMode | null, };

export type ProcessingPolicyReset = { provider_revision: number, revision: number | null, mode: ProcessingMode | null, };

export type ProcessingQuery = { provider_id?: string, media_type?: MediaDomain, status?: ProcessingStatus, receipt_id?: string, limit?: number, offset?: number, };

export type ProcessingStatus = "queued" | "checking" | "importing" | "imported" | "blocked" | "cancelled";

export type Provider = { id: string, revision: number, name: string, enabled: boolean, priority: number, http_timeout_seconds?: number | null, remove_completed_downloads?: boolean | null, remove_failed_downloads?: boolean | null, season_search_maximum_single_episode_age?: number | null, seed_criteria?: SeedCriteria | null, settings: ProviderSettings, has_credentials: boolean, test_supported: boolean, test_status: TestStatus, last_test: ProviderTestObservation | null, };

export type ProviderBatchItem = { provider_id: string, revision: number, outcome: ProviderBatchOutcome, };

export type ProviderBatchOutcome = { "status": "success", tested_at: number, } | { "status": "failure", code: string, message: string, retry_after_seconds: number | null, } | { "status": "changed" } | { "status": "timeout" };

export type ProviderBatchResult = { items: Array<ProviderBatchItem>, };

export type ProviderBulkResult = { items: Array<Provider>, };

export type ProviderBulkUpdate = { changes: ProviderChanges, media_type: MediaDomain, kind: ProviderKind, items: Array<ProviderSelectionItem>, };

export type ProviderChanges = { enabled?: boolean | null, priority?: number | null, tags?: TagAssignment | null, };

export type ProviderCredentials = { "kind": "api_key", api_key: string, } | { "kind": "username_password", username: string, password: string, } | { "kind": "indexer", api_key?: string | null, tv_parameters?: Array<IndexerParameter>, movie_parameters?: Array<IndexerParameter>, } | { "kind": "feed", cookie?: string | null, tv_parameters?: Array<IndexerParameter>, movie_parameters?: Array<IndexerParameter>, };

export type ProviderDefaults = { "kind": "indexer", tv: TvIndexerScope, movies: MovieIndexerScope, } | { "kind": "feed", tv: FeedScope, movies: FeedScope, } | { "kind": "tracker", tv: TrackerScope, movies: TrackerScope, endpoint_hint: string, } | { "kind": "download_client", imported_category: string | null, recent_priority: number, older_priority: number, initial_state: DownloadInitialState, content_layout: DownloadContentLayout, sequential_order: boolean, first_last_first: boolean, add_tags: boolean, tags: Array<number>, } | { "kind": "watch_folder", read_only: boolean, save_magnet_files: boolean, grace_seconds: number, } | { "kind": "usenet_client", recent_priority: UsenetPriority, older_priority: UsenetPriority, tags: Array<number>, } | { "kind": "nzbget_client", recent_priority: NzbgetPriority, older_priority: NzbgetPriority, add_paused: boolean, tags: Array<number>, endpoint_hint: string, } | { "kind": "transmission_client", recent_priority: TorrentQueuePriority, older_priority: TorrentQueuePriority, add_paused: boolean, tags: Array<number>, endpoint_hint: string, } | { "kind": "label_torrent_client", recent_priority: TorrentQueuePriority, older_priority: TorrentQueuePriority, add_paused: boolean, tags: Array<number>, endpoint_hint: string, tv_category?: string, movie_category?: string, anonymity_level?: number, safe_seeding?: boolean, };

export type ProviderDownloadResult = { provider_id: string, revision: number, page: DownloadPage, };

export type ProviderDraftInput = { source: ProviderDraftSource | null, config: ProviderInput, };

export type ProviderDraftResult = { unresolved_folders: Array<[MediaDomain, string | null]>, source: ProviderDraftSource | null, tested_at: number, result: ProviderTestOutcome, };

export type ProviderDraftSource = { id: string, revision: number, };

export type ProviderFilesResult = { provider_id: string, revision: number, result: DownloadFiles, };

export type ProviderFilter = { media_type: MediaDomain, kind: ProviderKind, };

export type ProviderImplementation = "newznab" | "nzbget" | "qbittorrent" | "sabnzbd" | "usenetdownloadstation" | "nzbvortex" | "torrentblackhole" | "usenetblackhole" | "pneumatic" | "torrentrss" | "nyaa" | "fanzub" | "iptorrents" | "torrentleech" | "broadcasthenet" | "filelist" | "hdbits" | "passthepopcorn" | "torrentpotato" | "torznab" | "transmission" | "vuze" | "deluge" | "rtorrent" | "utorrent" | "aria2" | "flood" | "downloadstation" | "rqbit" | "freebox" | "hadouken" | "tribler";

export type ProviderInput = { name: string, enabled: boolean, priority: number, http_timeout_seconds?: number | null, remove_completed_downloads?: boolean | null, remove_failed_downloads?: boolean | null, season_search_maximum_single_episode_age?: number | null, seed_criteria?: SeedCriteria | null, settings: ProviderSettings, credentials?: ProviderCredentials | null, };

export type ProviderKind = "indexer" | "download_client";

export type ProviderPathInput = { media_type: MediaDomain, remote_path: string, };

export type ProviderPathPreview = { provider_id: string, provider_revision: number, resolution: Resolution, };

export type ProviderPreset = { key: string, name: string, implementation: ProviderImplementation, enabled: boolean, endpoint: string | null, endpoint_hint: string | null, defaults: PresetScope, };

export type ProviderQuery = {
/**
 * Episode (tv) or movie ID for indexer tag filtering.
 */
search_target_id?: number, enabled_clients?: boolean, kind?: ProviderKind, limit?: number, offset?: number, media_type?: MediaDomain, };

export type ProviderRevision = { revision: number, };

export type ProviderSchema = { templates: Array<ProviderTemplate>, };

export type ProviderSearchResult = { provider_id: string, revision: number, page: IndexerPage, };

export type ProviderSelection = { media_type: MediaDomain, kind: ProviderKind, items: Array<ProviderSelectionItem>, };

export type ProviderSelectionItem = { id: string, revision: number, };

export type ProviderSettings = { "implementation": "torrentblackhole", handoff_folder: string, watch_folder: string, save_magnet_files: boolean, magnet_file_extension?: string, read_only?: boolean, tv: UsenetScope | null, movies: UsenetScope | null, } | { "implementation": "usenetblackhole", handoff_folder: string, watch_folder: string, tv: UsenetScope | null, movies: UsenetScope | null, } | { "implementation": "pneumatic", handoff_folder: string, watch_folder: string, tv: UsenetScope | null, movies: UsenetScope | null, } | { "implementation": "torznab", endpoint: string, tv: TvIndexerScope | null, movies: MovieIndexerScope | null, } | { "implementation": "newznab", endpoint: string, tv: TvIndexerScope | null, movies: MovieIndexerScope | null, } | { "implementation": "qbittorrent", endpoint: string, tv: DownloadScope | null, movies: DownloadScope | null, } | { "implementation": "sabnzbd", endpoint: string, tv: UsenetScope | null, movies: UsenetScope | null, } | { "implementation": "usenetdownloadstation", endpoint: string, tv: UsenetScope | null, movies: UsenetScope | null, } | { "implementation": "nzbvortex", endpoint: string, tv: UsenetScope | null, movies: UsenetScope | null, } | { "implementation": "nzbget", endpoint: string, tv: NzbgetScope | null, movies: NzbgetScope | null, } | { "implementation": "transmission", endpoint: string, tv: TransmissionScope | null, movies: TransmissionScope | null, } | { "implementation": "vuze", endpoint: string, tv: TransmissionScope | null, movies: TransmissionScope | null, } | { "implementation": "nyaa", endpoint: string, tv: TrackerScope | null, movies: TrackerScope | null, } | { "implementation": "fanzub", endpoint: string, tv: TrackerScope | null, movies: TrackerScope | null, } | { "implementation": "iptorrents", endpoint: string, tv: TrackerScope | null, movies: TrackerScope | null, } | { "implementation": "torrentleech", endpoint: string, tv: TrackerScope | null, movies: TrackerScope | null, } | { "implementation": "broadcasthenet", endpoint: string, tv: TrackerScope | null, movies: TrackerScope | null, } | { "implementation": "filelist", endpoint: string, tv: TrackerScope | null, movies: TrackerScope | null, } | { "implementation": "hdbits", endpoint: string, tv: TrackerScope | null, movies: TrackerScope | null, } | { "implementation": "passthepopcorn", endpoint: string, tv: TrackerScope | null, movies: TrackerScope | null, } | { "implementation": "torrentpotato", endpoint: string, tv: TrackerScope | null, movies: TrackerScope | null, } | { "implementation": "deluge", endpoint: string, tv: TorrentLabelScope | null, movies: TorrentLabelScope | null, } | { "implementation": "rtorrent", endpoint: string, tv: TorrentLabelScope | null, movies: TorrentLabelScope | null, } | { "implementation": "utorrent", endpoint: string, tv: TorrentLabelScope | null, movies: TorrentLabelScope | null, } | { "implementation": "aria2", endpoint: string, tv: TorrentLabelScope | null, movies: TorrentLabelScope | null, } | { "implementation": "flood", endpoint: string, tv: TorrentLabelScope | null, movies: TorrentLabelScope | null, } | { "implementation": "downloadstation", endpoint: string, tv: TorrentLabelScope | null, movies: TorrentLabelScope | null, } | { "implementation": "freebox", endpoint: string, directory: string | null, tv: TorrentLabelScope | null, movies: TorrentLabelScope | null, } | { "implementation": "hadouken", endpoint: string, tv: TorrentLabelScope | null, movies: TorrentLabelScope | null, } | { "implementation": "tribler", endpoint: string, anonymity_level: number, safe_seeding: boolean, directory: string | null, tv: TorrentLabelScope | null, movies: TorrentLabelScope | null, } | { "implementation": "rqbit", endpoint: string, download_root?: string | null, tv: TorrentLabelScope | null, movies: TorrentLabelScope | null, } | { "implementation": "torrentrss", endpoint: string, tv: FeedScope | null, movies: FeedScope | null, };

export type ProviderTemplate = { implementation: ProviderImplementation, supported_media: Array<MediaDomain>, enabled: boolean, priority: number, defaults: ProviderDefaults, presets: Array<ProviderPreset>, };

export type ProviderTestObservation = { revision: number, tested_at: number, status: TestStatus, error_code: string | null, };

export type ProviderTestOutcome = IndexerTest | FeedTest | ClientTest | SabnzbdTest | VortexTest | NzbgetTest | TransmissionTest | LabelClientTest | FolderTest;

export type ProviderTestResult = { unresolved_folders: Array<[MediaDomain, string | null]>, provider_id: string, revision: number, tested_at: number, result: ProviderTestOutcome, };

export type ProviderUpdate = { revision: number, name: string, enabled: boolean, priority: number, http_timeout_seconds?: number | null, remove_completed_downloads?: boolean | null, remove_failed_downloads?: boolean | null, season_search_maximum_single_episode_age?: number | null, seed_criteria?: SeedCriteria | null, settings: ProviderSettings, credentials?: ProviderCredentials | null, };

export type PushRelease = { guid: string, title: string, published_at: string,
/**
 * Leave it out when the size is unknown.
 */
size_bytes?: number, category: number, download_url: string, seeders?: number, languages?: Array<string>, };

export type Quality = { id: number, name: string, source: string, resolution: number, modifier?: string, };

export type QualityDefinition = { revision: string, id: number, media_type: MediaDomain, quality: Quality, title: string, weight: number, group_name: string | null, min_size: number | null, max_size: number | null, preferred_size: number | null, };

export type QualityDefinitionLimits = { min: number, max: number, unit: string, };

export type QualityDefinitionReset = { reset_titles?: boolean, };

export type QualityDefinitionUpdate = { revision: string, id: number, title: string, min_size?: number | null, max_size?: number | null, preferred_size?: number | null, };

export type QualityProfile = { revision: string, id: number, media_type: MediaDomain, name: string, items: Array<QualityProfileItem>, policy: QualityProfilePolicy | null, };

export type QualityProfileCutoff = { "kind": "quality", quality_id: number, } | { "kind": "group", position: number, };

export type QualityProfileFormatScore = { format_id: number, score: number, };

export type QualityProfileInput = { revision?: string | null, name: string, items: Array<QualityProfileItemInput>, policy?: QualityProfilePolicy | null, };

export type QualityProfileItem = { "kind": "quality" } & QualityProfileLeaf | { "kind": "group", name: string, allowed: boolean, items: Array<QualityProfileLeaf>, };

export type QualityProfileItemInput = { "kind": "quality" } & QualityProfileLeafInput | { "kind": "group", name: string, allowed: boolean, items: Array<QualityProfileLeafInput>, };

export type QualityProfileLeaf = { quality_id: number, allowed: boolean, min_size: number | null, max_size: number | null, preferred_size: number | null, };

export type QualityProfileLeafInput = { quality_id: number, allowed: boolean, min_size?: number | null, max_size?: number | null, preferred_size?: number | null, };

export type QualityProfilePage = { media_type: MediaDomain, items: Array<QualityProfileSummary>, total: number, offset: number, limit: number, };

export type QualityProfilePolicy = { upgrade_allowed: boolean, cutoff: QualityProfileCutoff, min_format_score: number, cutoff_format_score: number, min_upgrade_format_score: number, language_id?: number | null, format_items: Array<QualityProfileFormatScore>, };

export type QualityProfileQuery = { offset?: number, limit?: number, };

export type QualityProfileSummary = { id: number, name: string, item_count: number, group_count: number, };

export type QualityResetCommand = { id: string, media_type: MediaDomain, reset_titles: boolean, priority: CommandPriority, status: CommandStatus, attempts: number, next_attempt_at: number, created_at: number, started_at: number | null, completed_at: number | null, error_code: string | null, definitions_reset: number | null, };

export type QualityResetInput = { media_type: MediaDomain, reset_titles: boolean, priority: CommandPriority, };

export type QueueObservation = { can_mark_failed: boolean, failed: boolean,
/**
 * No replacement was searched for this failed download, and one can be requested.
 */
can_replace: boolean, association: MediaTarget | null, association_name: TargetName | null, receipt_id: string | null, processing: ProcessingStatus | null,
/**
 * Why the import is blocked.
 */
import_reasons: Array<string>, client_actions: Array<ClientControlAction>, last_control: ClientControlResult | null, download: DownloadItem, };

export type QueueQuery = { provider_id: string, media_type: MediaDomain, q?: string, sort?: QueueSort, descending?: boolean, limit?: number, offset?: number, };

export type QueueSnapshot = { failed_at: number | null, refresh_error: string | null, target: RefreshTarget, provider_revision: number, observed_at: number, command_id: string | null, items: Array<QueueObservation>, total: number, limit: number, offset: number, };

export type QueueSort = "name" | "progress" | "status";

export type RecoveryKit = { format: number, application: string, application_version: string, created_at: number, key_fingerprint: string, kdf: RecoveryKitKdf, cipher: string, nonce_b64: string, ciphertext_b64: string, };

export type RecoveryKitConfig = { database_name: string | null, backup_folder: string | null, encrypted_credentials: number | null, };

export type RecoveryKitExportRequest = { passphrase: string, };

export type RecoveryKitExportResponse = { kit: RecoveryKit, encrypted_credentials: number, };

export type RecoveryKitKdf = { algorithm: string, memory_kib: number, iterations: number, parallelism: number, salt_b64: string, };

export type RecoveryKitVerifyRequest = { kit: RecoveryKit, passphrase: string, };

export type RecoveryKitVerifyResponse = { valid: boolean, key_fingerprint: string, matches_active_key: boolean, credentials_verified: number, config: RecoveryKitConfig, };

export type RecycleBinCleanupCommand = { id: string, name: RecycleBinCleanupName, target: RecycleBinCleanupTarget, origin: RecycleBinCleanupOrigin, priority: CommandPriority, status: CommandStatus, attempts: number, next_attempt_at: number,
/**
 * Times this command was deferred because the shared file-effect permit was busy; these
 * never count as attempts.
 */
busy_deferrals: number,
/**
 * When the current wait for the permit began; cleared when the command is claimed.
 */
waiting_since: number | null, created_at: number, started_at: number | null, completed_at: number | null, error_code: string | null, outcome: RecycleBinCleanupOutcome | null, bin_path: string | null, cleanup_days: number | null, files_removed: number, folders_removed: number, entries_skipped: number, entries_failed: number, bounded: boolean, };

export type RecycleBinCleanupInput = { target: RecycleBinCleanupTarget, priority: CommandPriority, };

export type RecycleBinCleanupName = "clean_up_recycle_bin";

export type RecycleBinCleanupOrigin = "manual" | "automatic";

export type RecycleBinCleanupOutcome = "cleaned" | "not_configured" | "disabled";

export type RecycleBinCleanupTarget = { media_type: MediaDomain, };

export type RecycleBinSettings = { media_type: MediaDomain, revision: number, path: string | null, cleanup_days: number, };

export type RecycleBinSettingsUpdate = { revision: number, path: string | null, cleanup_days: number, accept_existing_files?: boolean, };

export type RefreshSchedule = { provider_name: string | null, intent: RefreshScheduleIntent, requested_enabled: boolean | null, target: RefreshTarget, revision: number, provider_revision: number, enabled: boolean, interval_seconds: number, next_run_at: number, last_run_at: number | null, error_code: string | null, };

export type RefreshScheduleDelete = { target: RefreshTarget, revision: number, };

export type RefreshScheduleInput = { target: RefreshTarget, revision: number | null, provider_revision: number, enabled: boolean, interval_seconds: number, };

export type RefreshScheduleIntent = "inherited" | "explicit";

export type RefreshScheduleReset = { target: RefreshTarget, revision: number | null, provider_revision: number, };

export type RefreshTarget = { provider_id: string, media_type: MediaDomain, };

export type ReleaseChanges = { new: Array<string>, fixed: Array<string>, };

export type ReleaseCheck = { checked_at: number, manual: boolean, result: ReleaseCheckResult, };

export type ReleaseCheckResult = { "state": "available", version: string, changes?: ReleaseChanges, } | { "state": "current" } | { "state": "failed", reason: string, };

export type ReleaseChecks = { channel: string | null, target: string, unsupported: string | null, checking: boolean, history: Array<ReleaseCheck>, install_unavailable: string | null, installations: Array<ReleaseInstallation>, };

export type ReleaseDecision = { indexer_flags?: number, preference?: [[[number, number, number, number], boolean, number, number, number], string], target: ReleaseTarget | null, disposition: Disposition, reasons: Array<string>, not_before: number | null, quality_id: number | null, parsed: ParsedRelease | null, custom_formats: Score | null,
/**
 * The download that already covers the target, when that is a reason for the rejection.
 */
held_by: TargetHolder | null, };

export type ReleaseInstallation = { version: string, previous_version: string, at: number, state: InstallationState, message: string, };

export type ReleaseMetadata = { title: string | null, size_bytes: number | null, published_at: string, categories: Array<number>, seeders: number | null, leechers: number | null, peers: number | null, languages: Array<string>, };

export type ReleasePolicy = { torrent_delay_minutes: number, usenet_delay_minutes: number, availability_delay_days: number, };

export type ReleaseProfile = { "media_type": "tv", id: number, name: string | null, enabled: boolean, required: Array<string>, ignored: Array<string>, tag_ids: Array<number>, indexers: Array<ReleaseProfileIndexer>, excluded_tag_ids: Array<number>, air_date_restriction: boolean, air_date_grace_period_days: number, allow_season_pack_without_all_episodes_aired: boolean, } | { "media_type": "movies", id: number, name: string | null, enabled: boolean, required: Array<string>, ignored: Array<string>, tag_ids: Array<number>, indexers: Array<ReleaseProfileIndexer>, };

export type ReleaseProfileCatalog = { media_type: MediaDomain, revision: number, profiles: Array<ReleaseProfile>, };

export type ReleaseProfileDetail = { revision: number, profile: ReleaseProfile, };

export type ReleaseProfileErrorDetail = { code: string, message: string,
/**
 * Present when one term of the submitted profile is at fault.
 */
term?: ReleaseProfileTermProblem, };

export type ReleaseProfileErrorEnvelope = { error: ReleaseProfileErrorDetail, };

export type ReleaseProfileIndexer = { "kind": "provider", id: string, } | { "kind": "unresolved_source", application: ReleaseProfileSourceApplication, fingerprint: string, source_id: number, };

export type ReleaseProfileSourceApplication = "sonarr" | "radarr";

export type ReleaseProfileTermList = "required" | "ignored";

export type ReleaseProfileTermProblem = { list: ReleaseProfileTermList, index: number, };

export type ReleaseProfileWrite<T> = { revision: number, profile: T, };

export type ReleasePushInput = { request_id: string, source: RssTargetInput, target: ReleaseTarget, release: PushRelease, };

export type ReleaseSearchInput = { provider_id: string, provider_revision: number, target: MediaTarget, offset: number, query_index: number, limit: number, };

export type ReleaseSearchPage = { items: Array<EvaluatedRelease>, next_query: IndexerContinuation | null, };

export type ReleaseTarget = { "media_type": "tv", series_id: number, episode_ids: Array<number>, } | { "media_type": "movies", movie_id: number, };

export type RemovalOwner = { id: number, path: string, external_id: number | null, file_count: number, };

export type RenameCommand = { id: string, name: RenameName, target: RenameTarget, expected_naming_revision: number | null, priority: CommandPriority, status: CommandStatus, attempts: number, next_attempt_at: number, created_at: number, started_at: number | null, completed_at: number | null, error_code: string | null, cancel_requested: boolean, items_renamed: number, items_unchanged: number, items_failed: number,
/**
 * More changes existed than one run handles; run the command again to continue.
 */
bounded: boolean, };

export type RenameCommandDetail = { items: Array<RenameItem>, id: string, name: RenameName, target: RenameTarget, expected_naming_revision: number | null, priority: CommandPriority, status: CommandStatus, attempts: number, next_attempt_at: number, created_at: number, started_at: number | null, completed_at: number | null, error_code: string | null, cancel_requested: boolean, items_renamed: number, items_unchanged: number, items_failed: number,
/**
 * More changes existed than one run handles; run the command again to continue.
 */
bounded: boolean, };

export type RenameEvent = { id: string, event_type: string, kind: RenameEventKind, owner: RenameOwner, file_id: number | null, command_id: string, old_path: string, new_path: string, sidecar_count: number, occurred_at: string, dispatched: boolean, };

export type RenameEventKind = "file" | "folder";

export type RenameEventQuery = { media_type?: MediaDomain, limit?: number, offset?: number, };

export type RenameInput = { name: RenameName, target: RenameTarget,
/**
 * Fence against configuration changes after the preview the user looked at.
 */
expected_naming_revision?: number, priority: CommandPriority, };

export type RenameItem = { kind: RenameEventKind, series_id: number | null, movie_id: number | null, file_id: number | null, old_path: string, new_path: string, state: RenameItemState, error_code: string | null, sidecar_count: number, };

export type RenameItemState = "planned" | "committed" | "failed" | "rolled_back";

export type RenameName = "rename_files" | "rename_series" | "rename_movie" | "rename_series_folder" | "rename_movie_folder";

export type RenameOwner = { "media_type": "tv", "id": number } | { "media_type": "movies", "id": number };

export type RenameReason = "invalid_path" | "outside_owner_folder" | "missing_extension" | "invalid_file_facts" | "naming_render_failed" | "episode_format_missing" | "multi_episode_style_required" | "no_linked_episodes" | "invalid_episode_set" | "folder_format_unavailable" | "destination_in_use" | "duplicate_destination" | "destination_exists" | "source_missing" | "path_unsafe";

export type RenameStatus = "change" | "unavailable" | "blocked";

export type RenameTarget = { media_type: MediaDomain, series_ids: Array<number>, movie_ids: Array<number>, file_ids: Array<number>, };

export type RescanAfterRefresh = "always" | "after_manual" | "never";

export type RescanBatch = { commands: Array<RescanCommand>, busy_target_ids: Array<number>, };

export type RescanCommand = { id: string, media_type: MediaDomain, series_id: number | null, movie_id: number | null, priority: CommandPriority, status: RescanStatus, attempts: number, next_attempt_at: number, created_at: number, started_at: number | null, completed_at: number | null, error_code: string | null, skip_reason: string | null, files_adopted: number | null, files_removed: number | null,
/**
 * Video files left on disk that the library does not use. Unknown for older scans.
 */
files_unmatched: number | null,
/**
 * The first of those files. Lists of commands leave this empty; read one command for it.
 */
unmatched_files: Array<UnmatchedFile>, };

export type RescanInput = { target_id?: number, priority: CommandPriority, };

export type RescanQuery = { status?: RescanStatus, limit?: number, offset?: number, };

export type RescanStatus = "queued" | "running" | "retry_wait" | "succeeded" | "skipped" | "failed" | "cancelled";

export type Resolution = { input: string, output: string, mapping_id: number | null, mapping_revision: number | null, lexical_only: boolean, };

export type ResolveInput = { host: string, path: string, direction: Direction, };

export type RestoreSource = "backup" | "upload";

export type RestoreStatus = { pending: PendingRestore | null, };

export type RevisionPolicy = { media_type: MediaDomain, mode: RevisionPolicyMode, revision: number, };

export type RevisionPolicyMode = "prefer_and_upgrade" | "do_not_upgrade" | "do_not_prefer";

export type RevisionPolicyUpdate = { mode: RevisionPolicyMode, revision: number, };

export type RootFolder = { id: number, media_type: MediaDomain, path: string, observation: RootObservationStatus, accessible: boolean | null, writable: boolean | null, free_space: number | null, total_space: number | null, unmapped_folders: Array<UnmappedFolder> | null, };

export type RootInput = { path: string, };

export type RootObservationStatus = "available" | "inaccessible" | "timeout" | "busy" | "limited";

export type RootQuery = { path?: string, limit?: number, offset?: number, };

export type RootUsage = { media_type: MediaDomain, path: string,
/**
 * Titles whose folder is this path or below it.
 */
titles: number,
/**
 * A title whose own folder is this path or above it.
 */
title_folder: string | null,
/**
 * Another registered root that contains this path or lies below it.
 */
overlapping_root: string | null,
/**
 * Import lists and collections that add titles to this root.
 */
import_lists: Array<string>, collections: Array<string>, };

export type RootUsageQuery = { path: string, };

export type RssCandidate = { queue_grab_requested: boolean, client_attempts: Array<ClientAttempt>, origin: CandidateOrigin, id: string, command_id: string | null, source: RssTarget, indexer_name: string | null, client_name: string | null, title: string, target: ReleaseTarget | null, target_name: TargetName | null, status: string, reasons: Array<string>, not_before: number | null, attempts: number, created_at: number, updated_at: number, error_code: string | null,
/**
 * The download that still holds the target of a release refused with `target_conflict`.
 */
held_by: TargetHolder | null,
/**
 * What the client last listed for a submission that waits for the user.
 */
listed: ListedDownload | null, };

export type RssCandidateQuery = { media_type?: MediaDomain, command_id?: string, status?: string, limit?: number, offset?: number, };

export type RssCommand = { id: string, target: RssTarget, priority: CommandPriority, status: CommandStatus, attempts: number, next_attempt_at: number, created_at: number, started_at: number | null, completed_at: number | null, error_code: string | null, fetched: number, evaluated: number, rejected: number, pending: number, observed: number, uncertain: number, fetch_complete: boolean, };

export type RssInput = { target: RssTargetInput, priority: CommandPriority, };

export type RssSchedule = { id: string, target: RssTarget, revision: number, interval_seconds: number, enabled: boolean, next_run_at: number, last_run_at: number | null, error_code: string | null, created_at: number, };

export type RssScheduleDelete = { revision: number, };

export type RssScheduleInput = { revision?: number, target: RssTargetInput, interval_seconds: number, enabled: boolean, };

export type RssTarget = { media_type: MediaDomain, indexer_id: string, indexer_revision: number, selection_kind: SelectionKind, client_id: string | null, client_revision: number | null, };

export type RssTargetInput = { media_type: MediaDomain, indexer_id: string, indexer_revision: number, client_selection?: ClientSelection, client_id?: string, client_revision?: number, };

export type SabnzbdTest = { sabnzbd_version: string, domains: Array<MediaDomain>, warnings: Array<SabnzbdTestWarning>, };

export type SabnzbdTestWarning = "develop_version" | "removes_completed_downloads";

export type ScanChild = { id: string, ordinal: number, relative_path: string, source_path: string, kind: ScanEntryKind, disposition: ScanDisposition, selected: boolean, reasons: Array<string>, series_id: number | null, movie_id: number | null, anchor_episode_id: number | null, member_count: number, expected_old_movie_file_id: number | null, destination: string | null, resolved_mode: ScanResolvedMode | null, quality_id: number | null, revision: FileRevision | null, edition: string | null, size: number | null, observation: ScanObservationState | null, error_code: string | null, operation_id: string | null, operation_phase: string | null, path_failure_code: string | null, resume_generation: number, resume_requested: boolean, recovery_required: boolean, };

export type ScanChildMember = { episode_id: number, series_id: number, season_number: number, episode_number: number, expected_old_episode_file_id: number | null, };

export type ScanChildResumeInput = { operation_id: string, inventory_revision: number, expected_resume_generation: number, };

export type ScanCleanup = { state: ScanCleanupState, phase: ScanCleanupPhase | null, reason: string | null, removed: number, error_code: string | null, resume_generation: number, resume_requested: boolean, recovery_required: boolean, };

export type ScanCleanupPhase = "observed" | "remove_intent" | "settled";

export type ScanCleanupResumeInput = { inventory_revision: number, expected_cleanup_resume_generation: number, };

export type ScanCleanupState = "not_needed" | "pending" | "complete" | "retained";

export type ScanCounts = { entries: number, ready: number, importing: number, imported: number, already_imported: number, rejected: number, failed: number, cancelled: number, recovery_required: number, };

export type ScanCoverage = { state: ScanCoverageState, expected: number, covered: number, missing: number, };

export type ScanCoverageState = "untracked" | "pending" | "complete" | "incomplete";

export type ScanDisposition = "ready" | "importing" | "imported" | "already_imported" | "rejected" | "failed" | "cancelled";

export type ScanEntryKind = "file" | "directory" | "symlink" | "other";

export type ScanMemberQuery = { limit?: number, offset?: number, };

export type ScanMode = "auto" | "move" | "copy";

export type ScanObservationState = "measured" | "unavailable";

export type ScanOutcome = "success" | "unsuccessful";

export type ScanPhase = "queued" | "inventory" | "waiting_predecessor" | "awaiting_import" | "importing" | "recovery_required" | "cleanup" | "settled";

export type ScanResolvedMode = "copy" | "move" | "hardlink";

export type ScanSource = "found" | "missing";

export type ScanTracked = { provider_id: string, remote_id: string, };

export type ScanTracking = "untracked" | "pending" | "unknown_fallback" | "receipt";

export type SceneRefreshSchedule = { series_id: number, tvdb_id: number | null, scene_numbering: boolean, enabled: boolean, revision: string, interval_seconds: number, next_run_at: number | null, running: boolean, started_at: number | null, completed_at: number | null, outcome: string | null, mapped: number, };

export type SceneRefreshUpdate = { tvdb_id: number, enabled: boolean, revision: string, };

export type Score = { format_ids: Array<number>, score: number, };

export type SearchCapability = { available: boolean, parameters: Array<string>, aggregate_ids: boolean, search_engine: SearchEngine, };

export type SearchCommand = { id: string, mode: SearchMode, target: MediaTarget, season: number | null, target_name: TargetName | null, source: RssTarget, indexer_name: string | null, priority: CommandPriority, status: CommandStatus, attempts: number, next_attempt_at: number, created_at: number, started_at: number | null, completed_at: number | null, error_code: string | null, fetched: number, fetch_complete: boolean, selected_client_id: string | null, selected_client_name: string | null, selected_client_attempts: Array<ClientAttempt>, selected_candidate_id: string | null, selected_candidate_status: string | null, selected_candidate_error_code: string | null, selected_candidate_reasons: Array<string>, dispatch_completed_at: number | null, };

export type SearchCommandInput = { request_id: string, mode: SearchMode, target: MediaTarget, season?: number, indexer_id?: string, indexer_revision?: number, indexers?: Array<SearchIndexerSource>, client_selection?: ClientSelection, client_id?: string, client_revision?: number, priority: CommandPriority, };

export type SearchCommandQuery = { target_type?: string, target_id?: number, status?: CommandStatus, limit?: number, offset?: number, };

export type SearchEngine = "raw" | "sphinx";

export type SearchGrabInput = { target?: ReleaseTarget, quality_id?: number, languages?: Array<number>,
/**
 * Explicitly waive policy rejection for this interactive grab.
 */
should_override?: boolean, };

export type SearchIndexerSource = { indexer_id: string, indexer_revision: number, };

export type SearchMode = "automatic" | "interactive";

export type SearchResult = { id: string, command_id: string, indexer_id?: string, indexer_name?: string, protocol?: string, metadata: ReleaseMetadata, decision: ReleaseDecision, expires_at: number, selected_candidate_id: string | null, };

export type SeasonPackUpgrade = "all" | "threshold" | "any";

export type SeasonType = { name: string, type: string, seasonNumbers: Array<number>, episodeCount: number, };

export type SeedCriteria = { ratio?: number | null, minutes?: number | null,
/**
 * Use the season pack limits for season packs (TV only).
 */
pack_goal?: boolean, pack_ratio?: number | null, pack_minutes?: number | null, };

export type SelectionKind = "legacy_fixed" | "default" | "explicit";

export type SeriesAlternateTitle = { title: string, scene_season?: number, source: string, };

export type SeriesDetails = { overview: string | null, first_aired: string | null, last_aired: string | null, air_time: string | null, original_title: string | null, certification: string | null, rating: number | null, ratings_votes: number | null, tmdb_id: number | null, tv_rage_id: number | null, tvmaze_id: number | null, mal_ids: Array<number> | null, anilist_ids: Array<number> | null, season_type: string | null, season_types: Array<SeasonType> | null, translations: Array<SeriesTranslation> | null, runtime: number | null, network: string | null, original_country: string | null, status: string | null, genres: Array<string> | null, original_language: number | null, tvdb_id: number, title: string, year: number | null, imdb_id: string | null, seasons: Array<number>, episodes: Array<EpisodeDetails>, };

export type SeriesFacts = { overview: string | null, first_aired: string | null, next_airing: string | null, network: string | null, status: string | null, genres: Array<string>, alternate_titles?: Array<SeriesAlternateTitle>, };

export type SeriesFileDeleteBatchInput = { series_ids: Array<number>, priority?: CommandPriority, };

export type SeriesFileDeleteCommand = { id: string, series_id: number, priority: CommandPriority, status: CommandStatus, attempts: number, next_attempt_at: number, created_at: number, started_at: number | null, completed_at: number | null, error_code: string | null, files_deleted: number, };

export type SeriesFileDeleteCommandInput = { series_id: number, priority?: CommandPriority, };

export type SeriesLookupAdd = { tvdb_id: number, path: string, root_folder_id?: number, create_folder?: boolean, settings?: LibraryPatch, };

export type SeriesTranslation = { language: string, title: string, overview: string | null, };

export type SeriesType = "standard" | "daily" | "anime";

export type SnapshotApplication = "sonarr" | "radarr";

export type SnapshotOptions = { application: SnapshotApplication, dry_run?: boolean, import_providers?: boolean, allow_unmapped_providers?: boolean, };

export type SnapshotProviderConflict = { table: string, source_id: number, reason: SnapshotProviderConflictReason, candidates: number, blocking: boolean, };

export type SnapshotProviderConflictReason = "ambiguous" | "differs" | "mapping_changed" | "client_unmapped";

export type SnapshotReport = { application: SnapshotApplication, fingerprint: string, schema_version: number, dry_run: boolean, applied: boolean, mapped: number, duplicates: number, metadata_backfilled: number, conflicts: number, missing_file_records: number, unsupported: Array<SnapshotUnsupported>, provider_conflicts: Array<SnapshotProviderConflict>, policy: string, };

export type SnapshotUnsupported = { table: string, rows: number, columns: Array<string>, };

export type SourceHistoryEvent = { id: SourceHistoryIdentity, event_type: SourceHistoryEventType, source_event_type: number, target: MediaTarget, occurred_at: string, source_title: string | null, download_id: string | null, quality: FileQuality | null, languages: Array<number> | null, };

export type SourceHistoryEventType = "grabbed" | "series_folder_imported" | "download_folder_imported" | "download_failed" | "file_deleted" | "file_renamed" | "download_ignored" | "movie_folder_imported";

export type SourceHistoryIdentity = { application: SnapshotApplication, fingerprint: string, source_id: number, };

export type SystemDisk = { roots: Array<SystemRoot>, free_bytes: number | null, total_bytes: number | null, };

export type SystemEvent = { id: number, recorded_at: number, scope: string, source: string, level: string, message: string,
/**
 * The title, indexer, download client or list that the work was for.
 */
subject: string | null,
/**
 * Series or movie of the subject, by scope.
 */
library_id: number | null, command_id: string | null, error_code: string | null,
/**
 * Structured logger/component name.
 */
component: string | null,
/**
 * Operation or method context for the log record.
 */
method: string | null,
/**
 * Redacted exception/error detail when an error occurred.
 */
exception: string | null,
/**
 * Safe error class or exception type code.
 */
exception_type: string | null, };

export type SystemRoot = { media_type: MediaDomain, id: number, path: string, };

export type SystemRoute = { method: string, path: string, };

export type SystemRoutes = { items: Array<SystemRoute>, duplicates: Array<DuplicateRoute>, };

export type SystemStatus = { version: string, os: string, architecture: string, uptime_seconds: number, database: 'local' | 'remote', branch?: string, runtime_name?: string, runtime_version?: string, database_version?: string, migration_version?: number, is_docker?: boolean, app_data?: string, startup_path?: string, disks: Array<SystemDisk>, unavailable: Array<SystemRoot>, truncated: boolean, routes: SystemRoutes | null, };

export type SystemTask = { key: string, name: string, media_type: MediaDomain | null, interval_seconds: number, next_run_at: number | null, last_run_at: number | null, result: string | null, command: SystemTaskRun | null, can_run: boolean, revision: string, };

export type SystemTaskQuery = { limit?: number, offset?: number, };

export type SystemTaskRequest = { revision: string, };

export type SystemTaskRun = { id: string, priority: CommandPriority, progress: number | null, status: CommandStatus, started_at: number | null, completed_at: number | null, detail: string, cancellable: boolean, };

export type Tag = { id: number, media_type: MediaDomain, label: string, };

export type TagAssignment = { mode: TagAssignmentMode, ids: Array<number>, };

export type TagAssignmentMode = "add" | "remove" | "replace";

export type TagDetail = { tag: Tag, in_use: boolean, owner_count: number, delay_profile_ids: Array<number>, release_profile_ids: Array<number>, excluded_release_profile_ids: Array<number>, download_client_ids: Array<string>, provider_ids: Array<string>, import_list_ids: Array<string>, notification_ids: Array<string>, auto_tagging_ids: Array<number>, collection_ids: Array<number>, };

export type TagInput = { label: string, };

export type TagOwners = { ids: Array<number>, names: { [key in string]: string }, total: number, limit: number, offset: number, };

export type TagOwnersQuery = { limit?: number, offset?: number, };

export type TargetHolder = { receipt_id: string, title: string, };

export type TargetName = { title: string, year: number | null,
/**
 * In broadcast order; empty for a movie.
 */
episodes: Array<EpisodeName>, };

export type TestStatus = "never_tested" | "success" | "failure";

export type Theme = "light" | "dark" | "system";

export type TimeStyle = "locale" | "twelve" | "twenty_four";

export type TitleFolder = { folder: string | null, };

export type TitleTranslation = {
/**
 * Lower-case ISO 639 code with an optional region, e.g. `is` or `pt-br`.
 */
language: string, title: string, };

export type TorrentLabelScope = { imported_category?: string, directory?: string, completed_directory?: string, utorrent_initial_state?: string, seed_ratio_percent?: number, extra_tags?: Array<string>, extra_imported_tags?: Array<string>, additional_tags?: Array<number>, category: string, recent_priority?: TorrentQueuePriority, older_priority?: TorrentQueuePriority, add_paused?: boolean, tags?: Array<number>, };

export type TorrentPlacement = { "strategy": "category", category: string, } | { "strategy": "directory", directory: string, };

export type TorrentQueuePriority = "last" | "first" | "very_low" | "low";

export type TrackerScope = { enable_rss?: boolean, enable_automatic_search?: boolean | null, enable_interactive_search?: boolean | null, download_client_id?: string | null, minimum_seeders?: number | null, categories?: Array<number>, anime_categories?: Array<number>, codecs?: Array<number>, mediums?: Array<number>, required_flags?: Array<number>, anime_standard_format_search?: boolean, multi_languages?: Array<number>, fail_downloads?: Array<number>, reject_blocklisted_hashes?: boolean, reject_blocked_extensions?: boolean, };

export type TransmissionScope = { imported_category?: string, placement: TorrentPlacement, recent_priority?: TorrentQueuePriority, older_priority?: TorrentQueuePriority, add_paused?: boolean, tags?: Array<number>, };

export type TransmissionTest = { transmission_version: string, rpc_version: number, domains: Array<MediaDomain>, labels_supported: boolean, warnings: Array<TransmissionTestWarning>, };

export type TransmissionTestWarning = "labels_unsupported" | "queue_disabled";

export type TvCalendarEntry = { event_id: string, target: MediaTarget, series_id: number, tvdb_id: number | null, series_title: string, series_type: SeriesType | null, series_status: string | null, series_monitored: boolean, network: string | null, season: number, season_monitored: boolean | null, number: number, absolute_episode_number: number | null, title: string, overview: string | null, finale_type: string | null, monitored: boolean, effective_monitored: boolean, air_date: string | null, starts_at: string, runtime_minutes: number | null, runtime_source: CalendarRuntimeSource | null, ends_at: string | null, has_file: boolean, cutoff_unmet: boolean, };

export type TvFileResource = { series_id: number, season_number: number | null, release_type: number | null, id: number, path: string, relative_path: string | null, quality: FileQuality | null, languages: Array<number> | null, size: number | null, date_added: string | null, release_group: string | null, indexer_flags: number | null, scene_name: string | null, release_hash?: string, media_info: MediaInfo | null, custom_formats: Array<number> | null, custom_format_score: number | null, quality_cutoff_not_met: boolean | null, };

export type TvFolderPreview = { series_id: number, revision: number, naming_revision: number, language: string, title: string, folder: string | null, };

export type TvIndexerScope = { enable_rss?: boolean, enable_automatic_search?: boolean, enable_interactive_search?: boolean, download_client_id?: string | null, categories: Array<number>, anime_categories: Array<number>, anime_standard_format_search?: boolean, minimum_seeders?: number | null, multi_languages?: Array<number>, fail_downloads?: Array<number>, reject_blocklisted_hashes?: boolean, reject_blocked_extensions?: boolean, };

export type TvMetadataLanguage = { code: string, name: string, };

export type TvMetadataSource = { source: string, series_id: number | null, revision: number, default_language: string, override_language: string | null, effective_language: string, languages: Array<TvMetadataLanguage>, };

export type TvMetadataUpdate = { revision: number, language: string, };

export type TvNamingConfig = { revision: number, rename_enabled: boolean, replace_illegal_characters: boolean, colon_replacement: ColonReplacement, custom_colon_replacement: string | null, standard_episode_format: string | null, daily_episode_format: string | null, anime_episode_format: string | null, series_folder_format: string | null, season_folder_format: string | null, specials_folder_format: string | null, multi_episode_style: number | null,
/**
 * Present only when a saved format needs attention.
 */
format_problems?: Array<NamingFormatProblem>, };

export type TvNamingExamples = { standard_episode_format: string | null, daily_episode_format: string | null, anime_episode_format: string | null, series_folder_format: string | null, season_folder_format: string | null, specials_folder_format: string | null, multi_episode_examples: Array<MultiEpisodeNamingExample>, };

export type TvNamingExamplesQuery = { rename_enabled?: boolean, replace_illegal_characters?: boolean, colon_replacement?: ColonReplacement, custom_colon_replacement?: string, standard_episode_format?: string, daily_episode_format?: string, anime_episode_format?: string, series_folder_format?: string, season_folder_format?: string, specials_folder_format?: string, multi_episode_style?: number, multi_episode_draft?: boolean, };

export type TvNamingUpdate = { revision: number, rename_enabled: boolean, replace_illegal_characters: boolean, colon_replacement: ColonReplacement, custom_colon_replacement: string | null, standard_episode_format: string | null, daily_episode_format: string | null, anime_episode_format: string | null, series_folder_format: string | null, season_folder_format: string | null, specials_folder_format: string | null, multi_episode_style: number | null, };

export type TvNotificationScope = { triggers: TvNotificationTriggers,
/**
 * TV tag IDs. Empty means every series; otherwise a series must carry one of them.
 */
tag_ids: Array<number>, };

export type TvNotificationTriggers = { on_grab: boolean, on_import: boolean, on_upgrade: boolean, on_import_complete: boolean, on_rename: boolean, on_series_add: boolean, on_series_delete: boolean, on_episode_file_delete: boolean, on_episode_file_delete_for_upgrade: boolean, on_health_issue: boolean, include_health_warnings: boolean, on_health_restored: boolean, on_application_update: boolean, on_manual_interaction_required: boolean, };

export type TvNumbering = { "kind": "episode", season: number, episode: number, } | { "kind": "season", season: number, } | { "kind": "daily", date: string, } | { "kind": "daily_season", year: number, } | { "kind": "special", episode_title: string, } | { "kind": "anime", absolute_episode: number, season?: number | null, episode?: number | null, } | { "kind": "anime_season", season: number, season_aliases?: Array<string>, };

export type TvParseResult = { title: string, parsed: ParsedRelease | null, series: MatchedSeries | null, episodes: Array<MatchedEpisode>, languages: Array<string>, custom_formats: Array<MatchedCustomFormat>, custom_format_score: number, };

export type TvReleaseProfileInput = { name: string | null, enabled: boolean, required: Array<string>, ignored: Array<string>, tag_ids: Array<number>, indexers: Array<ReleaseProfileIndexer>, excluded_tag_ids: Array<number>, air_date_restriction: boolean, air_date_grace_period_days: number, allow_season_pack_without_all_episodes_aired: boolean, };

export type TvRenamePreview = { naming_revision: number, rename_enabled: boolean, series_ids: Array<number>, season: number | null, files_considered: number, unchanged_count: number, unavailable_count: number, blocked_count: number, items: Array<TvRenamePreviewItem>, };

export type TvRenamePreviewItem = { series_id: number, episode_file_id: number, season_number: number | null, episode_ids: Array<number>, episode_numbers: Array<number>, existing_path: string | null, new_path: string | null, status: RenameStatus, reasons: Array<RenameReason>, };

export type TvSearchGroup = { id: string, request_id: string | null, series_id: number, season: number | null, indexer_id: string, indexer_revision: number, created_at: number, status: CommandStatus, total: number, completed: number, failed: number, cancelled: number, commands: Array<TvSearchGroupMember>, skipped_sources: Array<TvSearchGroupSkippedSource>, };

export type TvSearchGroupInput = { request_id: string, series_id: number, season?: number, };

export type TvSearchGroupMember = { command_id: string, episode_id: number, status: CommandStatus, error_code: string | null, };

export type TvSearchGroupSkippedSource = { indexer_id: string, reason: string, };

export type TvSearchMode = "default" | "ids" | "titles" | "both";

export type TvWantedItem = { target: MediaTarget, series_id: number, series_title: string, series_monitored: boolean, series_type: SeriesType | null, season: number, season_monitored: boolean | null, number: number, absolute_episode_number: number | null, scene_season_number: number | null, scene_episode_number: number | null, scene_absolute_episode_number: number | null, title: string, monitored: boolean, effective_monitored: boolean, air_date: string | null, air_date_utc: string | null, aired_end_at: number | null, last_search_time: string | null, last_search_source: WantedLastSearchSource | null, profile_id: number | null, file: WantedFile | null, cutoff: WantedCutoff | null,
/**
 * The download that holds this title. Searches leave it out until that is imported or fails.
 */
held_by: TargetHolder | null, };

export type UiSettings = { certification_country?: string, color_impaired_domains?: Array<MediaDomain>, revision: number, library: LibraryPreferences, };

export type UncertainAction = "adopt" | "release";

export type UncertainResolution = { action: UncertainAction, };

export type UnmappedFolder = { name: string, path: string, relative_path: string, };

export type UnmatchedFile = {
/**
 * Relative to the folder of the series or movie.
 */
path: string, reason: UnmatchedReason, };

export type UnmatchedReason = "no_episode_number" | "named_by_date" | "episode_not_found" | "several_episodes" | "episode_has_file" | "no_release_year" | "movie_has_file" | "other_title" | "no_title" | "unclear_name" | "unsupported_format";

export type UpdateStatus = { version: string, operator_managed: boolean, installable: boolean, observations: Array<VersionObservation>, };

export type UsenetPriority = "default" | "paused" | "low" | "normal" | "high" | "force";

export type UsenetScope = { directory?: string, upload_nzb?: boolean, category: string, recent_priority?: UsenetPriority, older_priority?: UsenetPriority, tags?: Array<number>, };

export type VersionObservation = { version: string, observed_at: number, };

export type VortexTest = { nzbvortex_version: string, api_level: string, domains: Array<MediaDomain>, };

export type WaitingDownloads = {
/**
 * Downloads of this client that hold a title and are not being imported yet.
 */
count: number, };

export type WantedAvailability = "all" | "available" | "unavailable";

export type WantedCutoff = { profile_id: number, quality_rank: number, threshold_rank: number, basis: WantedCutoffBasis, };

export type WantedCutoffBasis = "configured_cutoff" | "first_allowed";

export type WantedDiagnostics = { unknown_air_date: number | null, unknown_series_runtime: number | null, unknown_year: number | null, unknown_cutoff: number | null, };

export type WantedDirection = "asc" | "desc";

export type WantedFile = { id: number, path: string, quality_id: number | null, quality_name: string | null, };

export type WantedKind = "missing" | "cutoff";

export type WantedLastSearchSource = "native" | "imported";

export type WantedMonitored = "monitored" | "unmonitored" | "all";

export type WantedMovieAvailability = "available" | "unavailable";

export type WantedPage<T> = { media_type: MediaDomain, kind: WantedKind, items: Array<T>, total: number, limit: number, offset: number, sort: WantedSort, direction: WantedDirection, monitored: WantedMonitored, evaluated_at: number, diagnostics: WantedDiagnostics, };

export type WantedProgress = { request_id: string, media_type: MediaDomain, expires_at: number, commands: Array<WantedProgressItem>, };

export type WantedProgressItem = { id: string, target: MediaTarget, status: CommandStatus | null, error_code: string | null, fetched: number | null, candidate_status: string | null, };

export type WantedQuery = { limit?: number, offset?: number, monitored?: WantedMonitored, sort?: WantedSort, direction?: WantedDirection, availability?: WantedAvailability, };

export type WantedSearchCommand = { target: MediaTarget, command_id: string, };

export type WantedSearchInput = { request_id: string, kind: WantedKind, selection: WantedSelection, indexer_id?: string, indexer_revision?: number, client_selection?: ClientSelection, priority: CommandPriority, };

export type WantedSearchReceipt = { request_id: string, media_type: MediaDomain, kind: WantedKind, replayed: boolean, matched: number | null, skipped_active: number | null,
/**
 * Titles left out because a download already holds them, not counted in `matched`.
 */
skipped_held: number | null, deferred: number, admitted: number, commands: Array<WantedSearchCommand>, };

export type WantedSelection = { "kind": "ids", ids: Array<number>, } | { "kind": "series", series_id: number, } | { "kind": "season", series_id: number, season: number, } | { "kind": "all", monitored: WantedMonitored, availability?: WantedAvailability, };

export type WantedSort = "air_date" | "series_title" | "title" | "year" | "in_cinemas" | "digital_release" | "physical_release" | "quality" | "last_search";

export type WeekColumnHeader = "short" | "long" | "short_date" | "date";

export type WorkspaceCounts = { downloads: number, health_issues: number, };
