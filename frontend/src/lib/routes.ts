// Pure hash-route table. No DOM access: callers pass in `location.hash`.
import type { MediaDomain } from './api.generated';
export type ViewId =
  | 'setup'
  | 'events' | 'logs' | 'update-logs' | 'updates' | 'tasks'
  | 'discover' | 'metadatasource' | 'statistics' | 'ui' | 'status'
  | 'library' | 'health' | 'providers' | 'indexers' | 'download-clients' | 'activity' | 'blocklist' | 'rss' | 'qualities' | 'profiles'
  | 'naming' | 'import-existing' | 'custom-formats' | 'tags' | 'media-management' | 'general' | 'history'
  | 'wanted-missing' | 'wanted-cutoff' | 'calendar' | 'collections' | 'autotagging' | 'notifications' | 'metadata' | 'import-lists' | 'backup';

export type Route =
  | { kind: 'view'; view: ViewId }
  | { kind: 'collection'; domain: MediaDomain }
  | { kind: 'detail'; domain: MediaDomain; id: number }
  | { kind: 'detail-slug'; domain: MediaDomain; slug: string }
  | { kind: 'add'; domain: MediaDomain }
  | { kind: 'import-root'; domain: MediaDomain; id: number }
  | { kind: 'receipt'; id: string }
  | { kind: 'scan'; domain: MediaDomain; id: string }
  | { kind: 'settings-index' }
  | { kind: 'not-found'; path: string };

export const MAX_HASH_LENGTH = 256;
export const MAX_DISPLAY_LENGTH = 80;
export const SETTINGS_INDEX_PATH = '/settings';

/** One unique path per view; the single source of truth for URLs. */
export const VIEW_PATHS: Readonly<Record<ViewId, string>> = {
  library: '/',
  setup: '/setup',
  statistics: '/statistics',
  ui: '/settings/ui',
  status: '/system/status',
  tasks: '/system/tasks',
  events: '/system/events',
  logs: '/system/logs/files',
  'update-logs': '/system/logs/files/update',
  updates: '/system/updates',
  health: '/system/health',
  backup: '/system/backup',
  rss: '/system/rss',
  activity: '/activity/queue',
  blocklist: '/activity/blocklist',
  history: '/activity/history',
  'wanted-missing': '/wanted/missing',
  'wanted-cutoff': '/wanted/cutoffunmet',
  calendar: '/calendar',
  collections: '/collections',
  autotagging: '/settings/autotagging',
  providers: '/settings/providers',
  indexers: '/settings/indexers',
  'download-clients': '/settings/downloadclients',
  qualities: '/settings/quality',
  profiles: '/settings/profiles',
  naming: '/settings/naming',
  'media-management': '/settings/mediamanagement',
  'custom-formats': '/settings/customformats',
  tags: '/settings/tags',
  general: '/settings/general',
  notifications: '/settings/connect',
  metadata: '/settings/metadata',
  metadatasource: '/settings/metadatasource',
  'import-lists': '/settings/lists',
  'import-existing': '/add/import',
  discover: '/add/discover',
};

export const VIEW_IDS = Object.keys(VIEW_PATHS) as ViewId[];

export type SettingsSection = { view: ViewId; label: string; description: string };

/** Only sections that exist as views in this build. */
export const SETTINGS_SECTIONS: readonly SettingsSection[] = [
  { view: 'indexers', label: 'Indexers', description: 'Indexers and global indexer options' },
  { view: 'download-clients', label: 'Download clients', description: 'Download clients, completed download handling and remote path mappings' },
  { view: 'qualities', label: 'Quality', description: 'Quality definitions' },
  { view: 'profiles', label: 'Profiles', description: 'Quality, delay and release profiles' },
  { view: 'naming', label: 'Naming', description: 'Episode and movie file naming' },
  { view: 'media-management', label: 'Media management', description: 'Root folders, revision, import policy and recycle bin' },
  { view: 'custom-formats', label: 'Custom formats', description: 'Release matching formats' },
  { view: 'tags', label: 'Tags', description: 'Tags shared by library items and settings' },
  { view: 'autotagging', label: 'Auto tagging', description: 'Rules that apply tags from catalog facts' },
  { view: 'metadata', label: 'Metadata', description: 'Preview and write local metadata files' },
  { view: 'metadatasource', label: 'TV metadata source', description: 'Default language and series overrides' },
  { view: 'notifications', label: 'Connect', description: 'Notifications and media server updates' },
  { view: 'import-lists', label: 'Import lists', description: 'Lists that add series and movies automatically, and exclusions' },
  { view: 'ui', label: 'UI settings', description: 'Library views and saved title filters' },
  { view: 'general', label: 'General', description: 'Host and general settings' },
];

