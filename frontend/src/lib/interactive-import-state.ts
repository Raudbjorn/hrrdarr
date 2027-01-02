import type {
  CustomFormatChoice,
  Episode,
  ExtendedManualImportRequest,
  FilesystemMediaFile,
  LibraryItem,
  ManualImportReconciliation,
  MediaDomain,
  Mode,
  MovieParseResult,
  TvParseResult,
} from './api.generated';
import type { FileMetadataCatalogs } from './file-metadata-draft';

export interface InteractiveImportOwnerContext {
  domain: MediaDomain;
  id: number;
  title: string;
  path: string;
}

export interface RecentFolder {
  path: string;
  lastUsed: string;
}

export interface SavedImportFolders {
  recent: RecentFolder[];
  favorites: string[];
}

export interface InteractiveImportRow {
  key: string;
  file: FilesystemMediaFile;
  selected: boolean;
  parsedQualityName: string | null;
  parsedLanguages: string[];
  parsedReleaseGroup: string;
  matchNote: string;
  ownerId: number | null;
  ownerTitle: string;
  ownerPath: string;
  season: number | null;
  episodeIds: number[];
  qualityId: number | null;
  languageIds: number[];
  releaseGroup: string;
  indexerFlags: number;
  releaseType: number | null;
  replaceExisting: boolean;
  selectionGen: number;
  status: 'ready' | 'previewing' | 'queued' | 'imported' | 'uncertain' | 'recovery' | 'failed';
  operationId: string | null;
  previewRequestKey: string | null;
  statusMessage: string;
}

export function isRowLocked(status: InteractiveImportRow['status']): boolean {
  return status === 'queued' || status === 'imported' || status === 'uncertain' || status === 'recovery';
}

export interface PendingInteractiveOperation {
  operationId: string;
  key: string;
  fileName: string;
  destination: string;
  requestKey?: string;
}

export interface PendingInteractiveBatch {
  domain: MediaDomain;
  folder: string;
  downloadId: string | null;
  operations: PendingInteractiveOperation[];
  recordedAt: string;
}

export const INTERACTIVE_IMPORT_FOLDERS_KEY = 'hrrdarr.interactive-import.folders.v1';
export const INTERACTIVE_IMPORT_PENDING_KEY = 'hrrdarr.interactive-import.pending.v1';
export const MAX_RECENT_FOLDERS = 15;
export const MAX_FAVORITE_FOLDERS = 25;
export const MAX_INTERACTIVE_IMPORT_BATCH = 100;
export const MAX_PENDING_BATCH_STORAGE_CHARS = 262_144;
export const INTERACTIVE_IMPORT_PAGE_SIZE = 50;

const encoder = new TextEncoder();

export function normalizeFolderPath(raw: string): string | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (!trimmed || !trimmed.startsWith('/') || trimmed.includes('\0') || /[\u0000-\u001f\u007f]/.test(trimmed)) {
    return null;
  }
  const clean = trimmed === '/' ? '/' : trimmed.replace(/\/+$/, '');
  if (encoder.encode(clean).length > 4096) return null;
  const parts = clean === '/' ? [] : clean.slice(1).split('/');
  if (parts.some(p => p === '' || p === '.' || p === '..')) return null;
  return clean;
}

export function decodeSavedFolders(raw: string | null): SavedImportFolders {
  if (!raw || raw.length > 65_536) return { recent: [], favorites: [] };
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return { recent: [], favorites: [] };
  }
  if (!parsed || typeof parsed !== 'object') return { recent: [], favorites: [] };
  const data = parsed as Partial<SavedImportFolders>;
  const recent: RecentFolder[] = [];
  const seenRecent = new Set<string>();
  if (Array.isArray(data.recent)) {
    for (const item of data.recent) {
      if (!item || typeof item !== 'object') continue;
      const path = normalizeFolderPath((item as RecentFolder).path);
      const lastUsed = typeof (item as RecentFolder).lastUsed === 'string' ? (item as RecentFolder).lastUsed : '';
      if (!path || seenRecent.has(path) || !Number.isFinite(Date.parse(lastUsed))) continue;
      seenRecent.add(path);
      recent.push({ path, lastUsed });
      if (recent.length >= MAX_RECENT_FOLDERS) break;
    }
  }
  const favorites: string[] = [];
  const seenFav = new Set<string>();
  if (Array.isArray(data.favorites)) {
    for (const rawPath of data.favorites) {
      const path = normalizeFolderPath(rawPath);
      if (!path || seenFav.has(path)) continue;
      seenFav.add(path);
      favorites.push(path);
      if (favorites.length >= MAX_FAVORITE_FOLDERS) break;
    }
  }
  return { recent, favorites };
}

