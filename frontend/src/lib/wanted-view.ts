// Pure Wanted view helpers: query building, sort choices, labels and request bodies.
// No DOM or network access; every value here is rendered as text by the caller.
import { formatDay, formatInstant } from './instant.ts';
import type { ClientSelection, MediaDomain, MovieWantedItem, TvWantedItem, WantedAvailability, WantedDirection, WantedKind, WantedMonitored, WantedSearchInput, WantedSearchReceipt, WantedSelection, WantedSort } from './api.generated';

export const WANTED_PAGE_SIZES = [25, 50, 100] as const;
export const MAX_WANTED_SEARCH_TARGETS = 1024;

export type WantedOptions = {
  limit: number; offset: number; monitored: WantedMonitored; sort: WantedSort; direction: WantedDirection;
  availability: WantedAvailability;
};

export function defaultOptions(domain: MediaDomain): WantedOptions {
  return { limit: 50, offset: 0, monitored: 'monitored', sort: domain === 'tv' ? 'air_date' : 'title', direction: 'asc', availability: 'all' };
}

export function sortChoices(domain: MediaDomain, kind: WantedKind): { value: WantedSort; label: string }[] {
  const base: { value: WantedSort; label: string }[] = domain === 'tv'
    ? [{ value: 'air_date', label: 'Air date' }, { value: 'series_title', label: 'Series title' }]
    : [{ value: 'title', label: 'Title' }, { value: 'year', label: 'Year' }, { value: 'in_cinemas', label: 'In cinemas' },
       { value: 'digital_release', label: 'Digital release' }, { value: 'physical_release', label: 'Physical release' }];
  // Ascending last search lists never-searched targets first (oldest-searched-first).
  const searched = [...base, { value: 'last_search' as const, label: 'Last searched' }];
  return kind === 'cutoff' ? [...searched, { value: 'quality', label: 'Current quality' }] : searched;
}

/** Only keys the server accepts for this list; defaults are sent explicitly for clarity. */
export function wantedQuery(domain: MediaDomain, kind: WantedKind, options: WantedOptions): string {
  const sorts = sortChoices(domain, kind).map((choice) => choice.value);
  const params = new URLSearchParams();
  params.set('limit', String(Math.min(100, Math.max(1, Math.trunc(options.limit)))));
  params.set('offset', String(Math.max(0, Math.trunc(options.offset))));
  params.set('monitored', options.monitored);
  params.set('sort', sorts.includes(options.sort) ? options.sort : sorts[0]);
  params.set('direction', options.direction);
  if (domain === 'movies' && kind === 'missing' && options.availability !== 'all') params.set('availability', options.availability);
  return params.toString();
}

const pad = (value: number) => String(value).padStart(2, '0');

/** Season zero holds specials, which have no season to name. */
export const episodeCode = (season: number, number: number) => season === 0 ? `Special ${number}` : `S${pad(season)}E${pad(number)}`;

export function episodeLabel(item: TvWantedItem): string {
  const parts = [episodeCode(item.season, item.number)];
  if (item.series_type === 'anime' && item.absolute_episode_number !== null) parts.push(`absolute ${item.absolute_episode_number}`);
  if (item.scene_season_number !== null && item.scene_episode_number !== null) parts.push(`scene S${pad(item.scene_season_number)}E${pad(item.scene_episode_number)}`);
  return parts.join(' · ');
}

const readable = (value: string) => Number.isFinite(Date.parse(value));

export function formatDate(value: string | null): string {
  return value && readable(value) ? formatDay(value) : 'Unknown';
}

export function lastSearchLabel(item: TvWantedItem | MovieWantedItem): string {
  if (!item.last_search_time || !readable(item.last_search_time)) return 'Never searched';
  const when = formatInstant(item.last_search_time);
  return item.last_search_source === 'imported' ? `${when} (imported)` : when;
}

export function availabilityLabel(item: MovieWantedItem): string {
  return item.availability === 'available' ? 'Available' : `Not yet available (${item.minimum_availability ?? 'released'})`;
}

export function monitoredLabel(item: TvWantedItem | MovieWantedItem): string {
  if ('series_monitored' in item) {
    if (item.effective_monitored) return 'Monitored';
    return item.monitored ? 'Series unmonitored' : 'Episode unmonitored';
  }
  return item.monitored ? 'Monitored' : 'Unmonitored';
}

export function cutoffLabel(item: TvWantedItem | MovieWantedItem): string {
  const quality = item.file?.quality_name ?? (item.file?.quality_id !== null && item.file?.quality_id !== undefined ? `Quality ${item.file.quality_id}` : 'Unknown quality');
  if (!item.cutoff) return quality;
  return `${quality} (rank ${item.cutoff.quality_rank} below ${item.cutoff.threshold_rank}${item.cutoff.basis === 'first_allowed' ? ', upgrades disabled' : ''})`;
}

