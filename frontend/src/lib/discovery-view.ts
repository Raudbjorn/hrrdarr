// Pure helpers for movie discovery. Source and batch rules mirror src/library/discovery.rs.
import { artworkPath } from './artwork.ts';
import type { CommandStatus, DiscoveryBatch, DiscoveryFeed, DiscoveryMovie, DiscoveryQuery, DiscoverySort, MinimumAvailability } from './api.generated';

export type DiscoveryLayout = 'table' | 'posters' | 'overview';

export const DISCOVERY_SORTS: readonly { value: DiscoverySort; label: string; defaultDescending: boolean }[] = [
  { value: 'title', label: 'Title', defaultDescending: false },
  { value: 'popularity', label: 'Popularity', defaultDescending: true },
  { value: 'rating', label: 'Rating', defaultDescending: true },
  { value: 'in_cinemas', label: 'In cinemas', defaultDescending: true },
  { value: 'runtime', label: 'Runtime', defaultDescending: true },
  { value: 'newest', label: 'Newest first', defaultDescending: true },
  { value: 'lists', label: 'Most lists', defaultDescending: true },
  { value: 'rank', label: 'Feed rank', defaultDescending: false },
];

export type DiscoveryCustomFilter = {
  id: string;
  name: string;
  minYear: number | null;
  maxYear: number | null;
  minRating: number | null;
  minRuntime: number | null;
  maxRuntime: number | null;
  status: string;
  genre: string;
  certification: string;
};

export function emptyDiscoveryFilter(): DiscoveryCustomFilter {
  return {
    id: '',
    name: '',
    minYear: null,
    maxYear: null,
    minRating: null,
    minRuntime: null,
    maxRuntime: null,
    status: '',
    genre: '',
    certification: '',
  };
}

export function hasDiscoveryFilter(f: DiscoveryCustomFilter): boolean {
  return (
    f.minYear !== null ||
    f.maxYear !== null ||
    f.minRating !== null ||
    f.minRuntime !== null ||
    f.maxRuntime !== null ||
    !!f.status ||
    !!f.genre.trim() ||
    !!f.certification.trim()
  );
}

export function filterToQuery(f: DiscoveryCustomFilter): Partial<DiscoveryQuery> {
  const q: Partial<DiscoveryQuery> = {};
  if (f.minYear !== null && Number.isInteger(f.minYear) && f.minYear >= 1 && f.minYear <= 9999) q.min_year = f.minYear;
  if (f.maxYear !== null && Number.isInteger(f.maxYear) && f.maxYear >= 1 && f.maxYear <= 9999) q.max_year = f.maxYear;
  if (f.minRating !== null && Number.isFinite(f.minRating) && f.minRating >= 0 && f.minRating <= 10) q.min_rating = f.minRating;
  if (f.minRuntime !== null && Number.isInteger(f.minRuntime) && f.minRuntime >= 1 && f.minRuntime <= 10080) q.min_runtime = f.minRuntime;
  if (f.maxRuntime !== null && Number.isInteger(f.maxRuntime) && f.maxRuntime >= 1 && f.maxRuntime <= 10080) q.max_runtime = f.maxRuntime;
  if (f.status) q.status = f.status;
  if (f.genre.trim()) q.genre = f.genre.trim();
  if (f.certification.trim()) q.certification = f.certification.trim();
  return q;
}

export const MAX_SAVED_DISCOVERY_FILTERS = 32;

export type DiscoveryActionResult =
  | { ok: true }
  | { ok: false; error: string; invalidated: boolean };

const VALID_STATUSES: ReadonlySet<string> = new Set(['', 'tba', 'announced', 'in_cinemas', 'released']);

