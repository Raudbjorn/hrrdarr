// Pure state and view helpers for the TV & Movie library index:
// built-in filter presets, alphabetical JumpBar bucketing, Overview/Poster/Table
// view options persistence, and IndexFooter summary formatting.
import type { LibraryFilterPreset, LibraryItem, LibraryPage, LibrarySort, LibraryTotals, MediaDomain } from './api.generated';
import { columnKeys, defaultColumns } from './display.ts';

export type PresetOption = {
  value: LibraryFilterPreset;
  label: string;
  description: string;
};

const TV_PRESETS: readonly PresetOption[] = [
  { value: 'all', label: 'All', description: 'All series in the library' },
  { value: 'monitored', label: 'Monitored Only', description: 'Series with monitoring enabled' },
  { value: 'unmonitored', label: 'Unmonitored Only', description: 'Series with monitoring disabled' },
  { value: 'continuing', label: 'Continuing Only', description: 'Series currently continuing' },
  { value: 'ended', label: 'Ended Only', description: 'Series that have ended' },
  { value: 'missing', label: 'Missing Episodes', description: 'Series with aired monitored episodes missing files' },
  { value: 'cutoff', label: 'Cutoff Unmet', description: 'Series with episode files below quality profile cutoff' },
];

const MOVIE_PRESETS: readonly PresetOption[] = [
  { value: 'all', label: 'All', description: 'All movies in the library' },
  { value: 'monitored', label: 'Monitored Only', description: 'Movies with monitoring enabled' },
  { value: 'unmonitored', label: 'Unmonitored Only', description: 'Movies with monitoring disabled' },
  { value: 'missing', label: 'Missing', description: 'Movies without a media file' },
  { value: 'wanted', label: 'Wanted', description: 'Monitored, available movies without a media file' },
  { value: 'cutoff', label: 'Cutoff Unmet', description: 'Movies whose file quality is below profile cutoff' },
  { value: 'released', label: 'Released', description: 'Movies with status Released' },
  { value: 'in_cinemas', label: 'In Cinemas', description: 'Movies with status In Cinemas' },
  { value: 'announced', label: 'Announced', description: 'Movies with status Announced' },
];

export function filterPresetsFor(domain: MediaDomain): readonly PresetOption[] {
  return domain === 'tv' ? TV_PRESETS : MOVIE_PRESETS;
}

export function isValidPreset(domain: MediaDomain, value: unknown): value is LibraryFilterPreset {
  return typeof value === 'string' && filterPresetsFor(domain).some(option => option.value === value);
}

export function presetLabel(domain: MediaDomain, preset: LibraryFilterPreset): string {
  return filterPresetsFor(domain).find(option => option.value === preset)?.label ?? 'All';
}

export const JUMP_LETTERS = [
  '#', 'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M',
  'N', 'O', 'P', 'Q', 'R', 'S', 'T', 'U', 'V', 'W', 'X', 'Y', 'Z',
] as const;

export type JumpLetter = (typeof JUMP_LETTERS)[number];

/** Mirrors src/library/sort_title.rs: ignores leading whitespace and English articles The/An/A. */
export function sortTitleBucket(rawTitle: string): JumpLetter {
  let text = rawTitle.trim();
  const lower = text.toLowerCase();
  if (lower.startsWith('the ')) text = text.slice(4).trimStart();
  else if (lower.startsWith('an ')) text = text.slice(3).trimStart();
  else if (lower.startsWith('a ')) text = text.slice(2).trimStart();
  const first = text.charAt(0).toUpperCase();
  return first >= 'A' && first <= 'Z' ? (first as JumpLetter) : '#';
}

/**
 * Returns the first 0-based overall offset for every present jump letter.
 * Uses server-computed `letter_offsets` across the entire filtered query when available,
 * and falls back to the visible page items for fixtures that omit `letter_offsets`.
 */
export function buildJumpMap(
  items: readonly Pick<LibraryItem, 'title' | 'translated_title'>[],
  serverOffsets?: Record<string, number | undefined> | null,
  pageOffset = 0,
): Partial<Record<JumpLetter, number>> {
  const map: Partial<Record<JumpLetter, number>> = {};
  if (serverOffsets && Object.keys(serverOffsets).length > 0) {
    for (const letter of JUMP_LETTERS) {
      const value = serverOffsets[letter];
      if (typeof value === 'number' && Number.isSafeInteger(value) && value >= 0) {
        map[letter] = value;
      }
    }
    if (Object.keys(map).length > 0) return map;
  }
  for (let i = 0; i < items.length; i++) {
    const bucket = sortTitleBucket(items[i].translated_title ?? items[i].title);
    if (map[bucket] === undefined) {
      map[bucket] = Math.max(0, pageOffset) + i;
    }
  }
  return map;
}

