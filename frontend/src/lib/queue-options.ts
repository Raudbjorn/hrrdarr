import type { DownloadDiagnostic, DownloadStatus, MediaDomain, Provider, QueueObservation, QueueSnapshot, QueueSort } from './api.generated';
import { protocolOf, type TransferProtocol } from './provider-draft.ts';
import { targetLabel } from './target-label.ts';

export type QueueProtocol = TransferProtocol | 'unknown';

export type QueueColumnKey =
  | 'status'
  | 'domain'
  | 'library'
  | 'client'
  | 'protocol'
  | 'quality'
  | 'languages'
  | 'customFormats'
  | 'progress'
  | 'size'
  | 'actions';

export type QueuePageSize = 10 | 25 | 50 | 100;
export const QUEUE_PAGE_SIZES: readonly QueuePageSize[] = [10, 25, 50, 100];

export type QueueTableOptions = {
  pageSize: QueuePageSize;
  showUnknownSeriesItems: boolean;
  showUnknownMovieItems: boolean;
  columns: Record<QueueColumnKey, boolean>;
};

export const QUEUE_COLUMN_LABELS: Readonly<Record<QueueColumnKey, string>> = {
  status: 'Status',
  domain: 'Domain',
  library: 'Library',
  client: 'Download client',
  protocol: 'Protocol',
  quality: 'Quality',
  languages: 'Languages',
  customFormats: 'Custom formats',
  progress: 'Progress & ETA',
  size: 'Size & speed',
  actions: 'Actions',
};

export const QUEUE_COLUMN_KEYS = Object.keys(QUEUE_COLUMN_LABELS) as QueueColumnKey[];

export const QUEUE_OPTIONS_KEY = 'hrrdarr.queue.options.v1';
export const MAX_QUEUE_CUSTOM_FILTERS = 32;
export const QUEUE_CUSTOM_FILTERS_KEY = 'hrrdarr.queue.custom-filters.v1';

export function defaultQueueTableOptions(): QueueTableOptions {
  return {
    pageSize: 25,
    showUnknownSeriesItems: true,
    showUnknownMovieItems: true,
    columns: {
      status: true,
      domain: true,
      library: true,
      client: true,
      protocol: true,
      quality: true,
      languages: true,
      customFormats: true,
      progress: true,
      size: false,
      actions: true,
    },
  };
}

export function normalizeQueueTableOptions(raw: unknown): QueueTableOptions {
  const defaults = defaultQueueTableOptions();
  if (!raw || typeof raw !== 'object') return defaults;
  const obj = raw as Record<string, unknown>;
  const pageSize = QUEUE_PAGE_SIZES.includes(obj.pageSize as QueuePageSize)
    ? (obj.pageSize as QueuePageSize)
    : defaults.pageSize;
  const showUnknownSeriesItems = typeof obj.showUnknownSeriesItems === 'boolean'
    ? obj.showUnknownSeriesItems
    : defaults.showUnknownSeriesItems;
  const showUnknownMovieItems = typeof obj.showUnknownMovieItems === 'boolean'
    ? obj.showUnknownMovieItems
    : defaults.showUnknownMovieItems;
  const rawCols = obj.columns && typeof obj.columns === 'object'
    ? (obj.columns as Record<string, unknown>)
    : {};
  const columns = { ...defaults.columns };
  for (const key of QUEUE_COLUMN_KEYS) {
    if (typeof rawCols[key] === 'boolean') columns[key] = rawCols[key] as boolean;
  }
  return { pageSize, showUnknownSeriesItems, showUnknownMovieItems, columns };
}

export function loadQueueTableOptions(): QueueTableOptions {
  try {
    const raw = localStorage.getItem(QUEUE_OPTIONS_KEY);
    if (!raw) return defaultQueueTableOptions();
    return normalizeQueueTableOptions(JSON.parse(raw));
  } catch {
    return defaultQueueTableOptions();
  }
}

export function saveQueueTableOptions(options: QueueTableOptions): void {
  try {
    localStorage.setItem(QUEUE_OPTIONS_KEY, JSON.stringify(normalizeQueueTableOptions(options)));
  } catch {
    // Storage unavailable; keep options in memory for this session.
  }
}

export type QueueFilterPreset = 'all' | 'warnings' | 'importing' | 'unassociated' | 'failed';

