// Explicit readback after a settings write whose outcome is unknown (lost response or a 5xx that
// can follow a commit). The caller keeps writes locked until a complete saved collection has been
// read; this module only decides what that collection proves about the pending write.
import type { MediaDomain } from './api.generated';

/** The write whose outcome is unknown, identified by what the server keeps stable. */
export type PendingWrite =
  /** Known IDs rule out creation; an unfamiliar ID may belong to another writer. */
  | { kind: 'create'; name: string; media?: MediaDomain; existingIds: readonly string[] }
  /** Update: the server bumps `revision` on every committed change to `id`. */
  | { kind: 'update'; id: string; name: string; revision: number }
  | { kind: 'delete'; id: string; name: string };

export type SavedRecord = { id: string; name: string; revision: number; media_type?: MediaDomain };

export type Readback<T extends SavedRecord> =
  /** A matching record exists, but a stale snapshot cannot establish who created it. */
  | { kind: 'unconfirmed'; item: T }
  /** The saved collection shows the write's effect (or, for an update, a newer revision). */
  | { kind: 'applied'; item: T | null }
  /** The saved collection shows no effect: the draft can be reviewed and saved again. */
  | { kind: 'not_applied'; item: T | null }
  /** The update target no longer exists. */
  | { kind: 'missing' };

/** Server-side name checks use SQLite `lower()`, which folds ASCII letters only. */
export const nameKey = (name: string) => name.replace(/[A-Z]/g, c => c.toLowerCase());

export function readback<T extends SavedRecord>(pending: PendingWrite, saved: readonly T[]): Readback<T> {
  switch (pending.kind) {
    case 'create': {
      const key = nameKey(pending.name);
      const item = saved.find(s => nameKey(s.name) === key && (pending.media === undefined || s.media_type === pending.media));
      if (!item) return { kind: 'not_applied', item: null };
      return pending.existingIds.includes(item.id) ? { kind: 'not_applied', item } : { kind: 'unconfirmed', item };
    }
    case 'update': {
      const item = saved.find(s => s.id === pending.id);
      if (!item) return { kind: 'missing' };
      return item.revision === pending.revision ? { kind: 'not_applied', item } : { kind: 'applied', item };
    }
    case 'delete': {
      const item = saved.find(s => s.id === pending.id);
      return item ? { kind: 'not_applied', item } : { kind: 'applied', item: null };
    }
  }
}

/** A failed or ambiguous write is uncertain unless the server answered with a definite rejection. */
export const uncertainFailure = (result: { status?: number }) => result.status === undefined || result.status >= 500;
