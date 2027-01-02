import type { BlocklistEntry, BlocklistSort, FileQuality } from './api.generated';
import { matchTextCondition, type FilterOperator } from './queue-options.ts';

export type BlocklistColumnKey =
  | 'library'
  | 'quality'
  | 'languages'
  | 'customFormats'
  | 'date'
  | 'published'
  | 'size'
  | 'protocol'
  | 'indexer'
  | 'reason';

export type BlocklistPageSize = 10 | 25 | 50 | 100;
export const BLOCKLIST_PAGE_SIZES: readonly BlocklistPageSize[] = [10, 25, 50, 100];

export type BlocklistTableOptions = {
  pageSize: BlocklistPageSize;
  columns: Record<BlocklistColumnKey, boolean>;
};

export const BLOCKLIST_COLUMN_LABELS: Readonly<Record<BlocklistColumnKey, string>> = {
  library: 'Library target',
  quality: 'Quality',
  languages: 'Languages',
  customFormats: 'Custom formats',
  date: 'Date',
  published: 'Published',
  size: 'Size',
  protocol: 'Protocol',
  indexer: 'Indexer',
  reason: 'Reason',
};

export const BLOCKLIST_COLUMN_KEYS = Object.keys(BLOCKLIST_COLUMN_LABELS) as BlocklistColumnKey[];

export const BLOCKLIST_SORT_OPTIONS: ReadonlyArray<{ value: BlocklistSort; label: string }> = [
  { value: 'date', label: 'Date' },
  { value: 'source_title', label: 'Source title' },
  { value: 'quality', label: 'Quality' },
  { value: 'languages', label: 'Languages' },
  { value: 'size_bytes', label: 'Size' },
  { value: 'published_at', label: 'Published' },
];

export const BLOCKLIST_OPTIONS_KEY = 'hrrdarr.blocklist.options.v1';
export const MAX_BLOCKLIST_CUSTOM_FILTERS = 32;
export const BLOCKLIST_CUSTOM_FILTERS_KEY = 'hrrdarr.blocklist.custom-filters.v1';

export function defaultBlocklistTableOptions(): BlocklistTableOptions {
  return {
    pageSize: 25,
    columns: {
      library: true,
      quality: true,
      languages: true,
      customFormats: true,
      date: true,
      published: false,
      size: false,
      protocol: true,
      indexer: false,
      reason: true,
    },
  };
}

export function normalizeBlocklistTableOptions(raw: unknown): BlocklistTableOptions {
  const defaults = defaultBlocklistTableOptions();
  if (!raw || typeof raw !== 'object') return defaults;
  const obj = raw as Record<string, unknown>;
  const pageSize = BLOCKLIST_PAGE_SIZES.includes(obj.pageSize as BlocklistPageSize)
    ? (obj.pageSize as BlocklistPageSize)
    : defaults.pageSize;
  const rawCols = obj.columns && typeof obj.columns === 'object'
    ? (obj.columns as Record<string, unknown>)
    : {};
  const columns = { ...defaults.columns };
  for (const key of BLOCKLIST_COLUMN_KEYS) {
    if (typeof rawCols[key] === 'boolean') columns[key] = rawCols[key] as boolean;
  }
  return { pageSize, columns };
}

export function loadBlocklistTableOptions(): BlocklistTableOptions {
  try {
    const raw = localStorage.getItem(BLOCKLIST_OPTIONS_KEY);
    if (!raw) return defaultBlocklistTableOptions();
    return normalizeBlocklistTableOptions(JSON.parse(raw));
  } catch {
    return defaultBlocklistTableOptions();
  }
}

export function saveBlocklistTableOptions(options: BlocklistTableOptions): void {
  try {
    localStorage.setItem(BLOCKLIST_OPTIONS_KEY, JSON.stringify(normalizeBlocklistTableOptions(options)));
  } catch {
    // Storage unavailable; keep options in memory.
  }
}

export type BlocklistFilterPreset = 'all' | 'failed_download' | 'source_snapshot' | 'torrent' | 'usenet';

export const BLOCKLIST_FILTER_PRESETS: ReadonlyArray<{ value: BlocklistFilterPreset; label: string }> = [
  { value: 'all', label: 'All entries' },
  { value: 'failed_download', label: 'Failed downloads' },
  { value: 'source_snapshot', label: 'Imported snapshots' },
  { value: 'torrent', label: 'Torrent only' },
  { value: 'usenet', label: 'Usenet only' },
];

export type BlocklistCustomFilterField =
  | 'source_title'
  | 'library_title'
  | 'protocol'
  | 'media_type'
  | 'origin'
  | 'indexer'
  | 'languages'
  | 'custom_formats';

export const BLOCKLIST_FILTER_FIELD_LABELS: Readonly<Record<BlocklistCustomFilterField, string>> = {
  source_title: 'Source title',
  library_title: 'Library title',
  protocol: 'Protocol',
  media_type: 'Domain',
  origin: 'Reason / origin',
  indexer: 'Indexer',
  languages: 'Languages',
  custom_formats: 'Custom formats',
};

export type BlocklistFilterCondition = {
  field: BlocklistCustomFilterField;
  operator: FilterOperator;
  value: string;
};

