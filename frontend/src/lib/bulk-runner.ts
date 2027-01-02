// Chunked bulk execution and multi-page capture helpers for lifting UI bulk ceilings.
// Each backend write endpoint enforces a bounded transaction limit (25 / 50 / 200);
// this module partitions arbitrarily large selections into sequential chunks with
// progress updates, user cancellation, and explicit partial-failure reporting.
import type { Result } from './api';

export const LIBRARY_EDITOR_CHUNK_SIZE = 200;
export const LIBRARY_TAGS_CHUNK_SIZE = 100;
export const LIBRARY_RENAME_CHUNK_SIZE = 50;
export const LIBRARY_SEASON_CHUNK_SIZE = 25;
export const LIBRARY_MOVE_CHUNK_SIZE = 200;
export const LIBRARY_REMOVE_CHUNK_SIZE = 200;
export const LIBRARY_SERIES_DELETE_CHUNK_SIZE = 200;
export const LIBRARY_PAGE_CAPTURE_SIZE = 200;
export const LIBRARY_MAX_CAPTURE_ITEMS = 20_000;
export const BULK_PREVIEW_PAGE_SIZE = 50;

export function chunkArray<T>(items: readonly T[], size: number): T[][] {
  const step = Math.max(1, Math.floor(size));
  const out: T[][] = [];
  for (let i = 0; i < items.length; i += step) {
    out.push(items.slice(i, i + step));
  }
  return out;
}

export type BulkProgress = {
  totalItems: number;
  completedItems: number;
  succeededCount: number;
  failedCount: number;
  totalChunks: number;
  completedChunks: number;
  activeChunk: number;
  cancelled: boolean;
};

export type BulkChunkOutcome<R> =
  | { ok: true; data: R }
  | { ok: false; error: string; uncertain?: boolean };

export type BulkChunkFailure<T> = {
  chunkIndex: number;
  items: T[];
  error: string;
  uncertain: boolean;
};

export type BulkRunResult<T, R> = {
  succeeded: R[];
  succeededItems: T[];
  failedChunks: BulkChunkFailure<T>[];
  remainingItems: T[];
  cancelled: boolean;
  uncertain: boolean;
};

export async function runChunked<T, R>(options: {
  items: readonly T[];
  chunkSize: number;
  execute: (chunk: T[], chunkIndex: number, totalChunks: number) => Promise<BulkChunkOutcome<R>>;
  isCurrent?: () => boolean;
  isCancelled?: () => boolean;
  onProgress?: (progress: BulkProgress) => void;
}): Promise<BulkRunResult<T, R>> {
  const { items, chunkSize, execute, isCurrent = () => true, isCancelled = () => false, onProgress } = options;
  const chunks = chunkArray(items, chunkSize);
  const succeeded: R[] = [];
  const succeededItems: T[] = [];
  const failedChunks: BulkChunkFailure<T>[] = [];
  const remainingItems: T[] = [];
  let completedItems = 0;
  let completedChunks = 0;
  let cancelled = false;
  let uncertain = false;

  const emit = (activeChunk: number) => {
    onProgress?.({
      totalItems: items.length,
      completedItems,
      succeededCount: succeededItems.length,
      failedCount: failedChunks.reduce((sum, entry) => sum + entry.items.length, 0),
      totalChunks: chunks.length,
      completedChunks,
      activeChunk,
      cancelled,
    });
  };

  for (let i = 0; i < chunks.length; i++) {
    if (!isCurrent() || isCancelled()) {
      cancelled = true;
      for (let rest = i; rest < chunks.length; rest++) remainingItems.push(...chunks[rest]);
      emit(i);
      break;
    }
    emit(i + 1);
    const chunk = chunks[i];
    const outcome = await execute(chunk, i, chunks.length);
    if (!isCurrent()) {
      cancelled = true;
      for (let rest = i; rest < chunks.length; rest++) remainingItems.push(...chunks[rest]);
      break;
    }
    completedChunks += 1;
    completedItems += chunk.length;
    if (outcome.ok) {
      succeeded.push(outcome.data);
      succeededItems.push(...chunk);
    } else {
      const isUncertain = !!outcome.uncertain;
      failedChunks.push({ chunkIndex: i, items: chunk, error: outcome.error, uncertain: isUncertain });
      remainingItems.push(...chunk);
      if (isUncertain) {
        uncertain = true;
        for (let rest = i + 1; rest < chunks.length; rest++) remainingItems.push(...chunks[rest]);
        emit(i + 1);
        break;
      }
    }
    emit(i + 1);
  }

  return { succeeded, succeededItems, failedChunks, remainingItems, cancelled, uncertain };
}