export function loadSavedFolders(): SavedImportFolders {
  try {
    return decodeSavedFolders(localStorage.getItem(INTERACTIVE_IMPORT_FOLDERS_KEY));
  } catch {
    return { recent: [], favorites: [] };
  }
}

export function persistSavedFolders(folders: SavedImportFolders): boolean {
  try {
    localStorage.setItem(INTERACTIVE_IMPORT_FOLDERS_KEY, JSON.stringify(folders));
    return true;
  } catch {
    return false;
  }
}

export function addRecentFolder(
  folders: SavedImportFolders,
  rawPath: string,
  nowIso = new Date().toISOString(),
): SavedImportFolders {
  const path = normalizeFolderPath(rawPath);
  if (!path) return folders;
  const recent = [{ path, lastUsed: nowIso }, ...folders.recent.filter(item => item.path !== path)].slice(
    0,
    MAX_RECENT_FOLDERS,
  );
  return { ...folders, recent };
}

export function deleteRecentFolder(folders: SavedImportFolders, path: string): SavedImportFolders {
  return { ...folders, recent: folders.recent.filter(item => item.path !== path) };
}

export function toggleFavorite(folders: SavedImportFolders, rawPath: string): SavedImportFolders {
  const path = normalizeFolderPath(rawPath);
  if (!path) return folders;
  if (folders.favorites.includes(path)) {
    return { ...folders, favorites: folders.favorites.filter(item => item !== path) };
  }
  if (folders.favorites.length >= MAX_FAVORITE_FOLDERS) return folders;
  return { ...folders, favorites: [...folders.favorites, path].sort((a, b) => a.localeCompare(b)) };
}

const TECHNICAL_GROUP_TOKENS = new Set([
  'dl', 'ray', 'rip', 'disk', 'hd', 'r', 'ts', 'tc', 'wp',
  'web', 'webdl', 'webrip', 'bluray', 'bdrip', 'brrip', 'brdisk',
  'hdtv', 'sdtv', 'pdtv', 'dvdrip', 'dvdscr', 'hdcam', 'hdts',
  'x264', 'x265', 'h264', 'h265', 'hevc', 'av1', 'xvid', 'divx',
  'remux', 'bdmv', 'rawhd', 'dvd5', 'dvd9', 'dvdr', 'camrip', 'telesync', 'telecine', 'workprint',
  '360p', '480p', '480i', '540p', '576p', '576i', '720p', '960p', '1080p', '1080i', '1440p', '2160p', 'fhd', 'uhd',
  'hdr', 'hdr10', 'hdr10plus', 'dv', 'atmos', 'ddp', 'dd', 'aac', 'ac3', 'eac3', 'dts', 'dtshd', 'dtsx', 'flac', 'truehd', 'lpcm',
  'proper', 'repack', 'rerip', 'real', 'internal', '10bit', '8bit',
]);

function isTechnicalGroupPart(part: string): boolean {
  const lower = part.toLowerCase();
  if (TECHNICAL_GROUP_TOKENS.has(lower)) return true;
  if (/^\d{3,4}[pi]$/.test(lower)) return true;
  return false;
}

export function extractReleaseGroup(fileName: string): string {
  const stem = fileName.replace(/\.[^.]+$/, '').trim();
  const match = /-([A-Za-z0-9][A-Za-z0-9._]{0,31})(?:\[[^\]]*\])?$/.exec(stem);
  if (!match) return '';
  const candidate = match[1];
  if (!/[A-Za-z]/.test(candidate)) return '';
  const parts = candidate.split(/[._-]/);
  if (parts.some(p => !p || isTechnicalGroupPart(p))) return '';
  return candidate;
}

export function isDefiniteAdmissionRejection(status: number | undefined): boolean {
  return status !== undefined && [400, 404, 409, 413, 429].includes(status);
}

