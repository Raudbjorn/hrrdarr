import { addDays, calendarClock, parseLocalDate } from './calendar-view.ts';
import { formatBytes } from './backup-view.ts';
import { timeDisplay } from './instant.ts';
import { releaseReason } from './release-reasons.ts';
import { providerLabel, targetLabel } from './target-label.ts';
import type { ApiPage, NamedHistoryEvent, NativeReceiptEvent, HistoryOrigin, HistoryQuery, MediaDomain, MediaTarget, FileQuality, SourceHistoryEventType } from './api.generated';

export const HISTORY_DEFAULT_LIMIT = 50;
export const HISTORY_MAX_LIMIT = 100;
export const HISTORY_MAX_OFFSET = 10_000;
export const NOT_RECORDED = 'not recorded';

/** Dates are `YYYY-MM-DD` in the saved time zone; both days are included. The rest are IDs or codes. */
export type HistoryForm = {
  mediaType: '' | MediaDomain;
  episodeId: string; movieId: string; seriesId: string; season: string;
  from: string; to: string; limit: string; offset: string;
  origin: HistoryOrigin | ''; sourceEvent: SourceHistoryEventType | '';
  qualityId: string; languageId: string; order:'newest'|'oldest';
};
export const emptyHistoryForm = (): HistoryForm => ({
  mediaType: '', episodeId: '', movieId: '', seriesId: '', season: '', from: '', to: '', limit: '', offset: '',
  origin:'', sourceEvent:'', qualityId:'', languageId:'', order:'newest',
});

export type HistoryQueryResult = { ok: true; query: HistoryQuery; search: string } | { ok: false; errors: string[] };

const SAFE_MAX = Number.MAX_SAFE_INTEGER;
const DIGITS = /^\d+$/;
function integer(text: string, min: number, max: number): number | null {
  const trimmed = text.trim();
  if (!DIGITS.test(trimmed)) return null;
  const value = Number(trimmed);
  return Number.isSafeInteger(value) && value >= min && value <= max ? value : null;
}

export function buildHistoryQuery(form: HistoryForm): HistoryQueryResult {
  const errors: string[] = [];
  const query: HistoryQuery = {};
  const text = (value: string) => value.trim();
  const id = (label: string, value: string): number | undefined => {
    if (!text(value)) return undefined;
    const parsed = integer(value, 1, SAFE_MAX);
    if (parsed === null) errors.push(`${label} must be a positive whole number.`);
    return parsed ?? undefined;
  };
  const episode = id('Episode ID', form.episodeId), movie = id('Movie ID', form.movieId), series = id('Series ID', form.seriesId);
  let season: number | undefined;
  if (text(form.season)) {
    const parsed = integer(form.season, 0, SAFE_MAX);
    if (parsed === null) errors.push('Season must be a whole number, zero or greater.');
    else season = parsed;
  }
  if (form.mediaType !== '' && form.mediaType !== 'tv' && form.mediaType !== 'movies') errors.push('Media type must be TV, Movies or unset.');
  const tvSelector = text(form.episodeId) !== '' || text(form.seriesId) !== '' || text(form.season) !== '';
  const movieSelector = text(form.movieId) !== '';
  if (text(form.season) !== '' && text(form.seriesId) === '') errors.push('Season requires a series.');
  if (movieSelector && tvSelector) errors.push('Movie ID cannot be combined with Episode ID, Series ID or Season.');
  if (movieSelector && form.mediaType === 'tv') errors.push('Movie ID cannot be combined with media type TV.');
  if (tvSelector && form.mediaType === 'movies') errors.push('Episode ID, Series ID and Season cannot be combined with media type Movies.');

  if(form.origin !== '' && !Object.hasOwn(ORIGIN_LABELS, form.origin))
    errors.push('Choose an event origin from the list.');
  if(form.sourceEvent && !Object.hasOwn(SOURCE_EVENT_LABELS,form.sourceEvent))
    errors.push('Choose a recorded event from the list.');
  if(!['newest','oldest'].includes(form.order)) errors.push('Choose a chronological order.');
  if(form.origin && form.origin!=='source_snapshot' && (form.sourceEvent || text(form.qualityId) || text(form.languageId)))
    errors.push('Recorded event, quality and language apply only to backup events.');
  for(const [label,field,key] of [['Quality',form.qualityId,'quality_id'],['Language',form.languageId,'language_id']] as const){
    if(!text(field))continue;
    const parsed=integer(field,0,SAFE_MAX);
    if(parsed===null)errors.push(label+' ID must be a whole number, zero or greater.');
    else query[key]=parsed;
  }
  if(form.origin)query.origin=form.origin;
  if(form.sourceEvent)query.source_event=form.sourceEvent;
  if(form.order==='oldest')query.oldest_first=true;
  const days = [['From', form.from], ['To', form.to]].map(([label, raw]) => {
    if (!text(raw)) return null;
    const day = parseLocalDate(text(raw));
    if (!day) errors.push(`${label} must be a date.`);
    return day && text(raw);
  });
  const [from, to] = days;
  if (from && to && from > to) errors.push('From must not be later than To.');
  if (!errors.length && (from || to)) {
    const clock = calendarClock({ ...timeDisplay(), locale: 'en' });
    if (from) query.from = clock.midnight(from);
    if (to) query.to = clock.midnight(addDays(to, 1));
  }
  const limit = text(form.limit) ? integer(form.limit, 1, HISTORY_MAX_LIMIT) : HISTORY_DEFAULT_LIMIT;
  if (limit === null) errors.push(`Limit must be a whole number from 1 to ${HISTORY_MAX_LIMIT}.`);
  const offset = text(form.offset) ? integer(form.offset, 0, HISTORY_MAX_OFFSET) : 0;
  if (offset === null) errors.push(`Offset must be a whole number from 0 to ${HISTORY_MAX_OFFSET}.`);
  if (errors.length) return { ok: false, errors };

  if (form.mediaType) query.media_type = form.mediaType;
  if (episode !== undefined) query.episode_id = episode;
  if (movie !== undefined) query.movie_id = movie;
  if (series !== undefined) query.series_id = series;
  if (season !== undefined) query.season = season;
  query.limit = limit as number;
  query.offset = offset as number;
  return { ok: true, query, search: historySearch(query) };
}

