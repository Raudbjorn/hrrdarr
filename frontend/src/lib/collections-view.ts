// Pure helpers for the Movie Collections panel. Policy rules mirror src/collections.rs.
import { formatInstant } from './instant.ts';
import type { CollectionFilter, CollectionMemberState, CollectionMovie, CollectionPatch, CollectionProgress, CollectionQuery, CollectionRefreshCommand, CollectionSearchRequest, CollectionSort, CommandStatus, ImportListExclusionInput, MinimumAvailability, MovieCollection, MovieRating } from './api.generated';

// The catalog stores TMDB identities, not provider-supplied playback URLs.
export const movieTrailers = (id: number | null): string | null =>
  id !== null && Number.isSafeInteger(id) && id > 0 ? `https://www.themoviedb.org/movie/${id}/videos` : null;

export const PAGE_SIZE = 25;
export const POLL_INTERVAL_MS = 1_000;
export const POLL_MAX_MS = 5 * 60_000;
/** Search-on-add progress is re-read while searches are outstanding: first after 2 s, then backing off to every 30 s. */
export const SEARCH_POLL_MIN_MS = 2_000;
export const SEARCH_POLL_MAX_MS = 30_000;
export const nextSearchPollDelay = (ms: number): number => Math.min(Math.max(ms, SEARCH_POLL_MIN_MS) * 2, SEARCH_POLL_MAX_MS);
/** Keeps only selected ids that are still on the visible page, so bulk actions never reach hidden rows. */
export const visibleSelection = (selected: readonly number[], items: readonly Pick<MovieCollection, 'id'>[]): number[] => {
  const visible = new Set(items.map(i => i.id));
  return selected.filter(id => visible.has(id));
};
/** True while the open collection or any listed collection still has search-on-add work outstanding. */
export const searchesOutstanding = (detail: Pick<MovieCollection, 'searches_pending'> | null, items: readonly Pick<MovieCollection, 'searches_pending'>[]): boolean =>
  (detail?.searches_pending ?? 0) > 0 || items.some(c => c.searches_pending > 0);
export const MAX_QUERY_LENGTH = 100;
export const AVAILABILITIES: readonly MinimumAvailability[] = ['tba', 'announced', 'in_cinemas', 'released'];
export const AVAILABILITY_LABELS: Record<MinimumAvailability, string> = {
  tba: 'TBA', announced: 'Announced', in_cinemas: 'In cinemas', released: 'Released',
};
export type MonitorFilter = CollectionFilter;
export type CollectionLayout = 'overview' | 'list';

export const COLLECTION_FILTERS: readonly { value: CollectionFilter; label: string }[] = [
  { value: 'all', label: 'All collections' },
  { value: 'monitored', label: 'Monitored' },
  { value: 'unmonitored', label: 'Unmonitored' },
  { value: 'missing', label: 'Missing movies' },
  { value: 'complete', label: 'Complete' },
  { value: 'incomplete_policy', label: 'Needs policy' },
];

export const COLLECTION_SORTS: readonly { value: CollectionSort; label: string }[] = [
  { value: 'title', label: 'Title' },
  { value: 'movie_count', label: 'Movie count' },
  { value: 'missing_count', label: 'Missing movies' },
  { value: 'monitored', label: 'Monitored' },
  { value: 'last_sync', label: 'Last synced' },
];

export type CollectionOverviewOptions = {
  posterSize: 'small' | 'medium' | 'large';
  showOverview: boolean;
  showPolicy: boolean;
  showProgress: boolean;
  showLastSync: boolean;
};

export function defaultCollectionOverviewOptions(): CollectionOverviewOptions {
  return {
    posterSize: 'medium',
    showOverview: true,
    showPolicy: true,
    showProgress: true,
    showLastSync: true,
  };
}

const COLLECTION_OPTIONS_KEY = 'hrrdarr.collections.overview-options.v1';

