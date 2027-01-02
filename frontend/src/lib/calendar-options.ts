// Pure helpers for Calendar display options, semantic status mapping, and same-day
// multi-episode collapsing. No DOM or network access.
import type { CalendarItem } from './calendar-view.ts';

export type CalendarDisplayOptions = {
  collapseMultipleEpisodes: boolean;
  showCoverArt: boolean;
  showEpisodeInfo: boolean;
  showFinaleIcon: boolean;
  showSpecialIcon: boolean;
  showCutoffUnmetIcon: boolean;
  fullColorEvents: boolean;
};

export const CALENDAR_DISPLAY_STORAGE_KEY = 'hrrdarr.calendar.display.v1';

export function defaultCalendarDisplayOptions(): CalendarDisplayOptions {
  return {
    collapseMultipleEpisodes: false,
    showCoverArt: false,
    showEpisodeInfo: true,
    showFinaleIcon: true,
    showSpecialIcon: true,
    showCutoffUnmetIcon: true,
    fullColorEvents: false,
  };
}

export function readCalendarDisplayOptions(raw: string): CalendarDisplayOptions | null {
  if (raw.length > 512) return null;
  let parsed: Partial<CalendarDisplayOptions> | null;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return null;
  const base = defaultCalendarDisplayOptions();
  const keys = Object.keys(base) as (keyof CalendarDisplayOptions)[];
  for (const key of keys) {
    if (parsed[key] !== undefined) {
      if (typeof parsed[key] !== 'boolean') return null;
      base[key] = parsed[key];
    }
  }
  return base;
}

export type CalendarSemanticStatus =
  | 'downloaded'
  | 'missing'
  | 'unmonitored'
  | 'queued'
  | 'airing'
  | 'unaired'
  | 'continuing';

export type SemanticStatusMeta = {
  status: CalendarSemanticStatus;
  label: string;
  mark: string;
  description: string;
};

export const SEMANTIC_STATUS_LIST: readonly SemanticStatusMeta[] = [
  { status: 'downloaded', label: 'Downloaded', mark: '✓', description: 'File available in library' },
  { status: 'missing', label: 'Missing', mark: '!', description: 'Monitored, aired or released without file' },
  { status: 'queued', label: 'Queued', mark: '↓', description: 'Currently in download queue' },
  { status: 'airing', label: 'On air', mark: '●', description: 'Episode currently airing' },
  { status: 'unaired', label: 'Unaired / Upcoming', mark: '○', description: 'Monitored, not yet aired or released' },
  { status: 'continuing', label: 'Continuing', mark: '▸', description: 'Upcoming episode of a continuing series' },
  { status: 'unmonitored', label: 'Unmonitored', mark: '–', description: 'Not monitored' },
];

export const SEMANTIC_STATUS_MARK: Readonly<Record<CalendarSemanticStatus, string>> = Object.fromEntries(
  SEMANTIC_STATUS_LIST.map((entry) => [entry.status, entry.mark]),
) as Record<CalendarSemanticStatus, string>;

export function semanticStatusOf(item: CalendarItem, queued: boolean): CalendarSemanticStatus {
  if (queued) return 'queued';
  if (item.status === 'downloaded') return 'downloaded';
  if (item.status === 'unmonitored') return 'unmonitored';
  if (item.status === 'missing') return 'missing';
  if (item.status === 'airing') return 'airing';
  if (item.domain === 'tv' && item.seriesStatus === 'continuing') return 'continuing';
  return 'unaired';
}

export type CalendarDisplayEntry =
  | { kind: 'single'; key: string; item: CalendarItem }
  | {
      kind: 'collapsed';
      key: string;
      seriesId: number;
      seriesTitle: string;
      season: number;
      rangeLabel: string;
      time: string | null;
      items: CalendarItem[];
    };

const pad = (value: number) => String(Math.trunc(Math.abs(value))).padStart(2, '0');

function formatCollapsedRange(season: number, items: readonly CalendarItem[]): string {
  const nums = items
    .map((item) => item.episodeNumber)
    .filter((n): n is number => typeof n === 'number' && Number.isSafeInteger(n))
    .sort((a, b) => a - b);
  if (nums.length === items.length && nums.length >= 2) {
    const contiguous = nums.every((n, idx) => idx === 0 || n === nums[idx - 1] + 1);
    if (contiguous) {
      return `S${pad(season)}E${pad(nums[0])}–E${pad(nums[nums.length - 1])} (${items.length} episodes)`;
    }
  }
  return `Season ${season} (${items.length} episodes)`;
}

/**
 * Collapses multiple TV episodes from the same series and non-special season on the same day
 * into a single grouped card when `collapse` is enabled. Movies, specials, and single episodes
 * remain individual entries.
 */
export function collapseDayItems(
  items: readonly CalendarItem[],
  collapse: boolean,
): CalendarDisplayEntry[] {
  if (!collapse || items.length < 2) {
    return items.map((item) => ({ kind: 'single', key: item.key, item }));
  }
  const buckets = new Map<string, CalendarItem[]>();
  for (const item of items) {
    if (item.domain === 'tv' && item.season !== null && item.season > 0) {
      const bucketKey = `${item.libraryId}:${item.season}`;
      const existing = buckets.get(bucketKey);
      if (existing) existing.push(item);
      else buckets.set(bucketKey, [item]);
    }
  }
  const emitted = new Set<string>();
  const out: CalendarDisplayEntry[] = [];
  for (const item of items) {
    if (item.domain === 'tv' && item.season !== null && item.season > 0) {
      const bucketKey = `${item.libraryId}:${item.season}`;
      const group = buckets.get(bucketKey);
      if (group && group.length >= 2) {
        if (emitted.has(bucketKey)) continue;
        emitted.add(bucketKey);
        out.push({
          kind: 'collapsed',
          key: `collapsed:${item.date}:${bucketKey}`,
          seriesId: item.libraryId,
          seriesTitle: item.title,
          season: item.season,
          rangeLabel: formatCollapsedRange(item.season, group),
          time: group[0].time,
          items: group,
        });
        continue;
      }
    }
    out.push({ kind: 'single', key: item.key, item });
  }
  return out;
}

/** Computes aggregate semantic status for a collapsed multi-episode group. */
export function groupSemanticStatus(
  items: readonly CalendarItem[],
  queuedIds: readonly number[] | undefined,
): CalendarSemanticStatus {
  const statuses = items.map((item) => semanticStatusOf(item, !!queuedIds?.includes(item.targetId)));
  if (statuses.includes('queued')) return 'queued';
  if (statuses.includes('missing')) return 'missing';
  if (statuses.includes('airing')) return 'airing';
  if (statuses.every((s) => s === 'downloaded')) return 'downloaded';
  if (statuses.every((s) => s === 'unmonitored')) return 'unmonitored';
  if (statuses.includes('continuing')) return 'continuing';
  return 'unaired';
}