export const QUEUE_FILTER_PRESETS: ReadonlyArray<{ value: QueueFilterPreset; label: string }> = [
  { value: 'all', label: 'All downloads' },
  { value: 'warnings', label: 'Warnings & blocked' },
  { value: 'importing', label: 'Completed & importing' },
  { value: 'unassociated', label: 'Unknown / unassociated' },
  { value: 'failed', label: 'Failed' },
];

export type FilterOperator = 'contains' | 'not_contains' | 'equals' | 'not_equals';

export const FILTER_OPERATOR_LABELS: Readonly<Record<FilterOperator, string>> = {
  contains: 'contains',
  not_contains: 'does not contain',
  equals: 'equals',
  not_equals: 'does not equal',
};

export type QueueCustomFilterField =
  | 'name'
  | 'library'
  | 'client'
  | 'category'
  | 'protocol'
  | 'status'
  | 'domain';

export const QUEUE_FILTER_FIELD_LABELS: Readonly<Record<QueueCustomFilterField, string>> = {
  name: 'Download title',
  library: 'Library target',
  client: 'Download client',
  category: 'Category',
  protocol: 'Protocol',
  status: 'Status',
  domain: 'Domain',
};

export type QueueFilterCondition = {
  field: QueueCustomFilterField;
  operator: FilterOperator;
  value: string;
};

export type QueueCustomFilter = {
  id: string;
  name: string;
  conditions: QueueFilterCondition[];
};

export type QueueActiveFilter = {
  preset: QueueFilterPreset;
  clientId: string;
  protocol: '' | QueueProtocol;
  status: '' | DownloadStatus;
  customFilterId: string;
};

export function defaultQueueActiveFilter(): QueueActiveFilter {
  return { preset: 'all', clientId: '', protocol: '', status: '', customFilterId: '' };
}

export function activeQueueFilterCount(filter: QueueActiveFilter): number {
  let count = 0;
  if (filter.preset !== 'all') count++;
  if (filter.clientId) count++;
  if (filter.protocol) count++;
  if (filter.status) count++;
  if (filter.customFilterId) count++;
  return count;
}

const VALID_OPS = new Set<string>(['contains', 'not_contains', 'equals', 'not_equals']);
const VALID_QUEUE_FIELDS = new Set<string>(Object.keys(QUEUE_FILTER_FIELD_LABELS));

