// Pure season grouping, ordering, and progress computation for Series detail accordions.
import type { Episode, LibrarySeason } from './api.generated';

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

export const seasonHeading = (seasonNumber: number): string =>
  seasonNumber === 0 ? 'Specials' : `Season ${seasonNumber}`;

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
      descending ? b.number - a.number || b.id - a.id : a.number - b.number || a.id - b.id,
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
