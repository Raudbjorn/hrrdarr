import { formatSeconds } from './instant.ts';
import type {
  ImportList, ImportListImplementation, ImportListInput, ImportListItem, ImportListMonitor, ImportListRun, ImportListSettingValue, ImportListTestResult,
  ImportListExclusionInput, MediaDomain, MinimumAvailability, SeriesType, ImportListAuthorization,
} from './api.generated';
import type { Result } from './api';

export const MAX_NAME_BYTES = 128;
export const MAX_TAGS = 200;
export const MAX_INTERVAL_MINUTES = 43_200;
export const MAX_SAFE_ID = Number.MAX_SAFE_INTEGER;
export const MAX_TITLE_BYTES = 1024;

export type ImportListDraft = {
  id?: string; revision?: number;
  name: string; implementation: string; media: MediaDomain;
  enabled: boolean; enableAutomaticAdd: boolean; searchOnAdd: boolean;
  monitor: ImportListMonitor; monitorNewItems: 'all' | 'none';
  /** Select values: '' means not chosen. */
  qualityProfileId: string; rootFolderId: string;
  minimumAvailability: MinimumAvailability; seriesType: SeriesType; seasonFolder: boolean;
  intervalMinutes: number | string;
  tagIds: number[];
  settings: Record<string, ImportListSettingValue>;
  /** Typed secret values; blank means unchanged (edit) or unset (create). Never populated from the server. */
  secrets: Record<string, string>;
  /** Secrets to clear on save. */
  cleared: string[];
  /**
   * Settings the saved list did not have, filled from schema defaults when it was opened, with the
   * value filled in. An edit omits each while it still holds that value, so the server keeps its
   * own behaviour for it (for example a list saved before a provider gained new filters).
   */
  defaulted?: Record<string, ImportListSettingValue>;
};

export const MONITOR_LABELS: Readonly<Record<ImportListMonitor, string>> = {
  all: 'All', none: 'None', first_season: 'First season only', last_season: 'Last season only',
  future: 'Future episodes', recent: 'Recent episodes', missing: 'Missing episodes', existing: 'Existing episodes',
  pilot: 'Pilot episode', monitor_specials: 'Monitor specials', unmonitor_specials: 'Unmonitor specials',
  movie_and_collection: 'Movie and collection',
};
export const SERIES_TYPES: readonly { value: SeriesType; label: string }[] = [
  { value: 'standard', label: 'Standard' }, { value: 'daily', label: 'Daily' }, { value: 'anime', label: 'Anime' },
];
export const AVAILABILITIES: readonly { value: MinimumAvailability; label: string }[] = [
  { value: 'tba', label: 'To be announced' }, { value: 'announced', label: 'Announced' },
  { value: 'in_cinemas', label: 'In cinemas' }, { value: 'released', label: 'Released' },
];
export const DOMAIN_LABELS: Readonly<Record<MediaDomain, string>> = { tv: 'TV', movies: 'Movies' };

export function monitorOptions(media: MediaDomain | null): readonly { value: ImportListMonitor; label: string }[] {
  const values: ImportListMonitor[] = media === 'tv'
    ? ['all', 'none', 'first_season', 'last_season', 'future', 'recent', 'missing', 'existing', 'pilot', 'monitor_specials', 'unmonitor_specials']
    : media === 'movies' ? ['all', 'none', 'movie_and_collection'] : ['all', 'none'];
  return values.map(value => ({ value, label: media === 'movies' && value === 'all' ? 'Monitored'
    : media === 'movies' && value === 'none' ? 'Not monitored' : MONITOR_LABELS[value] }));
}

/** Which domain-specific default controls apply; mirrors the server's domain rules. */
export const domainFields = (media: MediaDomain) => ({
  seriesType: media === 'tv', seasonFolder: media === 'tv', minimumAvailability: media === 'movies',
});

/** Domains a draft may choose for an implementation. */
export const supportedDomains = (impl: ImportListImplementation): MediaDomain[] => impl.domains.filter(d => d === 'tv' || d === 'movies');

const TRAKT_CHARTS = ['popular', 'trending', 'anticipated', 'watched', 'recommended', 'boxoffice'];
/** TV user lists Trakt filters by years, rating and genres. */
const TRAKT_FILTERED_USER_LISTS = ['user_watchlist', 'user_watched', 'user_list'];
const TMDB_CHARTS = ['popular', 'top_rated', 'upcoming', 'now_playing'];
/** Options of a mode select that the server refuses for TV lists. */
const MOVIE_ONLY_OPTIONS: Readonly<Record<string, readonly string[]>> = {
  'trakt.list_type': ['boxoffice'],
};