export function loadCollectionOverviewOptions(): CollectionOverviewOptions {
  const base = defaultCollectionOverviewOptions();
  try {
    if (typeof localStorage === 'undefined') return base;
    const raw = localStorage.getItem(COLLECTION_OPTIONS_KEY);
    if (!raw) return base;
    const obj = JSON.parse(raw) as Record<string, unknown>;
    return {
      posterSize: obj.posterSize === 'small' || obj.posterSize === 'medium' || obj.posterSize === 'large' ? obj.posterSize : base.posterSize,
      showOverview: typeof obj.showOverview === 'boolean' ? obj.showOverview : base.showOverview,
      showPolicy: typeof obj.showPolicy === 'boolean' ? obj.showPolicy : base.showPolicy,
      showProgress: typeof obj.showProgress === 'boolean' ? obj.showProgress : base.showProgress,
      showLastSync: typeof obj.showLastSync === 'boolean' ? obj.showLastSync : base.showLastSync,
    };
  } catch {
    return base;
  }
}

export function saveCollectionOverviewOptions(value: CollectionOverviewOptions): void {
  try {
    if (typeof localStorage === 'undefined') return;
    localStorage.setItem(COLLECTION_OPTIONS_KEY, JSON.stringify(value));
  } catch {
    // ignore storage errors
  }
}

export type CollectionsFooterSummary = {
  totalCollections: number;
  visibleCollections: number;
  monitoredCollections: number;
  unmonitoredCollections: number;
  totalMovies: number;
  inLibraryMovies: number;
  missingMovies: number;
  downloadedMovies: number;
  pendingSearches: number;
  incompletePolicyCount: number;
};

export function summarizeCollections(
  items: readonly MovieCollection[],
  total: number,
): CollectionsFooterSummary {
  let monitoredCollections = 0;
  let totalMovies = 0;
  let inLibraryMovies = 0;
  let missingMovies = 0;
  let downloadedMovies = 0;
  let pendingSearches = 0;
  let incompletePolicyCount = 0;
  for (const c of items) {
    if (c.monitored) monitoredCollections += 1;
    totalMovies += c.movie_count;
    inLibraryMovies += c.library_movie_count;
    missingMovies += c.missing_movie_count;
    downloadedMovies += c.progress?.downloaded ?? 0;
    pendingSearches += c.searches_pending;
    if (!policyComplete(c)) incompletePolicyCount += 1;
  }
  return {
    totalCollections: total,
    visibleCollections: items.length,
    monitoredCollections,
    unmonitoredCollections: Math.max(0, items.length - monitoredCollections),
    totalMovies,
    inLibraryMovies,
    missingMovies,
    downloadedMovies,
    pendingSearches,
    incompletePolicyCount,
  };
}

export type PolicyDraft = {
  qualityProfileId: string; // '' means unset
  rootFolderId: string;
  minimumAvailability: string;
  searchOnAdd: boolean;
  tagIds: number[];
};
type Policy = Pick<MovieCollection, 'quality_profile_id' | 'root_folder_id' | 'minimum_availability'> & {
  policy_complete?: boolean;
};

export const isAvailability = (value: unknown): value is MinimumAvailability =>
  typeof value === 'string' && (AVAILABILITIES as readonly string[]).includes(value);

/** Server rule: monitoring needs quality profile, root folder, minimum availability, and search_on_add. */
export const policyComplete = (c: Policy): boolean =>
  c.policy_complete !== undefined
    ? c.policy_complete
    : c.quality_profile_id !== null && c.root_folder_id !== null && c.minimum_availability !== null;

export const draftOf = (c: MovieCollection): PolicyDraft => ({
  qualityProfileId: c.quality_profile_id === null ? '' : String(c.quality_profile_id),
  rootFolderId: c.root_folder_id === null ? '' : String(c.root_folder_id),
  minimumAvailability: c.minimum_availability ?? '',
  searchOnAdd: c.search_on_add,
  tagIds: [...c.tag_ids].sort((a, b) => a - b),
});