/** Rebuild the form from an allowlist. Paging state and event data are never restored. */
export function savedHistoryView(raw:unknown, media:HistoryForm['mediaType']):HistoryForm|null {
  if(!raw || typeof raw!=='object')return null;
  const fields=raw as Record<string,unknown>;
  const form=emptyHistoryForm();
  for(const key of Object.keys(form)){
    if(key==='offset')continue;
    const value=fields[key];
    if(typeof value!=='string' || value.length>100)return null;
    Object.assign(form,{[key]:value});
  }
  form.offset='0';
  // Views saved before the date fields hold a full timestamp.
  // The end was exclusive then, so midnight means the day before.
  if(/T00:00(:00)?/.test(form.to))form.to=addDays(form.to.slice(0,10),-1);
  form.from=form.from.slice(0,10);form.to=form.to.slice(0,10);
  if(form.limit===String(HISTORY_DEFAULT_LIMIT))form.limit='';
  return form.mediaType===media && buildHistoryQuery(form).ok ? form : null;
}

/** URLSearchParams encodes `+` in timezone offsets as %2B. */
export function historySearch(query: HistoryQuery): string {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(query)) if (value !== undefined) params.set(key, String(value));
  return params.toString();
}

// ---- event view-model ----

export type HistoryFact = { label: string; value: string; recorded: boolean };
export type HistoryMarkFailed = {
  receipt_id: string;
  provider_id: string;
  provider_revision: number;
  media_type: MediaDomain;
  target: MediaTarget;
  command_id: string | null;
  policy_revision: number | null;
  title: string;
};
export type HistoryIconKind =
  | 'grab'
  | 'import'
  | 'failure'
  | 'blocked'
  | 'deletion'
  | 'rename'
  | 'ignored'
  | 'snapshot';

export type HistoryIconTone = 'info' | 'success' | 'warning' | 'danger' | 'neutral';

export type HistoryIconSpec = {
  kind: HistoryIconKind;
  label: string;
  tone: HistoryIconTone;
};

export type HistoryEventView = {
  key: string;
  origin: HistoryOrigin;
  originLabel: string;
  domain: 'TV' | 'Movies';
  target: string;
  sourceTitle: string | null;
  receiptId: string | null;
  eventLabel: string;
  sourceEventKind: SourceHistoryEventType | null;
  sourceEventType: string | null;
  sourceCodeNote: string | null;
  time: string;
  timeLabel: string;
  customFormatScore: number | null;
  customFormats: string[];
  markFailed: HistoryMarkFailed | null;
  columns: HistoryFact[];
  facts: HistoryFact[];
  warnings: string[];
};

