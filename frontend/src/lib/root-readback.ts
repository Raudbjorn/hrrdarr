import type { ApiPage, MediaDomain, RootFolder } from './api.generated';

export type RootCursor = { offset: number; total: number; lastId: number };
type RootCheck =
  | { kind: 'found'; root: RootFolder }
  | { kind: 'more'; next: RootCursor }
  | { kind: 'absent' | 'incomplete' };

// The native root writer trims repeated separators in absolute POSIX paths.
// Match only those separators. Do not resolve traversal, case, links or aliases.
function normalized(input: string) {
  return input.replace(/\/{2,}/g, '/').replace(/\/$/, '');
}

function validRoot(root: RootFolder, domain: MediaDomain) {
  return (
    root?.media_type === domain &&
    Number.isSafeInteger(root.id) &&
    root.id > 0 &&
    typeof root.path === 'string' &&
    root.path.startsWith('/') &&
    root.path !== '/' &&
    !/[\\\u0000-\u001f\u007f]/.test(root.path) &&
    !root.path.split('/').some((part) => part === '.' || part === '..') &&
    root.path === normalized(root.path)
  );
}

export function matchesRoot(root: RootFolder, domain: MediaDomain, input: string) {
  return validRoot(root, domain) && root.path === normalized(input.trim());
}

// Follow ascending IDs and the same total across pages. A short, stale or
// foreign page must never release an uncertain creation for another attempt.
export function checkRootPage(
  page: ApiPage<RootFolder>,
  domain: MediaDomain,
  input: string,
  limit: number,
  cursor?: RootCursor,
): RootCheck {
  const offset = cursor?.offset ?? 0;
  if (
    !Array.isArray(page?.items) ||
    page.offset !== offset ||
    page.limit !== limit ||
    !Number.isSafeInteger(page.total) ||
    page.total < offset ||
    (cursor && cursor.total !== page.total) ||
    page.items.length !== Math.min(limit, page.total - offset)
  )
    return { kind: 'incomplete' };
  let lastId = cursor?.lastId ?? 0;
  for (const root of page.items) {
    if (!validRoot(root, domain) || root.id <= lastId) return { kind: 'incomplete' };
    lastId = root.id;
  }
  const root = page.items.find((row) => matchesRoot(row, domain, input));
  if (root) return { kind: 'found', root };
  const next = offset + page.items.length;
  return next === page.total
    ? { kind: 'absent' }
    : { kind: 'more', next: { offset: next, total: page.total, lastId } };
}
