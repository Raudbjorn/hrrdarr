import type { EvaluatedRelease, MediaDomain, NamedHistoryEvent } from './api.generated';

export type ReleaseProtocol = 'torrent' | 'usenet' | 'unknown';

export type ReleaseOffer = EvaluatedRelease & {
  indexer: string;
  indexer_id?: string;
  indexer_name?: string;
  protocol?: string | null;
};

export type IndexerFlagEntry = readonly [number, string];

// Mirrors src/custom_formats.rs::flag_choices for TV and Movie domains.
export const TV_INDEXER_FLAGS: readonly IndexerFlagEntry[] = [
  [1, 'Freeleech'],
  [2, 'Halfleech'],
  [4, 'Double upload'],
  [8, 'Internal'],
  [16, 'Scene'],
  [32, '75% download counted'],
  [64, '25% download counted'],
  [128, 'Nuked'],
  [256, 'Subtitles'],
];

export const MOVIE_INDEXER_FLAGS: readonly IndexerFlagEntry[] = [
  [1, 'Freeleech'],
  [2, 'Halfleech'],
  [4, 'Double upload'],
  [8, 'PTP Golden'],
  [16, 'PTP Approved'],
  [32, 'Internal'],
  [64, 'AHD Internal (legacy)'],
  [128, 'Scene'],
  [256, '75% download counted'],
  [512, '25% download counted'],
  [1024, 'AHD user release (legacy)'],
  [2048, 'Nuked'],
];

export function indexerFlagCatalog(domain?: MediaDomain): readonly IndexerFlagEntry[] {
  return domain === 'movies' ? MOVIE_INDEXER_FLAGS : TV_INDEXER_FLAGS;
}

export function decodeIndexerFlags(mask: number | null | undefined, domain?: MediaDomain): string[] {
  if (!mask || !Number.isSafeInteger(mask) || mask <= 0) return [];
  const catalog = indexerFlagCatalog(domain);
  const labels: string[] = [];
  let knownBits = 0;
  for (const [bit, label] of catalog) {
    if ((mask & bit) !== 0) {
      labels.push(label);
      knownBits |= bit;
    }
  }
  const unknownBits = mask & ~knownBits;
  if (unknownBits !== 0) labels.push(`Flag 0x${unknownBits.toString(16)}`);
  return labels;
}

export function resolveReleaseProtocol(offer: ReleaseOffer): ReleaseProtocol {
  const raw = offer.protocol?.toLowerCase();
  if (raw === 'torrent' || raw === 'usenet') return raw;
  if (offer.metadata.seeders != null || offer.metadata.leechers != null || offer.metadata.peers != null) {
    return 'torrent';
  }
  return 'unknown';
}

export function protocolLabel(protocol: ReleaseProtocol): string {
  return protocol === 'torrent' ? 'Torrent' : protocol === 'usenet' ? 'Usenet' : 'Unknown';
}

export function releaseLanguages(offer: ReleaseOffer): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const source of [offer.decision.parsed?.languages, offer.metadata.languages]) {
    for (const raw of source ?? []) {
      const value = raw?.trim();
      if (!value) continue;
      const key = value.toLowerCase();
      if (seen.has(key)) continue;
      seen.add(key);
      out.push(value);
    }
  }
  return out;
}

export type ReleaseHistoryStatus = 'none' | 'grabbed' | 'imported' | 'failed' | 'blocked' | 'ignored' | 'deleted';

export interface ReleaseHistorySummary {
  status: ReleaseHistoryStatus;
  label: string;
  time: string | null;
  detail: string | null;
}

const HISTORY_PRIORITY: Record<ReleaseHistoryStatus, number> = {
  failed: 6,
  blocked: 5,
  imported: 4,
  grabbed: 3,
  ignored: 2,
  deleted: 1,
  none: 0,
};

const HISTORY_LABELS: Record<ReleaseHistoryStatus, string> = {
  none: '—',
  grabbed: 'Grabbed',
  imported: 'Imported',
  failed: 'Failed',
  blocked: 'Blocked',
  ignored: 'Ignored',
  deleted: 'Deleted',
};

const RECOGNIZED_FILE_EXT =
  /\.(mkv|mp4|m4v|avi|mov|wmv|ts|m2ts|mpg|mpeg|webm|flv|vob|iso|srt|sub|ass|ssa|idx|nfo|nzb|torrent|rar|zip|7z|par2)$/i;

