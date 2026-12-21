// Pure helpers for movie discovery. Source and batch rules mirror src/library/discovery.rs.
import { artworkPath } from './artwork.ts';
import type { CommandStatus, DiscoveryBatch, DiscoveryFeed, DiscoveryMovie, DiscoveryQuery, MinimumAvailability } from './api.generated';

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

/** Query parameters for one page. Only disabled sources are sent; the server defaults each to on. */
export function discoveryParams(query: DiscoveryQuery): URLSearchParams {
  const params = new URLSearchParams({ sort: query.sort ?? 'title', offset: String(query.offset ?? 0), limit: String(query.limit ?? PAGE_SIZE) });
  if (query.q) params.set('q', query.q);
  for (const { key } of SOURCES) if (query[key] === false) params.set(key, 'false');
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