export function validateDiscoveryFilterDraft(draft: DiscoveryCustomFilter): string | null {
  if (draft.minYear !== null && (!Number.isInteger(draft.minYear) || draft.minYear < 1 || draft.minYear > 9999)) {
    return 'Minimum year must be a whole number between 1 and 9999.';
  }
  if (draft.maxYear !== null && (!Number.isInteger(draft.maxYear) || draft.maxYear < 1 || draft.maxYear > 9999)) {
    return 'Maximum year must be a whole number between 1 and 9999.';
  }
  if (draft.minYear !== null && draft.maxYear !== null && draft.minYear > draft.maxYear) {
    return 'Minimum year cannot exceed maximum year.';
  }
  if (draft.minRating !== null && (!Number.isFinite(draft.minRating) || draft.minRating < 0 || draft.minRating > 10)) {
    return 'Minimum rating must be between 0 and 10.';
  }
  if (draft.minRuntime !== null && (!Number.isInteger(draft.minRuntime) || draft.minRuntime < 1 || draft.minRuntime > 10080)) {
    return 'Minimum runtime must be a whole number between 1 and 10080 minutes.';
  }
  if (draft.maxRuntime !== null && (!Number.isInteger(draft.maxRuntime) || draft.maxRuntime < 1 || draft.maxRuntime > 10080)) {
    return 'Maximum runtime must be a whole number between 1 and 10080 minutes.';
  }
  if (draft.minRuntime !== null && draft.maxRuntime !== null && draft.minRuntime > draft.maxRuntime) {
    return 'Minimum runtime cannot exceed maximum runtime.';
  }
  if (!VALID_STATUSES.has(draft.status)) {
    return 'Invalid release status filter.';
  }
  if (draft.genre.trim().length > 64) {
    return 'Genre filter cannot exceed 64 characters.';
  }
  if (draft.certification.trim().length > 32) {
    return 'Certification filter cannot exceed 32 characters.';
  }
  return null;
}

export function sanitizeSavedDiscoveryFilter(raw: unknown): DiscoveryCustomFilter | null {
  if (!raw || typeof raw !== 'object') return null;
  const obj = raw as Record<string, unknown>;
  if (typeof obj.id !== 'string' || !obj.id.trim() || typeof obj.name !== 'string' || !obj.name.trim()) {
    return null;
  }
  const intOrNull = (v: unknown, min: number, max: number): number | null | undefined => {
    if (v === null) return null;
    if (typeof v === 'number' && Number.isInteger(v) && v >= min && v <= max) return v;
    return undefined;
  };
  const floatOrNull = (v: unknown, min: number, max: number): number | null | undefined => {
    if (v === null) return null;
    if (typeof v === 'number' && Number.isFinite(v) && v >= min && v <= max) return v;
    return undefined;
  };
  const minYear = intOrNull(obj.minYear, 1, 9999);
  const maxYear = intOrNull(obj.maxYear, 1, 9999);
  const minRating = floatOrNull(obj.minRating, 0, 10);
  const minRuntime = intOrNull(obj.minRuntime, 1, 10080);
  const maxRuntime = intOrNull(obj.maxRuntime, 1, 10080);
  if (
    minYear === undefined ||
    maxYear === undefined ||
    minRating === undefined ||
    minRuntime === undefined ||
    maxRuntime === undefined ||
    typeof obj.status !== 'string' ||
    !VALID_STATUSES.has(obj.status) ||
    typeof obj.genre !== 'string' ||
    typeof obj.certification !== 'string'
  ) {
    return null;
  }
  const candidate: DiscoveryCustomFilter = {
    id: obj.id,
    name: obj.name.trim(),
    minYear,
    maxYear,
    minRating,
    minRuntime,
    maxRuntime,
    status: obj.status as DiscoveryCustomFilter['status'],
    genre: obj.genre,
    certification: obj.certification,
  };
  return validateDiscoveryFilterDraft(candidate) === null ? candidate : null;
}

const DISCOVERY_FILTERS_KEY = 'hrrdarr.discovery.custom-filters.v1';
const DISCOVERY_LAYOUT_KEY = 'hrrdarr.discovery.layout.v1';

export function loadDiscoveryLayout(): DiscoveryLayout {
  try {
    if (typeof localStorage === 'undefined') return 'overview';
    const raw = localStorage.getItem(DISCOVERY_LAYOUT_KEY);
    return raw === 'table' || raw === 'posters' || raw === 'overview' ? raw : 'overview';
  } catch {
    return 'overview';
  }
}

export function saveDiscoveryLayout(layout: DiscoveryLayout): void {
  try {
    if (typeof localStorage === 'undefined') return;
    localStorage.setItem(DISCOVERY_LAYOUT_KEY, layout);
  } catch {
    // ignore storage failures
  }
}