const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export function decodePendingBatch(raw: string | null): PendingInteractiveBatch | null {
  if (!raw || raw.length > MAX_PENDING_BATCH_STORAGE_CHARS) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== 'object') return null;
  const data = parsed as Partial<PendingInteractiveBatch>;
  if (data.domain !== 'tv' && data.domain !== 'movies') return null;
  const folder = normalizeFolderPath(String(data.folder ?? ''));
  if (!folder || !Array.isArray(data.operations) || !data.operations.length) return null;
  const ops: PendingInteractiveOperation[] = [];
  const seen = new Set<string>();
  for (const op of data.operations) {
    if (!op || typeof op !== 'object') continue;
    const row = op as Partial<PendingInteractiveOperation>;
    if (typeof row.operationId !== 'string' || !UUID_PATTERN.test(row.operationId)) continue;
    if (seen.has(row.operationId)) continue;
    if (typeof row.key !== 'string' || !row.key || typeof row.fileName !== 'string' || !row.fileName) continue;
    seen.add(row.operationId);
    ops.push({
      operationId: row.operationId,
      key: row.key,
      fileName: row.fileName,
      destination: typeof row.destination === 'string' ? row.destination : '',
      ...(typeof row.requestKey === 'string' && row.requestKey ? { requestKey: row.requestKey } : {}),
    });
    if (ops.length >= MAX_INTERACTIVE_IMPORT_BATCH) break;
  }
  if (!ops.length) return null;
  return {
    domain: data.domain,
    folder,
    downloadId: typeof data.downloadId === 'string' && data.downloadId ? data.downloadId : null,
    operations: ops,
    recordedAt: typeof data.recordedAt === 'string' ? data.recordedAt : '',
  };
}

export function loadPendingBatch(): PendingInteractiveBatch | null {
  try {
    return decodePendingBatch(localStorage.getItem(INTERACTIVE_IMPORT_PENDING_KEY));
  } catch {
    return null;
  }
}

export interface ReconciledRowOutcome {
  key: string;
  operationId: string;
  status: InteractiveImportRow['status'];
  selected: boolean;
  statusMessage: string;
  keepOperationId: boolean;
  category: 'complete' | 'active' | 'recovery' | 'not_found' | 'preview_only' | 'inconclusive';
}

const KNOWN_OPERATION_PHASES = new Set(['preview', 'staging', 'staged', 'published', 'committed', 'complete']);

export function canonicalImportRequestKey(req: ExtendedManualImportRequest): string {
  return JSON.stringify({
    target: req.target,
    source: req.source,
    destination: req.destination,
    mode: req.mode,
    episode_ids: req.episode_ids ? [...req.episode_ids].sort((a, b) => a - b) : null,
    quality_id: req.quality_id ?? null,
    languages: req.languages ? [...req.languages].sort((a, b) => a - b) : null,
    release_group: req.release_group ?? null,
    indexer_flags: req.indexer_flags ?? null,
    release_type: req.release_type ?? null,
    replace: !!req.replace,
    download_id: req.download_id ?? null,
  });
}

