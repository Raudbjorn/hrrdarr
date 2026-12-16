import type { ApiPage, MediaDomain, RootFolder } from './api.generated';

// The native root writer trims repeated separators in absolute POSIX paths.
// Match only those separators. Do not resolve traversal, case, links or aliases.
function normalized(input: string) {
  return input.replace(/\/{2,}/g, '/').replace(/\/$/, '');
}

export function validRoot(root: RootFolder, domain: MediaDomain) {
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

// Only a complete response to the exact-path query can release an uncertain save.
export function checkRootPage(page: ApiPage<RootFolder>, domain: MediaDomain, input: string, limit: number) {
  if (!Array.isArray(page?.items) || page.offset !== 0 || page.limit !== limit ||
      page.total !== page.items.length || page.total > 1) return 'incomplete';
  if (page.total === 0) return 'absent';
  return matchesRoot(page.items[0], domain, input) ? page.items[0] : 'incomplete';
}
