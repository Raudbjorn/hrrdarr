// Pure season grouping, adaptive episode pagination, batching, and progress helpers for Series detail.
import type { ApiPage, Episode, LibrarySeason } from './api.generated';
import type { Result } from './api';

export type SeasonGroup = {
  number: number;
  heading: string;
  monitored: boolean;
  episodes: Episode[];
  totalCount: number;
  fileCount: number;
  hasUnloaded: boolean;
  hasSeasonRecord: boolean;
};

/** Decreasing page limits tried when `/api/v1/episodes` returns `409 pagination_required`. */
export const EPISODE_PAGE_LIMITS = [500, 200, 100, 50, 25, 10, 5, 1] as const;

/** Maximum episodes fetched during initial load before per-season continuation controls take over. */
export const MAX_INITIAL_SERIES_EPISODES = 5000;

const MAX_ADAPTIVE_REQUESTS = 250;

export const seasonHeading = (seasonNumber: number): string =>
  seasonNumber === 0 ? 'Specials' : `Season ${seasonNumber}`;

/** Matches `/api/v1/episodes` per-season SQL ordering (`number`, then `id`, asc or desc). */
const compareSeasonOrder = (a: Episode, b: Episode, descending: boolean): number =>
  descending ? b.number - a.number || b.id - a.id : a.number - b.number || a.id - b.id;

/** Splits an array of IDs into consecutive batches no larger than `batchSize`. */
export function chunkIds(ids: readonly number[], batchSize: number): number[][] {
  const step = Math.max(1, Math.floor(batchSize));
  const chunks: number[][] = [];
  for (let i = 0; i < ids.length; i += step) {
    chunks.push(ids.slice(i, i + step));
  }
  return chunks;
}

/**
 * Groups episodes into complete per-season buckets without splitting mid-season.
 * Includes seasons from `seasons` even when they have zero episodes, and preserves
 * episodes whose season number is absent from `seasons`.
 */
export function buildSeasonGroups(
  seasons: readonly LibrarySeason[] | undefined,
  episodes: readonly Episode[],
  descending: boolean,
): SeasonGroup[] {
  const seasonMeta = new Map<number, LibrarySeason>();
  for (const season of seasons ?? []) {
    seasonMeta.set(season.number, season);
  }
  const bySeason = new Map<number, Episode[]>();
  for (const episode of episodes) {
    const bucket = bySeason.get(episode.season);
    if (bucket) bucket.push(episode);
    else bySeason.set(episode.season, [episode]);
  }
  const numbers = new Set<number>([...seasonMeta.keys(), ...bySeason.keys()]);
  const sortedNumbers = [...numbers].sort((a, b) => (descending ? b - a : a - b));

  return sortedNumbers.map(number => {
    const meta = seasonMeta.get(number);
    const rows = [...(bySeason.get(number) ?? [])].sort((a, b) =>
      compareSeasonOrder(a, b, descending),
    );
    const statTotal = meta?.statistics?.total_episode_count;
    const statFiles = meta?.statistics?.episode_file_count;
    const totalCount =
      typeof statTotal === 'number' && Number.isSafeInteger(statTotal) && statTotal >= 0
        ? Math.max(statTotal, rows.length)
        : rows.length;
    const fileCount =
      typeof statFiles === 'number' && Number.isSafeInteger(statFiles) && statFiles >= 0
        ? Math.min(statFiles, totalCount)
        : rows.filter(row => row.has_file).length;

    return {
      number,
      heading: seasonHeading(number),
      monitored: meta ? meta.monitored : rows.some(row => row.monitored),
      episodes: rows,
      totalCount,
      fileCount,
      hasUnloaded: totalCount > rows.length,
      hasSeasonRecord: meta !== undefined,
    };
  });
}

/** Merges newly loaded episodes for a season into the existing series episode list without duplicates. */
export function mergeSeasonEpisodes(
  existing: readonly Episode[],
  incoming: readonly Episode[],
): Episode[] {
  const byId = new Map<number, Episode>();
  for (const ep of existing) byId.set(ep.id, ep);
  for (const ep of incoming) byId.set(ep.id, ep);
  return [...byId.values()];
}