function normalizeTitleKey(raw: string | null | undefined): string {
  if (!raw) return '';
  const base = raw.slice(Math.max(raw.lastIndexOf('/'), raw.lastIndexOf('\\')) + 1);
  return base.replace(RECOGNIZED_FILE_EXT, '').trim().toLowerCase();
}

function historyEventEntry(event: NamedHistoryEvent): { status: ReleaseHistoryStatus; titles: string[]; time: string | null } {
  switch (event.origin) {
    case 'native_grab':
      return { status: 'grabbed', titles: [event.title], time: event.observed_at };
    case 'native_failure':
      return { status: 'failed', titles: [event.title], time: event.failed_at ?? event.observed_at };
    case 'native_blocked':
      return { status: 'blocked', titles: [event.title], time: event.blocked_at };
    case 'native_ignored':
      return { status: 'ignored', titles: [event.release_title, event.title], time: event.occurred_at };
    case 'native_import':
      return { status: 'imported', titles: [event.source, event.destination], time: event.imported_at };
    case 'native_deletion':
      return { status: 'deleted', titles: [event.path], time: event.deleted_at };
    case 'native_rename':
      return { status: 'none', titles: [], time: null };
    case 'source_snapshot': {
      const status: ReleaseHistoryStatus =
        event.event_type === 'grabbed' ? 'grabbed'
        : event.event_type === 'download_failed' ? 'failed'
        : event.event_type === 'download_ignored' ? 'ignored'
        : event.event_type === 'file_deleted' ? 'deleted'
        : event.event_type.endsWith('imported') ? 'imported'
        : 'none';
      return { status, titles: event.source_title ? [event.source_title] : [], time: event.occurred_at };
    }
  }
}

export function matchReleaseHistory(
  title: string | null | undefined,
  history: readonly NamedHistoryEvent[] | undefined,
): ReleaseHistorySummary {
  const key = normalizeTitleKey(title);
  if (!key || !history?.length) {
    return { status: 'none', label: HISTORY_LABELS.none, time: null, detail: null };
  }
  let best: ReleaseHistorySummary | null = null;
  for (const event of history) {
    const entry = historyEventEntry(event);
    if (entry.status === 'none') continue;
    if (!entry.titles.some(candidate => normalizeTitleKey(candidate) === key)) continue;
    if (!best || HISTORY_PRIORITY[entry.status] > HISTORY_PRIORITY[best.status]) {
      best = {
        status: entry.status,
        label: HISTORY_LABELS[entry.status],
        time: entry.time,
        detail: entry.titles[0] ?? null,
      };
    }
  }
  return best ?? { status: 'none', label: HISTORY_LABELS.none, time: null, detail: null };
}

export function historyRank(summary: ReleaseHistorySummary): number {
  return HISTORY_PRIORITY[summary.status];
}

export type CustomFilterField =
  | 'title'
  | 'protocol'
  | 'quality'
  | 'language'
  | 'indexer'
  | 'score'
  | 'seeders'
  | 'size_mib'
  | 'age_days'
  | 'indexer_flag'
  | 'decision'
  | 'history';

export type CustomFilterOperator = 'contains' | 'not_contains' | 'equals' | 'not_equals' | 'gte' | 'lte';

export interface CustomReleaseRule {
  field: CustomFilterField;
  operator: CustomFilterOperator;
  value: string;
}

export interface CustomReleaseFilterPreset {
  name: string;
  match: 'all' | 'any';
  rules: CustomReleaseRule[];
}

export interface ReleaseFilterState {
  query: string;
  disposition: '' | 'accept' | 'delay' | 'reject';
  protocol: '' | 'torrent' | 'usenet';
  language: string;
  indexerFlag: string;
  history: '' | 'any' | 'none' | 'grabbed' | 'imported' | 'failed' | 'blocked';
  customMatch: 'all' | 'any';
  customRules: readonly CustomReleaseRule[];
}