export function formatBulkPartialFailure(
  verbPast: string,
  nounPlural: string,
  result: {
    succeededItems: readonly unknown[];
    failedChunks: readonly { chunkIndex: number; items: readonly unknown[]; error: string; uncertain: boolean }[];
    remainingItems: readonly unknown[];
    cancelled: boolean;
    uncertain: boolean;
  },
  options?: { selectionPreserved?: boolean },
): string {
  const total = result.succeededItems.length + result.remainingItems.length;
  const parts: string[] = [];
  if (result.succeededItems.length > 0) {
    parts.push(`${verbPast} ${result.succeededItems.length} of ${total} ${nounPlural}.`);
  }
  if (result.failedChunks.length > 0) {
    const first = result.failedChunks[0];
    const failedCount = result.failedChunks.reduce((sum, entry) => sum + entry.items.length, 0);
    parts.push(
      `Batch ${first.chunkIndex + 1} failed (${failedCount} ${nounPlural} not confirmed): ${first.error}`,
    );
    if (result.failedChunks.length > 1) {
      parts.push(`(${result.failedChunks.length} failed batches total.)`);
    }
    if (result.uncertain) {
      parts.push('Stopped because the last batch outcome is unknown. Reload before retrying.');
    }
  } else if (result.cancelled) {
    parts.push(`Stopped after ${result.succeededItems.length} of ${total} ${nounPlural}.`);
  }
  if (result.remainingItems.length > 0) {
    if (options?.selectionPreserved === false) {
      parts.push(`${result.remainingItems.length} ${nounPlural} were not processed.`);
    } else {
      parts.push(`${result.remainingItems.length} ${nounPlural} remain selected.`);
    }
  }
  return parts.join(' ');
}

export type CapturePage<T> = {
  items: T[];
  offset: number;
  total: number;
  limit: number;
};

export type CaptureResult<T> =
  | { ok: true; items: T[]; ids: number[] }
  | { ok: false; error: string; cancelled?: boolean };

/**
 * Captures every matching title across multiple server pages of `chunkSize` (default 200),
 * checking total consistency, distinct identities, and visible-page alignment.
 */
export async function captureAllMatches<T>(options: {
  visible: CapturePage<T>;
  chunkSize?: number;
  maxItems?: number;
  fetchPage: (offset: number, limit: number) => Promise<Result<CapturePage<T>>>;
  identity: (item: T) => number | undefined;
  isCurrent: () => boolean;
  isCancelled?: () => boolean;
  onProgress?: (loaded: number, total: number) => void;
}): Promise<CaptureResult<T>> {
  const {
    visible,
    chunkSize = LIBRARY_PAGE_CAPTURE_SIZE,
    maxItems = LIBRARY_MAX_CAPTURE_ITEMS,
    fetchPage,
    identity,
    isCurrent,
    isCancelled = () => false,
    onProgress,
  } = options;

  if (
    !visible ||
    !Array.isArray(visible.items) ||
    !Number.isSafeInteger(visible.total) ||
    visible.total < 1 ||
    !Number.isSafeInteger(visible.limit) ||
    visible.limit < 1 ||
    !Number.isSafeInteger(visible.offset) ||
    visible.offset < 0 ||
    !visible.items.length ||
    visible.items.length !== Math.min(visible.limit, visible.total - visible.offset)
  ) {
    return { ok: false, error: 'The visible page is incomplete. Refresh the library and try again.' };
  }
  if (visible.total > maxItems) {
    return {
      ok: false,
      error: `Narrow the filter below ${maxItems.toLocaleString('en')} titles before selecting all matches.`,
    };
  }

  const collected: T[] = [];
  const ids: number[] = [];
  const seen = new Set<number>();
  const targetTotal = visible.total;

  for (let offset = 0; offset < targetTotal; ) {
    if (!isCurrent() || isCancelled()) {
      return { ok: false, error: 'Selection cancelled.', cancelled: true };
    }
    const response = await fetchPage(offset, chunkSize);
    if (!isCurrent() || isCancelled()) {
      return { ok: false, error: 'Selection cancelled.', cancelled: true };
    }
    if (!response.ok) return { ok: false, error: response.error };
    const page = response.data;
    const expectedCount = Math.min(chunkSize, targetTotal - offset);
    if (
      !page ||
      !Array.isArray(page.items) ||
      page.offset !== offset ||
      page.total !== targetTotal ||
      !Number.isSafeInteger(page.limit) ||
      page.limit < expectedCount ||
      page.items.length !== expectedCount
    ) {
      return {
        ok: false,
        error: 'The result changed or was incomplete. Refresh the library and select again.',
      };
    }
    for (const row of page.items) {
      const id = identity(row);
      if (id === undefined || !Number.isSafeInteger(id) || id <= 0 || seen.has(id)) {
        return {
          ok: false,
          error: 'The result changed or was incomplete. Refresh the library and select again.',
        };
      }
      seen.add(id);
      ids.push(id);
      collected.push(row);
    }
    offset += page.items.length;
    onProgress?.(collected.length, targetTotal);
  }

  // Confirm visible page alignment inside the captured list.
  const aligned = visible.items.every((item, idx) => identity(item) === ids[visible.offset + idx]);
  if (!aligned || collected.length !== targetTotal) {
    return {
      ok: false,
      error: 'The result changed or was incomplete. Refresh the library and select again.',
    };
  }
  return { ok: true, items: collected, ids };
}