export const targetIdLabel = (draft: ImportListDraft, name: string) =>
  draft.implementation === 'tmdb' && name === 'target_id' &&
  !(draft.settings.list_type === 'company' && draft.settings.with_companies) ? `TMDb ${draft.settings.list_type} ID` : null;

/** The options of a select the server accepts for this domain. One whose service closed shows only while it is chosen. */
export const fieldOptions = (impl: ImportListImplementation, field: ImportListImplementation['fields'][number], media: MediaDomain, chosen?: unknown): string[] =>
  field.options.filter(o => (o === chosen || !field.discontinued_options.includes(o)) &&
    (media === 'movies' || !MOVIE_ONLY_OPTIONS[`${impl.implementation}.${field.name}`]?.includes(o)));

/**
 * Whether the chosen preset, list type or status uses a field. Mirrors the cross-field rules in
 * `src/import_lists/providers` (rss, trakt, tmdb, anilist): a field that does not apply is neither
 * shown nor submitted. The draft keeps its value, so switching back restores it.
 */
export function fieldApplies(impl: ImportListImplementation, settings: Readonly<Record<string, unknown>>, media: MediaDomain, name: string): boolean {
  // An unset mode means the server's default, which the schema declares.
  const mode = (field: string) => String(settings[field] || (impl.fields.find(f => f.name === field)?.default ?? ''));
  const tv = media === 'tv';
  switch (impl.implementation) {
    case 'rss':
      if (name === 'url') return mode('preset') === 'custom';
      return name !== 'imdb_id' || mode('preset') !== 'custom';
    case 'trakt': {
      const type = mode('list_type'), chart = TRAKT_CHARTS.includes(type);
      switch (name) {
        case 'period': return type === 'watched' || type === 'recommended';
        case 'watchlist_sort': return type === 'user_watchlist';
        case 'watched_progress': return tv && type === 'user_watched';
        case 'years': case 'rating': case 'genres': return chart || (tv && TRAKT_FILTERED_USER_LISTS.includes(type));
        case 'certifications': return chart && !tv;
        case 'username': return type.startsWith('user_');
        case 'list_slug': return type === 'user_list';
        case 'smart_list_id': return type === 'smart_list';
        default: return true;
      }
    }
    case 'tmdb': {
      const chart = TMDB_CHARTS.includes(mode('list_type'));
      if (name === 'target_id') return !chart;
      if (name === 'with_companies' || name === 'without_companies') return chart || mode('list_type') === 'company';
      return chart || !['vote_average_min', 'vote_count_min', 'certification', 'with_genres', 'without_genres', 'original_language'].includes(name);
    }
    case 'anilist': return !name.startsWith('import_') || mode('status') === 'multiple';
    default: return true;
  }
}

export function blankDraft(impl: ImportListImplementation, media: MediaDomain = supportedDomains(impl)[0] ?? 'tv'): ImportListDraft {
  const settings: Record<string, ImportListSettingValue> = {};
  for (const f of impl.fields) if (!f.secret && f.default !== null) settings[f.name] = f.default;
  return {
    name: impl.label, implementation: impl.implementation, media,
    enabled: true, enableAutomaticAdd: true, searchOnAdd: false, monitor: 'all', monitorNewItems: 'all',
    qualityProfileId: '', rootFolderId: '', minimumAvailability: 'released', seriesType: 'standard', seasonFolder: true,
    // Never below the minimum for this domain and the default settings (RSS movie lists: 12 h).
    intervalMinutes: Math.max(impl.default_interval_minutes, minimumInterval(impl, settings, media)),
    tagIds: [], settings, secrets: {}, cleared: [], defaulted: {},
  };
}

/**
 * Switching domain drops everything scoped to the old domain (tags, profile, root, tv-only monitor
 * modes). Given the implementation, an interval below the new domain's minimum is raised to it.
 */
export function withDomain(draft: ImportListDraft, media: MediaDomain, impl?: ImportListImplementation): ImportListDraft {
  if (draft.media === media) return draft;
  const settings = { ...draft.settings };
  // A preset or list type the new domain does not offer falls back to its default.
  for (const f of impl?.fields ?? []) {
    const value = settings[f.name];
    if (!impl || f.kind !== 'select' || typeof value !== 'string' || !f.options.includes(value) || fieldOptions(impl, f, media).includes(value)) continue;
    if (f.default === null) delete settings[f.name]; else settings[f.name] = f.default;
  }
  const floor = impl ? minimumInterval(impl, settings, media) : 0;
  const current = Number(draft.intervalMinutes);
  return {
    ...draft, media, settings, tagIds: [], qualityProfileId: '', rootFolderId: '',
    monitor: monitorOptions(media).some(o => o.value === draft.monitor) ? draft.monitor : 'all',
    intervalMinutes: Number.isFinite(current) && current < floor ? floor : draft.intervalMinutes,
  };
}