export type EpisodePageFetcher = (offset: number, limit: number) => Promise<Result<ApiPage<Episode>>>;

const isBudgetPaginationError = (result: Result<ApiPage<Episode>>): boolean =>
  !result.ok && result.status === 409 && result.code === 'pagination_required';

/**
 * Fetches one episode page at `offset`, retrying the same offset with progressively smaller
 * limits whenever the server responds with `409 pagination_required` for the 8 MiB byte budget.
 */
export async function fetchAdaptiveEpisodePage(
  fetchPage: EpisodePageFetcher,
  offset: number,
  startLimitIndex: number,
  isCurrent: () => boolean,
): Promise<
  | { ok: true; page: ApiPage<Episode>; limitIndex: number }
  | { ok: false; error: string; aborted?: boolean }
> {
  let limitIndex = Math.min(
    EPISODE_PAGE_LIMITS.length - 1,
    Math.max(0, Math.floor(startLimitIndex)),
  );
  while (true) {
    const response = await fetchPage(offset, EPISODE_PAGE_LIMITS[limitIndex]);
    if (!isCurrent()) return { ok: false, error: '', aborted: true };
    if (response.ok) {
      return { ok: true, page: response.data, limitIndex };
    }
    if (isBudgetPaginationError(response) && limitIndex + 1 < EPISODE_PAGE_LIMITS.length) {
      limitIndex += 1;
      continue;
    }
    return { ok: false, error: response.error };
  }
}

/**
 * Loads up to `maxEpisodes` series episodes sequentially across pages, adapting page size downward
 * if any page hits the server's 8 MiB response budget (`409 pagination_required`).
 */
export async function fetchSeriesEpisodePages({
  fetchPage,
  isCurrent,
  maxEpisodes = MAX_INITIAL_SERIES_EPISODES,
  startLimitIndex = 0,
}: {
  fetchPage: EpisodePageFetcher;
  isCurrent: () => boolean;
  maxEpisodes?: number;
  startLimitIndex?: number;
}): Promise<
  | { ok: true; items: Episode[]; total: number; limitIndex: number }
  | { ok: false; error: string; aborted?: boolean }
> {
  const collected: Episode[] = [];
  const seen = new Set<number>();
  let total = 0;
  let limitIndex = startLimitIndex;
  let offset = 0;

  for (let requests = 0; requests < MAX_ADAPTIVE_REQUESTS && collected.length < maxEpisodes; requests++) {
    const step = await fetchAdaptiveEpisodePage(fetchPage, offset, limitIndex, isCurrent);
    if (!step.ok) return step;
    limitIndex = step.limitIndex;
    total = step.page.total;
    const rows = step.page.items;
    let added = 0;
    for (const ep of rows) {
      if (!seen.has(ep.id)) {
        seen.add(ep.id);
        collected.push(ep);
        added++;
      }
    }
    offset += rows.length;
    if (!rows.length || !added || offset >= total || collected.length >= total) break;
  }

  return {
    ok: true,
    items: collected,
    total: Math.max(total, collected.length),
    limitIndex,
  };
}

/**
 * Loads continuation episodes for one season starting at `initialOffset`. When `targetCount` is
 * omitted, fetches one adaptive page; when provided, fetches until `targetCount` episodes for
 * that season have been covered or the season is exhausted.
 */
export async function fetchSeasonContinuation({
  fetchSeasonPage,
  initialOffset,
  targetCount,
  startLimitIndex = 0,
  maxRequests = MAX_ADAPTIVE_REQUESTS,
  isCurrent,
}: {
  fetchSeasonPage: EpisodePageFetcher;
  initialOffset: number;
  targetCount?: number;
  startLimitIndex?: number;
  maxRequests?: number;
  isCurrent: () => boolean;
}): Promise<
  | { ok: true; items: Episode[]; total: number; limitIndex: number; complete: boolean }
  | { ok: false; error: string; aborted?: boolean }
