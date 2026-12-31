import type { LibraryItem, LibraryPage, MediaDomain } from './api.generated';
import type { Result } from './api';
import { matchesTitleSlug } from './routes.ts';

export const SLUG_SCAN_PAGE_SIZE = 200;
export const SLUG_SCAN_MAX_ITEMS = 2000;

export type LibraryPageFetcher = (
  domain: MediaDomain,
  offset: number,
  filter?: { q?: string; path?: string; limit?: number },
) => Promise<Result<LibraryPage>>;

export function normalizeLibraryPath(raw: string): string {
  return raw.replace(/\/{2,}/g, '/').replace(/\/$/, '');
}

/**
 * Resolves a slug deep link by checking the active page cache first, then a narrowed
 * query, and finally a bounded paginated scan beyond 200 items up to `maxItems`.
 */
export async function findLibraryItemBySlug(
  scope: MediaDomain,
  slug: string,
  fetchPage: LibraryPageFetcher,
  isCurrent: () => boolean = () => true,
  cachedItems: readonly LibraryItem[] = [],
  options: { pageSize?: number; maxItems?: number } = {},
): Promise<{ match: LibraryItem | null; error: string; aborted: boolean }> {
  const fromCache = cachedItems.find(
    (item) => item.media_type === scope && matchesTitleSlug(item, slug),
  );
  if (fromCache) {
    return { match: fromCache, error: '', aborted: false };
  }

  const queryTerm = slug.replaceAll('-', ' ');
  const first = await fetchPage(scope, 0, { q: queryTerm, limit: 100 });
  if (!isCurrent()) {
    return { match: null, error: '', aborted: true };
  }
  if (first.ok) {
    const narrowed = first.data.items.find(
      (item) => item.media_type === scope && matchesTitleSlug(item, slug),
    );
    if (narrowed) {
      return { match: narrowed, error: '', aborted: false };
    }
  }

  const pageSize = Math.max(1, Math.trunc(options.pageSize ?? SLUG_SCAN_PAGE_SIZE));
  const maxItems = Math.max(pageSize, Math.trunc(options.maxItems ?? SLUG_SCAN_MAX_ITEMS));
  let scanError = '';
  let scannedAny = false;

  for (let offset = 0; offset < maxItems; ) {
    const limit = Math.min(pageSize, maxItems - offset);
    const batch = await fetchPage(scope, offset, { limit });
    if (!isCurrent()) {
      return { match: null, error: '', aborted: true };
    }
    if (!batch.ok) {
      scanError = !scannedAny && !first.ok ? first.error : batch.error;
      break;
    }
    scannedAny = true;
    const found = batch.data.items.find(
      (item) => item.media_type === scope && matchesTitleSlug(item, slug),
    );
    if (found) {
      return { match: found, error: '', aborted: false };
    }
    const advance = batch.data.limit > 0 ? batch.data.limit : batch.data.items.length;
    if (batch.data.items.length === 0 || advance <= 0) {
      break;
    }
    offset += advance;
    if (offset >= batch.data.total) {
      break;
    }
  }

  return { match: null, error: scanError, aborted: false };
}

/**
 * Resolves the existing library record responsible for a 409 path conflict, checking
 * the active domain first and falling back to the sibling domain so cross-domain
 * path collisions link to the actual TV or movie record.
 */
export async function findConflictingLibraryItem(
  scope: MediaDomain,
  requestedPath: string,
  fetchPage: LibraryPageFetcher,
  isCurrent: () => boolean = () => true,
): Promise<LibraryItem | null> {
  const normalized = normalizeLibraryPath(requestedPath);
  if (!normalized) return null;
  const sibling: MediaDomain = scope === 'tv' ? 'movies' : 'tv';
  for (const targetDomain of [scope, sibling] as const) {
    const match = await fetchPage(targetDomain, 0, { path: requestedPath });
    if (!isCurrent()) return null;
    if (!match.ok) continue;
    const found = match.data.items.find(
      (item) =>
        item.media_type === targetDomain && normalizeLibraryPath(item.path) === normalized,
    );
    if (found) return found;
  }
  return null;
}
