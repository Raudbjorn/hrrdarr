import { listTags } from './api.ts';
import type { MediaDomain, NotificationDeliveryList, Tag } from './api.generated';

const nonNegative = (n: number) => Number.isSafeInteger(n) && n >= 0;
const nonEmpty = (s: string) => typeof s === 'string' && s.trim() !== '';

// These arrays are rendered as keyed lists; a repeated ID is a malformed response too.
function validRows<T extends { id: number }>(rows: T[], valid: (row: T) => boolean): boolean {
  if (!Array.isArray(rows)) return false;
  const seen = new Set<number>();
  for (const row of rows) {
    if (!row || !nonNegative(row.id) || row.id === 0 || seen.has(row.id) || !valid(row)) return false;
    seen.add(row.id);
  }
  return true;
}

export function validDeliveries(value: NotificationDeliveryList): boolean {
  return validRows(value?.items, d => nonNegative(d.event_sequence) && d.event_sequence > 0 &&
    nonEmpty(d.notification_id) && nonEmpty(d.event_kind) &&
    (d.media_type === null || d.media_type === 'tv' || d.media_type === 'movies') &&
    (d.state === 'pending' || d.state === 'delivered' || d.state === 'failed') &&
    nonNegative(d.attempts) && nonNegative(d.next_attempt_at) && nonNegative(d.created_at) &&
    (d.completed_at === null || nonNegative(d.completed_at)) && (d.last_error === null || nonEmpty(d.last_error)));
}

// Each panel owns its catalogs. Refreshes never discard the last good choices or edit the draft.
export function createTagSections(alive: () => boolean) {
  function section(domain: MediaDomain) {
    let epoch = 0;
    return {
      items: [] as Tag[], loaded: false, loading: false, error: '',
      async load() {
        const token = ++epoch;
        this.loading = true;
        const result = await listTags(domain);
        if (!alive() || token !== epoch) return;
        this.loading = false;
        if (result.ok && validRows(result.data, t => t.media_type === domain && nonEmpty(t.label))) {
          this.items = result.data;
          this.loaded = true;
          this.error = '';
        } else {
          this.error = `${domain === 'tv' ? 'TV' : 'Movie'} tags could not be loaded: ${result.ok ? 'invalid API response.' : result.error}`;
        }
      },
      missingIds(selected: number[]): number[] {
        if (!selected.length || !this.items.length) return selected;
        const known = new Set(this.items.map(t => t.id));
        return selected.filter(id => !known.has(id));
      },
    };
  }
  return { tv: section('tv'), movies: section('movies') };
}