export function loadSavedDiscoveryFilters(): DiscoveryCustomFilter[] {
  try {
    if (typeof localStorage === 'undefined') return [];
    const raw = localStorage.getItem(DISCOVERY_FILTERS_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    const valid: DiscoveryCustomFilter[] = [];
    for (const item of parsed) {
      const clean = sanitizeSavedDiscoveryFilter(item);
      if (clean) valid.push(clean);
      if (valid.length >= MAX_SAVED_DISCOVERY_FILTERS) break;
    }
    return valid;
  } catch {
    return [];
  }
}

export function saveSavedDiscoveryFilters(filters: readonly DiscoveryCustomFilter[]): void {
  try {
    if (typeof localStorage === 'undefined') return;
    localStorage.setItem(
      DISCOVERY_FILTERS_KEY,
      JSON.stringify(filters.slice(0, MAX_SAVED_DISCOVERY_FILTERS)),
    );
  } catch {
    // ignore storage failures
  }
}

export function formatDiscoveryStatus(status: string | null | undefined): string {
  if (!status) return 'Unknown';
  return AVAILABILITY_LABELS[status as MinimumAvailability] ?? status.replaceAll('_', ' ');
}

export function formatDiscoveryRating(rating: number | null | undefined): string {
  if (rating === null || rating === undefined || !Number.isFinite(rating)) return '—';
  return rating.toFixed(1);
}

export function formatDiscoveryDate(iso: string | null | undefined): string {
  if (!iso) return '—';
  return iso.slice(0, 10);
}

export const PAGE_SIZE = 25;
export const MAX_BATCH = 25;
export const REFRESH_POLL_MS = 1_000;
/** A refresh fetches every source within one worker slice; stop polling well after that. */
export const REFRESH_POLL_MAX_MS = 2 * 60_000;

export type DiscoverySource = 'lists' | 'trending' | 'popular' | 'recommended';
export const SOURCES: readonly { key: DiscoverySource; label: string }[] = [
  { key: 'lists', label: 'Import lists' },
  { key: 'trending', label: 'Trending' },
  { key: 'popular', label: 'Popular' },
  { key: 'recommended', label: 'Recommended' },
];
export type SourceFilter = Record<DiscoverySource, boolean>;
export const ALL_SOURCES: SourceFilter = { lists: true, trending: true, popular: true, recommended: true };

/** Query parameters for one page. Only disabled sources and active filters are sent. */
export function discoveryParams(query: DiscoveryQuery): URLSearchParams {
  const params = new URLSearchParams({ sort: query.sort ?? 'title', offset: String(query.offset ?? 0), limit: String(query.limit ?? PAGE_SIZE) });
  if (query.q) params.set('q', query.q);
  if (query.descending !== undefined) params.set('descending', String(query.descending));
  for (const { key } of SOURCES) if (query[key] === false) params.set(key, 'false');
  if (query.min_year !== undefined) params.set('min_year', String(query.min_year));
  if (query.max_year !== undefined) params.set('max_year', String(query.max_year));
  if (query.min_rating !== undefined) params.set('min_rating', String(query.min_rating));
  if (query.min_runtime !== undefined) params.set('min_runtime', String(query.min_runtime));
  if (query.max_runtime !== undefined) params.set('max_runtime', String(query.max_runtime));
  if (query.status) params.set('status', query.status);
  if (query.genre) params.set('genre', query.genre);
  if (query.certification) params.set('certification', query.certification);
  if (query.revision !== undefined) params.set('revision', String(query.revision));
  return params;
}

/** One badge per source that offers the movie, so duplicates across sources read as one row. */
export function sourceBadges(movie: Pick<DiscoveryMovie, 'list_count' | 'trending' | 'popular' | 'recommended' | 'recommended_by'>): string[] {
  const badges: string[] = [];
  if (movie.list_count > 0) badges.push(`${movie.list_count} ${movie.list_count === 1 ? 'list' : 'lists'}`);
  if (movie.trending) badges.push('Trending');
  if (movie.popular) badges.push('Popular');
  if (movie.recommended) badges.push(movie.recommended_by > 1 ? `Recommended by ${movie.recommended_by} library movies` : 'Recommended');
  return badges;
}

export function ageLabel(seconds: number | null, now: number): string {
  if (seconds === null) return 'never';
  const elapsed = Math.max(0, now - seconds);
  if (elapsed < 60) return 'just now';
  if (elapsed < 3_600) return `${Math.floor(elapsed / 60)} min ago`;
  if (elapsed < 86_400) return `${Math.floor(elapsed / 3_600)} h ago`;
  const days = Math.floor(elapsed / 86_400);
  return `${days} ${days === 1 ? 'day' : 'days'} ago`;
}

const terminal: readonly CommandStatus[] = ['succeeded', 'failed', 'cancelled'];
export const refreshActive = (feed: Pick<DiscoveryFeed, 'refresh'> | null): boolean =>
  !!feed?.refresh && !terminal.includes(feed.refresh.status);

/** Feed freshness for people: when each remote source was last fetched, or that it never was. */
export function freshnessLabel(feed: DiscoveryFeed, now: number): string {
  if (refreshActive(feed)) return 'Refreshing trending, popular and recommended suggestions…';
  if (feed.revision === 0) return 'Trending, popular and recommended suggestions have not been fetched yet.';
  const parts = [`Trending ${ageLabel(feed.trending_at, now)}`, `popular ${ageLabel(feed.popular_at, now)}`, `recommended ${ageLabel(feed.recommendations_at, now)}`];
  return `Suggestions refreshed ${ageLabel(feed.refreshed_at, now)} (${parts.join(', ')})${feed.stale ? '. They are more than a day old.' : '.'}`;
}

export const AVAILABILITY_LABELS: Record<MinimumAvailability, string> = { tba: 'TBA', announced: 'Announced', in_cinemas: 'In cinemas', released: 'Released' };

export type AddDefaults = {
  root: number | null;
  rootPath: string | undefined;
  profile: number | null;
  profileName: string | undefined;
  monitored: boolean;
  availability: MinimumAvailability;
  tags: readonly number[];
  tagLabels: ReadonlyMap<number, string>;
  search: boolean;
};

/** Search needs a monitored movie: the server refuses search-on-add for unmonitored additions. */
export const canSearch = (defaults: Pick<AddDefaults, 'monitored' | 'search'>): boolean => defaults.monitored && defaults.search;

/** The settings every selected movie will receive, in the order the confirmation lists them. */
export function defaultsPreview(d: AddDefaults): { label: string; value: string }[] {
  return [
    { label: 'Root folder', value: d.rootPath ?? 'Not chosen' },
    { label: 'Quality profile', value: d.profileName ?? 'Not chosen' },
    { label: 'Monitoring', value: d.monitored ? 'Monitored' : 'Not monitored' },
    { label: 'Minimum availability', value: AVAILABILITY_LABELS[d.availability] },
    { label: 'Tags', value: d.tags.length ? [...new Set(d.tags)].sort((a, b) => a - b).map(id => d.tagLabels.get(id) ?? `#${id}`).join(', ') : 'None' },
    { label: 'Search', value: canSearch(d) ? 'Search for each added movie' : 'No search' },
  ];
}

type Selected = Pick<DiscoveryMovie, 'tmdb_id' | 'title' | 'year'>;
/** Builds the batch for the page's revision. Returns null when an add is missing a default. */
export function batchFor(action: 'add' | 'exclude', movies: readonly Selected[], revision: number, d: AddDefaults): DiscoveryBatch | null {
  if (!movies.length || movies.length > MAX_BATCH) return null;
  const selection = movies.map(({ tmdb_id, title, year }) => ({ tmdb_id, title, year }));
  if (action === 'exclude') return { action, movies: selection, revision };
  if (!d.root || !d.profile || !d.rootPath) return null;
  return {
    action, movies: selection, revision, root_folder_id: d.root, quality_profile_id: d.profile,
    minimum_availability: d.availability, monitored: d.monitored, tags: [...new Set(d.tags)].sort((a, b) => a - b), search_on_add: canSearch(d),
  };
}

/** Artwork for any movie hrrdarr knows, including candidates; the route answers 404 when it has none. */
export const posterPath = (tmdbId: number): string | null => artworkPath('movie', tmdbId, 'poster');