export function classifyReconciliation(
  batch: PendingInteractiveBatch,
  reconciliations: readonly ManualImportReconciliation[],
): ReconciledRowOutcome[] {
  const byOp = new Map<string, ManualImportReconciliation>();
  const duplicates = new Set<string>();
  if (Array.isArray(reconciliations)) {
    for (const item of reconciliations) {
      if (!item || typeof item !== 'object' || typeof item.operation_id !== 'string') continue;
      if (byOp.has(item.operation_id)) duplicates.add(item.operation_id);
      else byOp.set(item.operation_id, item);
    }
  }
  return batch.operations.map(op => {
    const rec = byOp.get(op.operationId);
    if (!rec || duplicates.has(op.operationId)) {
      return {
        key: op.key,
        operationId: op.operationId,
        status: 'uncertain',
        selected: false,
        statusMessage: 'Reconciliation omitted or duplicated this operation; retry before re-authorizing.',
        keepOperationId: true,
        category: 'inconclusive',
      };
    }
    const st = rec.operation?.status;
    if (st !== undefined && !KNOWN_OPERATION_PHASES.has(st)) {
      return {
        key: op.key,
        operationId: op.operationId,
        status: 'uncertain',
        selected: false,
        statusMessage: `Unrecognized server status (${st}); retry reconciliation before re-authorizing.`,
        keepOperationId: true,
        category: 'inconclusive',
      };
    }
    if (st === 'complete') {
      return { key: op.key, operationId: op.operationId, status: 'imported', selected: false, statusMessage: 'Import complete', keepOperationId: true, category: 'complete' };
    }
    if (rec.active_command || (st && st !== 'preview' && !rec.operation?.error_code && !rec.operation?.recovery_required)) {
      return { key: op.key, operationId: op.operationId, status: 'queued', selected: false, statusMessage: `Server status: ${rec.active_command?.status ?? st}`, keepOperationId: true, category: 'active' };
    }
    if (rec.operation?.recovery_required || rec.operation?.error_code || rec.operation?.path_failure_code) {
      const code = rec.operation.path_failure_code ?? rec.operation.error_code ?? 'recovery_required';
      return { key: op.key, operationId: op.operationId, status: 'recovery', selected: false, statusMessage: `Needs recovery (${code})`, keepOperationId: true, category: 'recovery' };
    }
    if (!rec.operation) {
      return { key: op.key, operationId: op.operationId, status: 'ready', selected: false, statusMessage: 'Operation not found on server; review before authorizing.', keepOperationId: false, category: 'not_found' };
    }
    // A read snapshot showing preview with no active command does not settle an in-flight admission HTTP request.
    return {
      key: op.key,
      operationId: op.operationId,
      status: 'uncertain',
      selected: false,
      statusMessage: 'Server still shows preview without an active command; re-check or confirm the earlier request finished before unlocking.',
      keepOperationId: true,
      category: 'preview_only',
    };
  });
}

export interface ReconciliationSummary {
  activeCount: number;
  completeCount: number;
  notFoundCount: number;
  recoveryCount: number;
  previewOnlyCount: number;
  inconclusiveCount: number;
  completedIds: string[];
  retainedOps: PendingInteractiveOperation[];
  canConfirmPreviewOnly: boolean;
  message: string;
}

export function summarizeReconciliation(
  batch: PendingInteractiveBatch,
  outcomes: readonly ReconciledRowOutcome[],
): ReconciliationSummary {
  let activeCount = 0, completeCount = 0, notFoundCount = 0, recoveryCount = 0, previewOnlyCount = 0, inconclusiveCount = 0;
  const completedIds: string[] = [];
  const retainedIds = new Set<string>();
  for (const out of outcomes) {
    if (out.category === 'complete') { completeCount++; completedIds.push(out.operationId); }
    else if (out.category === 'active') activeCount++;
    else if (out.category === 'recovery') recoveryCount++;
    else if (out.category === 'not_found') notFoundCount++;
    else if (out.category === 'preview_only') { previewOnlyCount++; retainedIds.add(out.operationId); }
    else { inconclusiveCount++; retainedIds.add(out.operationId); }
  }
  const retainedOps = batch.operations.filter(op => retainedIds.has(op.operationId));
  const canConfirmPreviewOnly = retainedOps.length > 0 && inconclusiveCount === 0 && previewOnlyCount > 0;
  const message = inconclusiveCount > 0
    ? `Reconciliation was inconclusive for ${inconclusiveCount} operation(s); pending IDs remain retained. Retry reconciliation before authorizing another import.`
    : previewOnlyCount > 0
      ? `${previewOnlyCount} operation(s) still show preview without an active command; the earlier admission request may still be in flight. Re-check or confirm it has finished before unlocking.`
      : `Reconciled ${batch.operations.length} operation(s): ${completeCount} complete, ${activeCount} queued/running, ${notFoundCount} not found, ${recoveryCount} needing recovery.`;
  return {
    activeCount, completeCount, notFoundCount, recoveryCount, previewOnlyCount, inconclusiveCount,
    completedIds, retainedOps, canConfirmPreviewOnly, message,
  };
}