const idOrNull = (text: string): number | null => {
  if (text === '') return null;
  const n = Number(text);
  return Number.isSafeInteger(n) && n > 0 ? n : null;
};

/** “No change” omits a field; false still explicitly disables monitoring or search. */
export function bulkPolicyPatch(draft: CollectionPatch): CollectionPatch {
  return Object.fromEntries(Object.entries(draft).filter(([, value]) => value !== undefined));
}

/** Complete policy patch (all five fields) built from the draft. */
export function policyPatch(draft: PolicyDraft): CollectionPatch {
  return {
    quality_profile_id: idOrNull(draft.qualityProfileId),
    root_folder_id: idOrNull(draft.rootFolderId),
    minimum_availability: isAvailability(draft.minimumAvailability) ? draft.minimumAvailability : null,
    search_on_add: draft.searchOnAdd,
    tag_ids: [...new Set(draft.tagIds)].sort((a, b) => a - b),
  };
}

export function draftDirty(draft: PolicyDraft, c: MovieCollection): boolean {
  const a = draftOf(c), b = draft;
  return a.qualityProfileId !== b.qualityProfileId || a.rootFolderId !== b.rootFolderId
    || a.minimumAvailability !== b.minimumAvailability || a.searchOnAdd !== b.searchOnAdd
    || JSON.stringify(a.tagIds) !== JSON.stringify([...new Set(b.tagIds)].sort((x, y) => x - y));
}

export const monitorPatch = (monitored: boolean): CollectionPatch => ({ monitored });
export const libraryMonitorPatch = (monitored: boolean): CollectionPatch => ({ monitor_movies: monitored });

export function toggleId(ids: readonly number[], id: number, on: boolean): number[] {
  const rest = ids.filter(x => x !== id);
  return on ? [...rest, id].sort((a, b) => a - b) : rest;
}

export function listQuery(
  filter: MonitorFilter,
  text: string,
  page: number,
  sort: CollectionSort = 'title',
  descending = false,
): CollectionQuery {
  const q = text.trim().slice(0, MAX_QUERY_LENGTH);
  const base: CollectionQuery = {
    limit: PAGE_SIZE,
    offset: Math.max(0, page) * PAGE_SIZE,
    ...(q ? { q } : {}),
  };
  if (filter === 'monitored' || filter === 'unmonitored') {
    base.monitored = filter === 'monitored';
  } else if (filter !== 'all') {
    base.filter = filter;
  }
  if (sort !== 'title') base.sort = sort;
  if (descending) base.descending = true;
  return base;
}

export const pageCount = (total: number): number => Math.max(1, Math.ceil(Math.max(0, total) / PAGE_SIZE));

export const membersLoaded = (c: MovieCollection) => c.graph_complete && !c.refresh_failed;

export const countsLabel = (c: MovieCollection): string =>
  c.refresh_failed ? 'Member refresh failed. Known movies may be out of date.' :
  !c.graph_complete ? 'Members not loaded yet' :
  `${c.library_movie_count} of ${c.movie_count} in library, ${c.missing_movie_count} missing`;

export const pendingSearchesLabel = (c: Pick<MovieCollection, 'searches_pending'>): string =>
  `${c.searches_pending} search-on-add ${c.searches_pending === 1 ? 'search' : 'searches'} not finished`;

export function lastSyncLabel(value: string | null): string {
  if (!value) return 'Never synced';
  const ms = Date.parse(value);
  return Number.isNaN(ms) ? 'Never synced' : `Synced ${formatInstant(ms)}`;
}

