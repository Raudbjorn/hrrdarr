// Pure Wanted view helpers: query building, sort choices, labels and request bodies.
// No DOM or network access; every value here is rendered as text by the caller.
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

export function formatDate(value: string | null): string {
  if (!value) return 'Unknown';
  const parsed = Date.parse(value.includes('T') ? value : `${value.replace(' ', 'T')}Z`);
  return Number.isFinite(parsed) ? new Date(parsed).toISOString().slice(0, 10) : 'Unknown';
}

/** Server sends RFC 3339 UTC seconds; shown as minute-precision UTC so it never depends on locale. */
export function formatDateTime(value: string | null): string | null {
  if (!value) return null;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? `${new Date(parsed).toISOString().slice(0, 16).replace('T', ' ')} UTC` : null;
}

export function lastSearchLabel(item: TvWantedItem | MovieWantedItem): string {
  const when = formatDateTime(item.last_search_time);
  if (!when) return 'Never searched';
  return item.last_search_source === 'imported' ? `${when} (imported)` : when;
}

export function availabilityLabel(item: MovieWantedItem): string {
  return item.availability === 'available' ? 'Available' : item.availability === 'unavailable'
    ? `Not yet available (${item.minimum_availability ?? 'no minimum availability'})` : 'No availability policy';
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
  indexer: { id: string; revision: number }, client: ClientSelection,
): WantedSearchInput {
  return { request_id: requestId, kind, selection, indexer_id: indexer.id, indexer_revision: indexer.revision, client_selection: client, priority: 'normal' };
}

export function selectedIds(selection: ReadonlySet<number>): number[] {
  return [...selection].filter((id) => Number.isSafeInteger(id) && id > 0).sort((a, b) => a - b);
}

export function receiptSummary(receipt: WantedSearchReceipt): string {
  const noun = receipt.media_type === 'tv' ? 'episode' : 'movie';
  const plural = (count: number) => `${count} ${noun}${count === 1 ? '' : 's'}`;
  const deferred = receipt.deferred ? ` ${receipt.deferred} deferred. Run Search all again after this batch finishes.` : '';
  if (receipt.replayed) return `Earlier identical request read back: ${plural(receipt.admitted)} already queued for search.${deferred}`;
  const parts = [`Queued ${plural(receipt.admitted)} for automatic search`];
  if (receipt.matched !== null) parts.push(`${receipt.matched} matched`);
  if (receipt.skipped_active) parts.push(`${receipt.skipped_active} skipped because a search is already active`);
  return `${parts.join('; ')}.${deferred}`;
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