export function sanitizeQueueCustomFilters(raw: unknown): QueueCustomFilter[] {
  if (!Array.isArray(raw)) return [];
  const out: QueueCustomFilter[] = [];
  const seen = new Set<string>();
  for (const item of raw.slice(0, MAX_QUEUE_CUSTOM_FILTERS)) {
    if (!item || typeof item !== 'object') continue;
    const obj = item as Record<string, unknown>;
    const id = typeof obj.id === 'string' && obj.id.trim().length > 0 && obj.id.length <= 64 ? obj.id.trim() : '';
    const name = typeof obj.name === 'string' ? obj.name.trim() : '';
    if (!id || !name || name.length > 64 || seen.has(id) || !Array.isArray(obj.conditions)) continue;
    const conditions: QueueFilterCondition[] = [];
    for (const cond of obj.conditions.slice(0, 12)) {
      if (!cond || typeof cond !== 'object') continue;
      const c = cond as Record<string, unknown>;
      if (
        typeof c.field === 'string' && VALID_QUEUE_FIELDS.has(c.field) &&
        typeof c.operator === 'string' && VALID_OPS.has(c.operator) &&
        typeof c.value === 'string' && c.value.length <= 120
      ) {
        conditions.push({
          field: c.field as QueueCustomFilterField,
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

export function loadQueueCustomFilters(): QueueCustomFilter[] {
  try {
    const raw = localStorage.getItem(QUEUE_CUSTOM_FILTERS_KEY);
    if (!raw) return [];
    return sanitizeQueueCustomFilters(JSON.parse(raw));
  } catch {
    return [];
  }
}

export function saveQueueCustomFilters(filters: QueueCustomFilter[]): void {
  try {
    localStorage.setItem(QUEUE_CUSTOM_FILTERS_KEY, JSON.stringify(sanitizeQueueCustomFilters(filters)));
  } catch {
    // Storage unavailable; keep custom filters in memory.
  }
}

export type UnifiedQueueSort = QueueSort | 'domain' | 'client' | 'protocol' | 'eta' | 'size' | 'observed';

export function isNativeQueueSort(sort: UnifiedQueueSort): sort is QueueSort {
  return sort === 'name' || sort === 'progress' || sort === 'status';
}

export function queueClientProtocol(provider: Pick<Provider, 'settings'>): QueueProtocol {
  const impl = provider.settings?.implementation;
  if (!impl) return 'unknown';
  return protocolOf(impl) ?? 'unknown';
}

export type QueueStatusSeverity = 'info' | 'success' | 'warning' | 'danger' | 'neutral';

export type QueueStatusIconKind =
  | 'downloading'
  | 'queued'
  | 'paused'
  | 'completed'
  | 'stalled'
  | 'warning'
  | 'failed'
  | 'importing'
  | 'unknown';

export type QueueStatusPresentation = {
  icon: QueueStatusIconKind;
  severity: QueueStatusSeverity;
  label: string;
  hasWarning: boolean;
  hasError: boolean;
};

// Normal client stages (e.g. extracting) can include a descriptive message.
const WARNING_DIAGNOSTICS = new Set<DownloadDiagnostic>([
  'error', 'missing_files', 'stalled', 'dht_disabled', 'unknown_state', 'disk_full',
]);

export function classifyQueueStatus(item: QueueObservation): QueueStatusPresentation {
  const status = item.download.status;
  const blocked = item.processing === 'blocked';
  const importing = item.processing === 'importing' || item.processing === 'checking' || item.processing === 'queued';
  const hasDiagnosticWarning = !!item.download.diagnostic && WARNING_DIAGNOSTICS.has(item.download.diagnostic);

  if (item.failed || status === 'failed') {
    return { icon: 'failed', severity: 'danger', label: 'Failed', hasWarning: false, hasError: true };
  }
  if (blocked) {
    return { icon: 'warning', severity: 'warning', label: 'Import blocked', hasWarning: true, hasError: false };
  }
  if (status === 'warning' || status === 'stalled') {
    return {
      icon: status === 'stalled' ? 'stalled' : 'warning',
      severity: 'warning',
      label: status === 'stalled' ? 'Stalled' : 'Warning',
      hasWarning: true,
      hasError: false,
    };
  }
  if (importing) {
    return {
      icon: 'importing',
      severity: 'info',
      label: item.processing === 'importing' ? 'Importing' : item.processing === 'checking' ? 'Checking import' : 'Queued for import',
      hasWarning: hasDiagnosticWarning,
      hasError: false,
    };
  }
  if (item.download.completed || status === 'completed') {
    return { icon: 'completed', severity: 'success', label: 'Completed', hasWarning: hasDiagnosticWarning, hasError: false };
  }
  if (status === 'downloading') {
    return { icon: 'downloading', severity: 'info', label: 'Downloading', hasWarning: hasDiagnosticWarning, hasError: false };
  }
  if (status === 'paused') {
    return { icon: 'paused', severity: 'neutral', label: 'Paused', hasWarning: hasDiagnosticWarning, hasError: false };
  }
  if (status === 'queued') {
    return { icon: 'queued', severity: 'neutral', label: 'Queued', hasWarning: hasDiagnosticWarning, hasError: false };
  }
  return { icon: 'unknown', severity: 'neutral', label: 'Unknown', hasWarning: hasDiagnosticWarning, hasError: false };
}

export type UnifiedQueueRow = {
  key: string;
  domain: MediaDomain;
  mediaLabel: 'TV' | 'Movies';
  clientId: string;
  clientName: string;
  protocol: QueueProtocol;
  snapshot: QueueSnapshot;
  item: QueueObservation;
};

export function hasKnownLibraryTarget(row: Pick<UnifiedQueueRow, 'item' | 'snapshot'>): boolean {
  return Boolean(
    row.item.receipt_id &&
    row.item.association &&
    row.item.download.domain === row.snapshot.target.media_type,
  );
}

export function matchTextCondition(haystack: string, operator: FilterOperator, needle: string): boolean {
  const h = haystack.toLocaleLowerCase();
  const n = needle.trim().toLocaleLowerCase();
  if (!n) return true;
  switch (operator) {
    case 'contains': return h.includes(n);
    case 'not_contains': return !h.includes(n);
    case 'equals': return h === n;
    case 'not_equals': return h !== n;
  }
}

function queueFieldValue(row: UnifiedQueueRow, field: QueueCustomFilterField): string {
  switch (field) {
    case 'name': return row.item.download.name;
    case 'library':
      return row.item.association ? targetLabel(row.item.association, row.item.association_name) : 'Unassociated';
    case 'client': return row.clientName;
    case 'category': return row.item.download.category ?? '';
    case 'protocol': return row.protocol;
    case 'status': return row.item.failed ? 'failed' : row.item.processing === 'blocked' ? 'blocked' : row.item.download.status;
    case 'domain': return row.domain;
  }
}

export function sameQueueSnapshotGeneration(a: QueueSnapshot, b: QueueSnapshot): boolean {
  return (
    a.target.provider_id === b.target.provider_id &&
    a.target.media_type === b.target.media_type &&
    a.provider_revision === b.provider_revision &&
    a.command_id === b.command_id &&
    a.observed_at === b.observed_at &&
    a.total === b.total
  );
}

export function matchesQueueRow(
  row: UnifiedQueueRow,
  options: QueueTableOptions,
  filter: QueueActiveFilter,
  customFilters: readonly QueueCustomFilter[],
  searchTerm: string,
): boolean {
  const known = hasKnownLibraryTarget(row);
  if (!known) {
    if (row.domain === 'tv' && !options.showUnknownSeriesItems) return false;
    if (row.domain === 'movies' && !options.showUnknownMovieItems) return false;
  }
  if (filter.clientId && row.clientId !== filter.clientId) return false;
  if (filter.protocol && row.protocol !== filter.protocol) return false;
  if (filter.status && row.item.download.status !== filter.status) return false;

  const status = classifyQueueStatus(row.item);
  if (filter.preset === 'warnings' && !(status.hasWarning || status.hasError)) return false;
  if (filter.preset === 'failed' && !status.hasError) return false;
  if (filter.preset === 'unassociated' && known) return false;
  if (
    filter.preset === 'importing' &&
    !(row.item.download.completed || row.item.download.status === 'completed' || status.icon === 'importing')
  ) {
    return false;
  }

  if (filter.customFilterId) {
    const custom = customFilters.find(item => item.id === filter.customFilterId);
    if (custom) {
      for (const cond of custom.conditions) {
        if (!matchTextCondition(queueFieldValue(row, cond.field), cond.operator, cond.value)) return false;
      }
    }
  }

  const q = searchTerm.trim().toLocaleLowerCase();
  if (q) {
    const targetText = row.item.association ? targetLabel(row.item.association, row.item.association_name) : '';
    const haystack = [
      row.item.download.name,
      row.item.download.category,
      row.item.download.status,
      status.label,
      row.item.processing ?? '',
      row.item.failed ? 'failed' : '',
      row.clientName,
      row.mediaLabel,
      row.protocol,
      targetText,
    ]
      .filter(Boolean)
      .join(' ')
      .toLocaleLowerCase();
    if (!haystack.includes(q)) return false;
  }
  return true;
}

const STATUS_RANK: Record<QueueStatusIconKind, number> = {
  failed: 0,
  warning: 1,
  stalled: 2,
  importing: 3,
  downloading: 4,
  queued: 5,
  paused: 6,
  completed: 7,
  unknown: 8,
};

export function sortQueueRows(
  rows: readonly UnifiedQueueRow[],
  sort: UnifiedQueueSort,
  descending: boolean,
): UnifiedQueueRow[] {
  const dir = descending ? -1 : 1;
  return [...rows].sort((a, b) => {
    let cmp = 0;
    switch (sort) {
      case 'name':
        cmp = a.item.download.name.localeCompare(b.item.download.name);
        break;
      case 'domain':
        cmp = a.domain.localeCompare(b.domain);
        break;
      case 'client':
        cmp = a.clientName.localeCompare(b.clientName);
        break;
      case 'protocol':
        cmp = a.protocol.localeCompare(b.protocol);
        break;
      case 'status':
        cmp = STATUS_RANK[classifyQueueStatus(a.item).icon] - STATUS_RANK[classifyQueueStatus(b.item).icon];
        break;
      case 'progress':
        cmp = (a.item.download.progress ?? 0) - (b.item.download.progress ?? 0);
        break;
      case 'eta': {
        const ea = a.item.download.completed ? 0 : (a.item.download.eta_seconds ?? Number.MAX_SAFE_INTEGER);
        const eb = b.item.download.completed ? 0 : (b.item.download.eta_seconds ?? Number.MAX_SAFE_INTEGER);
        cmp = ea - eb;
        break;
      }
      case 'size':
        cmp = (a.item.download.size_bytes ?? 0) - (b.item.download.size_bytes ?? 0);
        break;
      case 'observed':
        cmp = a.snapshot.observed_at - b.snapshot.observed_at;
        break;
    }
    if (cmp !== 0) return cmp * dir;
    const byName = a.item.download.name.localeCompare(b.item.download.name);
    if (byName !== 0) return byName;
    return a.key.localeCompare(b.key);
  });
}