export const CUSTOM_FILTER_FIELDS: readonly { value: CustomFilterField; label: string; numeric?: boolean }[] = [
  { value: 'title', label: 'Title' },
  { value: 'protocol', label: 'Protocol' },
  { value: 'quality', label: 'Quality' },
  { value: 'language', label: 'Language' },
  { value: 'indexer', label: 'Indexer' },
  { value: 'score', label: 'CF Score', numeric: true },
  { value: 'seeders', label: 'Seeders', numeric: true },
  { value: 'size_mib', label: 'Size (MiB)', numeric: true },
  { value: 'age_days', label: 'Age (days)', numeric: true },
  { value: 'indexer_flag', label: 'Indexer flag' },
  { value: 'decision', label: 'Decision' },
  { value: 'history', label: 'History' },
];

export const CUSTOM_FILTER_OPERATORS: readonly { value: CustomFilterOperator; label: string }[] = [
  { value: 'contains', label: 'contains' },
  { value: 'not_contains', label: 'does not contain' },
  { value: 'equals', label: 'equals' },
  { value: 'not_equals', label: 'does not equal' },
  { value: 'gte', label: 'at least (>=)' },
  { value: 'lte', label: 'at most (<=)' },
];

const VALID_FIELDS = new Set<string>(CUSTOM_FILTER_FIELDS.map(f => f.value));
const VALID_OPERATORS = new Set<string>(CUSTOM_FILTER_OPERATORS.map(o => o.value));

export function evaluateCustomRule(
  offer: ReleaseOffer,
  rule: CustomReleaseRule,
  domain: MediaDomain | undefined,
  historySummary: ReleaseHistorySummary,
  nowMs = Date.now(),
): boolean {
  const target = rule.value.trim();
  if (!target) return true;
  const lower = target.toLowerCase();

  const compareNumber = (actual: number | null): boolean => {
    const num = Number(target);
    if (!Number.isFinite(num) || actual === null || !Number.isFinite(actual)) return false;
    switch (rule.operator) {
      case 'equals': return actual === num;
      case 'not_equals': return actual !== num;
      case 'gte': return actual >= num;
      case 'lte': return actual <= num;
      case 'contains': return String(actual).includes(target);
      case 'not_contains': return !String(actual).includes(target);
    }
  };

  const compareText = (values: readonly string[]): boolean => {
    const normalized = values.map(v => v.toLowerCase());
    switch (rule.operator) {
      case 'contains': return normalized.some(v => v.includes(lower));
      case 'not_contains': return normalized.every(v => !v.includes(lower));
      case 'equals': return normalized.some(v => v === lower);
      case 'not_equals': return normalized.every(v => v !== lower);
      case 'gte': return normalized.some(v => v >= lower);
      case 'lte': return normalized.some(v => v <= lower);
    }
  };

  switch (rule.field) {
    case 'title':
      return compareText([offer.metadata.title ?? '']);
    case 'protocol':
      return compareText([resolveReleaseProtocol(offer)]);
    case 'quality':
      return compareText([offer.decision.parsed?.quality_name ?? '']);
    case 'language':
      return compareText(releaseLanguages(offer));
    case 'indexer':
      return compareText([offer.indexer_name ?? offer.indexer]);
    case 'indexer_flag':
      return compareText(decodeIndexerFlags(offer.decision.indexer_flags, domain));
    case 'decision':
      return compareText([offer.decision.disposition]);
    case 'history':
      return compareText([historySummary.status, historySummary.label]);
    case 'score':
      return compareNumber(offer.decision.custom_formats?.score ?? 0);
    case 'seeders':
      return compareNumber(offer.metadata.seeders ?? null);
    case 'size_mib':
      return compareNumber(offer.metadata.size_bytes != null ? offer.metadata.size_bytes / (1024 * 1024) : null);
    case 'age_days': {
      const parsed = Date.parse(offer.metadata.published_at);
      return compareNumber(Number.isFinite(parsed) ? Math.max(0, (nowMs - parsed) / 86_400_000) : null);
    }
  }
}