export function applyOutcomesToRows(
  rows: readonly InteractiveImportRow[],
  batch: PendingInteractiveBatch,
  outcomes: readonly ReconciledRowOutcome[],
): InteractiveImportRow[] {
  const byKey = new Map(outcomes.map(o => [o.key, o]));
  const reqByOp = new Map(batch.operations.map(op => [op.operationId, op.requestKey ?? null]));
  return rows.map(row => {
    const out = byKey.get(row.key);
    if (!out) return row;
    return {
      ...row,
      status: out.status,
      selected: out.selected,
      operationId: out.keepOperationId ? out.operationId : null,
      previewRequestKey: out.keepOperationId ? (reqByOp.get(out.operationId) ?? null) : null,
      statusMessage: out.statusMessage,
    };
  });
}

export function unlockBatchRows(
  rows: readonly InteractiveImportRow[],
  batch: PendingInteractiveBatch,
): InteractiveImportRow[] {
  const byKey = new Map(batch.operations.map(op => [op.key, op]));
  return rows.map(row => {
    const op = byKey.get(row.key);
    if (!op) return row;
    return {
      ...row,
      status: 'ready',
      selected: true,
      operationId: op.operationId,
      previewRequestKey: op.requestKey ?? null,
      statusMessage: 'Unlocked after preview-only reconciliation; review settings before importing.',
    };
  });
}

export function readPendingBatchRaw(): { ok: true; raw: string | null } | { ok: false } {
  try {
    return { ok: true, raw: localStorage.getItem(INTERACTIVE_IMPORT_PENDING_KEY) };
  } catch {
    return { ok: false };
  }
}

export type CheckedPendingWrite =
  | { ok: true; raw: string | null }
  | { ok: false; conflict: true; raw: string | null }
  | { ok: false; conflict: false };

export function persistPendingBatchChecked(
  batch: PendingInteractiveBatch | null,
  expectedRaw: string | null,
): CheckedPendingWrite {
  try {
    const current = localStorage.getItem(INTERACTIVE_IMPORT_PENDING_KEY);
    if (current !== expectedRaw) return { ok: false, conflict: true, raw: current };
    if (!batch || !batch.operations.length) {
      localStorage.removeItem(INTERACTIVE_IMPORT_PENDING_KEY);
      return { ok: true, raw: null };
    }
    const raw = JSON.stringify(batch);
    if (raw.length > MAX_PENDING_BATCH_STORAGE_CHARS) return { ok: false, conflict: false };
    localStorage.setItem(INTERACTIVE_IMPORT_PENDING_KEY, raw);
    const verified = decodePendingBatch(localStorage.getItem(INTERACTIVE_IMPORT_PENDING_KEY));
    if (verified === null || verified.operations.length !== batch.operations.length) {
      return { ok: false, conflict: false };
    }
    return { ok: true, raw };
  } catch {
    return { ok: false, conflict: false };
  }
}

export function persistPendingBatch(batch: PendingInteractiveBatch | null): boolean {
  try {
    if (!batch || !batch.operations.length) {
      localStorage.removeItem(INTERACTIVE_IMPORT_PENDING_KEY);
      return true;
    }
    const raw = JSON.stringify(batch);
    if (raw.length > MAX_PENDING_BATCH_STORAGE_CHARS) return false;
    localStorage.setItem(INTERACTIVE_IMPORT_PENDING_KEY, raw);
    const verified = decodePendingBatch(localStorage.getItem(INTERACTIVE_IMPORT_PENDING_KEY));
    return verified !== null && verified.operations.length === batch.operations.length;
  } catch {
    return false;
  }
}

export function suggestedDestination(ownerPath: string, fileName: string): string {
  const base = ownerPath.replace(/\/+$/, '');
  const cleanName = fileName.slice(Math.max(fileName.lastIndexOf('/'), fileName.lastIndexOf('\\')) + 1);
  return base && cleanName ? `${base}/${cleanName}` : '';
}

export function resolveQualityId(
  qualityName: string | null | undefined,
  qualities: readonly CustomFormatChoice[],
): number | null {
  if (!qualityName) return null;
  const target = qualityName.trim().toLowerCase();
  const exact = qualities.find(q => q.label.toLowerCase() === target);
  if (exact) return exact.value;
  const normalized = target.replace(/[^a-z0-9]/g, '');
  const fuzzy = qualities.find(q => q.label.toLowerCase().replace(/[^a-z0-9]/g, '') === normalized);
  return fuzzy?.value ?? null;
}