export function searchBody(
  requestId: string, kind: WantedKind, selection: WantedSelection,
  indexer: { id: string; revision: number } | null | undefined, client: ClientSelection,
): WantedSearchInput {
  return {
    request_id: requestId,
    kind,
    selection,
    ...(indexer ? { indexer_id: indexer.id, indexer_revision: indexer.revision } : {}),
    client_selection: client,
    priority: 'normal',
  };
}

export function selectedIds(selection: ReadonlySet<number>): number[] {
  return [...selection].filter((id) => Number.isSafeInteger(id) && id > 0).sort((a, b) => a - b);
}

export function receiptSummary(receipt: WantedSearchReceipt): string {
  const noun = receipt.media_type === 'tv' ? 'episode' : 'movie';
  const plural = (count: number) => `${count} ${noun}${count === 1 ? '' : 's'}`;
  const deferred = receipt.deferred ? ` ${receipt.deferred} deferred. Run Search all again after this batch finishes.` : '';
  const held = receipt.skipped_held ? ` ${plural(receipt.skipped_held)} not searched because a download already covers ${receipt.skipped_held === 1 ? 'it' : 'them'}.` : '';
  if (receipt.replayed) return `Earlier identical request read back: ${plural(receipt.admitted)} already queued for search.${held}${deferred}`;
  const parts = [`Queued ${plural(receipt.admitted)} for automatic search`];
  if (receipt.matched !== null) parts.push(`${receipt.matched} matched`);
  if (receipt.skipped_active) parts.push(`${receipt.skipped_active} skipped because a search is already active`);
  return `${parts.join('; ')}.${held}${deferred}`;
}

/** Keeps only selections still visible on the current page; scope changes clear selection. */
export function retainVisible(selection: ReadonlySet<number>, visible: readonly number[]): Set<number> {
  const keep = new Set(visible);
  return new Set([...selection].filter((id) => keep.has(id)));
}

/** Two search requests are the same work when everything except the request identity matches. */
export function sameWantedWork(a: WantedSearchInput, b: WantedSearchInput): boolean {
  return a.kind === b.kind && a.indexer_id === b.indexer_id && a.indexer_revision === b.indexer_revision
    && a.priority === b.priority
    && JSON.stringify(a.client_selection) === JSON.stringify(b.client_selection)
    && JSON.stringify(a.selection) === JSON.stringify(b.selection);
}

/** Restore display settings only. A saved view never restores IDs, commands or a page offset. */
export function savedWantedOptions(raw: string, domain: MediaDomain, kind: WantedKind): WantedOptions | null {
  if (raw.length > 512) return null;
  let view: Partial<WantedOptions> | null;
  try { view = JSON.parse(raw); } catch { return null; }
  if (!view || !WANTED_PAGE_SIZES.some(size => size === view.limit) ||
      !sortChoices(domain, kind).some(choice => choice.value === view.sort) ||
      !['monitored','unmonitored','all'].includes(view.monitored ?? '') ||
      !['asc','desc'].includes(view.direction ?? '') ||
      !(domain === 'movies' && kind === 'missing' ? ['available','unavailable','all'] : ['all']).includes(view.availability ?? '')) return null;
  const {limit, monitored, sort, direction, availability} = view as WantedOptions;
  return {limit, monitored, sort, direction, availability, offset:0};
}

export type SeasonPackGroup = {
  seriesId: number;
  seriesTitle: string;
  season: number;
  episodeIds: number[];
};

/**
 * Identifies multi-episode (2+) same-series, same-season (non-special) groups within a TV
 * Wanted selection that the backend coordinates for season-pack search and sibling dedup.
 */
export function seasonPackGroups(
  items: readonly TvWantedItem[],
  selection: ReadonlySet<number>,
): SeasonPackGroup[] {
  const buckets = new Map<string, SeasonPackGroup>();
  for (const item of items) {
    if (
      !selection.has(item.target.id) ||
      !Number.isSafeInteger(item.series_id) ||
      item.series_id <= 0 ||
      item.season < 1
    ) {
      continue;
    }
    const key = `${item.series_id}:${item.season}`;
    const existing = buckets.get(key);
    if (existing) {
      if (!existing.episodeIds.includes(item.target.id)) {
        existing.episodeIds.push(item.target.id);
      }
    } else {
      buckets.set(key, {
        seriesId: item.series_id,
        seriesTitle: item.series_title,
        season: item.season,
        episodeIds: [item.target.id],
      });
    }
  }
  return [...buckets.values()]
    .filter((group) => group.episodeIds.length >= 2)
    .map((group) => ({ ...group, episodeIds: [...group.episodeIds].sort((a, b) => a - b) }))
    .sort((a, b) => a.seriesTitle.localeCompare(b.seriesTitle) || a.season - b.season);
}
