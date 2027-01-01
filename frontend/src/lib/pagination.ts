/**
 * Formats a 1-based pagination range without ever producing an inverted range
 * such as `1–0 of 0` or `26–10 of 10` when a page is empty or past the end.
 */
export function formatPageRange(offset: number, span: number, total: number): string {
  const safeTotal = Number.isFinite(total) ? Math.max(0, Math.trunc(total)) : 0;
  const safeOffset = Number.isFinite(offset) ? Math.max(0, Math.trunc(offset)) : 0;
  const safeSpan = Number.isFinite(span) ? Math.max(0, Math.trunc(span)) : 0;
  if (safeTotal === 0 || safeSpan === 0 || safeOffset >= safeTotal) {
    return `0 of ${safeTotal}`;
  }
  const end = Math.min(safeTotal, safeOffset + safeSpan);
  return `${safeOffset + 1}–${end} of ${safeTotal}`;
}