export function matchesReleaseFilters(
  offer: ReleaseOffer,
  filters: ReleaseFilterState,
  domain: MediaDomain | undefined,
  historySummary: ReleaseHistorySummary,
  formats?: ReadonlyMap<number, string>,
  nowMs = Date.now(),
): boolean {
  if (filters.disposition && offer.decision.disposition !== filters.disposition) return false;
  const protocol = resolveReleaseProtocol(offer);
  if (filters.protocol && protocol !== filters.protocol) return false;

  const languages = releaseLanguages(offer);
  if (filters.language) {
    const want = filters.language.toLowerCase();
    if (!languages.some(l => l.toLowerCase() === want)) return false;
  }

  const flags = decodeIndexerFlags(offer.decision.indexer_flags, domain);
  if (filters.indexerFlag === '__any__') {
    if (!flags.length) return false;
  } else if (filters.indexerFlag) {
    const want = filters.indexerFlag.toLowerCase();
    if (!flags.some(f => f.toLowerCase() === want)) return false;
  }

  if (filters.history === 'any') {
    if (historySummary.status === 'none') return false;
  } else if (filters.history === 'none') {
    if (historySummary.status !== 'none') return false;
  } else if (filters.history) {
    if (historySummary.status !== filters.history) return false;
  }

  const q = filters.query.trim().toLowerCase();
  if (q) {
    const formatNames = (offer.decision.custom_formats?.format_ids ?? []).map(
      id => formats?.get(id) ?? `Format #${id}`,
    );
    const searchable = [
      offer.metadata.title,
      offer.indexer_name ?? offer.indexer,
      protocol,
      offer.decision.parsed?.quality_name,
      ...languages,
      ...flags,
      ...formatNames,
      historySummary.label,
      ...offer.decision.reasons,
    ];
    if (!searchable.some(value => value?.toLowerCase().includes(q))) return false;
  }

  const activeRules = filters.customRules.filter(r => r.value.trim() !== '');
  if (activeRules.length > 0) {
    const check = (rule: CustomReleaseRule) => evaluateCustomRule(offer, rule, domain, historySummary, nowMs);
    const ok = filters.customMatch === 'any' ? activeRules.some(check) : activeRules.every(check);
    if (!ok) return false;
  }

  return true;
}

const PRESET_KEY = 'hrrdarr.release-filters.v1';
export const MAX_CUSTOM_RELEASE_PRESETS = 24;
export const MAX_CUSTOM_RELEASE_RULES = 12;
export const MAX_CUSTOM_RELEASE_STORAGE_CHARS = 65_536;

export function decodeCustomPresets(raw: string | null): CustomReleaseFilterPreset[] {
  if (!raw || raw.length > MAX_CUSTOM_RELEASE_STORAGE_CHARS) return [];
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return [];
  }
  if (!Array.isArray(parsed)) return [];
  const seen = new Set<string>();
  const out: CustomReleaseFilterPreset[] = [];
  for (const item of parsed) {
    if (!item || typeof item !== 'object') continue;
    const row = item as Partial<CustomReleaseFilterPreset>;
    const name = typeof row.name === 'string' ? row.name.trim() : '';
    if (!name || name.length > 64 || seen.has(name.toLowerCase())) continue;
    const match = row.match === 'any' ? 'any' : 'all';
    if (!Array.isArray(row.rules) || !row.rules.length || row.rules.length > MAX_CUSTOM_RELEASE_RULES) continue;
    const rules: CustomReleaseRule[] = [];
    for (const r of row.rules) {
      if (!r || typeof r !== 'object') continue;
      if (!VALID_FIELDS.has(String(r.field)) || !VALID_OPERATORS.has(String(r.operator))) continue;
      if (typeof r.value !== 'string' || r.value.length > 120) continue;
      rules.push({ field: r.field, operator: r.operator, value: r.value });
    }
    if (!rules.length) continue;
    seen.add(name.toLowerCase());
    out.push({ name, match, rules });
    if (out.length >= MAX_CUSTOM_RELEASE_PRESETS) break;
  }
  return out;
}

export function loadCustomReleaseFilters(): CustomReleaseFilterPreset[] {
  try {
    return decodeCustomPresets(localStorage.getItem(PRESET_KEY));
  } catch {
    return [];
  }
}

export function saveCustomReleaseFilters(presets: readonly CustomReleaseFilterPreset[]): boolean {
  if (presets.length > MAX_CUSTOM_RELEASE_PRESETS) return false;
  let serialized: string;
  try {
    serialized = JSON.stringify(presets);
  } catch {
    return false;
  }
  if (serialized.length > MAX_CUSTOM_RELEASE_STORAGE_CHARS) return false;
  try {
    localStorage.setItem(PRESET_KEY, serialized);
    return true;
  } catch {
    return false;
  }
}