export function historyEventIcon(event: Pick<HistoryEventView, 'origin' | 'sourceEventKind' | 'eventLabel'>): HistoryIconSpec {
  switch (event.origin) {
    case 'native_grab':
      return { kind: 'grab', label: 'Grabbed', tone: 'info' };
    case 'native_import':
      return { kind: 'import', label: 'Imported', tone: 'success' };
    case 'native_failure':
      return { kind: 'failure', label: 'Failed', tone: 'danger' };
    case 'native_blocked':
      return { kind: 'blocked', label: 'Blocked', tone: 'warning' };
    case 'native_deletion':
      return { kind: 'deletion', label: 'Deleted', tone: 'danger' };
    case 'native_rename':
      return { kind: 'rename', label: 'Renamed', tone: 'neutral' };
    case 'native_ignored':
      return { kind: 'ignored', label: 'Ignored', tone: 'neutral' };
    case 'source_snapshot':
      switch (event.sourceEventKind) {
        case 'grabbed':
          return { kind: 'grab', label: 'Grabbed', tone: 'info' };
        case 'series_folder_imported':
        case 'download_folder_imported':
        case 'movie_folder_imported':
          return { kind: 'import', label: 'Imported', tone: 'success' };
        case 'download_failed':
          return { kind: 'failure', label: 'Failed', tone: 'danger' };
        case 'file_deleted':
          return { kind: 'deletion', label: 'Deleted', tone: 'danger' };
        case 'file_renamed':
          return { kind: 'rename', label: 'Renamed', tone: 'neutral' };
        case 'download_ignored':
          return { kind: 'ignored', label: 'Ignored', tone: 'neutral' };
        default:
          return { kind: 'snapshot', label: event.eventLabel || 'Backup event', tone: 'neutral' };
      }
  }
}

export function formatCustomFormatScore(score: number | null): string {
  if (score === null) return NOT_RECORDED;
  return score > 0 ? `+${score}` : String(score);
}

function readCustomFormats(raw: unknown): { score: number | null; formats: string[] } {
  if (!raw || typeof raw !== 'object') return { score: null, formats: [] };
  const record = raw as Record<string, unknown>;
  const score = typeof record.custom_format_score === 'number' && Number.isSafeInteger(record.custom_format_score)
    ? record.custom_format_score
    : null;
  const formats: string[] = [];
  if (Array.isArray(record.custom_formats)) {
    for (const item of record.custom_formats) {
      if (typeof item === 'string' && item.trim()) formats.push(item.trim());
      else if (typeof item === 'number' && Number.isSafeInteger(item)) formats.push(`Format #${item}`);
      else if (item && typeof item === 'object' && typeof (item as { name?: unknown }).name === 'string') {
        formats.push((item as { name: string }).name);
      }
    }
  }
  return { score, formats };
}

/** Events hrrdarr records itself, as the filter names them. */
export const NATIVE_EVENT_LABELS = {
  native_grab: 'Release grabbed',
  native_failure: 'Download failed',
  native_blocked: 'Import blocked',
  native_rename: 'Renamed',
  native_ignored: 'Download ignored',
  native_import: 'File imported',
  native_deletion: 'File deleted',
} as const;
export const ORIGIN_LABELS: Record<HistoryOrigin, string> = { ...NATIVE_EVENT_LABELS, source_snapshot: 'All events from backups' };

export const SOURCE_EVENT_LABELS: Record<string, string> = {
  grabbed: 'Release grabbed',
  series_folder_imported: 'Series folder imported',
  download_folder_imported: 'Download folder imported',
  download_failed: 'Download failed',
  file_deleted: 'File deleted',
  file_renamed: 'File renamed',
  download_ignored: 'Download ignored',
  movie_folder_imported: 'Movie folder imported',
};
const APPLICATION_LABELS = { sonarr: 'Sonarr', radarr: 'Radarr' } as const;

const fact = (label: string, value: string | number | null | undefined): HistoryFact =>
  value === null || value === undefined || value === '' ? { label, value: NOT_RECORDED, recorded: false } : { label, value: String(value), recorded: true };

export function describeQuality(quality: FileQuality | null): string | null {
  if (!quality) return null;
  const rev = quality.revision;
  return `Quality ID ${quality.quality_id}` + (rev ? `, revision v${rev.version}${rev.real ? `, real ${rev.real}` : ''}${rev.is_repack ? ', repack' : ''}` : ', revision not recorded');
}
export const describeLanguages = (languages: number[] | null): string | null =>
  languages === null ? null : languages.length ? languages.map(id => `ID ${id}`).join(', ') : 'none';