/** Listed as text only, never as links. */
export const UNAVAILABLE_SECTIONS: readonly string[] = [
];

const PATH_TO_VIEW = new Map<string, ViewId>(VIEW_IDS.map((v) => [VIEW_PATHS[v], v]));
const UNSAFE_DISPLAY = /[\u0000-\u001f\u007f-\u009f​-‏‪-‮⁦-⁩﻿]/g;

/** Bounded text for display. Callers must still render it as text, never as HTML. */
export function sanitizeDisplay(text: string): string {
  const chars = Array.from(text.replace(UNSAFE_DISPLAY, '?'));
  return chars.length > MAX_DISPLAY_LENGTH ? `${chars.slice(0, MAX_DISPLAY_LENGTH).join('')}…` : chars.join('');
}

function notFound(raw: string): Route {
  return { kind: 'not-found', path: sanitizeDisplay(raw) };
}

/** Decodes each segment separately so an encoded slash cannot forge a different route. */
function decodeSegments(path: string): string | null {
  const parts: string[] = [];
  for (const segment of path.split('/')) {
    let decoded: string;
    try {
      decoded = decodeURIComponent(segment);
    } catch {
      return null;
    }
    if (decoded.includes('/')) return null;
    parts.push(decoded);
  }
  return parts.join('/');
}

export function parseHash(hash: string): Route {
  const input = typeof hash === 'string' ? hash : '';
  if (input.length > MAX_HASH_LENGTH) return notFound(input);
  let path = input.startsWith('#') ? input.slice(1) : input;
  const query = path.indexOf('?');
  if (query >= 0) path = path.slice(0, query);
  if (path === '') return { kind: 'view', view: 'library' };
  if (!path.startsWith('/')) path = `/${path}`;
  if (path.length > 1 && path.endsWith('/')) path = path.slice(0, -1);
  const decoded = decodeSegments(path);
  if (decoded === null) return notFound(path);
  if (decoded === SETTINGS_INDEX_PATH) return { kind: 'settings-index' };
  const view = PATH_TO_VIEW.get(decoded);
  if (view) return { kind: 'view', view };
  if (decoded === '/add/tv' || decoded === '/add/movies') {
    return { kind: 'add', domain: decoded === '/add/tv' ? 'tv' : 'movies' };
  }
  const root = /^\/add\/import\/(tv|movies)\/([1-9]\d*)$/.exec(decoded);
  if (root && Number.isSafeInteger(Number(root[2]))) {
    return { kind: 'import-root', domain: root[1] === 'movies' ? 'movies' : 'tv', id: Number(root[2]) };
  }
  const library = /^\/(tv\/series|movies)(?:\/([1-9]\d*))?$/.exec(decoded);
  if (library) {
    const domain = library[1] === 'movies' ? 'movies' : 'tv';
    if (!library[2]) return { kind: 'collection', domain };
    const id = Number(library[2]);
    if (Number.isSafeInteger(id)) return { kind: 'detail', domain, id };
  }
  const seriesSlug = /^\/series\/([a-z0-9]+(?:-[a-z0-9]+)*)$/.exec(decoded);
  if (seriesSlug && seriesSlug[1] !== 'scans') {
    return { kind: 'detail-slug', domain: 'tv', slug: seriesSlug[1] };
  }
  const movieSlug = /^\/movies\/([a-z0-9]+(?:-[a-z0-9]+)*)$/.exec(decoded);
  if (movieSlug && movieSlug[1] !== 'scans' && /[a-z]/.test(movieSlug[1]) && !/^\d+e\d+$/.test(movieSlug[1])) {
    return { kind: 'detail-slug', domain: 'movies', slug: movieSlug[1] };
  }
  const receipt = /^\/activity\/queue\/receipts\/([\da-fA-F]{8}-(?:[\da-fA-F]{4}-){3}[\da-fA-F]{12})$/.exec(decoded);
  if (receipt) return { kind: 'receipt', id: receipt[1].toLowerCase() };
  const scan = /^\/(tv\/series|movies)\/scans\/([\da-fA-F]{8}-(?:[\da-fA-F]{4}-){3}[\da-fA-F]{12})$/.exec(decoded);
  if (scan) return { kind: 'scan', domain: scan[1] === 'movies' ? 'movies' : 'tv', id: scan[2].toLowerCase() };
  return notFound(decoded);
}