export function policySummary(
  c: Policy & Pick<MovieCollection, 'root_folder_path' | 'search_on_add' | 'tag_ids'>,
  profileNames: ReadonlyMap<number, string>,
): string {
  if (c.quality_profile_id === null && c.root_folder_id === null && c.minimum_availability === null) return 'No policy configured';
  const profile = c.quality_profile_id === null ? 'no profile' : (profileNames.get(c.quality_profile_id) ?? `profile ${c.quality_profile_id}`);
  const root = c.root_folder_id === null ? 'no root folder' : (c.root_folder_path ?? `root folder ${c.root_folder_id}`);
  const availability = isAvailability(c.minimum_availability) ? AVAILABILITY_LABELS[c.minimum_availability] : 'no availability';
  const extras = [c.search_on_add ? 'search on add' : '', c.tag_ids.length ? `${c.tag_ids.length} tag${c.tag_ids.length === 1 ? '' : 's'}` : ''].filter(Boolean);
  return [profile, root, availability, ...extras].join(' · ') + (policyComplete(c) ? '' : ' (incomplete)');
}

export const ACTIVE_STATUSES: readonly CommandStatus[] = ['queued', 'running', 'retry_wait'];
export const isActive = (status: CommandStatus): boolean => ACTIVE_STATUSES.includes(status);
export const isTerminal = (status: CommandStatus): boolean => !isActive(status);

const STATUS_TEXT: Record<CommandStatus, string> = {
  queued: 'Queued', running: 'Running', retry_wait: 'Waiting to retry', succeeded: 'Succeeded', failed: 'Failed', cancelled: 'Cancelled',
};
export const statusText = (status: CommandStatus): string => STATUS_TEXT[status] ?? status;

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

export function refreshSummary(cmd: CollectionRefreshCommand): string {
  const head = `Refresh ${statusText(cmd.status).toLowerCase()}`;
  if (isActive(cmd.status)) return `${head}.`;
  const body = `${plural(cmd.collections_checked, 'collection')} checked, ${cmd.collections_failed} failed, ${plural(cmd.movies_added, 'movie')} added`;
  const searches = cmd.searches_requested > 0
    ? `, ${plural(cmd.searches_requested, 'search', 'searches')} requested (${cmd.searches_pending} not finished)` : '';
  const error = cmd.error_code ? ` Error: ${cmd.error_code}.` : '';
  return `${head}: ${body}${searches}.${error}`;
}

const SEARCH_DEFERRALS: Record<string, string> = {
  no_search_indexer: 'no enabled movie indexer has automatic search',
  command_history_full: 'the command queue has no room for background searches',
  key_unavailable: 'the release key is unavailable',
  search_on_add_target_limit: 'too many indexers for one search',
  metadata_pending: 'fetching movie details first',
  metadata_refresh_failed: 'movie details could not be refreshed',
};
const SKIP_TEXT: Record<string, string> = { not_monitored: 'movie no longer monitored', excluded: 'movie excluded', metadata_unavailable: 'movie details unavailable' };

/** One-line state of the search-on-add intent a collection committed when adding a movie. */
export function searchRequestText(request: CollectionSearchRequest | null): string {
  if (!request) return '';
  if (request.status === 'skipped') return `search skipped (${SKIP_TEXT[request.skip_reason ?? ''] ?? request.skip_reason ?? 'unknown reason'})`;
  if (request.status === 'admitted') return request.active_searches > 0 ? `searching (${plural(request.active_searches, 'indexer')})` : 'search done';
  if (!request.error_code) return 'search queued';
  const reason = SEARCH_DEFERRALS[request.error_code] ?? request.error_code;
  return `search waiting: ${reason}; retrying automatically`;
}

/** Member states in display order; the six counts of a collection's progress sum to its total. */
export const MEMBER_STATES: readonly CollectionMemberState[] = ['downloaded', 'no_file', 'available', 'announced', 'unknown', 'excluded'];
export const MEMBER_STATE_LABELS: Record<CollectionMemberState, string> = {
  downloaded: 'Downloaded', no_file: 'In library, no file', available: 'Available to add', announced: 'Announced', unknown: 'Release unknown', excluded: 'Excluded',
};
export const memberStateText = (state: CollectionMemberState): string => MEMBER_STATE_LABELS[state] ?? state;