export function draftFromList(list: ImportList, impl: ImportListImplementation): ImportListDraft {
  const base = blankDraft(impl, list.media_type);
  return {
    ...base, id: list.id, revision: list.revision, name: list.name, enabled: list.enabled,
    enableAutomaticAdd: list.enable_automatic_add, searchOnAdd: list.search_on_add, monitor: list.monitor, monitorNewItems: list.monitor_new_items ?? 'all',
    qualityProfileId: list.quality_profile_id === null ? '' : String(list.quality_profile_id),
    rootFolderId: list.root_folder_id === null ? '' : String(list.root_folder_id),
    minimumAvailability: list.minimum_availability ?? base.minimumAvailability,
    seriesType: list.series_type ?? base.seriesType, seasonFolder: list.season_folder ?? base.seasonFolder,
    intervalMinutes: list.interval_minutes, tagIds: [...list.tag_ids],
    settings: { ...base.settings, ...list.settings }, secrets: {}, cleared: [],
    defaulted: Object.fromEntries(Object.entries(base.settings).filter(([name]) => !(name in list.settings))),
  };
}

/** Settings an edit still holds at the default it was filled with; they are not submitted. */
const stillDefaulted = (draft: ImportListDraft, name: string, value: ImportListSettingValue | undefined): boolean =>
  draft.defaulted !== undefined && name in draft.defaulted && draft.defaulted[name] === value;

/**
 * AniList lists saved before the airing filters existed import every airing status. That holds
 * while the edit leaves every airing filter at its filled-in default; changing one submits it, and
 * the server then applies the airing filters.
 */
export function legacyAiringNote(draft: ImportListDraft, impl: ImportListImplementation): string {
  if (impl.implementation !== 'anilist') return '';
  const airing = impl.fields.filter(f => f.name.startsWith('airing_')).map(f => f.name);
  return airing.length > 0 && airing.every(name => stillDefaulted(draft, name, draft.settings[name]))
    ? 'This list was saved before airing filters existed and imports every airing status until you change one.'
    : '';
}