export function resolveLanguageIds(
  names: readonly string[] | undefined,
  languages: readonly CustomFormatChoice[],
): number[] {
  if (!names?.length) return [];
  const out: number[] = [];
  for (const name of names) {
    const target = name.trim().toLowerCase();
    const match = languages.find(l => l.label.toLowerCase() === target);
    if (match && !out.includes(match.value)) out.push(match.value);
  }
  return out;
}

export function rowValidationErrors(domain: MediaDomain, row: InteractiveImportRow): string[] {
  const errors: string[] = [];
  if (!row.ownerId || !row.ownerPath) {
    errors.push(domain === 'tv' ? 'Select a series.' : 'Select a movie.');
  }
  if (domain === 'tv') {
    if (row.season === null) errors.push('Select a season.');
    if (!row.episodeIds.length) errors.push('Select at least one episode.');
  }
  if (row.releaseGroup && (encoder.encode(row.releaseGroup).length > 1024 || row.releaseGroup.includes('\0'))) {
    errors.push('Release group must be at most 1024 bytes without NUL.');
  }
  const dest = suggestedDestination(row.ownerPath, row.file.name);
  if (row.ownerPath && !dest) {
    errors.push('Destination path could not be derived.');
  }
  return errors;
}

export function buildInteractiveImportRequest(
  domain: MediaDomain,
  row: InteractiveImportRow,
  mode: Mode,
  downloadId?: string | null,
): ExtendedManualImportRequest | null {
  if (rowValidationErrors(domain, row).length > 0) return null;
  const destination = suggestedDestination(row.ownerPath, row.file.name);
  const sortedEpisodes = [...new Set(row.episodeIds)].sort((a, b) => a - b);
  const target =
    domain === 'tv'
      ? { media_type: 'episode' as const, id: sortedEpisodes[0] }
      : { media_type: 'movie' as const, id: row.ownerId! };
  const releaseGroup = row.releaseGroup.trim();

  return {
    target,
    source: row.file.path,
    destination,
    mode,
    ...(domain === 'tv' && sortedEpisodes.length > 1 ? { episode_ids: sortedEpisodes } : {}),
    ...(row.qualityId !== null ? { quality_id: row.qualityId } : {}),
    ...(row.languageIds.length > 0 ? { languages: [...new Set(row.languageIds)] } : {}),
    ...(releaseGroup ? { release_group: releaseGroup } : {}),
    ...(row.indexerFlags > 0 ? { indexer_flags: row.indexerFlags } : {}),
    ...(domain === 'tv' && row.releaseType !== null ? { release_type: row.releaseType } : {}),
    ...(row.replaceExisting ? { replace: true } : {}),
    ...(downloadId ? { download_id: downloadId } : {}),
  };
}

export function formatEpisodeSelection(episodes: readonly Episode[], selectedIds: readonly number[]): string {
  if (!selectedIds.length) return 'Select episode(s)';
  const selected = episodes
    .filter(ep => selectedIds.includes(ep.id))
    .sort((a, b) => a.season - b.season || a.number - b.number);
  if (!selected.length) return `${selectedIds.length} episode(s)`;
  const codes = selected.map(ep => `S${String(ep.season).padStart(2, '0')}E${String(ep.number).padStart(2, '0')}`);
  return codes.length <= 2 ? codes.join(', ') : `${codes[0]}..${codes[codes.length - 1]} (${codes.length})`;
}

export function formatChoiceSummary(
  selectedValues: readonly number[],
  choices: readonly CustomFormatChoice[],
  emptyLabel: string,
): string {
  if (!selectedValues.length) return emptyLabel;
  const labels = selectedValues.map(val => choices.find(c => c.value === val)?.label ?? String(val));
  return labels.length <= 2 ? labels.join(', ') : `${labels.slice(0, 2).join(', ')} +${labels.length - 2}`;
}

export function formatBitmaskLabels(mask: number, choices: readonly CustomFormatChoice[], emptyLabel = 'None'): string {
  if (!mask) return emptyLabel;
  const labels = choices.filter(c => (mask & c.value) !== 0).map(c => c.label);
  return labels.length ? labels.join(', ') : `0x${mask.toString(16)}`;
}