> {
  const collected: Episode[] = [];
  const seen = new Set<number>();
  let offset = Math.max(0, Math.floor(initialOffset));
  let total = offset;
  let limitIndex = startLimitIndex;
  const maxPages = targetCount === undefined ? 1 : Math.max(1, Math.floor(maxRequests));
  let complete = false;

  for (let pages = 0; pages < maxPages; pages++) {
    const step = await fetchAdaptiveEpisodePage(fetchSeasonPage, offset, limitIndex, isCurrent);
    if (!step.ok) return step;
    limitIndex = step.limitIndex;
    total = step.page.total;
    const rows = step.page.items;
    let added = 0;
    for (const ep of rows) {
      if (!seen.has(ep.id)) {
        seen.add(ep.id);
        collected.push(ep);
        added++;
      }
    }
    offset += rows.length;
    if (!rows.length || !added || offset >= total) {
      complete = true;
      break;
    }
    if (targetCount !== undefined && offset >= targetCount) {
      complete = true;
      break;
    }
  }
  if (targetCount === undefined) complete = true;

  return { ok: true, items: collected, total, limitIndex, complete };
}

/**
 * Preserves and refreshes seasons that the user explicitly expanded via continuation controls
 * when a periodic/post-import refresh reloads the initial bounded episode window. If bounded
 * replay reaches its request cap before covering `desiredCount`, only previously loaded rows
 * strictly beyond the refreshed prefix boundary (in the active sort order) are retained, so
 * episodes deleted or renumbered within the refreshed prefix are never restored.
 */
export async function refreshSeriesEpisodeCoverage({
  initialItems,
  initialTotal,
  limitIndex,
  continuedSeasons,
  previousItems = [],
  descending = false,
  maxSeasonRequests = MAX_ADAPTIVE_REQUESTS,
  fetchSeasonPage,
  isCurrent,
}: {
  initialItems: readonly Episode[];
  initialTotal: number;
  limitIndex: number;
  continuedSeasons: ReadonlyMap<number, number>;
  previousItems?: readonly Episode[];
  descending?: boolean;
  maxSeasonRequests?: number;
  fetchSeasonPage: (season: number, offset: number, limit: number) => Promise<Result<ApiPage<Episode>>>;
  isCurrent: () => boolean;
}): Promise<
  | { ok: true; items: Episode[]; total: number; limitIndex: number }
  | { ok: false; error: string; aborted?: boolean }
> {
  let merged = [...initialItems];
  let currentLimitIndex = limitIndex;

  for (const [seasonNumber, desiredCount] of continuedSeasons.entries()) {
    const loadedInSeason = merged.filter(ep => ep.season === seasonNumber).length;
    if (loadedInSeason >= desiredCount) continue;
    const continuation = await fetchSeasonContinuation({
      fetchSeasonPage: (offset, limit) => fetchSeasonPage(seasonNumber, offset, limit),
      initialOffset: loadedInSeason,
      targetCount: desiredCount,
      startLimitIndex: currentLimitIndex,
      maxRequests: maxSeasonRequests,
      isCurrent,
    });
    if (!continuation.ok) return continuation;
    currentLimitIndex = continuation.limitIndex;
    merged = mergeSeasonEpisodes(merged, continuation.items);
    if (!continuation.complete && previousItems.length > 0) {
      const refreshedSeason = merged
        .filter(ep => ep.season === seasonNumber)
        .sort((a, b) => compareSeasonOrder(a, b, descending));
      const maxTail = Math.max(0, continuation.total - refreshedSeason.length);
      if (refreshedSeason.length > 0 && maxTail > 0) {
        const boundary = refreshedSeason[refreshedSeason.length - 1];
        const seenIds = new Set(merged.map(ep => ep.id));
        const candidates = previousItems
          .filter(
            ep =>
              ep.season === seasonNumber &&
              !seenIds.has(ep.id) &&
              compareSeasonOrder(ep, boundary, descending) > 0,
          )
          .sort((a, b) => compareSeasonOrder(a, b, descending));
        const priorTail: Episode[] = [];
        for (const ep of candidates) {
          if (seenIds.has(ep.id)) continue;
          seenIds.add(ep.id);
          priorTail.push(ep);
          if (priorTail.length >= maxTail) break;
        }
        if (priorTail.length > 0) {
          merged = mergeSeasonEpisodes(merged, priorTail);
        }
      }
    }
  }

  return {
    ok: true,
    items: merged,
    total: Math.max(initialTotal, merged.length),
    limitIndex: currentLimitIndex,
  };
}