export type CardSize = 'small' | 'medium' | 'large';
export const PAGE_SIZE_OPTIONS = [10, 25, 50, 100] as const;
export type LibraryPageSize = (typeof PAGE_SIZE_OPTIONS)[number];

export type LibraryViewOptions = {
  columnsOverride: LibrarySort[] | null;
  pageSizeOverride: LibraryPageSize | null;
  posterSize: CardSize;
  overviewSize: CardSize;
  showOverviewText: boolean;
  showNetworkOrStudio: boolean;
  showStatus: boolean;
  showProfile: boolean;
  showSize: boolean;
  showPath: boolean;
  showMonitoring: boolean;
  showRuntime: boolean;
  showRating: boolean;
  showGenres: boolean;
  showProgress: boolean;
};

export function defaultLibraryViewOptions(): LibraryViewOptions {
  return {
    columnsOverride: null,
    pageSizeOverride: null,
    posterSize: 'medium',
    overviewSize: 'medium',
    showOverviewText: true,
    showNetworkOrStudio: true,
    showStatus: true,
    showProfile: true,
    showSize: true,
    showPath: true,
    showMonitoring: true,
    showRuntime: true,
    showRating: true,
    showGenres: false,
    showProgress: true,
  };
}

const OPTIONS_PREFIX = 'hrrdarr.library.view-options.v1.';
const CARD_SIZES: readonly CardSize[] = ['small', 'medium', 'large'];

function isCardSize(v: unknown): v is CardSize {
  return typeof v === 'string' && (CARD_SIZES as readonly string[]).includes(v);
}

export function sanitizeViewOptions(domain: MediaDomain, raw: unknown): LibraryViewOptions {
  const base = defaultLibraryViewOptions();
  if (!raw || typeof raw !== 'object') return base;
  const obj = raw as Record<string, unknown>;
  const allowedCols = new Set(columnKeys(domain));
  let columnsOverride: LibrarySort[] | null = null;
  if (Array.isArray(obj.columnsOverride)) {
    const filtered = [...new Set(obj.columnsOverride.filter((c): c is LibrarySort => typeof c === 'string' && allowedCols.has(c as LibrarySort)))];
    columnsOverride = filtered;
  }
  const pageSizeOverride =
    typeof obj.pageSizeOverride === 'number' && (PAGE_SIZE_OPTIONS as readonly number[]).includes(obj.pageSizeOverride)
      ? (obj.pageSizeOverride as LibraryPageSize)
      : null;
  const bool = (key: keyof LibraryViewOptions, fallback: boolean) =>
    typeof obj[key] === 'boolean' ? (obj[key] as boolean) : fallback;
  return {
    columnsOverride,
    pageSizeOverride,
    posterSize: isCardSize(obj.posterSize) ? obj.posterSize : base.posterSize,
    overviewSize: isCardSize(obj.overviewSize) ? obj.overviewSize : base.overviewSize,
    showOverviewText: bool('showOverviewText', base.showOverviewText),
    showNetworkOrStudio: bool('showNetworkOrStudio', base.showNetworkOrStudio),
    showStatus: bool('showStatus', base.showStatus),
    showProfile: bool('showProfile', base.showProfile),
    showSize: bool('showSize', base.showSize),
    showPath: bool('showPath', base.showPath),
    showMonitoring: bool('showMonitoring', base.showMonitoring),
    showRuntime: bool('showRuntime', base.showRuntime),
    showRating: bool('showRating', base.showRating),
    showGenres: bool('showGenres', base.showGenres),
    showProgress: bool('showProgress', base.showProgress),
  };
}

export function loadLibraryViewOptions(domain: MediaDomain): LibraryViewOptions {
  if (typeof localStorage === 'undefined') return defaultLibraryViewOptions();
  try {
    const raw = localStorage.getItem(OPTIONS_PREFIX + domain);
    return raw ? sanitizeViewOptions(domain, JSON.parse(raw)) : defaultLibraryViewOptions();
  } catch {
    return defaultLibraryViewOptions();
  }
}

export function saveLibraryViewOptions(domain: MediaDomain, value: LibraryViewOptions): void {
  if (typeof localStorage === 'undefined') return;
  try {
    localStorage.setItem(OPTIONS_PREFIX + domain, JSON.stringify(sanitizeViewOptions(domain, value)));
  } catch {
    // Storage unavailable (private mode or quota); keep in-memory state.
  }
}