export function buildParsedImportRow(args: {
  scope: MediaDomain;
  file: FilesystemMediaFile;
  parsed: TvParseResult | MovieParseResult | null;
  initialOwner: InteractiveImportOwnerContext | null;
  libById: ReadonlyMap<number, LibraryItem>;
  catalogs: FileMetadataCatalogs | null;
  retainedOp: PendingInteractiveOperation | null;
}): InteractiveImportRow {
  const { scope, file, parsed, initialOwner, libById, catalogs, retainedOp } = args;
  let ownerId: number | null = initialOwner && initialOwner.domain === scope ? initialOwner.id : null;
  let ownerTitle = initialOwner && initialOwner.domain === scope ? initialOwner.title : '';
  let ownerPath = initialOwner && initialOwner.domain === scope ? initialOwner.path : '';
  let season: number | null = null;
  let episodeIds: number[] = [];
  let parsedQualityName: string | null = null;
  let parsedLanguages: string[] = [];
  let matchNote = '';
  let releaseType: number | null = null;

  if (parsed) {
    parsedQualityName = parsed.parsed?.quality_name ?? null;
    parsedLanguages = parsed.parsed?.languages ?? [];
    if (scope === 'movies' && 'movie' in parsed && parsed.movie) {
      const changedOwner = ownerId !== parsed.movie.id;
      ownerId = parsed.movie.id;
      ownerTitle = parsed.movie.year ? `${parsed.movie.title} (${parsed.movie.year})` : parsed.movie.title;
      ownerPath = libById.get(parsed.movie.id)?.path ?? (changedOwner ? '' : ownerPath);
      matchNote = `Matched ${ownerTitle}`;
    } else if (scope === 'tv' && 'series' in parsed && parsed.series) {
      const changedOwner = ownerId !== parsed.series.id;
      ownerId = parsed.series.id;
      ownerTitle = parsed.series.title;
      ownerPath = libById.get(parsed.series.id)?.path ?? (changedOwner ? '' : ownerPath);
      if (parsed.episodes.length > 0) {
        season = parsed.episodes[0].season;
        episodeIds = parsed.episodes.map(ep => ep.id);
        releaseType = parsed.episodes.length > 1 ? 2 : 1;
        matchNote = `Matched ${ownerTitle} (${parsed.episodes.map(e => `S${String(e.season).padStart(2, '0')}E${String(e.number).padStart(2, '0')}`).join(', ')})`;
      } else {
        matchNote = `Matched series ${ownerTitle}; select season and episode(s)`;
      }
    }
  }

  const releaseGroup = extractReleaseGroup(file.name);
  return {
    key: file.path,
    file,
    selected: retainedOp ? false : ownerId !== null && (scope === 'movies' || episodeIds.length > 0),
    parsedQualityName,
    parsedLanguages,
    parsedReleaseGroup: releaseGroup,
    matchNote,
    ownerId,
    ownerTitle,
    ownerPath,
    season,
    episodeIds,
    qualityId: catalogs ? resolveQualityId(parsedQualityName, catalogs.qualities) : null,
    languageIds: catalogs ? resolveLanguageIds(parsedLanguages, catalogs.languages) : [],
    releaseGroup,
    indexerFlags: 0,
    releaseType,
    replaceExisting: false,
    selectionGen: 0,
    status: retainedOp ? 'uncertain' : 'ready',
    operationId: retainedOp?.operationId ?? null,
    previewRequestKey: retainedOp?.requestKey ?? null,
    statusMessage: retainedOp ? 'Admission outcome unknown. Reconcile before re-authorizing.' : '',
  };
}

export async function fetchAllSeasonEpisodes(
  seriesId: number,
  season: number,
  fetchPage: (seriesId: number, season: number, offset: number) => Promise<{ ok: true; data: { items: Episode[]; total: number } } | { ok: false }>,
  isAlive: () => boolean,
): Promise<{ complete: boolean; items: Episode[] }> {
  const collected: Episode[] = [];
  let offset = 0;
  for (let pageIndex = 0; pageIndex < 40; pageIndex++) {
    const page = await fetchPage(seriesId, season, offset);
    if (!isAlive() || !page.ok) return { complete: false, items: [] };
    collected.push(...page.data.items.filter(ep => ep.series_id === seriesId && ep.season === season));
    offset += page.data.items.length;
    if (!page.data.items.length || offset >= page.data.total) return { complete: true, items: collected };
  }
  return { complete: false, items: collected };
}