/** Source code 6 means different things per domain; the server's semantic type is authoritative. */
export function sourceCodeNote(code: number, target: MediaTarget): string | null {
  if (code !== 6) return null;
  return target.media_type === 'episode'
    ? 'Source code 6 is a file rename for TV.'
    : 'Source code 6 is a file deletion for movies, not a rename.';
}

const LIBRARY = { episode: 'TV', movie: 'Movies' } as const;

function describeReceipt(event: NativeReceiptEvent): HistoryFact[] {
  return [
    fact('Release', event.title), fact('Indexer', providerLabel(event.indexer, 'indexer')),
    fact('Download client', providerLabel(event.client, 'client')), fact('Download ID', event.hash), fact('Receipt', event.receipt_id),
  ];
}

const names = (values: string[] | null | undefined) => values ? values.join(', ') || 'none' : null;

export function describeEvent(event: NamedHistoryEvent): HistoryEventView {
  const domain = LIBRARY[event.target.media_type], label = targetLabel(event.target, event.target_name);
  const release = event.release_facts;
  const source = event.origin === 'source_snapshot' ? event : null;
  const columns = [
    fact('Quality', release?.quality ?? describeQuality(source?.quality ?? null)),
    fact('Languages', names(release?.languages) ?? describeLanguages(source?.languages ?? null)),
    fact('Custom formats', names(release?.custom_formats)),
    fact('Release group', release?.release_group),
  ];
  const { score: customFormatScore, formats: customFormats } = readCustomFormats(event);
  const mediaDomain: MediaDomain = event.target.media_type === 'episode' ? 'tv' : 'movies';
  const receipt = (at: string, timeLabel: string, extra: HistoryFact[] = [], markFailed: HistoryMarkFailed | null = null): HistoryEventView => ({
    key: `${event.origin}:${(event as NativeReceiptEvent).receipt_id}:${event.target.id}`, origin: event.origin, originLabel: 'Recorded by hrrdarr', domain, target: label,
    sourceTitle: (event as NativeReceiptEvent).title || null,
    receiptId: (event as NativeReceiptEvent).receipt_id || null,
    eventLabel: ORIGIN_LABELS[event.origin], sourceEventKind: null, sourceEventType: null, sourceCodeNote: null, time: at, timeLabel,
    customFormatScore, customFormats, markFailed, columns,
    facts: [...extra, ...describeReceipt(event as NativeReceiptEvent)], warnings: [],
  });
  if (event.origin === 'native_grab') {
    const canFail: HistoryMarkFailed | null = event.can_mark_failed && event.command_id
      ? {
          receipt_id: event.receipt_id,
          provider_id: event.client_id,
          provider_revision: event.client_revision,
          media_type: mediaDomain,
          target: event.target,
          command_id: event.command_id,
          policy_revision: event.policy_revision,
          title: event.title,
        }
      : null;
    return receipt(event.observed_at, 'Seen in the download client', [], canFail);
  }
  if (event.origin === 'native_failure') return event.vanished || event.released
    ? { ...receipt(event.failed_at ?? event.observed_at, 'Given up'), eventLabel: event.released ? 'Unconfirmed download given up' : 'No longer in the client' }
    : receipt(event.failed_at ?? event.observed_at, 'Failed');
  if (event.origin === 'native_blocked') {
    const codes = event.reasons.filter(reason => !reason.startsWith('hc021_'));
    return receipt(event.blocked_at, 'Blocked', [fact('Reason', (codes.length ? codes : [event.error_code]).map(releaseReason).join('. '))]);
  }
  if (event.origin === 'native_rename' || event.origin === 'native_ignored') {
    return {
      key: `${event.origin}:${event.id}`, origin: event.origin, originLabel: 'Recorded by hrrdarr', domain, target: label,
      sourceTitle: event.origin === 'native_ignored' ? event.release_title || null : event.title || null,
      receiptId: null,
      eventLabel: event.origin === 'native_ignored' ? 'Download ignored' : event.folder ? 'Folder renamed' : 'File renamed',
      sourceEventKind: null, sourceEventType: null, sourceCodeNote: null, time: event.occurred_at, timeLabel: event.origin === 'native_ignored' ? 'Ignored' : 'Renamed',
      customFormatScore, customFormats, markFailed: null, columns, warnings: [],
      facts: [fact('Library title', event.title), ...(event.origin === 'native_ignored'
        ? [fact('Release', event.release_title), fact('Download ID', event.download_id), fact('Reason', event.reason)]
        : [fact('Old path', event.old_path), fact('New path', event.new_path)])],
    };
  }
  if (event.origin === 'native_import') {
    const warnings: string[] = [];
    const fileDomain = event.file.media_type === 'tv' ? 'TV' : 'Movies';
    if (fileDomain !== domain) warnings.push(`Historical file domain (${fileDomain}) does not match the target domain (${domain}).`);
    return {
      key: `native:${event.id}`, origin: 'native_import', originLabel: 'Recorded by hrrdarr', domain, target: label,
      sourceTitle: event.source.split('/').pop() || event.source,
      receiptId: null,
      eventLabel: 'File imported',
      sourceEventKind: null, sourceEventType: null, sourceCodeNote: null, time: event.imported_at, timeLabel: 'Imported',
      customFormatScore, customFormats, markFailed: null,
      facts: [
        fact('Operation', event.id), ...(event.import_anyway ? [fact('Import anyway', 'You imported this file although the profile refused it')] : []), fact('Historical file', `${fileDomain} file ${event.file.id}`),
        fact('Source path (as recorded)', event.source), fact('Destination path (as recorded)', event.destination),
        fact('Size', formatBytes(event.size_bytes)), fact('SHA-256', event.sha256),
      ],
      columns, warnings,
    };
  }
  if (event.origin === 'native_deletion') {
    const warnings: string[] = [];
    const fileDomain = event.file.media_type === 'tv' ? 'TV' : 'Movies';
    if (fileDomain !== domain) warnings.push(`Historical file domain (${fileDomain}) does not match the target domain (${domain}).`);
    return {
      key: `deletion:${event.id}`, origin: 'native_deletion', originLabel: 'Recorded by hrrdarr', domain, target: label,
      sourceTitle: event.path.split('/').pop() || event.path,
      receiptId: null,
      eventLabel: event.reason === 'upgrade' ? 'Replaced file moved to recycle bin' : event.recycle_path === null ? 'File deleted' : 'File deleted (moved to recycle bin)',
      sourceEventKind: null, sourceEventType: null, sourceCodeNote: null, time: event.deleted_at, timeLabel: 'Removed',
      customFormatScore, customFormats, markFailed: null,
      facts: [
        fact('Deletion', event.deletion_id), fact('Reason', event.reason === 'manual' ? 'Manual (explicit request)' : event.reason === 'upgrade' ? 'Upgrade (an import replaced this file)' : event.reason),
        fact('Historical file', `${fileDomain} file ${event.file.id}`), fact('Path (as recorded)', event.path),
        { label: 'Recycle bin path', value: event.recycle_path ?? 'none — permanent or already missing', recorded: event.recycle_path !== null },
      ],
      columns, warnings,
    };
  }
  const id = event.id;
  const semantic = SOURCE_EVENT_LABELS[event.event_type] ?? String(event.event_type);
  return {
    key: `source:${id.application}:${id.fingerprint}:${id.source_id}`, origin: 'source_snapshot',
    originLabel: `From a ${APPLICATION_LABELS[id.application] ?? id.application} backup`, domain, target: label,
    sourceTitle: event.source_title || null,
    receiptId: null,
    eventLabel: semantic, sourceEventKind: event.event_type, sourceEventType: `${event.source_event_type}`, sourceCodeNote: sourceCodeNote(event.source_event_type, event.target),
    time: event.occurred_at, timeLabel: 'Occurred',
    customFormatScore, customFormats, markFailed: null,
    columns,
    facts: [
      fact('Source event ID', id.source_id), fact('Snapshot fingerprint', id.fingerprint),
      fact('Source title', event.source_title), fact('Download ID', event.download_id),
      fact('Quality', describeQuality(event.quality)), fact('Languages', describeLanguages(event.languages)),
      { label: 'Paths, size, hash, local import time', value: 'not part of source events', recorded: false },
    ],
    warnings: [],
  };
}

