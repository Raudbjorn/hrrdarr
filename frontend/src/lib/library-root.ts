// Which library root the add form starts on, and which one a typed path belongs to.
import type { MediaDomain, RootFolder } from './api.generated';

type Observed = Pick<RootFolder, 'id' | 'path' | 'accessible' | 'writable'>;
const usable = (root: Observed) => root.accessible === true && root.writable !== false;

/**
 * The first usable root, trying `wanted` (most preferred first) before the listed order.
 * When none is usable, the preferred one still wins, so its warning shows instead of an unchecked path.
 */
export function chooseRoot<T extends Observed>(roots: readonly T[], wanted: readonly T[]): T | null {
  const order = [...wanted, ...roots];
  return order.find(usable) ?? order[0] ?? null;
}

/** The deepest root that holds this path, for a path typed without choosing a root. */
export function rootContaining<T extends Pick<RootFolder, 'path'>>(path: string, roots: readonly T[]): T | null {
  const clean = path.trim().replace(/\/{2,}/g, '/');
  if (clean.split('/').includes('..')) return null;
  return roots.filter(root => clean.startsWith(root.path.replace(/\/$/, '') + '/'))
    .sort((a, b) => b.path.length - a.path.length)[0] ?? null;
}

const key = (domain: MediaDomain) => `hrrdarr.add.root.${domain}`;

/** The root of the last title added in this browser. Storage may be blocked; then there is none. */
export function lastRoot(domain: MediaDomain): number | null {
  try {
    const id = Number(localStorage.getItem(key(domain)));
    return Number.isSafeInteger(id) && id > 0 ? id : null;
  } catch { return null; }
}
export function rememberRoot(domain: MediaDomain, id: number): void {
  try { localStorage.setItem(key(domain), String(id)); } catch { /* A convenience only: the saved default still applies. */ }
}