export function hashFor(view: ViewId): string {
  return `#${VIEW_PATHS[view]}`;
}

export function libraryHash(domain: MediaDomain, id?: number): string {
  return `#/${domain === 'tv' ? 'tv/series' : 'movies'}${id === undefined ? '' : `/${id}`}`;
}

/** URL slug derived from a title (ASCII lowercase words joined by hyphens), falling back to catalog ID. */
export function titleSlug(title: string, externalId?: number | null): string {
  const folded = title
    .normalize('NFKD')
    .replace(/[\u0300-\u036f]/g, '')
    .replace(/['’]/g, '')
    .replace(/&/g, ' and ')
    .toLowerCase();
  const slug = folded.split(/[^a-z0-9]+/).filter(Boolean).join('-');
  if (slug) return slug;
  return externalId != null && Number.isSafeInteger(externalId) && externalId > 0 ? String(externalId) : '';
}

export function slugHash(domain: MediaDomain, slug: string): string {
  return `#/${domain === 'tv' ? 'series' : 'movies'}/${slug}`;
}

/**
 * Generates a Permalink hash that is guaranteed to round-trip cleanly through `parseHash`.
 * Uses `#/series/:slug` or `#/movies/:slug` when it resolves back to `detail-slug` for the same domain
 * (disambiguating numeric/reserved/scientific slugs such as "1917", "Scans", or external-ID fallbacks),
 * otherwise falls back to the canonical numeric `libraryHash`.
 */
export function permalinkHash(
  item: { id: number; media_type: MediaDomain; title: string; year?: number | null; tvdb_id?: number | null; tmdb_id?: number | null },
): string {
  const external = item.media_type === 'tv' ? item.tvdb_id : item.tmdb_id;
  const base = titleSlug(item.title, external);
  const prefix = item.media_type === 'tv' ? 'series' : 'movie';
  const candidates = base
    ? [base, ...(item.year != null ? [`${base}-${item.year}`] : []), `${prefix}-${base}`]
    : [];
  for (const slug of candidates) {
    const hash = slugHash(item.media_type, slug);
    const parsed = parseHash(hash);
    if (parsed.kind === 'detail-slug' && parsed.domain === item.media_type && parsed.slug === slug) {
      return hash;
    }
  }
  return libraryHash(item.media_type, item.id);
}

export function matchesTitleSlug(
  item: { media_type: MediaDomain; title: string; year?: number | null; tvdb_id?: number | null; tmdb_id?: number | null },
  slug: string,
): boolean {
  const external = item.media_type === 'tv' ? item.tvdb_id : item.tmdb_id;
  const base = titleSlug(item.title, external);
  const prefix = item.media_type === 'tv' ? 'series' : 'movie';
  if (base && (slug === base || slug === `${prefix}-${base}`)) return true;
  if (item.year != null) {
    const withYear = titleSlug(`${item.title} ${item.year}`, external);
    if (withYear && (slug === withYear || slug === `${prefix}-${withYear}`)) return true;
  }
  return external != null && (String(external) === slug || `${prefix}-${external}` === slug);
}

export const importRootHash = (domain: MediaDomain, id: number) => `${hashFor('import-existing')}/${domain}/${id}`;

/** One downloaded-folder scan, shown in the library's scan panel. */
export const scanHash = (domain: MediaDomain, id: string) => `${libraryHash(domain)}/scans/${id}`;

export const receiptHash = (id: string) => `#/activity/queue/receipts/${id}`;

export const SETTINGS_INDEX_HASH = `#${SETTINGS_INDEX_PATH}`;

/** Returns the WorkspaceNav href that should carry `aria-current="page"` for `route`. */
export function activeNavHref(route: Route, importHref: string = hashFor('import-existing')): string {
  switch (route.kind) {
    case 'view': return hashFor(route.view);
    case 'settings-index': return SETTINGS_INDEX_HASH;
    case 'add': return `#/add/${route.domain}`;
    case 'collection':
    case 'detail':
    case 'detail-slug':
    case 'scan':
      return libraryHash(route.domain);
    case 'import-root': return importHref;
    case 'receipt': return hashFor('activity');
    default: return '';
  }
}