// ---- page and pagination ----

export type HistoryPageView = {
  events: HistoryEventView[]; total: number; limit: number; offset: number;
  rangeLabel: string; prevOffset: number | null; nextOffset: number | null; beyondOffsetCap: boolean;
};
export type HistoryPageState = { kind: 'ready'; view: HistoryPageView } | { kind: 'error'; message: string };

export function pageNavigation(total: number, limit: number, offset: number) {
  const prevOffset = offset > 0 ? Math.max(0, offset - limit) : null;
  const next = offset + limit;
  const hasNext = next < total;
  return { prevOffset, nextOffset: hasNext && next <= HISTORY_MAX_OFFSET ? next : null, beyondOffsetCap: hasNext && next > HISTORY_MAX_OFFSET };
}

const isEvent = (value: unknown): value is NamedHistoryEvent => {
  if (!value || typeof value !== 'object') return false;
  const e = value as Record<string, any>;
  const target = e.target;
  if (!target || (target.media_type !== 'episode' && target.media_type !== 'movie') || !Number.isSafeInteger(target.id)) return false;
  if (e.origin === 'native_rename' || e.origin === 'native_ignored') {
    return e.version === 1 && Number.isSafeInteger(e.id) && typeof e.occurred_at === 'string' && typeof e.title === 'string' &&
      (e.origin === 'native_rename' ? typeof e.old_path === 'string' && typeof e.new_path === 'string' && typeof e.folder === 'boolean'
        : typeof e.download_id === 'string' && typeof e.release_title === 'string' && typeof e.reason === 'string');
  }
  if (e.origin === 'native_import') return typeof e.id === 'string' && !!e.file && typeof e.imported_at === 'string';
  if (e.origin === 'source_snapshot') return !!e.id && typeof e.id === 'object' && Number.isSafeInteger(e.source_event_type) && typeof e.occurred_at === 'string';
  if (e.origin === 'native_deletion') return typeof e.id === 'string' && typeof e.deletion_id === 'string' && !!e.file && typeof e.path === 'string' && (e.recycle_path === null || typeof e.recycle_path === 'string') && typeof e.deleted_at === 'string';
  if (e.origin === 'native_grab' || e.origin === 'native_failure') return typeof e.receipt_id === 'string' && typeof e.title === 'string' && typeof e.observed_at === 'string';
  if (e.origin === 'native_blocked') return typeof e.receipt_id === 'string' && typeof e.blocked_at === 'string' && Array.isArray(e.reasons);
  return false;
};