const CONTROL = /[\u0000-\u001f\u007f-\u009f]/;
const fail = <T>(error: string): Result<T> => ({ ok: false, error });
const bytes = (text: string) => new TextEncoder().encode(text).length;
const positiveId = (text: string): number | null => {
  if (!/^[0-9]+$/.test(text)) return null;
  const n = Number(text);
  return Number.isSafeInteger(n) && n >= 1 ? n : null;
};
/** Same shape the server enforces: http(s), a host, no credentials, no fragment. */
export function validHttpUrl(text: string): boolean {
  const match = /^https?:\/\/([^/?#\s]+)([^#\s]*)$/i.exec(text);
  return !!match && !match[1].includes('@');
}

/**
 * The generated schema declares provider, domain and option polling limits. Works for drafts
 * and saved lists alike: only the settings and domain choose the minimum.
 */
export function minimumInterval(impl: ImportListImplementation, settings: Readonly<Record<string, unknown>>, media: MediaDomain): number {
  const domain = (impl.domain_min_interval_minutes ?? []).find(d => d.media_type === media)?.minutes ?? 0;
  return impl.fields.reduce((minimum, field) => {
    const value = settings[field.name];
    return typeof value === 'string' ? Math.max(minimum, field.option_minimum_minutes?.[value] ?? 0) : minimum;
  }, Math.max(impl.min_interval_minutes, domain));
}

/** Application-level secrets satisfied by server env defaults (`oauth_defaults::env_var_for`). */
const ENV_BACKED_SECRETS: Readonly<Record<string, readonly string[]>> = {
  tmdb: ['access_token'],
  tmdb_tv_list: ['access_token'],
  tmdb_tv_discover: ['access_token'],
  tmdb_tv_person: ['access_token'],
  tmdb_movie_person: ['access_token'],
  trakt: ['client_id'],
  simkl: ['client_id'],
  mal: ['client_id'],
};

/** Whether the server environment supplies this application secret without storing it on the list. */
export const envSatisfiesSecret = (impl: ImportListImplementation, secretName: string): boolean =>
  impl.oauth_setup?.env_configured === true && (ENV_BACKED_SECRETS[impl.implementation]?.includes(secretName) ?? false);

/** Client mirror of server validation; the server stays authoritative. */
export function buildInput(draft: ImportListDraft, impl: ImportListImplementation, storedSecrets: readonly string[] = []): Result<ImportListInput> {
  const name = draft.name;
  if (name === '' || name !== name.trim() || CONTROL.test(name) || bytes(name) > MAX_NAME_BYTES)
    return fail(`Name requires 1 to ${MAX_NAME_BYTES} bytes without control characters or surrounding whitespace.`);
  if (!supportedDomains(impl).includes(draft.media)) return fail(`${impl.label} does not support the ${DOMAIN_LABELS[draft.media]} domain.`);
  const tv = draft.media === 'tv';
  if (!monitorOptions(draft.media).some(o => o.value === draft.monitor)) return fail(draft.media === 'movies' ? 'Movie lists monitor a movie, its collection, or neither.' : 'Choose a TV monitoring option.');
  const interval = typeof draft.intervalMinutes === 'number' ? draft.intervalMinutes : Number(draft.intervalMinutes);
  const minimum = minimumInterval(impl, draft.settings, draft.media);
  if (draft.intervalMinutes === '' || !Number.isSafeInteger(interval) || interval < minimum || interval > MAX_INTERVAL_MINUTES)
    return fail(`Interval must be a whole number from ${minimum} to ${MAX_INTERVAL_MINUTES} minutes.`);
  const profile = draft.qualityProfileId === '' ? null : positiveId(draft.qualityProfileId);
  const root = draft.rootFolderId === '' ? null : positiveId(draft.rootFolderId);
  if ((draft.qualityProfileId !== '' && profile === null) || (draft.rootFolderId !== '' && root === null)) return fail('Profile and root folder IDs must be positive.');
  if (draft.enabled && draft.enableAutomaticAdd && (profile === null || root === null))
    return fail('Automatic add requires a quality profile and a root folder.');
  if (draft.tagIds.length > MAX_TAGS || new Set(draft.tagIds).size !== draft.tagIds.length || draft.tagIds.some(t => !Number.isSafeInteger(t) || t < 1))
    return fail(`Tags require at most ${MAX_TAGS} distinct positive IDs.`);
  const settings: Record<string, ImportListSettingValue> = {};
  const secrets: Record<string, string | null> = {};
  for (const f of impl.fields) {
    if (!fieldApplies(impl, draft.settings, draft.media, f.name)) continue;
    if (f.secret) {
      const typed = draft.secrets[f.name] ?? '';
      if (typed !== '') {
        if (typed !== typed.trim() || CONTROL.test(typed)) return fail(`${f.label} must not contain control characters or surrounding whitespace.`);
        if (bytes(typed) > (f.max_length ?? 1024)) return fail(`${f.label} is too long.`);
        secrets[f.name] = typed;
      } else if (draft.cleared.includes(f.name)) secrets[f.name] = null;
      const after = f.name in secrets ? secrets[f.name] !== null : storedSecrets.includes(f.name);
      if (f.required && !after && !envSatisfiesSecret(impl, f.name)) return fail(`${f.label} is required.`);
      continue;
    }
    const value = draft.settings[f.name];
    if (f.kind === 'boolean') { settings[f.name] = value === true; continue; }
    if (f.kind === 'number') {
      const target = targetIdLabel(draft, f.name);
      if (value === undefined || (value as unknown) === '' || value === null) { if (f.required || target) return fail(`${target ?? f.label} is required.`); continue; }
      const n = typeof value === 'number' ? value : Number(value);
      if (!Number.isSafeInteger(n) || (f.min !== null && n < f.min) || (f.max !== null && n > f.max))
        return fail(`${target ?? f.label} must be a whole number from ${f.min ?? '-∞'} to ${f.max ?? '∞'}.`);
      settings[f.name] = n; continue;
    }
    const text = typeof value === 'string' ? value : '';
    // An empty optional field, select included, is omitted: the server applies its own default.
    if (text === '') { if (f.required) return fail(`${f.label} is required.`); continue; }
    if (text !== text.trim() || CONTROL.test(text)) return fail(`${f.label} must not contain control characters or surrounding whitespace.`);
    if (bytes(text) > (f.max_length ?? 512)) return fail(`${f.label} is too long.`);
    if (f.kind === 'select') {
      const options = fieldOptions(impl, f, draft.media, text);
      if (!options.includes(text)) return fail(`${f.label} must be one of ${options.map(o => f.option_labels?.[o] ?? o).join(', ')}.`);
    }
    if (f.kind === 'url' && text !== '' && !validHttpUrl(text)) return fail(`${f.label} must be an http(s) URL without credentials or a fragment.`);
    if (text !== '') settings[f.name] = text;
  }
  if (impl.implementation === 'trakt' && settings.list_type === 'smart_list' && (typeof settings.smart_list_id !== 'string' || !/^[a-z0-9-]+$/.test(settings.smart_list_id)))
    return fail('Enter a Smart List ID using lowercase letters, numbers and hyphens.');
  if (impl.implementation === 'tmdb_tv_list' && (settings.list_id === undefined) === (settings.account_list_id === undefined))
    return fail('Enter either a manual list ID or a list ID from your account.');
  if (impl.implementation === 'tmdb_tv_discover' && typeof settings.air_date_min_days === 'number' && typeof settings.air_date_max_days === 'number' && settings.air_date_min_days > settings.air_date_max_days)
    return fail('Earliest air date must come before or on the latest air date.');
  if ((impl.implementation === 'tmdb_tv_person' || impl.implementation === 'tmdb_movie_person') && !impl.fields.some(f => f.kind === 'boolean' && settings[f.name] === true))
    return fail('Choose cast appearances or at least one crew department.');
  return {
    ok: true,
    data: {
      name, implementation: draft.implementation, media_type: draft.media, enabled: draft.enabled,
      enable_automatic_add: draft.enableAutomaticAdd, search_on_add: draft.searchOnAdd, monitor: draft.monitor,
      ...(profile !== null ? { quality_profile_id: profile } : {}),
      ...(root !== null ? { root_folder_id: root } : {}),
      ...(tv ? { series_type: draft.seriesType, season_folder: draft.seasonFolder, monitor_new_items: draft.monitorNewItems } : { minimum_availability: draft.minimumAvailability }),
      interval_minutes: interval, tag_ids: [...draft.tagIds],
      // Validated above with their values; still-defaulted settings are left to the server.
      settings: Object.fromEntries(Object.entries(settings).filter(([name, value]) => !stillDefaulted(draft, name, value))),
      secrets,
      ...(draft.revision !== undefined ? { revision: draft.revision } : {}),
    },
  };
}

/** Plain-language text for the stable error classes the server reports. Unknown codes stay generic. */
export const ERROR_MESSAGES: Readonly<Record<string, string>> = {
  metadata_unavailable: 'Title details could not be retrieved. A later sync can retry this item.',
  library_conflict: 'This item conflicts with an existing library entry. Check the title and destination folder.',
  storage_unavailable: 'Storage was unavailable. A later sync can retry this item.',
  source_series_missing: 'The series is no longer available on the source server.',
  title_folder_unavailable: 'The saved folder format gives this title no usable folder name. Correct it in Naming settings.',
  add_rejected: 'The library rejected this item. Check the list settings and destination folder.',
  authentication: 'The list service rejected the credentials. Check the token or API key.',
  rate_limited: 'The list service is rate limiting requests. It will be retried later.',
  timeout: 'The list service took too long to answer.',
  transport: 'The list service could not be reached. Check the address and your network.',
  server_error: 'The list service reported an internal error. It will be retried later.',
  rejected: 'The list service refused the request. Check the list address and settings.',
  redirect: 'The list service redirected to another address, which is not followed.',
  host_denied: 'The list address points to a network the server is not allowed to contact.',
  invalid_response: 'The list service answered with data that is not a valid list.',
  resource_limit: 'The list is larger than the allowed maximum, so nothing was imported from it.',
  invalid_settings: 'The list settings are incomplete or invalid. Edit the list and check its fields.',
  discontinued: 'IMDb no longer lets other programs read its lists. Titles that were already added stay in the library; you can remove this list.',
  unsupported: 'This list type is not available for the chosen media type.',
  not_configured: 'The list needs more configuration before it can sync.',
  credentials_locked: 'Stored credentials could not be unlocked. Check the independently stored provider key.',
  key_unavailable: 'The provider key for stored credentials is unavailable.',
  interrupted: 'The sync stopped repeatedly while processing this list, so scheduled syncs of it are paused. Resume it, or use Sync now to start over.',
  no_search_indexer: 'Enable an automatic-search indexer for this media type; the search will retry.',
  search_on_add_target_limit: 'More automatic-search indexers are enabled than one search step can queue. Disable some for this media type; the search then continues.',
  command_history_full: 'The search queue is full. The request will retry when capacity is available.',
  provider_changed: 'Search provider settings changed. The request will retry with the current settings.',
  reconnect_required: 'The account authorization must be renewed. Open Authorization and reconnect; nothing was removed.',
  authorization_refreshing: 'The account token is being refreshed by another worker. The sync will retry.',
};
export const describeError = (code: string | null | undefined): string =>
  !code ? '' : ERROR_MESSAGES[code] ?? 'The sync failed for an unrecognised reason.';

/** The sentence for a failed import-list sync in System tasks (key `list-<id>`), or '' when the text is not a failure code. */
export const describeTaskFailure = (key: string, detail: string | null): string =>
  key.startsWith('list-') && detail !== null && Object.hasOwn(ERROR_MESSAGES, detail) ? ERROR_MESSAGES[detail] : '';

/** Search-on-add progress fields of a membership item. */
export type SearchProgress = Pick<ImportListItem, 'search_progress' | 'search_targets_total' | 'search_targets_admitted' | 'search_commands_admitted'>;

/** Admission is not a completed search or download; a partly admitted request is never called complete. */
export function describeSearch(status: string | null, error: string | null, progress?: SearchProgress): string {
  const state = progress?.search_progress ?? status;
  const queued = progress?.search_commands_admitted ?? null;
  const done = progress?.search_targets_admitted ?? null;
  const total = progress?.search_targets_total ?? null;
  const counts = queued !== null && done !== null ? `${done}${total !== null ? ` of ${total}` : ''} target${(total ?? done) === 1 ? '' : 's'}, ${queued} search${queued === 1 ? '' : 'es'} queued` : '';
  if (state === 'admitted') return counts ? `Search submitted (${counts}). Check Activity for results.` : 'Search submitted. Check Activity for results.';
  if (state === 'blocked') return `Search blocked${counts && done ? ` after ${counts}` : ''}: ${describeError(error)}`;
  if (state === 'partial') return `Search partly submitted (${counts}); the rest follows as queue capacity allows.${error ? ` Waiting: ${describeError(error)}` : ''}`;
  if (state === 'pending') return error ? `Search waiting: ${describeError(error)}` : 'Search waiting to start.';
  return '';
}

/** Plain-language summary of a test outcome; never includes remote content. */
export function describeTest(result: ImportListTestResult): string {
  if (result.ok) return `Reachable: ${result.item_count ?? 0} item${result.item_count === 1 ? '' : 's'} found. Nothing was added.`;
  return `Test failed: ${describeError(result.error ?? 'unknown')}`;
}

export const isRunActive = (run: Pick<ImportListRun, 'status'> | null | undefined): boolean => !!run && (run.status === 'queued' || run.status === 'running');
export const isRunTerminal = (run: Pick<ImportListRun, 'status'> | null | undefined): boolean => !!run && !isRunActive(run);
/** A run that the server stopped after repeated interruptions; only the list's newest such run can be resumed. */
export const isRunResumable = (run: Pick<ImportListRun, 'status' | 'error_code'> | null | undefined): boolean => !!run && run.status === 'failed' && run.error_code === 'interrupted';

export function describeRun(run: ImportListRun, currentSnapshot = true, recordOnly = false): string {
  // The server counts pending items from live membership, including record-only lists.
  const remaining = run.items_fetched - run.added - run.existing - run.excluded - run.unresolved - run.failed;
  if (recordOnly && currentSnapshot && run.fetched && run.status === 'succeeded' &&
      !run.added && !run.failed && !run.unresolved && remaining === run.pending) {
    const excluded = run.excluded ? ` · ${run.excluded} excluded` : '';
    return `Record only: ${run.items_fetched} found · ${run.existing} already in library${excluded} · ${run.pending} would be added.`;
  }
  let counts = `fetched ${run.items_fetched}, added ${run.added}, already in library ${run.existing}, excluded ${run.excluded}, unresolved ${run.unresolved}, failed ${run.failed}`;
  if (currentSnapshot && run.fetched) {
    counts += `, pending ${run.pending}`;
    if (remaining > run.pending) counts += `, unchanged ${remaining - run.pending}`;
  } else if (remaining > 0) {
    counts += `, pending or unchanged ${remaining}`;
  }
  switch (run.status) {
    case 'queued': return 'Queued: waiting for a worker.';
    case 'running': return `Running: ${counts}.`;
    case 'succeeded': return run.failed > 0
      ? `Completed with ${run.failed} ${run.failed === 1 ? 'failure' : 'failures'}: ${counts}.`
      : `Succeeded: ${counts}.`;
    default: return `Failed: ${describeError(run.error_code ?? 'unknown')} (${counts}).`;
  }
}

/** Sequential polling delay: 1 s, easing to 5 s. */
export const POLL_BASE_MS = 1000;
export const POLL_MAX_MS = 5000;
export const MAX_POLLS = 600;
export const pollDelay = (attempt: number): number => Math.min(POLL_MAX_MS, POLL_BASE_MS + Math.max(0, Math.floor(attempt / 5)) * 500);

/** Seconds since the epoch, as the server stores them. */
export function formatTime(seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined || !Number.isFinite(seconds) || seconds <= 0) return 'never';
  return formatSeconds(seconds);
}

/** One-line status for a configured list. */
export function listStatus(list: Pick<ImportList, 'last_sync_at' | 'last_error' | 'last_success_at'>): string {
  if (list.last_sync_at === null) return 'Not synced yet';
  return list.last_error ? `Last sync ${formatTime(list.last_sync_at)} failed: ${describeError(list.last_error)}`
    : `Last sync ${formatTime(list.last_sync_at)} succeeded`;
}

export const ITEM_STATE_LABELS: Readonly<Record<string, string>> = {
  pending: 'Pending', added: 'Added', existing: 'Already in library', excluded: 'Excluded', unresolved: 'Could not be matched', failed: 'Failed',
};

/** Exclusion form values to the server shape; the external id is the TVDB (tv) or TMDb (movies) id. */
export function buildExclusion(media: MediaDomain, externalId: string, title: string, year: string): Result<ImportListExclusionInput> {
  const id = positiveId(externalId.trim());
  if (id === null) return fail(`${media === 'tv' ? 'TVDB' : 'TMDb'} ID must be a positive whole number.`);
  if (title === '' || title !== title.trim() || CONTROL.test(title) || bytes(title) > MAX_TITLE_BYTES)
    return fail(`Title requires 1 to ${MAX_TITLE_BYTES} bytes without control characters or surrounding whitespace.`);
  let y: number | undefined;
  if (year.trim() !== '') {
    const n = /^[0-9]{1,4}$/.test(year.trim()) ? Number(year.trim()) : NaN;
    if (!(n >= 1 && n <= 9999)) return fail('Year must be 1 to 9999.');
    y = n;
  }
  return { ok: true, data: { media_type: media, external_id: id, title, ...(y !== undefined ? { year: y } : {}) } };
}

export const pageCount = (total: number, size: number): number => Math.max(1, Math.ceil(total / size));

// Account grants (Trakt and Simkl device codes, plex.tv PINs, MyAnimeList redirects). Every value
// shown comes from the status endpoint; tokens never do.

/** Display name of the service an implementation's grant belongs to. */
export const GRANT_LABELS: Readonly<Record<string, string>> = {
  trakt: 'Trakt', plex: 'Plex', simkl: 'Simkl', mal: 'MyAnimeList',
};
export const grantLabel = (implementation: string): string => GRANT_LABELS[implementation] ?? 'the service';
/** Says a service name in place of Trakt in the shared messages below. */
const named = (text: string, label: string): string => text.replaceAll('Trakt', label);

/** Why a connection needs the user again, in plain language. */
export const RECONNECT_REASONS: Readonly<Record<string, string>> = {
  refresh_rejected: 'Trakt refused the stored refresh token (it was revoked, expired or replaced).',
  refresh_ambiguous: 'A token refresh was sent but its answer was lost or unusable, so the old token may already be spent.',
  refresh_interrupted: 'A token refresh was interrupted before its answer was saved, so the old token may already be spent.',
  credentials_unreadable: 'The stored tokens could not be read with the current key, or belong to another list or service.',
};
/** Outcome classes of a finished device session. */
export const SESSION_ERRORS: Readonly<Record<string, string>> = {
  already_used: 'This code was already approved but its tokens were not received. Start again.',
  invalid_code: 'Trakt no longer recognises this code. Start again.',
  client_rejected: 'Trakt rejected the client id or client secret. Check them, save the list, and start again.',
  invalid_response: 'Trakt answered with data that could not be used. Start again.',
  invalid_settings: 'The list has no Trakt client id. Edit the list, then start again.',
  credentials_unreadable: 'The pending code could not be read with the current key. Start again.',
  slow_down: 'Trakt asked to check less often; the interval was widened.',
  server_error: 'Trakt reported an error; checking continues at the interval.',
  timeout: 'Trakt did not answer in time; checking continues at the interval.',
  transport: 'Trakt could not be reached; checking continues at the interval.',
  rejected: 'Trakt refused the check; checking continues at the interval.',
  account_mismatch: 'Trakt approved a different account than the user name this list names. Nothing was changed; sign in with that account or edit the user name.',
  account_unavailable: 'Trakt did not say which account was approved, so the approval was discarded. Start again.',
  code_rejected: 'Trakt refused the approval code (it was used, expired or does not match this client and redirect URL). Start again.',
  rate_limited: 'Trakt asked to slow down; start again in a moment.',
  completion_interrupted: "The exchange of Trakt's approval answer was interrupted; it may already be spent, so it is not sent again. Start again.",
};

/** Whether a completion outcome for `listId` belongs in the open authorization section (`open`).
 * Otherwise it is reported at the top of the panel, which is always visible. */
export const completionInSection = (open: string | null, listId: string | null): boolean =>
  listId !== null && open === listId;

/** Remaining whole seconds, measured on the server clock the status reported. */
export const secondsLeft = (until: number, serverTime: number): number => Math.max(0, Math.floor(until - serverTime));
export const formatCountdown = (seconds: number): string => {
  const s = Math.max(0, Math.floor(seconds));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
};

/** The parts of an account-grant status the shared polling helpers read (import lists and
 * notifications report the same shape). */
export type GrantStatus = Pick<ImportListAuthorization, 'session' | 'server_time'>;
/** Whether the panel should keep checking: a pending session that has not expired. */
export const sessionActive = (a: GrantStatus | null | undefined): boolean =>
  !!a?.session && a.session.status === 'pending' && a.server_time < a.session.expires_at;

/** Milliseconds until the server will accept the next poll (never below one second, never past expiry). */
export const AUTH_POLL_MIN_MS = 1000;
export const MAX_AUTH_POLLS = 1000;
export function authorizationPollDelay(a: GrantStatus): number {
  const s = a.session;
  if (!s) return AUTH_POLL_MIN_MS;
  const until = Math.min(s.next_poll_at, s.expires_at) - a.server_time;
  return Math.max(AUTH_POLL_MIN_MS, Math.min(until, 3600) * 1000 + 250);
}

/** One sentence for the connection state. `label` names the service (Trakt by default). */
export function describeAuthorization(a: ImportListAuthorization, label = 'Trakt'): string {
  switch (a.state) {
    case 'connected': return a.refresh_after === null
      ? `Connected with ${label}. This authorization does not expire; disconnect to stop using it.`
      : `Connected with ${label}. The token is refreshed automatically after ${formatTime(a.refresh_after)}.`;
    case 'refreshing': return `Connected with ${label}; the token is being refreshed.`;
    case 'reconnect_required': return `Reconnect required: ${named(RECONNECT_REASONS[a.reason ?? ''] ?? 'the authorization can no longer be used.', label)} The list keeps its items and library additions.`;
    default: return a.method === 'device' && label === 'Trakt'
      ? 'Not connected. Syncs use the static access token, if one is saved, or only public lists.'
      : `Not connected. Syncs use a saved ${label} token or public list, if any.`;
  }
}

/** One sentence for the session, if any. */
export function describeSession(a: ImportListAuthorization, label = 'Trakt'): string {
  const s = a.session;
  if (!s) return '';
  switch (s.status) {
    case 'pending': {
      if (a.server_time >= s.expires_at) return a.method === 'redirect'
        ? 'The authorization expired before it was completed. Start again.'
        : 'The code expired before it was approved. Start again.';
      const extra = s.error_code ? ` ${named(SESSION_ERRORS[s.error_code] ?? '', label)}` : '';
      if (a.method === 'redirect') return `Approve access on ${label}, then complete it here. Waiting for ${label} to send you back.${extra}`.trim();
      if (a.method === 'pin') return `Sign in on ${label} and approve PIN ${s.user_code}. Waiting for approval.${extra}`.trim();
      return `Enter code ${s.user_code} at ${s.verification_url}. Waiting for approval.${extra}`.trim();
    }
    // An approval only describes the current state while its connection lasts; after a later
    // reconnect requirement or disconnect the status line above is the whole story.
    case 'approved': return a.state === 'connected' || a.state === 'refreshing' ? 'Authorization approved. The list is connected.' : '';
    case 'denied': return `Authorization was denied on ${label}. Start again to retry.`;
    case 'expired': return 'The code expired before it was approved. Start again.';
    default: return named(SESSION_ERRORS[s.error_code ?? ''] ?? 'Authorization failed. Start again.', label);
  }
}

/** The `state` and `code` a MyAnimeList redirect carried, from a pasted address or a query
 * string; null unless both are present and the state has this server's shape (64 hex). */
export function redirectAnswer(input: string): { state: string; code: string } | null {
  const text = input.trim();
  if (!text || text.length > 4096) return null;
  let query = text;
  try { query = new URL(text).search; } catch { /* a bare query string */ }
  const params = new URLSearchParams(query.startsWith('?') ? query.slice(1) : query);
  const state = params.get('state') ?? '';
  const code = params.get('code') ?? '';
  if (!/^[0-9a-f]{64}$/i.test(state) || !/^[\x21-\x7e]{1,2048}$/.test(code)) return null;
  return { state, code };
}

/** Whether a fresh page load carries a MyAnimeList answer that the import lists should complete.
 * MyAnimeList redirects without a fragment, so the answer lands on the app root; a page already
 * routed elsewhere is left alone. */
export const landsAuthorizationAnswer = (search: string, hash: string): boolean =>
  (hash === '' || hash === '#' || hash === '#/') && redirectAnswer(search) !== null;