/** Share of members downloaded, 0 to 100, for a progress bar; an empty collection is 0. */
export const downloadedPercent = (p: Pick<CollectionProgress, 'downloaded' | 'total'>): number =>
  p.total > 0 ? Math.round(Math.min(Math.max(p.downloaded / p.total, 0), 1) * 100) : 0;

/** e.g. "2 of 5 downloaded · 1 in library, no file · 1 announced"; zero counts are left out. */
export function progressLabel(p: CollectionProgress): string {
  const head = `${p.downloaded} of ${p.total} downloaded`;
  const parts = MEMBER_STATES.filter(s => s !== 'downloaded' && p[s] > 0).map(s => `${p[s]} ${MEMBER_STATE_LABELS[s].toLowerCase()}`);
  return [head, ...parts].join(' · ');
}

const RATING_SOURCES: Record<string, string> = { tmdb: 'TMDb', imdb: 'IMDb', metacritic: 'Metacritic', rotten_tomatoes: 'Rotten Tomatoes', trakt: 'Trakt' };
const ratingValue = (r: MovieRating): string => {
  if (!Number.isFinite(r.value)) return '?';
  // Percent-scale sources are whole numbers; ten-point scales keep one decimal.
  return r.source === 'metacritic' || r.source === 'rotten_tomatoes' ? `${Math.round(r.value)}%` : r.value.toFixed(1);
};
/** e.g. "TMDb 7.5 (120 votes) · Rotten Tomatoes 91%"; empty when unrated. */
export function ratingsLabel(ratings: readonly MovieRating[]): string {
  return ratings.map(r => {
    const name = RATING_SOURCES[r.source] ?? r.source;
    const votes = r.votes > 0 ? ` (${r.votes.toLocaleString('en')} ${r.votes === 1 ? 'vote' : 'votes'})` : '';
    return `${name} ${ratingValue(r)}${votes}`;
  }).join(' · ');
}

/**
 * Translated title first when the provider translated it into the interface language; the
 * original-language title is added when it differs from what is shown.
 */
export function titleLines(m: Pick<CollectionMovie, 'title' | 'translated_title' | 'original_title'>): { primary: string; secondary: string[] } {
  const primary = m.translated_title ?? m.title;
  const secondary: string[] = [];
  if (m.translated_title && m.translated_title !== m.title) secondary.push(m.title);
  if (m.original_title && m.original_title !== primary && m.original_title !== m.title) secondary.push(`Original title: ${m.original_title}`);
  return { primary, secondary };
}

/** Artwork routes are same-origin server paths; anything else is never used as an image source. */
export const artworkSrc = (path: string | null | undefined): string | null =>
  typeof path === 'string' && /^\/api\/v1\/artwork\/(movie|series|collection|person)\/[1-9]\d{0,15}\/[a-z]+$/.test(path) ? path : null;

/** Import-list exclusion for a member, or null when the member has no TMDb identity. */
export function exclusionInput(m: Pick<CollectionMovie, 'tmdb_id' | 'title' | 'year'>): ImportListExclusionInput | null {
  if (m.tmdb_id === null || !Number.isSafeInteger(m.tmdb_id) || m.tmdb_id <= 0) return null;
  const title = m.title.trim().slice(0, 1024);
  if (!title) return null;
  const year = m.year !== null && m.year >= 1 && m.year <= 9999 ? m.year : undefined;
  return { media_type: 'movies', external_id: m.tmdb_id, title, ...(year === undefined ? {} : { year }) };
}

/** What the exclusion editor can do for a member. */
export type ExclusionAction = { kind: 'add' } | { kind: 'remove'; id: number } | { kind: 'imported' } | { kind: 'none' };
export function exclusionAction(m: Pick<CollectionMovie, 'tmdb_id' | 'title' | 'year' | 'exclusion'>): ExclusionAction {
  if (m.exclusion?.list_exclusion_id != null) return { kind: 'remove', id: m.exclusion.list_exclusion_id };
  if (m.exclusion?.imported) return { kind: 'imported' };
  return exclusionInput(m) ? { kind: 'add' } : { kind: 'none' };
}