export type BlocklistCustomFilter = {
  id: string;
  name: string;
  conditions: BlocklistFilterCondition[];
};

const VALID_OPS = new Set<string>(['contains', 'not_contains', 'equals', 'not_equals']);
const VALID_FIELDS = new Set<string>(Object.keys(BLOCKLIST_FILTER_FIELD_LABELS));

export function sanitizeBlocklistCustomFilters(raw: unknown): BlocklistCustomFilter[] {
  if (!Array.isArray(raw)) return [];
  const out: BlocklistCustomFilter[] = [];
  const seen = new Set<string>();
  for (const item of raw.slice(0, MAX_BLOCKLIST_CUSTOM_FILTERS)) {
    if (!item || typeof item !== 'object') continue;
    const obj = item as Record<string, unknown>;
    const id = typeof obj.id === 'string' && obj.id.trim().length > 0 && obj.id.length <= 64 ? obj.id.trim() : '';
    const name = typeof obj.name === 'string' ? obj.name.trim() : '';
    if (!id || !name || name.length > 64 || seen.has(id) || !Array.isArray(obj.conditions)) continue;
    const conditions: BlocklistFilterCondition[] = [];
    for (const cond of obj.conditions.slice(0, 12)) {
      if (!cond || typeof cond !== 'object') continue;
      const c = cond as Record<string, unknown>;
      if (
        typeof c.field === 'string' && VALID_FIELDS.has(c.field) &&
        typeof c.operator === 'string' && VALID_OPS.has(c.operator) &&
        typeof c.value === 'string' && c.value.length <= 120
      ) {
        conditions.push({
          field: c.field as BlocklistCustomFilterField,
          operator: c.operator as FilterOperator,
          value: c.value.trim(),
        });
      }
    }
    if (!conditions.length) continue;
    seen.add(id);
    out.push({ id, name, conditions });
  }
  return out;
}

export function loadBlocklistCustomFilters(): BlocklistCustomFilter[] {
  try {
    const raw = localStorage.getItem(BLOCKLIST_CUSTOM_FILTERS_KEY);
    if (!raw) return [];
    return sanitizeBlocklistCustomFilters(JSON.parse(raw));
  } catch {
    return [];
  }
}

export function saveBlocklistCustomFilters(filters: BlocklistCustomFilter[]): void {
  try {
    localStorage.setItem(BLOCKLIST_CUSTOM_FILTERS_KEY, JSON.stringify(sanitizeBlocklistCustomFilters(filters)));
  } catch {
    // Storage unavailable; keep custom filters in memory.
  }
}

export function blocklistOriginLabel(entry: BlocklistEntry): string {
  return entry.failure
    ? entry.failure.manual
      ? 'Marked as failed'
      : 'Failed in the download client'
    : 'Imported';
}

export function describeBlocklistQuality(quality: FileQuality | null): string {
  if (!quality) return 'Unknown';
  const rev = quality.revision;
  if (!rev) return `Quality #${quality.quality_id}`;
  const tags: string[] = [`v${rev.version}`];
  if (rev.real > 0) tags.push(`real ${rev.real}`);
  if (rev.is_repack) tags.push('repack');
  return `Quality #${quality.quality_id} (${tags.join(', ')})`;
}

function entryFieldValue(entry: BlocklistEntry, field: BlocklistCustomFilterField): string {
  switch (field) {
    case 'source_title': return entry.source_title;
    case 'library_title': return entry.library_title;
    case 'protocol': return entry.protocol ?? 'unknown';
    case 'media_type': return entry.target.media_type;
    case 'origin': return `${entry.origin ?? (entry.failure ? 'failed_download' : 'source_snapshot')} ${blocklistOriginLabel(entry)}`;
    case 'indexer': return entry.failure?.indexer ?? '';
    case 'languages': return entry.language_names.join(', ');
    case 'custom_formats': return (entry.custom_formats ?? []).join(', ');
  }
}

export function matchesBlocklistEntry(
  entry: BlocklistEntry,
  searchTerm: string,
  preset: BlocklistFilterPreset,
  customFilter: BlocklistCustomFilter | null,
): boolean {
  const isFailure = entry.origin === 'failed_download' || !!entry.failure;
  if (preset === 'failed_download' && !isFailure) return false;
  if (preset === 'source_snapshot' && isFailure) return false;
  if (preset === 'torrent' && entry.protocol !== 'torrent') return false;
  if (preset === 'usenet' && entry.protocol !== 'usenet') return false;

  if (customFilter) {
    for (const cond of customFilter.conditions) {
      if (!matchTextCondition(entryFieldValue(entry, cond.field), cond.operator, cond.value)) return false;
    }
  }

  const q = searchTerm.trim().toLocaleLowerCase();
  if (q) {
    const haystack = [
      entry.source_title,
      entry.library_title,
      ...entry.episode_titles,
      entry.failure?.indexer ?? '',
      entry.protocol ?? '',
      ...entry.language_names,
      ...(entry.custom_formats ?? []),
      blocklistOriginLabel(entry),
    ]
      .join(' ')
      .toLocaleLowerCase();
    if (!haystack.includes(q)) return false;
  }
  return true;
}