export function effectiveColumns(
  domain: MediaDomain,
  serverColumns: readonly LibrarySort[] | undefined,
  options: LibraryViewOptions,
): LibrarySort[] {
  if (options.columnsOverride !== null) return [...options.columnsOverride];
  if (serverColumns && serverColumns.length) return [...serverColumns];
  return [...defaultColumns];
}

/** Extra server-projected columns needed to render rich Overview cards. */
export function overviewColumnsFor(domain: MediaDomain, options: LibraryViewOptions): LibrarySort[] {
  const cols: LibrarySort[] = [];
  if (options.showStatus) cols.push('status');
  if (options.showNetworkOrStudio) cols.push(domain === 'tv' ? 'network' : 'studio');
  if (options.showRating) cols.push('rating');
  if (options.showGenres) cols.push('genres');
  if (domain === 'tv' && options.showProgress) cols.push('seasons', 'missing');
  return cols;
}

export type ItemProgressInfo = {
  percent: number;
  label: string;
  tone: 'complete' | 'partial' | 'missing' | 'unmonitored';
};

export function libraryItemProgress(item: LibraryItem): ItemProgressInfo {
  if (item.media_type === 'tv') {
    const files = item.statistics.episode_file_count ?? item.statistics.file_count ?? 0;
    const total = item.statistics.episode_count ?? item.statistics.total_episode_count ?? 0;
    const percent = total > 0 ? Math.round(Math.min(1, Math.max(0, files / total)) * 100) : files > 0 ? 100 : 0;
    const label = total > 0 ? `${files} / ${total} episodes` : `${item.statistics.file_count} ${item.statistics.file_count === 1 ? 'file' : 'files'}`;
    const tone = !item.monitored
      ? 'unmonitored'
      : total > 0 && files >= total
        ? 'complete'
        : files > 0
          ? 'partial'
          : 'missing';
    return { percent, label, tone };
  }
  const hasFile = item.statistics.file_count > 0;
  return {
    percent: hasFile ? 100 : 0,
    label: hasFile ? `${item.statistics.file_count} ${item.statistics.file_count === 1 ? 'file' : 'files'}` : 'Missing',
    tone: hasFile ? 'complete' : item.monitored ? 'missing' : 'unmonitored',
  };
}

export type FooterSummary = {
  titles: number;
  monitored: number;
  unmonitored: number;
  continuing: number | null;
  ended: number | null;
  episodesTotal: number | null;
  episodesDownloaded: number | null;
  episodesMissing: number | null;
  files: number;
  bytes: number | null;
  exact: boolean;
};

export function summarizeFromTotals(domain: MediaDomain, totals: LibraryTotals): FooterSummary {
  const statusCount = (target: string) =>
    totals.statuses
      .filter(row => (row.name ?? '').toLowerCase() === target)
      .reduce((sum, row) => sum + row.titles, 0);
  return {
    titles: totals.titles,
    monitored: totals.monitored,
    unmonitored: Math.max(0, totals.titles - totals.monitored),
    continuing: domain === 'tv' ? statusCount('continuing') : null,
    ended: domain === 'tv' ? statusCount('ended') : null,
    episodesTotal: domain === 'tv' ? totals.episodes : null,
    episodesDownloaded: domain === 'tv' ? totals.downloaded_episodes : null,
    episodesMissing: domain === 'tv' ? totals.missing_episodes : null,
    files: totals.files,
    bytes: totals.bytes,
    exact: true,
  };
}

export function summarizeFromPage(domain: MediaDomain, page: LibraryPage): FooterSummary {
  const items = page.items;
  const monitored = items.filter(item => item.monitored).length;
  const files = items.reduce((sum, item) => sum + (item.statistics?.file_count ?? 0), 0);
  const allSizesKnown = items.every(item => item.statistics?.size_on_disk !== null && item.statistics?.size_on_disk !== undefined);
  const bytes = allSizesKnown
    ? items.reduce((sum, item) => sum + (item.statistics?.size_on_disk ?? 0), 0)
    : null;
  const exact = items.length === page.total;
  const episodesTotal = domain === 'tv'
    ? items.reduce((sum, item) => sum + (item.statistics?.total_episode_count ?? item.statistics?.episode_count ?? 0), 0)
    : null;
  const episodesDownloaded = domain === 'tv'
    ? items.reduce((sum, item) => sum + (item.statistics?.episode_file_count ?? 0), 0)
    : null;
  return {
    titles: page.total,
    monitored,
    unmonitored: Math.max(0, items.length - monitored),
    continuing: null,
    ended: null,
    episodesTotal: exact ? episodesTotal : null,
    episodesDownloaded: exact ? episodesDownloaded : null,
    episodesMissing: null,
    files,
    bytes,
    exact,
  };
}