export function describeHistoryPage(raw: unknown): HistoryPageState {
  const bad: HistoryPageState = { kind: 'error', message: 'The server returned an unrecognised history response.' };
  if (!raw || typeof raw !== 'object') return bad;
  const page = raw as Partial<ApiPage<unknown>>;
  if (!Array.isArray(page.items) || ![page.total, page.limit, page.offset].every(n => Number.isSafeInteger(n) && (n as number) >= 0)) return bad;
  if (!page.items.every(isEvent)) return bad;
  const { total, limit, offset } = page as { total: number; limit: number; offset: number };
  const events = (page.items as NamedHistoryEvent[]).map(describeEvent);
  const rangeLabel = total === 0 ? 'No events' : `Showing ${offset + 1}–${offset + events.length} of ${total}`;
  return { kind: 'ready', view: { events, total, limit, offset, rangeLabel, ...pageNavigation(total, limit, offset) } };
}

// ---- errors ----

export type HistoryErrorView = { code: string; status: number | null; title: string; advice: string; retryable: boolean; message: string };
export function describeHistoryFailure(failure: { error: string; code?: string; status?: number }): HistoryErrorView {
  const code = failure.code ?? 'unknown', status = failure.status ?? null;
  const base = { code, status, message: failure.error };
  if (code === 'invalid_history_query') return { ...base, title: 'The server rejected the history filters', advice: 'Change the filters and apply them again. Retrying the same query will fail the same way.', retryable: false };
  if (code === 'history_response_limit') return { ...base, title: 'The response was too large', advice: 'Narrow the media type, library selectors or date range, or lower the page size.', retryable: false };
  if (code === 'history_timeout') return { ...base, title: 'The history read timed out', advice: 'The server stopped after its five-second deadline. Retry, or narrow the filters.', retryable: true };
  if (status === 500) return { ...base, title: 'The server could not read history', advice: 'This is a server-side storage error. Retry; the response carries no further detail.', retryable: true };
  return { ...base, title: 'History could not be loaded', advice: 'The request failed before a usable response arrived. Retry when ready.', retryable: true };
}

export const HISTORY_NOTES = [
  'An import is listed when the file joined the library. That does not show that cleanup of a moved source file finished.',
  'A blocked import is listed only while it is blocked. It goes away when the download is imported or dismissed.',
  'Paths describe what was committed at the time. They do not assert that a file currently exists at that location.',
  'Offset pages are not a frozen snapshot: new events arriving between requests can shift items across pages.',
  'Series and season filters use each episode\'s current relationship and numbering, not what it was at event time.',
  'Only grabs tracked by hrrdarr can be marked as failed. Events from backups cannot change a live download.',
] as const;
