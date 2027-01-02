import type {
  CustomFormatChoice,
  Episode,
  ExtendedManualImportRequest,
  FilesystemMediaFile,
  MediaDomain,
  Mode,
} from './api.generated';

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
  status: 'ready' | 'previewing' | 'queued' | 'imported' | 'failed';
  operationId: string | null;
  statusMessage: string;
}

export const INTERACTIVE_IMPORT_FOLDERS_KEY = 'hrrdarr.interactive-import.folders.v1';
export const MAX_RECENT_FOLDERS = 15;
export const MAX_FAVORITE_FOLDERS = 25;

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

export function extractReleaseGroup(fileName: string): string {
  const stem = fileName.replace(/\.[^.]+$/, '').trim();
  const match = /-([A-Za-z0-9][A-Za-z0-9._]{0,31})(?:\[[^\]]*\])?$/.exec(stem);
  return match ? match[1] : '';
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
